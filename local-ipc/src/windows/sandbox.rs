use super::{
    Descriptor, HeldNtfsDir, User, denied, hold_ntfs_dir, pipe_available, process::new_job, wide,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::{
        FreeSid,
        Isolation::{
            CreateAppContainerProfile, DeleteAppContainerProfile,
            DeriveAppContainerSidFromAppContainerName,
        },
        PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
    },
    Storage::FileSystem::{
        CreateDirectoryW, DDD_EXACT_MATCH_ON_REMOVE, DDD_NO_BROADCAST_SYSTEM,
        DDD_REMOVE_DEFINITION, DefineDosDeviceW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE, FILE_SHARE_READ, OPEN_EXISTING,
    },
    System::{
        JobObjects::{
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
            QueryInformationJobObject, TerminateJobObject,
        },
        Pipes::{CreatePipe, PIPE_NOWAIT, SetNamedPipeHandleState},
        Threading::{
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};
#[cfg(test)]
use windows_sys::Win32::{
    Globalization::{CP_OEMCP, MultiByteToWideChar},
    System::Threading::GetExitCodeProcess,
};

const MAX_REQUEST: usize = 512 << 10;
const MAX_RESULT: usize = 1 << 20;
const BLOCK_NON_MICROSOFT_BINARIES: u64 = 1 << 44;
const IMAGE_LOAD_NO_LOW_LABEL: u64 = 1 << 56;
const IMAGE_LOAD_PREFER_SYSTEM32: u64 = 1 << 60;

struct Sid(PSID);

struct Profile(Vec<u16>);

struct HomeAlias {
    name: Vec<u16>,
    target: Vec<u16>,
    path: String,
}

impl HomeAlias {
    fn new(home: &Path) -> io::Result<Self> {
        let home = home.to_str().ok_or_else(denied)?;
        let home = home.strip_prefix(r"\\?\").unwrap_or(home);
        let name = format!("SairnHome.{}", &crate::digest(home)[..32]);
        let path = format!(r"\\.\{name}\");
        let name = wide(name)?;
        let target = wide(home)?;
        if unsafe { DefineDosDeviceW(DDD_NO_BROADCAST_SYSTEM, name.as_ptr(), target.as_ptr()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { name, target, path })
    }

    fn remove(&mut self) -> io::Result<()> {
        if self.name.is_empty() {
            return Ok(());
        }
        if unsafe {
            DefineDosDeviceW(
                DDD_NO_BROADCAST_SYSTEM | DDD_REMOVE_DEFINITION | DDD_EXACT_MATCH_ON_REMOVE,
                self.name.as_ptr(),
                self.target.as_ptr(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        self.name.clear();
        Ok(())
    }
}

impl Drop for HomeAlias {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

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

fn inheritable() -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        bInheritHandle: 1,
        lpSecurityDescriptor: null_mut(),
    }
}

fn pipe(size: u32) -> io::Result<(File, File)> {
    let (mut reader, mut writer) = (null_mut(), null_mut());
    if unsafe { CreatePipe(&mut reader, &mut writer, &inheritable(), size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { (File::from_raw_handle(reader), File::from_raw_handle(writer)) })
}

fn read_available(reader: &mut File, output: &mut Vec<u8>, limit: usize) -> io::Result<usize> {
    let available = pipe_available(reader)?.unwrap_or(0);
    if available > limit - output.len() {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    reader.take(available as u64).read_to_end(output)
}

fn sandbox_dir(path: &Path, package: &str, writable: bool) -> io::Result<HeldNtfsDir> {
    let (access, label) = if writable {
        ("0x1301bf", "S:(ML;OICI;NW;;;LW)")
    } else {
        ("0x1200a9", "")
    };
    let descriptor = Descriptor::from_sddl(&format!(
        "O:{owner}D:P(A;OICI;FA;;;{owner})(A;OICI;{access};;;{package}){label}",
        owner = User::current()?.text,
    ))?;
    if unsafe { CreateDirectoryW(wide(path)?.as_ptr(), &descriptor.attributes()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    hold_ntfs_dir(path)
}

fn stage_jcode(binary: &Path, root: &Path, package: &str) -> io::Result<tempfile::TempDir> {
    let parent = root.parent().ok_or_else(denied)?;
    if binary != parent.join("jcode.exe") {
        return Err(denied());
    }
    let mut source = super::hold_private_dir(parent)?.file(
        binary,
        FILE_GENERIC_READ,
        FILE_SHARE_READ,
        false,
        super::AclKind::File,
    )?;
    let scratch = tempfile::tempdir_in(root)?;
    let bin = scratch.path().join("bin");
    let _image_dir = sandbox_dir(&bin, package, false)?;
    sandbox_dir(&scratch.path().join("home"), package, true)?;
    sandbox_dir(&scratch.path().join("tmp"), package, true)?;
    let image = bin.join("jcode.exe");
    io::copy(&mut source, &mut File::create_new(&image)?)?;
    let zone = |path: &Path| {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        stream
    };
    match File::open(zone(binary)) {
        Ok(mut mark) => {
            io::copy(&mut mark, &mut File::create_new(zone(&image))?)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    Ok(scratch)
}

fn job_empty(job: &OwnedHandle) -> io::Result<bool> {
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
    Ok(info.ActiveProcesses == 0)
}

#[derive(serde::Deserialize)]
struct Frame<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    id: u64,
}

enum Program<'a> {
    #[cfg(test)]
    Shell(&'a str),
    Jcode(&'a Path, &'a HomeAlias),
}

#[cfg(test)]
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
        let guard = sandbox_dir(&path, &User::sid_text(sid.0)?, true)?;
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

    fn spawn(
        &self,
        program: Program<'_>,
        stdin: File,
    ) -> io::Result<(OwnedHandle, OwnedHandle, File)> {
        let worker = matches!(program, Program::Jcode(..));
        let sid = Sid::derive(&self.name)?;
        let capabilities = SECURITY_CAPABILITIES {
            AppContainerSid: sid.0,
            ..Default::default()
        };
        let job = new_job()?;
        let jobs = [job.as_raw_handle()];
        let (reader, stdout) = pipe(64 << 10)?;
        let mut handles = vec![stdin.as_raw_handle(), stdout.as_raw_handle()];
        let stderr;
        if worker {
            stderr = super::open_handle(
                &wide(r"\\.\NUL")?,
                FILE_GENERIC_WRITE,
                super::SHARE_DATA,
                &inheritable(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
            )?;
            handles.push(stderr.as_raw_handle());
        }
        let mitigation =
            BLOCK_NON_MICROSOFT_BINARIES | IMAGE_LOAD_NO_LOW_LABEL | IMAGE_LOAD_PREFER_SYSTEM32;
        let count = if worker { 4 } else { 3 };
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut bytes) } == 0 {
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
                size_of_val(handles.as_slice()),
            ),
            (
                PROC_THREAD_ATTRIBUTE_JOB_LIST,
                jobs.as_ptr().cast(),
                size_of_val(&jobs),
            ),
            (
                PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY,
                (&raw const mitigation).cast(),
                size_of_val(&mitigation),
            ),
        ]
        .into_iter()
        .take(count as usize)
        {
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
                hStdError: *handles.last().unwrap(),
                ..Default::default()
            },
            lpAttributeList: list,
        };
        let directory = self.path.to_str().ok_or_else(denied)?;
        let directory = directory.strip_prefix(r"\\?\").unwrap_or(directory);
        let system = super::system_dir()?;
        let system = system.to_str().ok_or_else(denied)?;
        let shell = format!(r"{system}\System32\cmd.exe");
        let (application, arguments, home, temp, alias) = match program {
            #[cfg(test)]
            Program::Shell(command) => (
                shell.clone(),
                format!(r#"/d /q /s /c "{command}""#),
                directory.to_owned(),
                directory.to_owned(),
                None,
            ),
            Program::Jcode(scratch, alias) => {
                let scratch = scratch.to_str().ok_or_else(denied)?;
                let scratch = scratch.strip_prefix(r"\\?\").unwrap_or(scratch);
                (
                    format!(r"{scratch}\bin\jcode.exe"),
                    "--quiet --no-update --no-selfdev server exec-worker".to_owned(),
                    format!(r"{scratch}\home"),
                    format!(r"{scratch}\tmp"),
                    Some(alias),
                )
            }
        };
        let mut variables = vec![
            format!("APPDATA={home}"),
            format!("ComSpec={shell}"),
            format!("HOME={home}"),
            format!("LOCALAPPDATA={home}"),
            format!(r"PATH={system}\System32;{system}\System32\WindowsPowerShell\v1.0;{system}"),
            "PATHEXT=.COM;.EXE;.BAT;.CMD".to_owned(),
            format!("SystemRoot={system}"),
            format!("TEMP={temp}"),
            format!("TMP={temp}"),
            format!("USERPROFILE={home}"),
            format!("windir={system}"),
        ];
        if let Some(alias) = alias {
            variables.extend([
                format!("JCODE_HOME={}", alias.path),
                format!("JCODE_RUNTIME_DIR={temp}"),
                "JCODE_NON_INTERACTIVE=1".into(),
                "JCODE_NO_AUTO_UPDATE=1".into(),
                "JCODE_CHECK_UPDATES=0".into(),
                "JCODE_NO_TELEMETRY=1".into(),
                "JCODE_NO_BROWSER=1".into(),
                "JCODE_BROWSER_AUTOLAUNCH=0".into(),
                "JCODE_DISABLE_POWER_INHIBIT=1".into(),
                "JCODE_DISABLE_CLAUDE_MCP=1".into(),
                "JCODE_HOOKS_DISABLED=1".into(),
                "JCODE_RUN_MCP=0".into(),
                "JCODE_SWARM_ENABLED=0".into(),
                "JCODE_AUTO_POKE=0".into(),
                "NoDefaultCurrentDirectoryInExePath=1".into(),
            ]);
            variables.sort_unstable_by_key(|variable| variable.to_ascii_uppercase());
        }
        let mut environment = Vec::new();
        for variable in variables {
            environment.extend(wide(variable)?);
        }
        environment.push(0);
        let mut process = PROCESS_INFORMATION::default();
        let mut line = wide(format!(r#""{application}" {arguments}"#))?;
        if unsafe {
            CreateProcessW(
                wide(application)?.as_ptr(),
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

    pub async fn jcode(&self, binary: &Path, request: &[u8]) -> io::Result<Vec<u8>> {
        if request.len() >= MAX_REQUEST {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if request.contains(&b'\n') || request.contains(&b'\r') {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let call: Frame =
            serde_json::from_slice(request).map_err(|_| io::ErrorKind::InvalidInput)?;
        if call.kind != "call" {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            let package = User::sid_text(Sid::derive(&self.name)?.0)?;
            let binary = binary.to_owned();
            let root = self._temporary.path().to_owned();
            let scratch =
                tokio::task::spawn_blocking(move || stage_jcode(&binary, &root, &package))
                    .await??;
            let (stdin, mut writer) = pipe(request.len() as u32 + 1)?;
            if unsafe {
                SetNamedPipeHandleState(writer.as_raw_handle(), &PIPE_NOWAIT, null(), null())
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut alias = HomeAlias::new(&scratch.path().join("home"))?;
            let (job, process, mut reader) =
                self.spawn(Program::Jcode(scratch.path(), &alias), stdin)?;
            let mut frame = request.to_vec();
            frame.push(b'\n');
            let mut pending = frame.as_slice();
            let mut output = Vec::new();
            loop {
                if !pending.is_empty() {
                    pending = &pending[writer.write(pending)?..];
                }
                let start = output.len();
                let read = read_available(&mut reader, &mut output, MAX_RESULT + 1)?;
                if output[start..].contains(&b'\n') {
                    if !pending.is_empty() || output.pop() != Some(b'\n') || output.contains(&b'\n')
                    {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    break;
                }
                if output.len() > MAX_RESULT {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                if read == 0 {
                    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
                        WAIT_OBJECT_0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                        WAIT_TIMEOUT => (),
                        _ => return Err(io::Error::last_os_error()),
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if unsafe { TerminateJobObject(job.as_raw_handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            while !job_empty(&job)? {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            alias.remove()?;
            if pipe_available(&reader)?.unwrap_or(0) != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let result: Frame =
                serde_json::from_slice(&output).map_err(|_| io::ErrorKind::InvalidData)?;
            if result.kind != "result" || result.id != call.id {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(output)
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }

    #[cfg(test)]
    async fn run(&self, command: &str) -> io::Result<(u32, String)> {
        if command.trim().is_empty() || command.len() > 8000 || command.contains(['\r', '\n']) {
            return Err(denied());
        }
        let (stdin, closed) = pipe(0)?;
        drop(closed);
        let (job, process, mut reader) = self.spawn(Program::Shell(command), stdin)?;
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
                if read_available(&mut reader, &mut output, 64 << 10)? == 0
                    && let Some(code) = exit
                    && job_empty(&job)?
                {
                    return Ok((code, command_output(&output)));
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
fn home_alias_lives_only_for_the_disposable_home() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    std::fs::write(home.path().join("inside.txt"), "test")?;
    let alias = HomeAlias::new(home.path())?;
    let mapped = Path::new(&alias.path).join("inside.txt");
    assert_eq!(std::fs::read_to_string(&mapped)?, "test");
    drop(alias);
    assert!(!mapped.try_exists()?);
    Ok(())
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
