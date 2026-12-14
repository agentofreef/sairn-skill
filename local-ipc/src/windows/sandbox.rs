use super::{
    Descriptor, HeldNtfsDir, User, denied, hold_ntfs_dir, pipe_available, process::new_job, wide,
};
use std::{
    fs::File,
    io::{self, Read},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    Globalization::{CP_OEMCP, MultiByteToWideChar},
    Security::{
        FreeSid,
        Isolation::{
            CreateAppContainerProfile, DeleteAppContainerProfile,
            DeriveAppContainerSidFromAppContainerName,
        },
        PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
    },
    Storage::FileSystem::CreateDirectoryW,
    System::{
        JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject, TerminateJobObject,
        },
        Pipes::CreatePipe,
        Threading::{
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

struct Sid(PSID);

struct Profile(Vec<u16>);

impl Profile {
    fn new(name: &str) -> io::Result<(Self, Sid)> {
        let name = wide(name)?;
        let mut sid = null_mut();
        let status = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if status != 0 || sid.is_null() {
            return Err(io::Error::from_raw_os_error(status));
        }
        Ok((Self(name), Sid(sid)))
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe { DeleteAppContainerProfile(self.0.as_ptr()) };
    }
}

impl Sid {
    fn derive(name: &Profile) -> io::Result<Self> {
        let mut sid = null_mut();
        if unsafe { DeriveAppContainerSidFromAppContainerName(name.0.as_ptr(), &mut sid) } != 0
            || sid.is_null()
        {
            return Err(denied());
        }
        Ok(Self(sid))
    }
}

impl Drop for Sid {
    fn drop(&mut self) {
        unsafe { FreeSid(self.0) };
    }
}

struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.0) };
    }
}

fn pipe() -> io::Result<(File, File)> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        bInheritHandle: 1,
        lpSecurityDescriptor: null_mut(),
    };
    let (mut reader, mut writer) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut reader, &mut writer, &attributes, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { (File::from_raw_handle(reader), File::from_raw_handle(writer)) })
}

fn command_output(bytes: &[u8]) -> String {
    if let Ok(text) = str::from_utf8(bytes) {
        return text.to_owned();
    }
    let decode = |buffer: &mut [u16]| unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            if buffer.is_empty() {
                null_mut()
            } else {
                buffer.as_mut_ptr()
            },
            buffer.len() as i32,
        )
    };
    let length = decode(&mut []);
    if length > 0 {
        let mut text = vec![0; length as usize];
        if decode(&mut text) == length {
            return String::from_utf16_lossy(&text);
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

pub struct CommandSandbox {
    name: Profile,
    path: PathBuf,
    _guard: HeldNtfsDir,
    _temporary: tempfile::TempDir,
}

impl CommandSandbox {
    pub fn new(parent: &Path) -> io::Result<Self> {
        let _parent = super::hold_private_dir(parent)?;
        let temporary = tempfile::tempdir_in(parent)?;
        let path = temporary.path().join("work");
        let name = format!(
            "Sairn.{}",
            &crate::digest(path.to_str().ok_or_else(denied)?)[..32]
        );
        let (name, sid) = Profile::new(&name)?;
        let descriptor = Descriptor::from_sddl(&format!(
            "O:{owner}D:P(A;OICI;FA;;;{owner})(A;OICI;0x1301bf;;;{package})S:(ML;OICI;NW;;;LW)",
            owner = User::current()?.text,
            package = User::sid_text(sid.0)?,
        ))?;
        if unsafe { CreateDirectoryW(wide(&path)?.as_ptr(), &descriptor.attributes()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let guard = hold_ntfs_dir(&path)?;
        Ok(Self {
            name,
            path,
            _guard: guard,
            _temporary: temporary,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn spawn(&self, command: &str) -> io::Result<(OwnedHandle, OwnedHandle, File)> {
        if command.trim().is_empty() || command.len() > 8000 || command.contains(['\r', '\n']) {
            return Err(denied());
        }
        let sid = Sid::derive(&self.name)?;
        let capabilities = SECURITY_CAPABILITIES {
            AppContainerSid: sid.0,
            ..Default::default()
        };
        let job = new_job()?;
        let jobs = [job.as_raw_handle()];
        let (stdin, closed) = pipe()?;
        drop(closed);
        let (reader, stdout) = pipe()?;
        let handles = [stdin.as_raw_handle(), stdout.as_raw_handle()];
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 3, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, 3, 0, &mut bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _attributes = Attributes(list);
        for (key, value, size) in [
            (
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                (&raw const capabilities).cast(),
                size_of_val(&capabilities),
            ),
            (
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                handles.as_ptr().cast(),
                size_of_val(&handles),
            ),
            (
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                jobs.as_ptr().cast(),
                size_of_val(&jobs),
            ),
        ] {
            if unsafe {
                UpdateProcThreadAttribute(list, 0, key as usize, value, size, null_mut(), null())
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: handles[0],
                hStdOutput: handles[1],
                hStdError: handles[1],
                ..Default::default()
            },
            lpAttributeList: list,
        };
        let directory = self.path.to_str().ok_or_else(denied)?;
        let directory = directory.strip_prefix(r"\\?\").unwrap_or(directory);
        let system = super::system_dir()?;
        let system = system.to_str().ok_or_else(denied)?;
        let shell = format!(r"{system}\System32\cmd.exe");
        let mut environment = Vec::new();
        for variable in [
            format!("APPDATA={directory}"),
            format!("ComSpec={shell}"),
            format!("HOME={directory}"),
            format!("LOCALAPPDATA={directory}"),
            format!(r"PATH={system}\System32;{system}\System32\WindowsPowerShell\v1.0;{system}"),
            "PATHEXT=.COM;.EXE;.BAT;.CMD".to_owned(),
            format!("SystemRoot={system}"),
            format!("TEMP={directory}"),
            format!("TMP={directory}"),
            format!("USERPROFILE={directory}"),
            format!("windir={system}"),
        ] {
            environment.extend(wide(variable)?);
        }
        environment.push(0);
        let mut process = PROCESS_INFORMATION::default();
        let mut line = wide(format!(r#""{shell}" /d /q /s /c "{command}""#))?;
        if unsafe {
            CreateProcessW(
                wide(&shell)?.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                wide(directory)?.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(unsafe { OwnedHandle::from_raw_handle(process.hThread) });
        Ok((
            job,
            unsafe { OwnedHandle::from_raw_handle(process.hProcess) },
            reader,
        ))
    }

    pub async fn run(&self, command: &str) -> io::Result<(u32, String)> {
        let (job, process, mut reader) = self.spawn(command)?;
        tokio::time::timeout(Duration::from_secs(30), async {
            let mut output = Vec::new();
            let mut exit = None;
            loop {
                if exit.is_none() {
                    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
                        WAIT_OBJECT_0 => {
                            let mut code = 0;
                            if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) }
                                == 0
                                || unsafe { TerminateJobObject(job.as_raw_handle(), 1) } == 0
                            {
                                return Err(io::Error::last_os_error());
                            }
                            exit = Some(code);
                        }
                        WAIT_TIMEOUT => (),
                        _ => return Err(io::Error::last_os_error()),
                    }
                }
                let available = pipe_available(&reader)?.unwrap_or(0);
                if available > 0 {
                    if available > (64 << 10) - output.len() {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    (&mut reader)
                        .take(available as u64)
                        .read_to_end(&mut output)?;
                } else if let Some(code) = exit {
                    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                    if unsafe {
                        QueryInformationJobObject(
                            job.as_raw_handle(),
                            JobObjectBasicAccountingInformation,
                            (&raw mut info).cast(),
                            size_of_val(&info) as u32,
                            null_mut(),
                        )
                    } == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    if info.ActiveProcesses == 0 {
                        return Ok((code, command_output(&output)));
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }
}

#[cfg(test)]
#[test]
fn sandbox_only_changes_its_copy_and_restricts_inherited_state() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let parent = root.path().join("private");
    crate::private_dir(&parent, true)?;
    let outside = parent.join("owner.txt");
    std::fs::write(&outside, b"OWNER_SENTINEL")?;
    let sandbox = CommandSandbox::new(&parent).expect("create sandbox");
    std::fs::write(sandbox.path().join("input.txt"), "hello")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let run = |command| runtime.block_on(sandbox.run(command));
    let (code, text) =
        run("type input.txt > result.txt && type result.txt").expect("run sandboxed command");
    assert_eq!((code, text.trim()), (0, "hello"));
    let (code, text) = run(r"type ..\..\owner.txt")?;
    assert_ne!(code, 0);
    assert!(!text.contains(char::REPLACEMENT_CHARACTER), "{text}");
    assert!(!text.contains("OWNER_SENTINEL"));
    assert_ne!(run(r"echo overwrite > ..\..\owner.txt")?.0, 0);
    assert_eq!(std::fs::read(&outside)?, b"OWNER_SENTINEL");
    assert!(!run("set")?.1.contains("SSH_CONNECTION="));
    Ok(())
}
