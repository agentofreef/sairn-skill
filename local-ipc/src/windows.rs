use std::{
    ffi::{OsStr, OsString},
    fs::{File, TryLockError},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
    time::Duration,
};
use tokio::net::windows::named_pipe::{NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, GetLastError,
        HANDLE, INVALID_HANDLE_VALUE, LocalFree, WAIT_TIMEOUT,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SE_FILE_OBJECT,
        },
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetLengthSid,
        GetSecurityDescriptorControl, GetTokenInformation, INHERIT_ONLY_ACE, IsValidAcl,
        IsWellKnownSid, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        WinBuiltinAdministratorsSid,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
        FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
        FILE_TYPE_DISK, FILE_TYPE_PIPE, FILE_WRITE_DATA, FileRenameInfoEx, FlushFileBuffers,
        GetDriveTypeW, GetFileInformationByHandle, GetFileType, GetVolumeInformationByHandleW,
        MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_EXISTING, READ_CONTROL, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT, SYNCHRONIZE, SetFileInformationByHandle,
    },
    System::{
        Pipes::GetNamedPipeServerProcessId,
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, FILE_PERSISTENT_ACLS},
        Threading::{
            CreateMutexW, GetCurrentProcess, MUTEX_ALL_ACCESS, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        },
        WindowsProgramming::{
            DRIVE_FIXED, FILE_RENAME_FLAG_POSIX_SEMANTICS, FILE_RENAME_FLAG_REPLACE_IF_EXISTS,
        },
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

mod process;
mod sandbox;

pub use sandbox::CommandSandbox;

pub use process::{
    JobChild, StdJobChild, output_job, pipe_available, spawn_job, spawn_job_std, valid_stdio_pipe,
};

const SHARE_DATA: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const FILE_FLAGS: u32 = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;

#[derive(Clone, Copy)]
enum AclKind {
    Directory,
    Pipe,
    File,
    SqliteSidecar,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe local IPC state or peer",
    )
}

pub fn system_dir() -> io::Result<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut path = [0u16; 260];
    let length =
        unsafe { GetSystemWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if length == 0 || length >= path.len() {
        return Err(denied());
    }
    Ok(PathBuf::from(OsString::from_wide(&path[..length])))
}

fn wide(value: impl AsRef<OsStr>) -> io::Result<Vec<u16>> {
    let mut encoded: Vec<u16> = value.as_ref().encode_wide().collect();
    if encoded.contains(&0) {
        return Err(denied());
    }
    encoded.push(0);
    Ok(encoded)
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn new(sid: &User, inheritance: &str, access: &str) -> io::Result<Self> {
        Self::from_sddl(&format!(
            "O:{owner}D:P(A;{inheritance};{access};;;{owner})",
            owner = sid.text
        ))
    }

    fn from_sddl(sddl: &str) -> io::Result<Self> {
        let text = wide(sddl)?;
        let mut descriptor = Self(null_mut());
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut descriptor.0,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(descriptor)
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { LocalFree(self.0) };
        }
    }
}

struct User {
    token_user: Vec<usize>,
    text: String,
}

impl User {
    fn current() -> io::Result<Self> {
        Self::for_process(unsafe { GetCurrentProcess() })
    }

    fn for_process(process: HANDLE) -> io::Result<Self> {
        let mut raw = null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _token = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut required = 0;
        unsafe { GetTokenInformation(raw, TokenUser, null_mut(), 0, &mut required) };
        if (required as usize) < size_of::<TOKEN_USER>() {
            return Err(denied());
        }
        let mut user = Self {
            token_user: vec![0; (required as usize).div_ceil(size_of::<usize>())],
            text: String::new(),
        };
        if unsafe {
            GetTokenInformation(
                raw,
                TokenUser,
                user.token_user.as_mut_ptr().cast(),
                required,
                &mut required,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        user.text = Self::sid_text(user.sid())?;
        Ok(user)
    }

    fn sid_text(sid: PSID) -> io::Result<String> {
        let mut text = null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let length = (0..)
            .take_while(|offset| unsafe { *text.add(*offset) } != 0)
            .count();
        let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        unsafe { LocalFree(text.cast()) };
        Ok(value)
    }

    fn sid(&self) -> PSID {
        unsafe { (*self.token_user.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn check_acl(&self, handle: HANDLE, kind: AclKind) -> io::Result<()> {
        let (mut owner, mut acl): (PSID, *mut ACL) = (null_mut(), null_mut());
        let mut descriptor = Descriptor(null_mut());
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor.0,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        if owner.is_null() || acl.is_null() || unsafe { IsValidAcl(acl) } == 0 {
            return Err(denied());
        }
        let expected_owner = unsafe { EqualSid(owner, self.sid()) } != 0
            || (matches!(kind, AclKind::SqliteSidecar)
                && unsafe { IsWellKnownSid(owner, WinBuiltinAdministratorsSid) } != 0);
        if !expected_owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected local file or pipe owner",
            ));
        }
        if matches!(kind, AclKind::Directory | AclKind::Pipe) {
            let (mut control, mut revision) = (0, 0);
            if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) }
                == 0
                || control & SE_DACL_PROTECTED == 0
            {
                return Err(denied());
            }
        }
        let sid_size = unsafe { GetLengthSid(self.sid()) } as usize;
        let mut usable = false;
        for index in 0..u32::from(unsafe { (*acl).AceCount }) {
            let mut raw_ace = null_mut();
            if unsafe { GetAce(acl, index, &mut raw_ace) } == 0 || raw_ace.is_null() {
                return Err(denied());
            }
            let header = unsafe { &*raw_ace.cast::<windows_sys::Win32::Security::ACE_HEADER>() };
            if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
                || usize::from(header.AceSize)
                    < std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart) + sid_size
            {
                return Err(denied());
            }
            let ace = unsafe { &*raw_ace.cast::<ACCESS_ALLOWED_ACE>() };
            let sid = std::ptr::addr_of!(ace.SidStart).cast::<std::ffi::c_void>();
            let actual = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_size) };
            let expected = unsafe { std::slice::from_raw_parts(self.sid().cast::<u8>(), sid_size) };
            if actual != expected {
                return Err(denied());
            }
            let flags = u32::from(header.AceFlags);
            let inheritable = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
            usable |= flags & INHERIT_ONLY_ACE == 0
                && (!matches!(kind, AclKind::Directory)
                    || (flags & inheritable == inheritable
                        && ace.Mask & FILE_ALL_ACCESS == FILE_ALL_ACCESS));
        }
        usable.then_some(()).ok_or_else(denied)
    }
}

fn open_handle(
    name: &[u16],
    access: u32,
    share: u32,
    attributes: *const SECURITY_ATTRIBUTES,
    disposition: u32,
    flags: u32,
) -> io::Result<OwnedHandle> {
    let raw = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            share,
            attributes,
            disposition,
            flags,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn checked_disk(
    handle: &impl AsRawHandle,
    directory: bool,
) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let raw = handle.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileType(raw) } != FILE_TYPE_DISK
        || unsafe { GetFileInformationByHandle(raw, &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(denied());
    }
    Ok(info)
}

fn disk_id(info: BY_HANDLE_FILE_INFORMATION) -> (u32, u32, u32) {
    (
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    )
}

pub fn same_file(left: &File, right: &File) -> io::Result<bool> {
    Ok(disk_id(checked_disk(left, false)?) == disk_id(checked_disk(right, false)?))
}

fn disk_path(path: &Path) -> io::Result<(PathBuf, Vec<&OsStr>)> {
    let mut path = path.components();
    let Some(Component::Prefix(prefix)) = path.next() else {
        return Err(denied());
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(denied());
    };
    if path.next() != Some(Component::RootDir) {
        return Err(denied());
    }
    let root = format!("{}:\\", char::from(drive));
    if unsafe { GetDriveTypeW(wide(&root)?.as_ptr()) } != DRIVE_FIXED {
        return Err(denied());
    }
    let parts = path
        .map(|component| match component {
            Component::Normal(part) if valid_segment(part) => Ok(part),
            _ => Err(denied()),
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok((PathBuf::from(format!(r"\\?\{root}")), parts))
}

fn valid_segment(part: &OsStr) -> bool {
    let last = part.encode_wide().last();
    last.is_some_and(|last| last != b' ' as u16 && last != b'.' as u16)
        && !part
            .encode_wide()
            .any(|code| code == 0 || code == b':' as u16 || code == b'/' as u16)
}

pub struct PrivateDir {
    held: HeldNtfsDir,
    user: User,
}

#[derive(Debug)]
pub struct HeldNtfsDir {
    guards: Vec<OwnedHandle>,
    path: PathBuf,
    id: (u32, u32, u32),
}

impl HeldNtfsDir {
    pub fn open_in_explorer(&self) -> bool {
        self.path
            .to_str()
            .is_some_and(|path| shell_open(path.strip_prefix(r"\\?\").unwrap_or(path)))
    }

    pub fn identity(&self) -> (u64, u64) {
        let (volume, upper, lower) = self.id;
        (
            u64::from(volume),
            (u64::from(upper) << 32) | u64::from(lower),
        )
    }

    pub fn contains(&self, other: &Self) -> io::Result<bool> {
        for guard in &other.guards {
            if self.id == disk_id(checked_disk(guard, true)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Pin an external local NTFS directory, without treating it as private IPC state.
pub fn hold_ntfs_dir(directory: &Path) -> io::Result<HeldNtfsDir> {
    hold_dir(directory, None, None)
}

pub(super) fn private_dir(directory: &Path, create: bool) -> io::Result<PrivateDir> {
    let user = User::current()?;
    let descriptor = create
        .then(|| Descriptor::new(&user, "OICI", "FA"))
        .transpose()?;
    let held = hold_dir(directory, Some(&user), descriptor.as_ref())?;
    Ok(PrivateDir { held, user })
}

fn hold_dir(
    directory: &Path,
    user: Option<&User>,
    descriptor: Option<&Descriptor>,
) -> io::Result<HeldNtfsDir> {
    let (mut path, parts) = disk_path(directory)?;
    if parts.is_empty() {
        return Err(denied());
    }
    let mut guards = Vec::new();
    let mut id = (0, 0, 0);
    let last = parts.len() - 1;
    for (index, part) in parts.into_iter().enumerate() {
        path.push(part);
        let name = wide(&path)?;
        let access = FILE_TRAVERSE
            | FILE_READ_ATTRIBUTES
            | if index == last && user.is_some() {
                READ_CONTROL
            } else {
                0
            };
        let open = || open_handle(&name, access, SHARE_DATA, null(), OPEN_EXISTING, FILE_FLAGS);
        let handle = match (open(), descriptor) {
            (Err(error), Some(descriptor)) if error.kind() == io::ErrorKind::NotFound => {
                if unsafe { CreateDirectoryW(name.as_ptr(), &descriptor.attributes()) } == 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error);
                    }
                }
                open()?
            }
            (outcome, _) => outcome?,
        };
        let info = checked_disk(&handle, true)?;
        if index == last {
            let raw = handle.as_raw_handle();
            if let Some(user) = user {
                user.check_acl(raw, AclKind::Directory)?;
            }
            let mut flags = 0;
            let mut filesystem = [0; 16];
            if unsafe {
                GetVolumeInformationByHandleW(
                    raw,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut flags,
                    filesystem.as_mut_ptr(),
                    filesystem.len() as u32,
                )
            } == 0
                || flags & FILE_PERSISTENT_ACLS == 0
                || filesystem[..5] != [b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16, 0]
            {
                return Err(denied());
            }
            id = disk_id(info);
        }
        guards.push(handle);
    }
    Ok(HeldNtfsDir { guards, path, id })
}

pub fn hold_private_dir(directory: &Path) -> io::Result<PrivateDir> {
    private_dir(directory, false)
}

impl PrivateDir {
    pub fn create_dir(&self, name: &OsStr) -> io::Result<()> {
        let name = wide(self.held.path.join(single_name(name)?))?;
        let descriptor = Descriptor::new(&self.user, "OICI", "FA")?;
        if unsafe { CreateDirectoryW(name.as_ptr(), &descriptor.attributes()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn contains(&self, other: &Self) -> io::Result<bool> {
        self.held.contains(&other.held)
    }

    pub fn sync_directory(&self) -> io::Result<()> {
        let name = wide(&self.held.path)?;
        let handle = open_handle(
            &name,
            FILE_WRITE_DATA | FILE_READ_ATTRIBUTES,
            SHARE_DATA,
            null(),
            OPEN_EXISTING,
            FILE_FLAGS,
        )?;
        if self.held.id != disk_id(checked_disk(&handle, true)?) {
            return Err(denied());
        }
        if unsafe { FlushFileBuffers(handle.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn open_file(&self, name: &OsStr) -> io::Result<File> {
        self.open_named_file(name, SHARE_DATA | FILE_SHARE_DELETE)
    }

    pub fn open_lock(&self, name: &OsStr) -> io::Result<File> {
        self.open_named_file(name, SHARE_DATA)
    }

    fn open_named_file(&self, name: &OsStr, share: u32) -> io::Result<File> {
        self.file(
            single_name(name)?,
            FILE_GENERIC_READ,
            share,
            false,
            AclKind::File,
        )
    }

    pub fn replace_file(&self, temp: &OsStr, dest: &OsStr) -> io::Result<()> {
        let open = |name| {
            self.file(
                single_name(name)?,
                DELETE,
                SHARE_DATA | FILE_SHARE_DELETE,
                false,
                AclKind::File,
            )
        };
        let source = open(temp)?;
        let _destination = match open(dest) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let destination = wide(self.held.path.join(single_name(dest)?))?;
        let size =
            std::mem::offset_of!(FILE_RENAME_INFO, FileName) + size_of_val(destination.as_slice());
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        if unsafe {
            (*info).Anonymous.Flags =
                FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
            (*info).FileNameLength = ((destination.len() - 1) * size_of::<u16>()) as u32;
            std::ptr::copy_nonoverlapping(
                destination.as_ptr(),
                (&raw mut (*info).FileName).cast(),
                destination.len(),
            );
            SetFileInformationByHandle(
                source.as_raw_handle(),
                FileRenameInfoEx,
                info.cast(),
                size as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn publish_file(&self, temp: &OsStr, dest: &OsStr) -> io::Result<()> {
        let source = wide(self.held.path.join(single_name(temp)?))?;
        let destination = wide(self.held.path.join(single_name(dest)?))?;
        let _source = self.open_file(temp)?;
        if unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn file(
        &self,
        path: &Path,
        access: u32,
        share: u32,
        create: bool,
        kind: AclKind,
    ) -> io::Result<File> {
        let name = path
            .file_name()
            .filter(|part| valid_segment(part))
            .ok_or_else(denied)?;
        let name = wide(self.held.path.join(name))?;
        let descriptor;
        let attributes;
        let (security, disposition) = if create {
            descriptor = Descriptor::new(&self.user, "", "FA")?;
            attributes = descriptor.attributes();
            (&attributes as *const _, CREATE_NEW)
        } else {
            (null(), OPEN_EXISTING)
        };
        let handle = open_handle(
            &name,
            access | READ_CONTROL | FILE_READ_ATTRIBUTES,
            share,
            security,
            disposition,
            FILE_FLAGS,
        )?;
        checked_disk(&handle, false)?;
        self.user.check_acl(handle.as_raw_handle(), kind)?;
        Ok(File::from(handle))
    }

    pub fn lock(&self, path: &Path, nonblocking: bool) -> io::Result<File> {
        let file = match self.file(
            path,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE,
            SHARE_DATA,
            true,
            AclKind::File,
        ) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => self.file(
                path,
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                SHARE_DATA,
                false,
                AclKind::File,
            )?,
            outcome => outcome?,
        };
        if nonblocking {
            file.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
                TryLockError::Error(error) => error,
            })?;
        } else {
            file.lock()?;
        }
        Ok(file)
    }

    fn pipe_name(&self) -> String {
        let (volume, upper, lower) = self.held.id;
        format!(
            r"\\.\pipe\sairn-v1-{}-{volume:08x}{upper:08x}{lower:08x}",
            self.user.text
        )
    }
}

fn single_name(name: &OsStr) -> io::Result<&Path> {
    let path = Path::new(name);
    match path.components().next() {
        Some(Component::Normal(part)) if part == name && valid_segment(name) => Ok(path),
        _ => Err(denied()),
    }
}

fn file_parent(path: &Path) -> io::Result<PrivateDir> {
    hold_private_dir(path.parent().ok_or_else(denied)?)
}

fn open_file_with_acl(path: &Path, kind: AclKind) -> io::Result<File> {
    file_parent(path)?.file(
        path,
        FILE_GENERIC_READ,
        SHARE_DATA | FILE_SHARE_DELETE,
        false,
        kind,
    )
}

pub(super) fn open_private_file(path: &Path) -> io::Result<File> {
    open_file_with_acl(path, AclKind::File)
}

pub fn check_private_file(path: &Path) -> io::Result<()> {
    open_private_file(path).map(drop)
}

pub fn check_sqlite_sidecar(path: &Path) -> io::Result<()> {
    if ![
        "local.sqlite3-wal",
        "local.sqlite3-shm",
        "local.sqlite3-journal",
    ]
    .iter()
    .any(|name| path.file_name() == Some(OsStr::new(name)))
    {
        return Err(denied());
    }
    open_file_with_acl(path, AclKind::SqliteSidecar).map(drop)
}

pub fn create_private_file(path: &Path) -> io::Result<File> {
    file_parent(path)?.file(
        path,
        FILE_GENERIC_READ | FILE_GENERIC_WRITE,
        SHARE_DATA | FILE_SHARE_DELETE,
        true,
        AclKind::File,
    )
}

pub fn machine_lock() -> io::Result<OwnedHandle> {
    let name = wide(r"Global\SAIRN-Local-Runtime-Singleton-v1")?;
    let descriptor = Descriptor::new(&User::current()?, "", &format!("{MUTEX_ALL_ACCESS:#x}"))?;
    let raw = unsafe { CreateMutexW(&descriptor.attributes(), 0, name.as_ptr()) };
    let status = unsafe { GetLastError() };
    if raw.is_null() {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    if status == ERROR_ALREADY_EXISTS {
        return Err(io::Error::from(io::ErrorKind::AddrInUse));
    }
    Ok(handle)
}

pub struct PipeListener {
    directory: PrivateDir,
    name: String,
    next: NamedPipeServer,
}

fn create_pipe(name: &str, owner: &User, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = Descriptor::new(owner, "", "FA")?;
    let mut attributes = descriptor.attributes();
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            )
    }
}

impl PipeListener {
    pub fn bind(directory: &Path) -> io::Result<Self> {
        let directory = hold_private_dir(directory)?;
        let name = directory.pipe_name();
        let next = create_pipe(&name, &directory.user, true)?;
        Ok(Self {
            directory,
            name,
            next,
        })
    }

    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        loop {
            let connected = match self.next.connect().await {
                Ok(()) => true,
                Err(error)
                    if matches!(
                        error.raw_os_error().map(|value| value as u32),
                        Some(ERROR_NO_DATA | ERROR_BROKEN_PIPE)
                    ) =>
                {
                    false
                }
                Err(error) => return Err(error),
            };
            let replacement = create_pipe(&self.name, &self.directory.user, false)?;
            let socket = std::mem::replace(&mut self.next, replacement);
            if connected {
                return Ok(socket);
            }
        }
    }
}

pub async fn connect(directory: &Path) -> io::Result<NamedPipeClient> {
    connect_with_server_pid(directory)
        .await
        .map(|(client, _)| client)
}

pub async fn connect_with_server_pid(directory: &Path) -> io::Result<(NamedPipeClient, u32)> {
    let directory = hold_private_dir(directory)?;
    let handle = open_private_pipe(&directory.pipe_name(), &directory.user).await?;
    let server_pid = checked_pipe_server(&handle, &directory.user, None)?;
    let client = unsafe { NamedPipeClient::from_raw_handle(handle.into_raw_handle()) }?;
    Ok((client, server_pid))
}

/// Connect to an owner-only local pipe while retaining the expected child's process handle.
pub async fn connect_child_pipe(name: &Path, expected_pid: u32) -> io::Result<NamedPipeClient> {
    let name = local_pipe_name(name)?;
    if expected_pid == 0 {
        return Err(denied());
    }
    let owner = User::current()?;
    let handle = open_private_pipe(name, &owner).await?;
    checked_pipe_server(&handle, &owner, Some(expected_pid))?;
    unsafe { NamedPipeClient::from_raw_handle(handle.into_raw_handle()) }
}

fn checked_pipe_server(
    handle: &OwnedHandle,
    owner: &User,
    expected_pid: Option<u32>,
) -> io::Result<u32> {
    let mut server_pid = 0;
    if unsafe { GetNamedPipeServerProcessId(handle.as_raw_handle(), &mut server_pid) } == 0
        || server_pid == 0
        || expected_pid.is_some_and(|expected| server_pid != expected)
    {
        return Err(denied());
    }
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
            0,
            server_pid,
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let server = User::for_process(process.as_raw_handle())?;
    if unsafe { EqualSid(owner.sid(), server.sid()) } == 0
        || unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT
    {
        return Err(denied());
    }
    Ok(server_pid)
}

fn local_pipe_name(path: &Path) -> io::Result<&str> {
    let name = path.to_str().ok_or_else(denied)?;
    let suffix = name.strip_prefix(r"\\.\pipe\").ok_or_else(denied)?;
    single_name(OsStr::new(suffix))?;
    Ok(name)
}

async fn open_private_pipe(name: &str, owner: &User) -> io::Result<OwnedHandle> {
    let name = wide(name)?;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    let handle = loop {
        match open_handle(
            &name,
            FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT,
        ) {
            Ok(handle) => break handle,
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(15)).await
            }
            Err(error) => return Err(error),
        }
    };
    if unsafe { GetFileType(handle.as_raw_handle()) } != FILE_TYPE_PIPE {
        return Err(denied());
    }
    owner.check_acl(handle.as_raw_handle(), AclKind::Pipe)?;
    Ok(handle)
}

pub(super) fn open_browser(url: &str) -> bool {
    shell_open(url)
}

fn shell_open(target: &str) -> bool {
    let Ok(target) = wide(target) else {
        return false;
    };
    unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        ) as isize
            > 32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, Sessions, read_private};
    use chrono::{Duration as ChronoDuration, Utc};
    use std::fs;
    use std::io::{Read, Write};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const CHILD_PIPE_NAME: &str = "SAIRN_LOCAL_IPC_CHILD_TEST_PIPE";

    #[test]
    fn pinned_private_directory_cannot_be_renamed() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let parent = scratch.path().join("profile");
        let path = parent.join("session");
        let moved = scratch.path().join("moved");
        let guard = private_dir(&path, true)?;
        assert!(fs::rename(&path, &moved).is_err());
        assert!(fs::rename(&parent, &moved).is_err());
        drop(guard);
        fs::rename(parent, moved)
    }

    #[test]
    fn held_directory_contains_publishes_and_pins() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let parent = scratch.path().join("parent");
        let root = private_dir(&parent, true)?;
        root.create_dir(OsStr::new("child"))?;
        assert_eq!(
            root.create_dir(OsStr::new("child")).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let path = parent.join("child");
        let child = hold_private_dir(&path)?;
        let external = hold_ntfs_dir(scratch.path())?;
        assert!(external.contains(&hold_ntfs_dir(&path)?)?);
        assert_ne!(external.identity(), hold_ntfs_dir(&path)?.identity());
        assert!(root.contains(&child)?);
        assert!(child.contains(&child)?);
        assert!(!child.contains(&root)?);
        assert!(child.open_file(OsStr::new(r"..\temp")).is_err());

        let draft = OsStr::new("temp");
        let published = OsStr::new("final");
        create_private_file(&path.join(draft))?.write_all(b"old")?;
        child.publish_file(draft, published)?;
        create_private_file(&path.join(draft))?.write_all(b"new")?;
        assert_eq!(
            child.publish_file(draft, published).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let lock = child.open_lock(published)?;
        assert!(same_file(&lock, &child.open_lock(published)?)?);
        assert!(child.replace_file(draft, published).is_err());
        drop(lock);
        let mut old = child.open_file(published)?;
        child.replace_file(draft, published)?;
        child.sync_directory()?;
        assert_eq!(read_private(&path.join(published), 3)?, b"new");
        let mut previous = Vec::new();
        old.read_to_end(&mut previous)?;
        assert_eq!(previous, b"old");
        Ok(())
    }

    #[test]
    fn child_pipe_checks_process_and_requires_private_acl() -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let scratch = tempfile::tempdir()?;
            let directory = private_dir(&scratch.path().join("child pipe"), true)?;
            let pipe_name = directory.pipe_name();
            let path = Path::new(&pipe_name);
            let ordinary = ServerOptions::new()
                .first_pipe_instance(true)
                .create(path)?;
            assert!(connect_child_pipe(path, std::process::id()).await.is_err());
            drop(ordinary);
            let server = create_pipe(&pipe_name, &directory.user, true)?;
            assert_eq!(
                connect_child_pipe(path, std::process::id() ^ 1)
                    .await
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
            drop(server);
            assert!(local_pipe_name(Path::new(r"\\foreign\pipe\not-local")).is_err());
            assert!(local_pipe_name(Path::new(r"\\.\pipe\nested\name")).is_err());
            let mut child = spawn_job(
                tokio::process::Command::new(std::env::current_exe()?)
                    .args(["--exact", "windows::tests::child_pipe_server_fixture"])
                    .env(CHILD_PIPE_NAME, &pipe_name)
                    .stdout(std::process::Stdio::null()),
            )?;
            let pid = child.id().unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut client = loop {
                    match connect_child_pipe(path, pid).await {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                        outcome => break outcome?,
                    }
                };
                assert_eq!(client.read_u8().await?, b'B');
                client.write_u8(b'A').await?;
                assert!(child.wait().await?.success());
                Ok::<_, io::Error>(())
            })
            .await?
        })
    }

    #[test]
    fn child_pipe_server_fixture() -> io::Result<()> {
        let Ok(pipe_name) = std::env::var(CHILD_PIPE_NAME) else {
            return Ok(());
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let mut server = create_pipe(&pipe_name, &User::current()?, true)?;
            tokio::time::timeout(Duration::from_secs(5), async {
                server.connect().await?;
                server.write_u8(b'B').await?;
                assert_eq!(server.read_u8().await?, b'A');
                Ok::<_, io::Error>(())
            })
            .await?
        })
    }

    #[test]
    fn private_files_lock_replace_and_reject_hard_links() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("private profile");
        let sessions = Sessions::at(path.clone());
        let base = "https://preview.invalid";
        let session = Session {
            token: "as_h_fixture".to_owned(),
            expires_at: Utc::now() + ChronoDuration::minutes(5),
        };
        let empty = sessions.revision(base)?;
        assert!(sessions.write_if_revision(base, &session, &empty)?);
        assert!(!sessions.write_if_revision(base, &session, &empty)?);
        assert_eq!(sessions.read(base).unwrap().token, session.token);
        {
            let _guard = sessions.try_hold(base)?;
            assert_eq!(
                sessions.try_hold(base).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        sessions.forget(base, &session.token)?;
        assert!(sessions.read(base).is_none());
        assert!(sessions.revision(base)? != empty);
        let source = path.join("sensitive");
        create_private_file(&source)?.write_all(b"secret")?;
        let link = path.join("hard-link");
        fs::hard_link(&source, &link)?;
        assert_eq!(
            read_private(&link, 32).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_private(&source, 32).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        Ok(())
    }

    #[test]
    fn private_pipe_refuses_unrestricted_peers_and_accepts_the_owner() -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let scratch = tempfile::tempdir()?;
            let path = scratch.path().join("private runtime");
            let directory = private_dir(&path, true)?;
            let name = directory.pipe_name();
            let unrestricted = wide(format!("O:{}D:P(A;;FA;;;WD)", directory.user.text))?;
            let mut descriptor = Descriptor(null_mut());
            assert_ne!(
                unsafe {
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        unrestricted.as_ptr(),
                        1,
                        &mut descriptor.0,
                        null_mut(),
                    )
                },
                0
            );
            let mut attributes = descriptor.attributes();
            let forged = unsafe {
                ServerOptions::new()
                    .first_pipe_instance(true)
                    .create_with_security_attributes_raw(
                        &name,
                        (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
                    )?
            };
            assert_eq!(
                connect(&path).await.unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
            assert!(PipeListener::bind(&path).is_err());
            drop(forged);
            let mut listener = PipeListener::bind(&path)?;
            assert!(PipeListener::bind(&path).is_err());
            let server = tokio::spawn(async move {
                for _ in 0..2 {
                    let mut peer = listener.accept().await?;
                    let mut byte = [0];
                    peer.read_exact(&mut byte).await?;
                    assert_eq!(byte, [b'A']);
                    peer.write_all(b"B").await?;
                }
                Ok::<(), io::Error>(())
            });
            tokio::time::timeout(Duration::from_secs(4), async {
                for _ in 0..2 {
                    let mut client = connect(&path).await?;
                    client.write_all(b"A").await?;
                    let mut byte = [0];
                    client.read_exact(&mut byte).await?;
                    assert_eq!(byte, [b'B']);
                }
                server.await??;
                Ok::<(), io::Error>(())
            })
            .await??;
            Ok(())
        })
    }
}
