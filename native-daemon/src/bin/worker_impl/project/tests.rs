use super::*;
use std::fs;

#[test]
fn grants_are_specific_to_a_single_real_directory() -> io::Result<()> {
    let base = tempfile::tempdir()?;
    let directory = base.path().canonicalize()?;
    let runtime = directory.join("runtime");
    let root = directory.join("project");
    fs::create_dir_all(runtime.join("private"))?;
    fs::create_dir(&root)?;
    assert!(Binding::capture(&directory, &runtime).is_err());
    assert!(Binding::capture(&runtime.join("private"), &runtime).is_err());
    assert!(Binding::capture(Path::new("."), &runtime).is_err());
    for private in [
        ".env",
        ".docker",
        ".config/gh",
        ".ssh",
        "Secrets",
        "credentials/keys",
    ] {
        let nested = directory.join(private);
        fs::create_dir_all(&nested)?;
        assert!(Binding::capture(&nested, &runtime).is_err());
    }
    let grant = Binding::capture(&root, &runtime)?;
    grant.verify(&runtime)?;
    assert!(grant.valid());
    let saved = serde_json::to_value(&grant)?;
    assert_eq!(grant, serde_json::from_value(saved)?);
    fs::rename(&root, base.path().join("original"))?;
    assert!(grant.verify(&runtime).is_err());
    fs::create_dir(&root)?;
    assert!(grant.verify(&runtime).is_err());
    assert_ne!(grant, Binding::capture(&root, &runtime)?);
    Ok(())
}

#[test]
fn private_or_ambiguous_segments_are_never_project_inputs() {
    for name in [
        "",
        ".",
        "..",
        ".Git",
        ".SSH",
        ".env.local",
        "secret.yaml",
        "AUTH.json",
        "credentials.toml",
        "local.key",
        "id_ed25519",
        "file:stream",
        "path/child",
        "path\\child",
        "key\nname",
        "data.sqlite",
        "token.txt",
        "file.pem",
    ] {
        assert!(!permitted(name), "{name:?}");
    }
    for name in [
        "README.md",
        "普通文件.txt",
        "src",
        "package.json",
        "tools.cmd",
    ] {
        assert!(permitted(name), "{name:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn live_reads_are_on_demand_confined_and_never_write_to_the_source() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let base = tempfile::tempdir()?;
    let directory = base.path().canonicalize()?;
    let root = directory.join("project");
    let runtime = crate::state::private_dir();
    fs::create_dir_all(root.join("src"))?;
    let grant = Binding::capture(&root, runtime.path())?;
    let fetch = |path| read(&grant.root, grant.identity, path);
    let file = root.join("src/新文件.txt");
    fs::write(&file, "before")?;
    assert_eq!(fetch("src/新文件.txt")?, "before");
    fs::write(&file, "after")?;
    assert_eq!(fetch("./src/新文件.txt")?, "after");
    fs::write(root.join(".env"), "unavailable")?;
    fs::write(root.join("unreadable.bin"), [0xff])?;
    fs::write(base.path().join("outside"), "private")?;
    fs::hard_link(base.path().join("outside"), root.join("alias"))?;
    symlink(base.path(), root.join("other"))?;
    symlink(&file, root.join("link"))?;
    symlink(&root, directory.join("linked"))?;
    assert!(Binding::capture(&directory.join("linked"), runtime.path()).is_err());
    assert!(Binding::capture(&directory.join("linked/src"), runtime.path()).is_err());
    for path in [
        "../outside",
        "src/../alias",
        "other/outside",
        "link",
        ".env",
        "alias",
        "unreadable.bin",
        "/etc/passwd",
    ] {
        assert!(fetch(path).is_err(), "{path:?}");
    }
    assert!(list(&grant.root, grant.identity, "other", 0).is_err());
    let entries = list(&grant.root, grant.identity, ".", 0)?;
    assert!(entries.contains("unreadable.bin") && entries.contains("src"));
    assert!(!entries.contains(".env") && !entries.contains("alias"));
    assert!(list(&grant.root, grant.identity, "src", 0)?.contains("新文件.txt"));
    assert!(!root.join("Agent.md").exists() && !root.join(".git").exists());
    fs::rename(&root, base.path().join("previous"))?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(&file, "replacement")?;
    assert!(fetch("src/新文件.txt").is_err());
    assert!(list(&grant.root, grant.identity, ".", 0).is_err());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn directory_pages_do_not_drop_entries_or_require_readable_file_bodies() -> io::Result<()> {
    use std::collections::BTreeSet;

    let base = tempfile::tempdir()?;
    let root = base.path().canonicalize()?;
    let expected = identity(&root)?;
    let mut names = BTreeSet::new();
    for index in 0..134 {
        let name = format!("module-{index}.txt");
        fs::write(root.join(&name), [0xff])?;
        names.insert(name);
    }
    let large = root.join("large.txt");
    fs::File::create(&large)?.set_len((1 << 20) + 1)?;
    names.insert("large.txt".into());
    assert_eq!(
        read(&root, expected, "large.txt").unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );
    let mut offset = 0;
    for count in [128, 7] {
        let page: serde_json::Value = serde_json::from_str(&list(&root, expected, ".", offset)?)?;
        let entries = page["entries"].as_array().unwrap();
        assert_eq!(entries.len(), count);
        for entry in entries {
            assert!(names.remove(entry["name"].as_str().unwrap()));
        }
        if count == 128 {
            offset = page["next_offset"].as_u64().unwrap() as usize;
        } else {
            assert!(page["next_offset"].is_null());
        }
    }
    assert!(names.is_empty());
    Ok(())
}
