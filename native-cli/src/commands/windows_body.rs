use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, RawHandle},
    },
    path::{Component, PathBuf, Prefix},
};

const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
const FILE_TYPE_DISK: u32 = 1;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileType(file: RawHandle) -> u32;
}

pub(super) fn open(filename: &str) -> io::Result<(Metadata, File)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(drive_path(filename)?)?;
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(not_disk_file());
    }
    let info = file.metadata()?;
    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(not_disk_file());
    }
    Ok((info, file))
}

fn drive_path(filename: &str) -> io::Result<PathBuf> {
    if matches!(filename.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..]) {
        return Err(not_disk_file());
    }
    let path = std::path::absolute(filename)?;
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        || !components.all(|component| match component {
            Component::RootDir => true,
            Component::Normal(name) => name.to_str().is_some_and(ordinary_name),
            _ => false,
        })
    {
        return Err(not_disk_file());
    }
    Ok(path)
}

fn ordinary_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    !name.contains(':')
        && !matches!(
            stem.as_str(),
            "AUX" | "CLOCK$" | "CON" | "CONIN$" | "CONOUT$" | "NUL" | "PRN"
        )
        && !port.is_some_and(|port| {
            matches!(port.as_bytes(), [b'0'..=b'9']) || matches!(port, "¹" | "²" | "³")
        })
}

fn not_disk_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not an ordinary disk file")
}

#[cfg(test)]
mod tests {
    use super::{drive_path, ordinary_name};
    use crate::commands::request_body;
    use std::{fs, os::windows::fs::symlink_file};

    #[test]
    fn device_network_and_stream_paths_are_rejected_before_opening() {
        for path in [
            "CON",
            "conin$",
            "conın$",
            "CONOUT$",
            "nul .json",
            r"C:\docs\AuX.json",
            r"C:\docs\COM¹.json",
            r"C:\docs\LPT9.json",
            r"C:\docs\request.json:stream",
            r"\\.\pipe\sairn",
            r"//./NUL",
            r"\\?\GLOBALROOT\Device\NamedPipe\sairn",
            r"\\?\C:\request.json",
            r"\\server\pipe\sairn",
        ] {
            assert!(drive_path(path).is_err(), "accepted {path}");
        }
        assert!(ordinary_name("COM10.json"));
        assert!(drive_path(r"C:\docs\普通 request.json").is_ok());
    }

    #[test]
    fn regular_body_must_be_one_json_object_within_the_limit() {
        let directory = tempfile::tempdir().unwrap();
        assert!(request_body(directory.path().to_str().unwrap()).is_err());
        let path = directory.path().join("request.json");
        let name = path.to_str().unwrap();
        for invalid in ["[]", "{} {}", "{"] {
            fs::write(&path, invalid).unwrap();
            assert!(request_body(name).is_err());
        }
        let mut body = b"{}".to_vec();
        body.resize(1 << 20, b' ');
        fs::write(&path, &body).unwrap();
        assert_eq!(request_body(name).unwrap(), body);
        body.push(b' ');
        fs::write(&path, &body).unwrap();
        assert!(request_body(name).is_err());
    }

    #[test]
    fn body_does_not_follow_a_file_symlink() {
        const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target.json");
        fs::write(&target, b"{}").unwrap();
        let link = directory.path().join("request.json");
        match symlink_file(&target, &link) {
            Ok(()) => assert!(request_body(link.to_str().unwrap()).is_err()),
            Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
                eprintln!("Skipping symlink assertion: Windows requires symlink creation rights.");
            }
            Err(error) => panic!("could not create a test symlink: {error}"),
        }
    }
}
