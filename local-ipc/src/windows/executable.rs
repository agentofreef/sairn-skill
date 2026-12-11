use super::*;
use std::{collections::HashMap, ffi::OsString, os::windows::ffi::OsStringExt};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE},
    Security::{ACE_HEADER, IsValidSid, SID, WinCreatorOwnerRightsSid, WinLocalSystemSid},
    Storage::FileSystem::{
        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_APPEND_DATA, FILE_DELETE_CHILD,
        FILE_NAME_NORMALIZED, FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA, GetFinalPathNameByHandleW,
        VOLUME_NAME_DOS, WRITE_DAC, WRITE_OWNER,
    },
    System::SystemServices::ACCESS_DENIED_ACE_TYPE,
};

const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
const CONTROL: u32 = WRITE_DAC | WRITE_OWNER;
const CHANGE_FILE: u32 =
    CONTROL | DELETE | FILE_WRITE_DATA | FILE_APPEND_DATA | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA;

impl HeldNtfsDir {
    /// Return the open executable's normalized path after checking it and its NTFS parents through the root.
    pub fn check_executable_access(&self, file: &File) -> io::Result<PathBuf> {
        let user = User::current()?;
        checked_disk(file, false)?;
        check_managers(&user, file.as_raw_handle(), CHANGE_FILE)?;
        let path = opened_path(file)?;
        let mut held = self.guards.iter().rev();
        for parent in path.ancestors().skip(1) {
            let dir = open_handle(
                &wide(parent)?,
                READ_CONTROL | FILE_READ_ATTRIBUTES,
                SHARE_DATA,
                null(),
                OPEN_EXISTING,
                FILE_FLAGS,
            )?;
            let id = disk_id(checked_disk(&dir, true)?);
            let mut forbidden = CONTROL | FILE_DELETE_CHILD;
            match (held.next(), parent.parent()) {
                (Some(guard), Some(_)) if id == disk_id(checked_disk(guard, true)?) => {
                    forbidden |= DELETE;
                }
                (None, None) => {}
                _ => return Err(denied()),
            }
            if id == self.id {
                forbidden |= FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
            }
            check_managers(&user, dir.as_raw_handle(), forbidden)?;
        }
        Ok(path)
    }
}

fn opened_path(file: &File) -> io::Result<PathBuf> {
    let handle = file.as_raw_handle();
    let flags = FILE_NAME_NORMALIZED | VOLUME_NAME_DOS;
    let size = unsafe { GetFinalPathNameByHandleW(handle, null_mut(), 0, flags) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name = vec![0; size as usize];
    let used = unsafe { GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), size, flags) };
    if used == 0 {
        return Err(io::Error::last_os_error());
    }
    if used >= size {
        return Err(denied());
    }
    Ok(OsString::from_wide(&name[..used as usize]).into())
}

fn trusted_manager(user: &User, sid: PSID) -> io::Result<bool> {
    Ok(unsafe {
        EqualSid(sid, user.sid()) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
    } || User::sid_text(sid)? == TRUSTED_INSTALLER)
}

fn check_managers(user: &User, handle: HANDLE, forbidden: u32) -> io::Result<()> {
    let (_descriptor, owner, acl) = Descriptor::owner_dacl(handle)?;
    if unsafe { IsValidSid(owner) } == 0 || !trusted_manager(user, owner)? {
        return Err(denied());
    }
    let mut denied_masks = HashMap::<&[u8], u32>::new();
    for index in 0..u32::from(unsafe { (*acl).AceCount }) {
        let mut raw = null_mut();
        if unsafe { GetAce(acl, index, &mut raw) } == 0 || raw.is_null() {
            return Err(denied());
        }
        let header = unsafe { &*raw.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        let kind = u32::from(header.AceType);
        if !matches!(kind, ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE) {
            return Err(denied());
        }
        let bytes = unsafe { std::slice::from_raw_parts(raw.cast::<u8>(), header.AceSize.into()) };
        let data = bytes
            .get(std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart)..)
            .ok_or_else(denied)?;
        let length = std::mem::offset_of!(SID, SubAuthority)
            + usize::from(*data.get(1).ok_or_else(denied)?) * size_of::<u32>();
        let data = data.get(..length).ok_or_else(denied)?;
        let sid = data.as_ptr().cast_mut().cast();
        if unsafe { IsValidSid(sid) } == 0 {
            return Err(denied());
        }
        let mut mask = unsafe { (*raw.cast::<ACCESS_ALLOWED_ACE>()).Mask };
        if mask & GENERIC_ALL != 0 {
            mask |= FILE_ALL_ACCESS;
        }
        if mask & GENERIC_WRITE != 0 {
            mask |= FILE_GENERIC_WRITE;
        }
        mask &= forbidden;
        if mask == 0 {
            continue;
        }
        if kind == ACCESS_DENIED_ACE_TYPE {
            *denied_masks.entry(data).or_default() |= mask;
        } else if mask & !denied_masks.get(data).copied().unwrap_or(0) != 0
            && unsafe { IsWellKnownSid(sid, WinCreatorOwnerRightsSid) } == 0
            && !trusted_manager(user, sid)?
        {
            return Err(denied());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};
    use windows_sys::Win32::Security::GetSecurityDescriptorOwner;

    fn local_temp() -> io::Result<tempfile::TempDir> {
        tempfile::tempdir_in(env::var_os("LOCALAPPDATA").ok_or_else(denied)?)
    }

    fn candidate(root: &Path, case: &str, rules: &str) -> io::Result<(HeldNtfsDir, File)> {
        let path = root.join(case);
        let owner = User::current()?.text;
        let descriptor = Descriptor::from_sddl(&format!(
            "O:{owner}D:P{rules}(A;OICI;FA;;;{owner})(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)\
             (A;OICI;FA;;;{TRUSTED_INSTALLER})(A;OICI;FRFX;;;BU)"
        ))?;
        if unsafe { CreateDirectoryW(wide(&path)?.as_ptr(), &descriptor.attributes()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let bin = path.join("bin");
        fs::create_dir(&bin)?;
        let handle = open_handle(
            &wide(bin.join("candidate.exe"))?,
            FILE_GENERIC_READ,
            FILE_SHARE_READ,
            null(),
            CREATE_NEW,
            FILE_FLAGS,
        )?;
        Ok((hold_ntfs_dir(&bin)?, File::from(handle)))
    }

    #[test]
    fn inherited_read_execute_and_ancestor_create_only_are_safe() -> io::Result<()> {
        let scratch = local_temp()?;
        let (dir, file) = candidate(
            scratch.path(),
            "user install",
            "(A;;0x4;;;AU)(A;;0x2;;;BU)(A;OICIIO;GA;;;CO)",
        )?;
        dir.check_executable_access(&file)?;
        assert!(hold_private_dir(&dir.path).is_err());
        let (other, _) = candidate(scratch.path(), "sibling", "")?;
        assert_eq!(
            other.check_executable_access(&file).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        Ok(())
    }

    #[test]
    fn returns_on_disk_spelling_for_different_filename_case() -> io::Result<()> {
        let scratch = local_temp()?;
        let (dir, file) = candidate(scratch.path(), "mixed case", "")?;
        let original = dir.check_executable_access(&file)?;
        let uppercase = File::open(dir.path.join("CANDIDATE.EXE"))?;
        let normalized = dir.check_executable_access(&uppercase)?;
        assert_eq!(original.file_name(), Some(OsStr::new("candidate.exe")));
        assert_eq!(normalized.as_os_str(), original.as_os_str());
        Ok(())
    }

    #[test]
    fn foreign_writes_and_replaceable_ancestors_are_unsafe() -> io::Result<()> {
        let scratch = local_temp()?;
        for (case, rules) in [
            ("file write", "(A;OIIO;FW;;;BU)"),
            ("file append", "(A;OIIO;0x4;;;BU)"),
            ("file attributes", "(A;OIIO;0x100;;;BU)"),
            ("take ownership", "(A;;WO;;;BU)"),
            ("change permissions", "(A;;WD;;;BU)"),
            ("rename ancestor", "(A;;SD;;;BU)"),
            ("delete child", "(A;;0x40;;;BU)"),
        ] {
            let (dir, file) = candidate(scratch.path(), case, rules)?;
            assert_eq!(
                dir.check_executable_access(&file).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied,
                "{case}"
            );
        }
        Ok(())
    }

    #[test]
    fn sibling_creation_matters_only_in_the_binary_directory() -> io::Result<()> {
        let scratch = local_temp()?;
        let user = User::current()?;
        for (case, rules, safe) in [
            ("bin add file", "(A;CIIO;0x2;;;BU)", false),
            ("bin add subdirectory", "(A;CIIO;0x4;;;AU)", false),
            ("bin generic write", "(A;CIIO;GW;;;BU)", false),
            ("higher directory generic write", "(A;;GW;;;BU)", true),
        ] {
            let (dir, file) = candidate(scratch.path(), case, rules)?;
            check_managers(&user, file.as_raw_handle(), CHANGE_FILE)?;
            assert_eq!(dir.check_executable_access(&file).is_ok(), safe, "{case}");
        }
        Ok(())
    }

    #[test]
    fn prior_deny_only_masks_its_own_trustee_and_rights() -> io::Result<()> {
        let scratch = local_temp()?;
        for (case, rules, safe) in [
            ("denied", "(D;OIIO;0x2;;;BU)(A;OIIO;0x2;;;BU)", true),
            ("other right", "(D;OIIO;0x2;;;BU)(A;OIIO;0x4;;;BU)", false),
            ("other trustee", "(D;OIIO;0x2;;;BU)(A;OIIO;0x2;;;WD)", false),
        ] {
            let (dir, file) = candidate(scratch.path(), case, rules)?;
            assert_eq!(dir.check_executable_access(&file).is_ok(), safe, "{case}");
        }
        Ok(())
    }

    #[test]
    fn recognizes_only_trusted_owners() -> io::Result<()> {
        let user = User::current()?;
        for (trustee, trusted) in [
            (user.text.as_str(), true),
            ("BA", true),
            ("SY", true),
            (TRUSTED_INSTALLER, true),
            ("BU", false),
            ("WD", false),
            ("S-1-5-80-1-2-3-4-5", false),
        ] {
            let descriptor = Descriptor::from_sddl(&format!("O:{trustee}"))?;
            let (mut sid, mut defaulted) = (null_mut(), 0);
            assert_ne!(
                unsafe { GetSecurityDescriptorOwner(descriptor.0, &mut sid, &mut defaulted) },
                0
            );
            assert_eq!(trusted_manager(&user, sid)?, trusted, "{trustee}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "read-only probe: set SAIRN_TEST_EXECUTABLE_ACL_PATH to an existing trusted executable"]
    fn existing_installation() -> io::Result<()> {
        let path = PathBuf::from(env::var_os("SAIRN_TEST_EXECUTABLE_ACL_PATH").ok_or_else(denied)?);
        let held = hold_ntfs_dir(path.parent().ok_or_else(denied)?)?;
        held.check_executable_access(&File::open(path)?).map(|_| ())
    }
}
