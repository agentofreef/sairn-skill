use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
#[cfg(windows)]
use std::{os::windows::fs::MetadataExt, path::Prefix};

pub(crate) fn reserve() -> io::Result<()> {
    reserve_in(Path::new(option_env!("SAIRN_QA_BUDGET_DIR").unwrap_or("")))
}

fn plain_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    if metadata.file_attributes() & 0x400 != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(metadata)
}

fn check_directory(directory: &Path) -> io::Result<()> {
    if !directory.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut path = PathBuf::new();
    for component in directory.components() {
        path.push(component);
        match component {
            #[cfg(windows)]
            Component::Prefix(prefix)
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
            {
                continue;
            }
            Component::RootDir | Component::Normal(_) if plain_metadata(&path)?.is_dir() => {}
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
    }
    #[cfg(windows)]
    if !matches!(directory.canonicalize()?.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

fn reserve_in(directory: &Path) -> io::Result<()> {
    const SENTINEL: &[u8] = b"SAIRN-REPO-QA-36";
    check_directory(directory)?;
    let sentinel = directory.join("allow-36");
    let metadata = plain_metadata(&sentinel)?;
    if !metadata.is_file()
        || metadata.len() != SENTINEL.len() as u64
        || fs::read(sentinel)? != SENTINEL
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    for number in 1..=36 {
        match fs::File::create_new(directory.join(format!("slot-{number:02}"))) {
            Ok(slot) => {
                slot.sync_all()?;
                #[cfg(unix)]
                fs::File::open(directory)?.sync_all()?;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("QA request budget exhausted"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sandbox(check: impl FnOnce(&Path)) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sairn-budget-{}-{index}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("allow-36"), b"SAIRN-REPO-QA-36").unwrap();
        check(&directory);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_invalid_configuration_without_creating_slots() {
        if option_env!("SAIRN_QA_BUDGET_DIR").is_none() {
            assert!(reserve().is_err());
        }
        assert!(reserve_in(Path::new("relative")).is_err());
        sandbox(|directory| {
            let missing = directory.join("missing");
            assert!(reserve_in(&missing).is_err());
            assert!(!missing.exists());
            let sentinel = directory.join("allow-36");
            fs::remove_file(&sentinel).unwrap();
            assert!(reserve_in(directory).is_err());
            fs::write(&sentinel, b"SAIRN-REPO-QA-35").unwrap();
            assert!(reserve_in(directory).is_err());
            fs::write(&sentinel, b"SAIRN-REPO-QA-36\n").unwrap();
            assert!(reserve_in(directory).is_err());
            assert!(!directory.join("slot-01").exists());
        });
    }

    #[cfg(unix)]
    #[test]
    fn rejects_links_in_directory_and_sentinel_paths() {
        use std::os::unix::fs::symlink;

        sandbox(|directory| {
            let alias = directory.join("alias");
            symlink(directory, &alias).unwrap();
            assert!(reserve_in(&alias).is_err());
            let sentinel = directory.join("allow-36");
            let backup = directory.join("original");
            fs::rename(&sentinel, &backup).unwrap();
            symlink(backup, sentinel).unwrap();
            assert!(reserve_in(directory).is_err());
            assert!(!directory.join("slot-01").exists());
        });
    }

    #[test]
    fn concurrent_callers_share_the_remaining_slots() {
        sandbox(|directory| {
            let used = directory.join("slot-01");
            fs::write(&used, b"used").unwrap();
            let successes = std::thread::scope(|scope| {
                let attempts: Vec<_> = (0..48)
                    .map(|_| scope.spawn(|| reserve_in(directory)))
                    .collect();
                attempts
                    .into_iter()
                    .map(|attempt| attempt.join().unwrap())
                    .filter(Result::is_ok)
                    .count()
            });
            assert_eq!(successes, 35);
            assert_eq!(fs::read(used).unwrap(), b"used");
            assert!(reserve_in(directory).is_err());
        });
    }

    #[test]
    fn stops_after_36_reservations() {
        sandbox(|directory| {
            for number in 1..=36 {
                reserve_in(directory).unwrap();
                assert!(directory.join(format!("slot-{number:02}")).is_file());
            }
            assert!(reserve_in(directory).is_err());
            assert!(!directory.join("slot-37").exists());
        });
    }
}
