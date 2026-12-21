use super::{
    Git, LOCAL_GIT, SnapshotStore, blocked, canonical_repo, directory, directory_identity,
    is_absent, one_line, open_snapshot_store, regular_file, snapshot_command,
    snapshot_store_identity, valid_oid,
};
use agent_social_runtime::llm::tool_stream::private_text;
use serde_json::{Value, json};
use std::{fs, io, path::Path, sync::atomic::AtomicBool, time::Instant};

#[cfg(unix)]
use super::read_git_link;
#[cfg(windows)]
use super::windows::read_git_link;

const LOG_LIMIT: usize = 32 * 1024;
const TITLE_LIMIT: usize = 160;
const PACK_ENTRY_LIMIT: usize = 1024;

fn unavailable() -> io::Error {
    blocked("local Git history is unavailable or unsupported")
}

fn check_optional_file(path: &Path) -> io::Result<()> {
    if is_absent(path) || regular_file(path) {
        Ok(())
    } else {
        Err(unavailable())
    }
}

fn check_layout(git: Git<'_>, path: &Path) -> io::Result<()> {
    for name in ["objects", "refs"] {
        directory(&path.join(name))?;
    }
    for name in ["objects/info", "refs/heads"] {
        let entry = path.join(name);
        if !is_absent(&entry) {
            directory(&entry)?;
        }
    }
    for name in ["packed-refs", "shallow"] {
        check_optional_file(&path.join(name))?;
    }
    if !regular_file(&path.join("HEAD"))
        || !regular_file(&path.join("config"))
        || [
            "commondir",
            "gitdir",
            "config.worktree",
            "objects/info/alternates",
            "objects/info/http-alternates",
        ]
        .iter()
        .any(|name| !is_absent(&path.join(name)))
    {
        return Err(unavailable());
    }
    let packs = path.join("objects/pack");
    if !is_absent(&packs) {
        directory(&packs)?;
        let entries = fs::read_dir(packs).map_err(|_| unavailable())?;
        for (index, entry) in entries.enumerate() {
            git.check_cancelled()?;
            let file = entry.map_err(|_| unavailable())?.path();
            if index >= PACK_ENTRY_LIMIT
                || file.extension().is_some_and(|ext| ext == "promisor")
                || !regular_file(&file)
            {
                return Err(unavailable());
            }
        }
    }
    Ok(())
}

fn check_head(path: &Path) -> io::Result<()> {
    let data = read_git_link(&path.join("HEAD")).map_err(|_| unavailable())?;
    let head = std::str::from_utf8(one_line(&data)).map_err(|_| unavailable())?;
    if valid_oid(head) {
        return Ok(());
    }
    let branch = head
        .strip_prefix("ref: refs/heads/")
        .ok_or_else(unavailable)?;
    let mut target = path.join("refs/heads");
    let mut parts = branch.split('/').peekable();
    while let Some(part) = parts.next() {
        if part.is_empty() || part.starts_with('.') || part.contains([':', '\\']) {
            return Err(unavailable());
        }
        target.push(part);
        #[cfg(windows)]
        super::windows::validate_absolute(&target)?;
        if is_absent(&target) {
            return Ok(());
        }
        if parts.peek().is_some() {
            directory(&target)?;
        } else {
            let raw = read_git_link(&target).map_err(|_| unavailable())?;
            if !std::str::from_utf8(one_line(&raw)).is_ok_and(valid_oid) {
                return Err(unavailable());
            }
        }
    }
    Ok(())
}

fn check_loose_object(path: &Path, oid: &str) -> io::Result<()> {
    let bucket = path.join("objects").join(&oid[..2]);
    if !is_absent(&bucket) {
        directory(&bucket)?;
        check_optional_file(&bucket.join(&oid[2..]))?;
    }
    Ok(())
}

fn check_config(git: Git<'_>, store: &SnapshotStore) -> io::Result<()> {
    const NO_REPOSITORY: &str = "--git-dir=config/.git";
    let mut command = snapshot_command(store)?;
    command.args([
        NO_REPOSITORY,
        "config",
        "--file",
        "config",
        "--no-includes",
        "--name-only",
        "--get-regexp",
        concat!(
            r"^(include(if)?\.|core\.(worktree|alternaterefscommand)$|filter\.|hook\.|",
            r"extensions\.(worktreeconfig|partialclone|refstorage)$|remote\..*\.promisor$|",
            r"branch\..*\.mergeoptions$)",
        ),
    ]);
    let output = git.capture_bounded(&mut command, 1024)?;
    if output.status.code() != Some(1) || !output.stdout.is_empty() || !output.stderr.is_empty() {
        return Err(unavailable());
    }
    Ok(())
}

pub(crate) fn recent_history(
    repo: &Path,
    revision: Option<&str>,
    cancelled: &AtomicBool,
    secrets: &[&str],
) -> io::Result<Value> {
    let started = Instant::now();
    let git = || Git {
        cancelled: Some(cancelled),
        timeout: LOCAL_GIT.timeout.saturating_sub(started.elapsed()),
    };
    git().check_cancelled()?;
    if revision.is_some_and(|oid| !valid_oid(oid)) {
        return Err(unavailable());
    }
    let original = directory(repo)?;
    let repo = canonical_repo(repo)?;
    let path = repo.join(".git");
    let store = open_snapshot_store(&path).map_err(|_| unavailable())?;
    check_layout(git(), &path)?;
    if revision.is_none() {
        check_head(&path)?;
    }
    check_config(git(), &store)?;
    let run = |args: &[&str], limit| {
        let mut command = snapshot_command(&store)?;
        command
            .args([
                "--git-dir=.",
                "-c",
                "core.commitGraph=false",
                "-c",
                "core.multiPackIndex=false",
            ])
            .args(args);
        git().run_bounded(&mut command, limit)
    };
    let info = run(
        &[
            "rev-parse",
            "--is-bare-repository",
            "--is-shallow-repository",
            "--show-object-format",
        ],
        64,
    )?;
    let (shallow, width) = match one_line(&info) {
        b"false\ntrue\nsha1" => (true, 40),
        b"false\nfalse\nsha1" => (false, 40),
        b"false\ntrue\nsha256" => (true, 64),
        b"false\nfalse\nsha256" => (false, 64),
        _ => return Err(unavailable()),
    };
    let head;
    let base = match revision {
        Some(oid) => oid,
        None => {
            head = run(&["show-ref", "--verify", "--hash", "HEAD"], 66)?;
            std::str::from_utf8(one_line(&head)).map_err(|_| unavailable())?
        }
    };
    if !valid_oid(base) || base.len() != width {
        return Err(unavailable());
    }
    check_loose_object(&path, base)?;
    let sample = |parents: &str| {
        let output = run(
            &[
                "log",
                "-5",
                parents,
                "-z",
                "--no-patch",
                "--no-ext-diff",
                "--no-textconv",
                "--no-notes",
                "--no-mailmap",
                "--no-show-signature",
                "--no-decorate",
                "--no-color",
                "--encoding=UTF-8",
                "--format=tformat:%H %ct %s",
                "--end-of-options",
                base,
                "--",
            ],
            LOG_LIMIT,
        )?;
        parse_log(&path, &output, width, secrets)
    };
    let commits = sample("--min-parents=0")?;
    if commits.first().is_none_or(|commit| commit["sha"] != base) {
        return Err(unavailable());
    }
    let merges = sample("--merges")?;
    git().check_cancelled()?;
    if directory_identity(&directory(&repo)?) != directory_identity(&original)
        || directory_identity(&directory(&path)?) != snapshot_store_identity(&store)?
    {
        return Err(unavailable());
    }
    Ok(json!({"commits": commits, "merges": merges, "shallow": shallow}))
}

fn parse_log(path: &Path, output: &[u8], width: usize, secrets: &[&str]) -> io::Result<Vec<Value>> {
    if output.is_empty() {
        return Ok(Vec::new());
    }
    let text = std::str::from_utf8(output).map_err(|_| unavailable())?;
    let mut entries = Vec::new();
    for row in text.strip_suffix('\0').ok_or_else(unavailable)?.split('\0') {
        let (sha, rest) = row.split_once(' ').ok_or_else(unavailable)?;
        let (seconds, subject) = rest.split_once(' ').ok_or_else(unavailable)?;
        if entries.len() >= 5 || sha.len() != width || !valid_oid(sha) {
            return Err(unavailable());
        }
        check_loose_object(path, sha)?;
        let at = chrono::DateTime::from_timestamp(seconds.parse().map_err(|_| unavailable())?, 0)
            .ok_or_else(unavailable)?;
        entries.push(json!({"sha":sha, "at":at, "title":safe_title(subject, secrets)}));
    }
    Ok(entries)
}

pub(crate) fn contains_credentials(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
    ]
    .iter()
    .any(|prefix| lower.contains(prefix))
        || lower
            .match_indices("bearer")
            .any(|(index, word)| lower[index + word.len()..].starts_with(char::is_whitespace))
        || lower.match_indices(['=', ':']).any(|(index, _)| {
            let field = lower[..index].trim_end().trim_end_matches(['"', '\'']);
            ["token", "password", "api_key", "api-key", "apikey"]
                .iter()
                .any(|key| field.ends_with(key))
        })
        || lower
            .split(|letter: char| !letter.is_ascii_alphanumeric() && !matches!(letter, '-' | '_'))
            .any(|word| word.starts_with("sk-"))
}

fn safe_title(subject: &str, secrets: &[&str]) -> String {
    if private_text(subject, secrets)
        || subject.chars().any(char::is_control)
        || contains_credentials(subject)
        || subject
            .split(|letter: char| !letter.is_ascii_alphanumeric() && !matches!(letter, '-' | '_'))
            .any(|word| word.len() >= 32 && word.contains(|letter: char| letter.is_ascii_digit()))
    {
        return "[redacted]".to_owned();
    }
    subject
        .split(' ')
        .map(|word| {
            if word.contains(['@', '/', '\\']) {
                "[redacted]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_LIMIT)
        .collect()
}
