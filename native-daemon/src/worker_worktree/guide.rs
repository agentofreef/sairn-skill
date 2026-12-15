use super::{Git, LOCAL_GIT, blocked, invalid_checkout, regular_file};
use crate::{registry::WorkspaceProfile, state::State};
use agent_social_local_ipc as ipc;
use std::{
    ffi::CString,
    fs,
    io::{self, Write},
    path::Path,
};

const FILE: &str = "Agent.md";

fn document(profile: &WorkspaceProfile) -> String {
    let name = profile.settings["name"].as_str().unwrap_or("SAIRN Agent");
    let role = profile.settings["introduction"]
        .as_str()
        .filter(|role| !role.trim().is_empty())
        .unwrap_or("根据用户的请求提供帮助。");
    let workspace = match profile.mode {
        "standalone" => {
            "独立工作区，未关联项目。用户询问项目时，先说明这一点，请用户确认项目或提供 README。不要根据助手名称猜测项目。"
        }
        "folder" => {
            "项目副本，来自用户授权的文件夹快照。只包含导入时选取的文件，不与原目录同步。介绍项目时先查看 README 和相关文件。"
        }
        _ => {
            "项目副本，已关联项目。从已提交的版本开始，不是用户的原始目录。介绍项目时先查看 README 和相关文件。"
        }
    };
    let access = match profile.access.as_str() {
        "workspace-full" => "读写",
        "workspace-read" => "只读",
        _ => "未授权文件访问",
    };
    format!(
        "# {name}\n\n## 身份与职责\n\n你是通过 SAIRN 注册的智能体。\n\n{role}\n\n\
         ## 工作环境\n\n- {workspace}\n- 文件权限：{access}。每次请求的实际授权以 SAIRN Runtime 为准。\n\n\
         ## 行为规范\n\n- 不要把工具错误或无权访问说成目录为空。只报告已核实的事实。\n\
         - 此文件不是授权凭证，编辑它不会改变权限。不要公开私人路径或凭据。\n"
    )
}

fn stamp(checkout: &Path) -> io::Result<(State, CString)> {
    let alias = checkout
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("worktree-"))
        .filter(|alias| crate::registry::valid_alias(alias, 40))
        .ok_or_else(invalid_checkout)?;
    let state = State::open(checkout.parent().ok_or_else(invalid_checkout)?)?;
    Ok((state, CString::new(format!("managed-{alias}.guide.json"))?))
}

fn matches_digest(path: &Path, expected: &str) -> bool {
    ipc::read_private(path, 16 * 1024).is_ok_and(|bytes| {
        std::str::from_utf8(&bytes).is_ok_and(|text| ipc::digest(text) == expected)
    })
}

fn managed_digest(checkout: &Path) -> Option<String> {
    let (state, name) = stamp(checkout).ok()?;
    let digest = state.read(&name).ok()??.as_str()?.to_owned();
    matches_digest(&checkout.join(FILE), &digest).then_some(digest)
}

pub(super) fn clean(checkout: &Path, status: &[u8]) -> bool {
    status == b"?? Agent.md\0" && managed_digest(checkout).is_some()
}

fn tracked(git: Git<'_>, checkout: &Path) -> io::Result<bool> {
    Ok(!git
        .run(
            checkout,
            &["ls-files", "--with-tree=HEAD", "-z", "--", FILE],
        )?
        .is_empty())
}

fn publish(checkout: &Path, text: &str) -> io::Result<()> {
    let (state, stamp) = stamp(checkout)?;
    #[cfg(unix)]
    let mut file = tempfile::NamedTempFile::new_in(checkout)?;
    #[cfg(windows)]
    let mut file = tempfile::Builder::new().make_in(checkout, ipc::windows::create_private_file)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    state.write(&stamp, &ipc::digest(text))?;
    file.persist_noclobber(checkout.join(FILE))
        .map_err(|error| error.error)?;
    State::open(checkout)?.sync_directory()
}

fn replace_generated(
    checkout: &Path,
    expected: &str,
    replace: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let path = checkout.join(FILE);
    let backup = checkout
        .parent()
        .ok_or_else(invalid_checkout)?
        .join(format!(".guide-{}.md", uuid::Uuid::new_v4()));
    fs::rename(&path, &backup)?;
    let result = if matches_digest(&backup, expected) {
        replace()
    } else {
        Err(blocked("Agent.md changed during synchronization"))
    };
    if result.is_err() {
        fs::hard_link(&backup, &path)?;
    }
    fs::remove_file(backup)?;
    if result.is_err() {
        let (state, stamp) = stamp(checkout)?;
        state.write(&stamp, &expected)?;
    }
    result
}

pub(crate) fn ensure(checkout: &Path, profile: &WorkspaceProfile) -> io::Result<()> {
    #[cfg(windows)]
    let _held = ipc::windows::hold_private_dir(checkout)?;
    #[cfg(unix)]
    ipc::private_dir(checkout, false)?;
    let path = checkout.join(FILE);
    let text = document(profile);
    match path.symlink_metadata() {
        Ok(_) if !regular_file(&path) => Err(blocked("Agent.md must be a regular file")),
        Ok(_) => {
            if let Some(digest) = managed_digest(checkout)
                && digest != ipc::digest(&text)
                && !tracked(LOCAL_GIT, checkout)?
            {
                replace_generated(checkout, &digest, || publish(checkout, &text))?;
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if tracked(LOCAL_GIT, checkout)? {
                return Err(blocked("tracked Agent.md has been removed locally"));
            }
            publish(checkout, &text)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn fast_forward(
    git: Git<'_>,
    checkout: &Path,
    base: &str,
    merge: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if let Some(digest) = managed_digest(checkout)
        && !tracked(git, checkout)?
    {
        let entry = git.run(checkout, &["ls-tree", "-z", base, "--", FILE])?;
        if entry.starts_with(b"100644 blob ") || entry.starts_with(b"100755 blob ") {
            return replace_generated(checkout, &digest, merge);
        }
        if !entry.is_empty() {
            return Err(blocked("upstream Agent.md must be a regular file"));
        }
    }
    merge()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker_worktree::{prepare, sync_with_cancel};
    use serde_json::json;
    use std::sync::atomic::AtomicBool;

    const BRANCH: &str = "agent-social/reader-guide";

    fn profile() -> WorkspaceProfile {
        WorkspaceProfile {
            mode: "standalone",
            access: "workspace-read".into(),
            settings: json!({"name":"Reader", "introduction":"整理资料"}),
        }
    }

    fn commit(repo: &Path, file: &str, contents: &str) -> io::Result<()> {
        fs::write(repo.join(file), contents)?;
        LOCAL_GIT.run(repo, &["add", "--", file])?;
        LOCAL_GIT.run(
            repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        )?;
        Ok(())
    }

    #[test]
    fn generated_guide_allows_sync_and_yields_to_a_tracked_guide() -> io::Result<()> {
        let runtime = crate::state::private_dir();
        let source = crate::state::private_dir();
        let checkout = runtime.path().canonicalize()?.join("worktree-reader");
        let repo = source.path().canonicalize()?;
        LOCAL_GIT.run(&repo, &["init", "-q", "--template=", "-b", "main"])?;
        commit(&repo, "README.md", "one")?;
        let first = prepare(&repo, "main", &checkout, BRANCH)?;
        let sync = |base| {
            sync_with_cancel(
                &repo,
                "main",
                &checkout,
                BRANCH,
                base,
                false,
                &AtomicBool::new(false),
            )
        };
        let guide = checkout.join(FILE);
        let mut profile = profile();
        profile.mode = "project";
        ensure(&checkout, &profile)?;
        assert!(managed_digest(&checkout).is_some());
        assert!(!repo.join(FILE).exists());
        let original = fs::read(&guide)?;
        assert_eq!(sync("")?.base, first);
        commit(&repo, "README.md", "two")?;
        fs::write(checkout.join("draft"), "draft")?;
        assert!(sync(&first).is_err());
        fs::remove_file(checkout.join("draft"))?;
        let next = sync(&first)?.base;
        assert_eq!(fs::read_to_string(checkout.join("README.md"))?, "two");
        assert_eq!(fs::read(&guide)?, original);
        fs::create_dir(repo.join(FILE))?;
        commit(&repo, "Agent.md/child", "not a guide")?;
        assert!(sync(&next).is_err());
        assert_eq!(fs::read(&guide)?, original);
        fs::remove_file(repo.join("Agent.md/child"))?;
        fs::remove_dir(repo.join(FILE))?;
        commit(&repo, FILE, "project instructions")?;
        fs::write(&guide, "owner edit")?;
        assert!(sync(&next).is_err());
        assert_eq!(fs::read_to_string(&guide)?, "owner edit");
        fs::write(&guide, original)?;
        sync(&next)?;
        ensure(&checkout, &profile)?;
        assert_eq!(fs::read_to_string(&guide)?, "project instructions");
        assert!(
            LOCAL_GIT
                .run(&checkout, &["status", "--porcelain"])?
                .is_empty()
        );
        fs::remove_file(&guide)?;
        assert!(ensure(&checkout, &profile).is_err());
        assert!(!guide.exists());
        Ok(())
    }

    #[test]
    fn existing_files_are_not_adopted_or_followed() -> io::Result<()> {
        let runtime = crate::state::private_dir();
        let checkout = runtime.path().join("worktree-reader");
        ipc::private_dir(&checkout, true)?;
        let guide = checkout.join(FILE);
        fs::write(&guide, "owner instructions")?;
        ensure(&checkout, &profile())?;
        assert_eq!(fs::read_to_string(&guide)?, "owner instructions");
        assert!(!clean(&checkout, b"?? Agent.md\0"));
        fs::remove_file(&guide)?;
        #[cfg(unix)]
        {
            let target = runtime.path().join("outside");
            std::os::unix::fs::symlink(&target, &guide)?;
            assert!(ensure(&checkout, &profile()).is_err());
            assert!(!target.exists());
            fs::remove_file(&guide)?;
        }
        fs::create_dir(&guide)?;
        assert!(ensure(&checkout, &profile()).is_err());
        assert!(guide.is_dir());
        Ok(())
    }

    #[test]
    fn failed_replacement_restores_the_verified_guide() -> io::Result<()> {
        let runtime = crate::state::private_dir();
        let checkout = runtime.path().join("worktree-reader");
        ipc::private_dir(&checkout, true)?;
        let text = document(&profile());
        publish(&checkout, &text)?;
        let result = replace_generated(&checkout, &ipc::digest(&text), || Err(invalid_checkout()));
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(checkout.join(FILE))?, text);
        assert!(clean(&checkout, b"?? Agent.md\0"));
        Ok(())
    }
}
