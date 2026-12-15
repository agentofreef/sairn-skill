use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use std::{
    ffi::{CStr, CString},
    fs::File,
    io::{self, Read},
    time::Duration,
};
#[cfg(unix)]
use {
    agent_social_local_ipc as ipc,
    std::{
        fs::OpenOptions,
        io::Write,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
        path::Path,
        thread,
        time::Instant,
    },
    uuid::Uuid,
};

#[cfg(windows)]
#[path = "state/windows.rs"]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{State, open_private_root};

const MAX_STATE: u64 = 1 << 20;

#[cfg(test)]
thread_local! {
    pub(crate) static DIRECTORY_SYNC_ERROR: std::cell::Cell<Option<io::ErrorKind>> = const { std::cell::Cell::new(None) };
}

#[cfg(unix)]
pub(crate) struct State(File);

#[cfg(unix)]
impl State {
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        if !directory.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(directory)?;
        if !ipc::private(&directory.metadata()?) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self(directory))
    }

    fn open_at(&self, name: &CStr, flags: libc::c_int) -> io::Result<File> {
        if name.to_bytes().is_empty()
            || name.to_bytes().contains(&b'/')
            || matches!(name.to_bytes(), b"." | b"..")
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let descriptor = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(descriptor) };
        let info = file.metadata()?;
        if !info.is_file() || !ipc::private(&info) || info.nlink() != 1 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(file)
    }

    fn open_read(&self, name: &CStr) -> io::Result<File> {
        self.open_at(name, libc::O_RDONLY)
    }

    pub(crate) fn lock(&self, name: &CStr, wait: Duration) -> io::Result<File> {
        let file = self.open_at(name, libc::O_RDWR | libc::O_CREAT)?;
        let start = Instant::now();
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                let locked = file.metadata()?;
                let current = self.open_at(name, libc::O_RDONLY)?.metadata()?;
                if locked.dev() == current.dev() && locked.ino() == current.ino() {
                    return Ok(file);
                }
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if error.kind() != io::ErrorKind::WouldBlock || start.elapsed() >= wait {
                return Err(error);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn flush_directory(&self) -> io::Result<()> {
        self.0.sync_all()
    }

    fn write_record(
        &self,
        name: &CStr,
        data: &[u8],
        deadline: Option<DateTime<Utc>>,
    ) -> io::Result<bool> {
        let temporary = CString::new(format!(".worker-{}.tmp", Uuid::new_v4().simple())).unwrap();
        let directory = self.0.as_raw_fd();
        let mut file = self.open_at(&temporary, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)?;
        let result = file
            .write_all(data)
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                if deadline.is_some_and(|deadline| deadline <= Utc::now()) {
                    return Ok(false);
                }
                if unsafe {
                    libc::renameat(directory, temporary.as_ptr(), directory, name.as_ptr())
                } == 0
                {
                    self.sync_directory().map(|()| true)
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        if !matches!(result, Ok(true)) {
            unsafe { libc::unlinkat(directory, temporary.as_ptr(), 0) };
        }
        result
    }
}

impl State {
    pub(crate) fn turn_lock(&self, alias: &str) -> io::Result<File> {
        let name = CString::new(format!("managed-{alias}.turn-lock.json"))?;
        self.lock(&name, Duration::ZERO)
    }

    pub(crate) fn reply_lock(&self, alias: &str) -> io::Result<File> {
        let name = CString::new(format!("managed-{alias}.reply-lock.json"))?;
        self.lock(&name, Duration::ZERO)
    }

    pub(crate) fn read(&self, name: &CStr) -> io::Result<Option<Value>> {
        let file = match self.open_read(name) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if file.metadata()?.len() > MAX_STATE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut data = Vec::new();
        file.take(MAX_STATE + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_STATE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        serde_json::from_slice(&data)
            .map(Some)
            .map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub(crate) fn write(&self, name: &CStr, value: &impl Serialize) -> io::Result<()> {
        self.write_before(name, value, None).map(|_| ())
    }

    pub(crate) fn sync_directory(&self) -> io::Result<()> {
        #[cfg(test)]
        if let Some(error) = DIRECTORY_SYNC_ERROR.take() {
            return Err(error.into());
        }
        self.flush_directory()
    }

    pub(crate) fn write_before(
        &self,
        name: &CStr,
        value: &impl Serialize,
        deadline: Option<DateTime<Utc>>,
    ) -> io::Result<bool> {
        let data = serde_json::to_vec(value).map_err(|_| io::ErrorKind::InvalidData)?;
        if data.len() as u64 > MAX_STATE {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match self.open_read(name) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        self.write_record(name, &data, deadline)
    }
}

#[cfg(all(test, unix))]
pub(crate) fn private_dir() -> tempfile::TempDir {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};

    tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

#[cfg(all(test, windows))]
pub(crate) use windows::{TestDirectory, private_dir};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn private_records_are_atomic_and_cannot_follow_links() {
        let directory = private_dir();
        let state = State::open(directory.path()).unwrap();
        assert!(state.read(c"record.json").unwrap().is_none());
        state
            .write(c"record.json", &json!({"revision": 1}))
            .unwrap();
        let old = state.open_read(c"record.json").unwrap();
        state
            .write(c"record.json", &json!({"revision": 2}))
            .unwrap();
        assert_eq!(
            serde_json::from_reader::<_, Value>(old).unwrap(),
            json!({"revision": 1})
        );
        assert_eq!(
            state.read(c"record.json").unwrap(),
            Some(json!({"revision": 2}))
        );
        let path = directory.path().join("record.json");
        #[cfg(unix)]
        {
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            std::os::unix::fs::symlink(&path, directory.path().join("symlink")).unwrap();
            assert!(state.read(c"symlink").is_err());
            assert!(state.write(c"symlink", &json!(null)).is_err());
        }
        fs::hard_link(path, directory.path().join("hardlink")).unwrap();
        assert!(state.read(c"record.json").is_err());
        assert!(state.write(c"hardlink", &json!(null)).is_err());
        assert!(state.read(c"../record.json").is_err());
    }

    #[test]
    fn expired_write_keeps_the_previous_record_and_removes_the_temporary_file() {
        let directory = private_dir();
        let state = State::open(directory.path()).unwrap();
        state.write(c"record.json", &json!(1)).unwrap();
        assert!(
            !state
                .write_before(c"record.json", &json!(2), Some(DateTime::UNIX_EPOCH))
                .unwrap()
        );
        assert_eq!(state.read(c"record.json").unwrap(), Some(json!(1)));
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn the_existing_status_lock_excludes_other_workers() {
        let directory = private_dir();
        let first = State::open(directory.path()).unwrap();
        let second = State::open(directory.path()).unwrap();
        let guard = first.lock(c"status.lock", Duration::ZERO).unwrap();
        let blocked = second.lock(c"status.lock", Duration::ZERO).unwrap_err();
        assert_eq!(blocked.kind(), io::ErrorKind::WouldBlock);
        drop(guard);
        assert!(second.lock(c"status.lock", Duration::ZERO).is_ok());
    }
}
