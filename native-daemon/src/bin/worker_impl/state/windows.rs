use agent_social_local_ipc::windows::{
    PrivateDir, create_private_file, hold_private_dir, same_file,
};
use chrono::{DateTime, Utc};
use std::{
    ffi::{CStr, OsStr},
    fs::{self, File},
    io::{self, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    path::{Component, Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const JCODE_BINDING_TEMP: &str = ".jcode-binding.tmp";
const DELETE: u32 = 0x0001_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const FILE_SHARE_DELETE: u32 = 4;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
const INVALID_HANDLE_VALUE: RawHandle = -1isize as RawHandle;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReOpenFile(handle: RawHandle, access: u32, share: u32, flags: u32) -> RawHandle;
}

pub(crate) struct State {
    directory: PrivateDir,
    path: PathBuf,
}

pub(crate) fn open_private_root(path: &Path) -> io::Result<(PrivateDir, PathBuf)> {
    let original = hold_private_dir(path)?;
    let canonical = path.canonicalize()?;
    let directory = hold_private_dir(&canonical)?;
    if !original.contains(&directory)? || !directory.contains(&original)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((directory, canonical))
}

fn single_name(name: &CStr) -> io::Result<&OsStr> {
    let name = OsStr::new(name.to_str().map_err(|_| io::ErrorKind::InvalidInput)?);
    if Path::new(name).components().next() != Some(Component::Normal(name)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(name)
}

impl State {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let (directory, path) = open_private_root(path)?;
        Ok(Self { directory, path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn open_read(&self, name: &CStr) -> io::Result<File> {
        self.directory.open_file(single_name(name)?)
    }

    pub(crate) fn lock(&self, name: &CStr, wait: Duration) -> io::Result<File> {
        let name = single_name(name)?;
        let start = Instant::now();
        loop {
            match self.directory.lock(Path::new(name), true) {
                Ok(file) => {
                    if !same_file(&file, &self.directory.open_lock(name)?)? {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    return Ok(file);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock && start.elapsed() < wait =>
                {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) fn lock_jcode_turn(&self) -> io::Result<File> {
        let lock = self.lock(c"turn.lock", Duration::ZERO)?;
        self.remove_jcode_binding_temp()?;
        Ok(lock)
    }

    fn remove_jcode_binding_temp(&self) -> io::Result<()> {
        let file = match self.directory.open_file(OsStr::new(JCODE_BINDING_TEMP)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let handle = unsafe {
            ReOpenFile(
                file.as_raw_handle(),
                DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_DELETE_ON_CLOSE,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        Ok(())
    }

    pub(super) fn flush_directory(&self) -> io::Result<()> {
        self.directory.sync_directory()
    }

    pub(super) fn write_record(
        &self,
        name: &CStr,
        data: &[u8],
        deadline: Option<DateTime<Utc>>,
    ) -> io::Result<bool> {
        let jcode_binding = name == c"binding.json";
        let name = single_name(name)?;
        let temporary = if jcode_binding {
            JCODE_BINDING_TEMP.to_owned()
        } else {
            format!(".worker-{}.tmp", Uuid::new_v4().simple())
        };
        let path = self.path.join(&temporary);
        let mut file = create_private_file(&path)?;
        let result = file
            .write_all(data)
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                if deadline.is_some_and(|deadline| deadline <= Utc::now()) {
                    return Ok(false);
                }
                self.directory.replace_file(OsStr::new(&temporary), name)?;
                self.sync_directory().map(|()| true)
            });
        drop(file);
        if !matches!(result, Ok(true)) {
            if jcode_binding {
                let _ = self.remove_jcode_binding_temp();
            } else {
                let _ = fs::remove_file(path);
            }
        }
        result
    }
}

#[cfg(test)]
pub(crate) struct TestDirectory {
    _scratch: tempfile::TempDir,
    path: PathBuf,
}

#[cfg(test)]
impl TestDirectory {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
pub(crate) fn private_dir() -> TestDirectory {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().canonicalize().unwrap().join("private");
    agent_social_local_ipc::private_dir(&path, true).unwrap();
    TestDirectory {
        _scratch: scratch,
        path,
    }
}
