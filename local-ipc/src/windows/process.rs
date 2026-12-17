use super::denied;
use std::{
    io,
    ops::{Deref, DerefMut},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command, Output, Stdio},
    ptr::null,
    sync::Mutex,
};
use windows_sys::{
    Wdk::{
        Storage::FileSystem::{
            FILE_ACCESS_INFORMATION, FILE_NAME_INFORMATION, FILE_PIPE_BYTE_STREAM_TYPE,
            FILE_PIPE_CLOSING_STATE, FILE_PIPE_CONNECTED_STATE, FILE_PIPE_LOCAL_INFORMATION,
            FileAccessInformation, FileFsDeviceInformation, FileNameInformation,
            FilePipeLocalInformation, NtQueryInformationFile, NtQueryVolumeInformationFile,
        },
        System::SystemServices::{FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE},
    },
    Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_NO_MORE_FILES, ERROR_PIPE_NOT_CONNECTED,
            HANDLE, INVALID_HANDLE_VALUE, STATUS_SUCCESS,
        },
        Storage::FileSystem::{FILE_READ_DATA, FILE_TYPE_PIPE, FILE_WRITE_DATA, GetFileType},
        System::{
            Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            IO::IO_STATUS_BLOCK,
            Ioctl::FILE_DEVICE_NAMED_PIPE,
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
            },
            Pipes::{GetNamedPipeClientProcessId, PeekNamedPipe},
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, GetProcessIdOfThread,
                OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread,
                THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
            },
        },
    },
};

static PROCESS_JOB: Mutex<Option<OwnedHandle>> = Mutex::new(None);

pub(super) fn new_job() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn assign(job: &OwnedHandle, process: HANDLE) -> io::Result<()> {
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn prepare_job() -> io::Result<OwnedHandle> {
    let mut lifetime = PROCESS_JOB
        .lock()
        .map_err(|_| io::Error::other("process job lock poisoned"))?;
    if lifetime.is_none() {
        let job = new_job()?;
        assign(&job, unsafe { GetCurrentProcess() })?;
        *lifetime = Some(job);
    }
    new_job()
}

fn primary_thread(pid: u32) -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut thread = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..THREADENTRY32::default()
    };
    let mut found = None;
    let mut next = unsafe { Thread32First(snapshot.as_raw_handle(), &mut thread) };
    while next != 0 {
        if thread.th32OwnerProcessID == pid && found.replace(thread.th32ThreadID).is_some() {
            return Err(denied());
        }
        thread.dwSize = size_of::<THREADENTRY32>() as u32;
        next = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut thread) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    let id = found.ok_or_else(denied)?;
    let raw = unsafe {
        OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
            0,
            id,
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
    if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
        return Err(denied());
    }
    Ok(thread)
}

fn start_in_job(job: &OwnedHandle, process: HANDLE, pid: u32) -> io::Result<()> {
    assign(job, process)?;
    let thread = primary_thread(pid)?;
    match unsafe { ResumeThread(thread.as_raw_handle()) } {
        1 => Ok(()),
        u32::MAX => Err(io::Error::last_os_error()),
        _ => Err(denied()),
    }
}

fn terminate(job: &OwnedHandle) -> io::Result<()> {
    if unsafe { TerminateJobObject(job.as_raw_handle(), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[derive(Debug)]
pub struct JobChild {
    job: OwnedHandle,
    child: tokio::process::Child,
}

impl Deref for JobChild {
    type Target = tokio::process::Child;

    fn deref(&self) -> &Self::Target {
        &self.child
    }
}

impl DerefMut for JobChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child
    }
}

impl JobChild {
    pub fn pipe_verifier(&self) -> io::Result<impl Fn(&super::NamedPipeServer) -> bool + use<>> {
        let job = self.job.try_clone()?;
        Ok(move |pipe: &super::NamedPipeServer| {
            let mut pid = 0;
            if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
                return false;
            }
            let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if handle.is_null() {
                return false;
            }
            let process = unsafe { OwnedHandle::from_raw_handle(handle) };
            let mut member = 0;
            unsafe {
                IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut member) != 0
                    && member != 0
            }
        })
    }

    pub fn terminate_job(&mut self) -> io::Result<()> {
        terminate(&self.job)
    }

    pub fn start_kill(&mut self) -> io::Result<()> {
        self.terminate_job()
    }

    pub async fn kill(&mut self) -> io::Result<()> {
        self.start_kill()?;
        self.child.wait().await.map(|_| ())
    }

    pub async fn wait_with_output(self) -> io::Result<Output> {
        let Self { job, child } = self;
        let result = child.wait_with_output().await;
        drop(job);
        result
    }
}

/// Start a headless Tokio child in its own Job. The parent joins a lifetime
/// Job first so the suspended child is owned from creation, even if the parent exits.
pub fn spawn_job(command: &mut tokio::process::Command) -> io::Result<JobChild> {
    let job = prepare_job()?;
    command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let started = child
        .raw_handle()
        .zip(child.id())
        .ok_or_else(denied)
        .and_then(|(process, pid)| start_in_job(&job, process, pid));
    if let Err(error) = started {
        let _ = child.start_kill();
        return Err(error);
    }
    Ok(JobChild { job, child })
}

#[derive(Debug)]
pub struct StdJobChild {
    job: OwnedHandle,
    child: Child,
}

impl Deref for StdJobChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl DerefMut for StdJobChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

impl StdJobChild {
    pub fn terminate_job(&mut self) -> io::Result<()> {
        terminate(&self.job)
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.terminate_job()
    }
}

impl Drop for StdJobChild {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_)))
            && self.terminate_job().or_else(|_| self.child.kill()).is_ok()
        {
            let _ = self.child.wait();
        }
    }
}

/// Start a headless synchronous child in its own Job, with the caller's stdio.
pub fn spawn_job_std(command: &mut Command) -> io::Result<StdJobChild> {
    let (job, child) = spawn_std(command)?;
    Ok(StdJobChild { job, child })
}

/// Collect all output in memory; use only for commands with bounded output.
pub fn output_job(command: &mut Command) -> io::Result<Output> {
    let (job, child) = spawn_std(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let result = child.wait_with_output();
    drop(job);
    result
}

fn spawn_std(command: &mut Command) -> io::Result<(OwnedHandle, Child)> {
    let job = prepare_job()?;
    let mut child = command
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()?;
    if let Err(error) = start_in_job(&job, child.as_raw_handle(), child.id()) {
        if child.kill().is_ok() {
            let _ = child.wait();
        }
        return Err(error);
    }
    Ok((job, child))
}

/// Accept the local, anonymous, one-way byte pipe used for inherited worker stdio.
pub fn valid_stdio_pipe(input: bool) -> bool {
    let raw = unsafe {
        GetStdHandle(if input {
            STD_INPUT_HANDLE
        } else {
            STD_OUTPUT_HANDLE
        })
    };
    valid_pipe(raw, input)
}

/// Non-consuming byte count for a local pipe reader. A closed writer is EOF.
pub fn pipe_available(pipe: &impl AsRawHandle) -> io::Result<Option<usize>> {
    let mut available = 0;
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    } != 0
    {
        return Ok(Some(available as usize));
    }
    let error = io::Error::last_os_error();
    if matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED)
    ) {
        return Ok(None);
    }
    Err(error)
}

fn valid_pipe(raw: HANDLE, input: bool) -> bool {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE || unsafe { GetFileType(raw) } != FILE_TYPE_PIPE
    {
        return false;
    }
    let mut status = IO_STATUS_BLOCK::default();
    let mut device = FILE_FS_DEVICE_INFORMATION::default();
    let mut pipe = FILE_PIPE_LOCAL_INFORMATION::default();
    let mut access = FILE_ACCESS_INFORMATION::default();
    let mut name = FILE_NAME_INFORMATION::default();
    unsafe {
        NtQueryVolumeInformationFile(
            raw,
            &mut status,
            (&raw mut device).cast(),
            size_of_val(&device) as u32,
            FileFsDeviceInformation,
        ) == STATUS_SUCCESS
            && device.DeviceType == FILE_DEVICE_NAMED_PIPE
            && device.Characteristics & FILE_REMOTE_DEVICE == 0
            && NtQueryInformationFile(
                raw,
                &mut status,
                (&raw mut name).cast(),
                size_of_val(&name) as u32,
                FileNameInformation,
            ) == STATUS_SUCCESS
            && name.FileNameLength == 0
            && NtQueryInformationFile(
                raw,
                &mut status,
                (&raw mut pipe).cast(),
                size_of_val(&pipe) as u32,
                FilePipeLocalInformation,
            ) == STATUS_SUCCESS
            && pipe.NamedPipeType == FILE_PIPE_BYTE_STREAM_TYPE
            && matches!(
                pipe.NamedPipeState,
                FILE_PIPE_CONNECTED_STATE | FILE_PIPE_CLOSING_STATE
            )
            && pipe.MaximumInstances == 1
            && NtQueryInformationFile(
                raw,
                &mut status,
                (&raw mut access).cast(),
                size_of_val(&access) as u32,
                FileAccessInformation,
            ) == STATUS_SUCCESS
            && access.AccessFlags & (FILE_READ_DATA | FILE_WRITE_DATA)
                == if input {
                    FILE_READ_DATA
                } else {
                    FILE_WRITE_DATA
                }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::{
        env, fs, net::TcpListener, os::windows::io::AsRawSocket, path::Path, time::Duration,
    };
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        Storage::FileSystem::SYNCHRONIZE,
        System::Threading::{OpenProcess, WaitForSingleObject},
    };

    const FIXTURE_TEST: &str = "windows::process::tests::child_fixture";
    const ROLE: &str = "SAIRN_LOCAL_IPC_JOB_FIXTURE";
    const PID_PATH: &str = "SAIRN_LOCAL_IPC_JOB_FIXTURE_PID_PATH";

    fn fixture(role: &str) -> io::Result<Command> {
        let mut command = Command::new(env::current_exe()?);
        command.args(["--exact", FIXTURE_TEST]).env(ROLE, role);
        Ok(command)
    }

    #[test]
    fn child_fixture() -> io::Result<()> {
        match env::var(ROLE).as_deref() {
            Ok("stdio") => {
                assert!(valid_stdio_pipe(true));
                assert!(valid_stdio_pipe(false));
            }
            Ok("tree") => {
                let grandchild = fixture("sleep")?
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                fs::write(
                    Path::new(&env::var_os(PID_PATH).unwrap()),
                    grandchild.id().to_string(),
                )?;
            }
            Ok("sleep") => std::thread::sleep(Duration::from_secs(30)),
            _ => {}
        }
        Ok(())
    }

    #[test]
    fn job_drop_kills_tree_after_direct_child_exits() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let pid_file = scratch.path().join("grandchild");
        let mut child = spawn_job_std(fixture("tree")?.env(PID_PATH, &pid_file))?;
        assert_eq!(
            unsafe { WaitForSingleObject(child.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0
        );
        assert!(child.wait()?.success());
        let pid = fs::read_to_string(pid_file)?.parse().unwrap();
        let grandchild = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        assert!(!grandchild.is_null());
        let grandchild = unsafe { OwnedHandle::from_raw_handle(grandchild) };
        drop(child);
        assert_eq!(
            unsafe { WaitForSingleObject(grandchild.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0
        );
        Ok(())
    }

    #[test]
    fn worker_stdio_accepts_only_directional_local_pipes() -> io::Result<()> {
        let (mut reader, mut writer) = io::pipe()?;
        assert!(valid_pipe(reader.as_raw_handle(), true));
        assert!(valid_pipe(writer.as_raw_handle(), false));
        assert!(!valid_pipe(reader.as_raw_handle(), false));
        assert!(!valid_pipe(writer.as_raw_handle(), true));
        assert!(!valid_pipe(tempfile::tempfile()?.as_raw_handle(), true));
        let socket = TcpListener::bind("127.0.0.1:0")?;
        assert!(!valid_pipe(socket.as_raw_socket() as HANDLE, true));
        assert_eq!(pipe_available(&reader)?, Some(0));
        writer.write_all(b"test")?;
        assert_eq!(pipe_available(&reader)?, Some(4));
        drop(writer);
        assert!(valid_pipe(reader.as_raw_handle(), true));
        let mut data = Vec::new();
        reader.read_to_end(&mut data)?;
        assert_eq!(data, b"test");
        assert_eq!(pipe_available(&reader)?, None);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let mut command = tokio::process::Command::from(fixture("stdio")?);
            let wait = spawn_job(command.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
            let output =
                tokio::time::timeout(Duration::from_secs(5), wait.wait_with_output()).await??;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            Ok(())
        })
    }
}
