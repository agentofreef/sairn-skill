use super::{denied, permitted};
use serde_json::json;
use std::{
    ffi::{CStr, CString},
    fs::{File, OpenOptions},
    io::{self, Read},
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd, IntoRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
    ptr::NonNull,
};

const FILE_LIMIT: u64 = 1 << 20;
const PAGE_SIZE: usize = 128;
const ENTRY_LIMIT: usize = 100_000;

fn open_child(parent: &File, name: &str, directory: bool, device: u64) -> io::Result<File> {
    if !permitted(name) {
        return Err(denied());
    }
    let name = CString::new(name).map_err(|_| denied())?;
    let flags = libc::O_RDONLY
        | libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | libc::O_CLOEXEC
        | if directory { libc::O_DIRECTORY } else { 0 };
    let descriptor = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    let file = unsafe { File::from_raw_fd(descriptor) };
    let info = file.metadata()?;
    if info.dev() != device
        || !(info.is_dir() && directory || info.is_file() && !directory && info.nlink() == 1)
    {
        return Err(denied());
    }
    Ok(file)
}

fn open(root: &Path, identity: (u64, u64), path: &str, directory: bool) -> io::Result<File> {
    let mut current = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    let info = current.metadata()?;
    if (info.dev(), info.ino()) != identity || path.len() > 4096 {
        return Err(denied());
    }
    if directory && path == "." {
        return Ok(current);
    }
    let mut parts = path
        .strip_prefix("./")
        .unwrap_or(path)
        .split('/')
        .peekable();
    while let Some(name) = parts.next() {
        current = open_child(
            &current,
            name,
            directory || parts.peek().is_some(),
            identity.0,
        )?;
    }
    Ok(current)
}

pub(crate) fn read(root: &Path, identity: (u64, u64), path: &str) -> io::Result<String> {
    let file = open(root, identity, path, false)?;
    let mut text = String::new();
    file.take(FILE_LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > FILE_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if text.contains('\0') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

struct Directory(NonNull<libc::DIR>);

impl Drop for Directory {
    fn drop(&mut self) {
        unsafe { libc::closedir(self.0.as_ptr()) };
    }
}

pub(crate) fn list(
    root: &Path,
    identity: (u64, u64),
    path: &str,
    offset: usize,
) -> io::Result<String> {
    if offset >= ENTRY_LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let directory = open(root, identity, path, true)?;
    let pointer = unsafe { libc::fdopendir(directory.as_raw_fd()) };
    let stream = Directory(NonNull::new(pointer).ok_or_else(io::Error::last_os_error)?);
    let descriptor = directory.into_raw_fd();
    let mut entries = Vec::new();
    let mut incomplete = false;
    let mut next_offset = None;
    for index in 0..=ENTRY_LIMIT {
        let entry = unsafe {
            *libc::__error() = 0;
            libc::readdir(stream.0.as_ptr())
        };
        if entry.is_null() {
            incomplete |= io::Error::last_os_error().raw_os_error() != Some(0);
            break;
        }
        if index < offset {
            continue;
        }
        if index == ENTRY_LIMIT {
            incomplete = true;
            break;
        }
        if entries.len() == PAGE_SIZE {
            next_offset = Some(index);
            break;
        }
        let raw = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let Ok(name) = raw.to_str() else {
            incomplete = true;
            continue;
        };
        if matches!(name, "." | "..") {
            continue;
        }
        let mut metadata = MaybeUninit::<libc::stat>::uninit();
        if !permitted(name)
            || unsafe {
                libc::fstatat(
                    descriptor,
                    raw.as_ptr(),
                    metadata.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
        {
            incomplete = true;
            continue;
        }
        let metadata = unsafe { metadata.assume_init() };
        let kind = match metadata.st_mode & libc::S_IFMT {
            libc::S_IFDIR if metadata.st_dev as u64 == identity.0 => "directory",
            libc::S_IFREG if metadata.st_dev as u64 == identity.0 && metadata.st_nlink == 1 => {
                "file"
            }
            _ => {
                incomplete = true;
                continue;
            }
        };
        entries.push(json!({"name":name,"type":kind}));
    }
    Ok(json!({"entries":entries, "next_offset":next_offset, "incomplete":incomplete}).to_string())
}
