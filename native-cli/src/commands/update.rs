use crate::output::{Error, Reply, Result, Style};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    env, fs,
    io::{self, BufRead, BufReader, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub(super) const HELP: &str =
    "Run as the local desktop user on macOS or Windows, without an Agent token.
No SAIRN sign-in or project is required. Refresh the installed Skills and apply their
verified Agent Kit release. This can restart the Daemon. Quit Desktop from the
Windows tray first. A working Jcode is kept. This is not a fresh install.
Text mode shows download progress and the source (R2 or GitHub) on stderr.
Use --json for a single result without progress output.
On Windows a new update request can verify an interrupted installation before
continuing. Keep the setup lock and backups if verification fails.

--check compares this CLI with the published release pin only. It does not refresh
Skills, install anything or restart services.

Examples: sairn update --check --json
          sairn update";

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAIN_PIN: &str = "https://raw.githubusercontent.com/agentofreef/sairn-skill/main/skills/sairn-init/scripts/release-pin.json";

pub(super) fn run(check: bool, style: Style) -> Result<Reply> {
    if !cfg!(any(target_os = "macos", windows)) {
        return Err(Error::new(
            1,
            "unsupported_platform",
            "SAIRN updates require native macOS or Windows.",
        ));
    }
    if check {
        return check_release(style);
    }
    let home = env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            Error::new(
                1,
                "update_home_missing",
                "Could not locate the local user's home folder.",
            )
        })?;
    let script = installer(&home)?;
    #[cfg(unix)]
    let mut command = Command::new("/bin/bash");
    #[cfg(windows)]
    let mut command = Command::new(node()?);
    if !style.json {
        eprintln!("Refreshing SAIRN Skills and checking the installed Agent Kit…");
    }
    command
        .arg(script)
        .arg("--update")
        .current_dir(home)
        .env_remove("SAIRN_SKILL_REFRESHED")
        .env_remove("SAIRN_SKILL_REFRESH_DETAIL")
        .env_remove("BASH_ENV")
        .env_remove("NODE_OPTIONS")
        .env("SAIRN_CLI_UPDATE", "1");
    let output = run_installer(&mut command, !style.json)?;
    update_result(output, style)
}

fn update_stage(line: &str) -> Option<&'static str> {
    Some(match line.strip_prefix("SAIRN_UPDATE stage=")? {
        "verify-owner" => "Checking whether another installer is still running",
        "verify-backup" => "Checking the interrupted update's backup",
        "verify-files" => "Verifying the installed files and versions",
        "verify-registry" => "Checking the Desktop registration",
        "verify-processes" => "Verifying the running CLI, Desktop, Daemon and Workers",
        "check-suite" => "Checking the installed Agent Kit",
        "download" => "Downloading and verifying the release packages",
        "preflight" => "Checking running programs and prerequisites",
        "stop-daemon" => "Waiting for the previous Daemon to stop",
        "switch-files" => "Switching to the new installation",
        "install-desktop" => "Installing and verifying Desktop",
        "start-daemon" => "Starting the new Daemon and checking IPC",
        "start-desktop" => "Checking that Desktop opens a window",
        _ => return None,
    })
}

enum Progress {
    Stage(&'static str),
    Download { label: String, percent: Option<u8> },
}

fn progress_event(line: &str) -> Option<Progress> {
    if let Some(stage) = update_stage(line) {
        return Some(Progress::Stage(stage));
    }
    let (package, rest) = line
        .strip_prefix("SAIRN_UPDATE download=")?
        .split_once(" source=")?;
    let (source, value) = rest.split_once(" progress=")?;
    if !matches!(package, "Runtime" | "Desktop" | "Jcode") || !matches!(source, "R2" | "GitHub") {
        return None;
    }
    let percent = match value {
        "failed" => None,
        _ => {
            let number = value.parse::<u8>().ok()?;
            if number > 100 || number.to_string() != value {
                return None;
            }
            Some(number)
        }
    };
    Some(Progress::Download {
        label: format!("{package} [{source}]"),
        percent,
    })
}

fn show_progress(
    updates: mpsc::Receiver<Progress>,
    mut output: impl Write,
    terminal: bool,
    heartbeat: Duration,
) {
    let mut stage = "Refreshing SAIRN Skills";
    let mut started = Instant::now();
    let mut last_output = started;
    let mut active = None;
    loop {
        let event = updates.recv_timeout(heartbeat.saturating_sub(last_output.elapsed()));
        if terminal && let Some((label, _)) = &active {
            if matches!(&event, Ok(Progress::Download { label: next, .. }) if label == next) {
                let _ = write!(output, "\r");
            } else {
                let _ = writeln!(output);
                active = None;
            }
        }
        match event {
            Ok(Progress::Download { label, percent }) => {
                stage = "Downloading and verifying the release packages";
                if active.is_none() {
                    started = Instant::now();
                }
                let Some(percent) = percent else {
                    let width = if terminal {
                        "[--------------------] 100%".len()
                    } else {
                        0
                    };
                    let _ = writeln!(output, "{label} {:width$}", "failed");
                    active = None;
                    last_output = Instant::now();
                    continue;
                };
                let bucket = percent / 25;
                if !terminal
                    && active
                        .as_ref()
                        .is_some_and(|(previous, step)| *previous == label && *step == bucket)
                {
                    continue;
                }
                let filled = usize::from(percent / 5);
                let bar = format!("{}{}", "#".repeat(filled), "-".repeat(20 - filled));
                let _ = write!(output, "{label} [{bar}] {percent:3}%");
                active = (percent < 100).then_some((label, bucket));
                if terminal && active.is_some() {
                    let _ = output.flush();
                } else {
                    let _ = writeln!(output);
                }
            }
            Ok(Progress::Stage(next)) => {
                active = None;
                stage = next;
                started = Instant::now();
                let _ = writeln!(output, "{stage}…");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let elapsed = started.elapsed().as_secs();
                let _ = writeln!(output, "{stage}… ({elapsed}s elapsed)");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        last_output = Instant::now();
    }
}

fn run_installer(command: &mut Command, live: bool) -> Result<Output> {
    let unavailable = |error| {
        Error::new(
            1,
            "updater_unavailable",
            format!("Could not start the SAIRN updater: {error}."),
        )
    };
    if !live {
        return command.output().map_err(unavailable);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(unavailable)?;
    let stderr = child.stderr.take().expect("piped installer stderr");
    let (progress, updates) = mpsc::channel();
    let reporter = thread::spawn(move || {
        show_progress(
            updates,
            io::stderr(),
            io::stderr().is_terminal(),
            Duration::from_secs(20),
        )
    });
    let reader = thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut lines = BufReader::new(stderr);
        let mut captured = Vec::new();
        loop {
            let start = captured.len();
            if lines.read_until(b'\n', &mut captured)? == 0 {
                return Ok(captured);
            }
            let line = String::from_utf8_lossy(&captured[start..]);
            if let Some(event) = progress_event(line.trim_end_matches(['\r', '\n'])) {
                let _ = progress.send(event);
            }
        }
    });
    let result = child.wait_with_output();
    let logs = reader.join();
    let _ = reporter.join();
    let (Ok(mut output), Ok(Ok(stderr))) = (result, logs) else {
        return Err(Error::new(
            7,
            "update_recovery_unconfirmed",
            "Lost contact with the updater after it started. Keep the setup lock and backups. Do not retry automatically.",
        ));
    };
    output.stderr = stderr;
    Ok(output)
}

#[cfg(windows)]
fn node() -> Result<PathBuf> {
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|path| path.is_absolute())
        .map(|path| path.join("node.exe"))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            Error::new(
                1,
                "node_missing",
                "Install native Node.js with npm and make node.exe available on PATH.",
            )
        })
}

fn installer(home: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    let (cli, receipt) = (
        home.join(".local/bin/sairn"),
        home.join("Library/Application Support/agent-social/runtime/sairn-init-install.json"),
    );
    #[cfg(windows)]
    let (cli, receipt) = {
        let root = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                Error::new(
                    1,
                    "update_home_missing",
                    "Could not locate the local user's AppData folder.",
                )
            })?
            .join("Programs/SAIRN");
        (root.join("bin/sairn.exe"), root.join("signed-build.json"))
    };
    let running = env::current_exe().and_then(fs::canonicalize).ok();
    if running.is_none() || running != fs::canonicalize(cli).ok() {
        let expected = if cfg!(windows) {
            r"%LOCALAPPDATA%\Programs\SAIRN\bin\sairn.exe"
        } else {
            "~/.local/bin/sairn"
        };
        return Err(Error::new(
            1,
            "update_cli_mismatch",
            format!(
                "Run 'sairn update' using the installed CLI at {expected}, not a separate copy. Nothing was changed."
            ),
        ));
    }
    let recorded = fs::read(receipt)
        .ok()
        .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
        .and_then(|record| record["initSkillDir"].as_str().map(PathBuf::from));
    let global = [".agents", ".claude", ".codex", ".cursor"]
        .map(|folder| home.join(folder).join("skills/sairn-init"));
    let name = if cfg!(windows) {
        "install-windows.cjs"
    } else {
        "install-macos.sh"
    };
    recorded.into_iter().chain(global)
        .filter(|root| root.is_absolute() && root.join("SKILL.md").is_file())
        .map(|root| root.join("scripts").join(name))
        .find(|script| script.is_file())
        .ok_or_else(|| {
            let npx = if cfg!(windows) { "npx.cmd" } else { "npx" };
            Error::new(
                1,
                "updater_missing",
                format!("Could not find the installed SAIRN updater. Restore the sairn-init Skill with '{npx} skills add agentofreef/sairn-skill -g', then run 'sairn update' again."),
            )
        })
}

fn version_key(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next()?;
        *number = part.parse().ok()?;
        if number.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(numbers)
}

fn check_release(style: Style) -> Result<Reply> {
    #[cfg(unix)]
    let curl = PathBuf::from("/usr/bin/curl");
    #[cfg(windows)]
    let curl =
        PathBuf::from(env::var_os("SystemRoot").unwrap_or_default()).join("System32/curl.exe");
    if !curl.is_absolute() || !curl.is_file() {
        return Err(Error::new(
            1,
            "curl_missing",
            "Could not find the system curl to check for updates.",
        ));
    }
    let response = Command::new(curl)
        .args([
            "-q",
            "--fail",
            "--silent",
            "--proto",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "30",
            "--max-filesize",
            "65536",
            "--",
            MAIN_PIN,
        ])
        .output()
        .map_err(|error| {
            Error::new(
                1,
                "update_check_failed",
                format!("Could not start curl: {error}."),
            )
        })?;
    if !response.status.success() {
        return Err(Error::new(
            7,
            "update_check_failed",
            format!(
                "Could not read SAIRN's published release pin from GitHub (curl {}). Check your connection. Nothing was changed.",
                response.status
            ),
        ));
    }
    check_result(&response.stdout, style)
}

fn valid_suite(target: &str, assets: &Value) -> bool {
    let digest = |value: &Value| {
        value.as_str().is_some_and(|text| {
            text.len() == 64
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    };
    let asset = |kind: &str, extension: &str| {
        let file = &assets[kind];
        file["name"] == format!("sairn-{kind}-{target}.{extension}")
            && file["size"]
                .as_u64()
                .is_some_and(|size| (1..=256 * 1024 * 1024).contains(&size))
            && digest(&file["sha256"])
    };
    if target.starts_with("windows-") {
        let desktop = &assets["desktop"];
        asset("runtime", "zip")
            && asset("desktop", "exe")
            && desktop["uninstallKey"] == "SAIRN"
            && ["appSha256", "uninstallerSha256", "noticeSha256"]
                .iter()
                .all(|name| digest(&desktop[*name]))
    } else {
        asset("runtime", "tar.gz") && asset("desktop", "zip")
    }
}

fn check_result(body: &[u8], style: Style) -> Result<Reply> {
    let invalid = || {
        Error::new(
            7,
            "update_check_failed",
            "SAIRN's published release pin is missing or invalid. Nothing was changed.",
        )
    };
    let pin: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
    let published = pin["version"].as_str().ok_or_else(invalid)?;
    let remote = version_key(published).ok_or_else(invalid)?;
    let bases = json!([
        format!("https://social.foundry-router.online/release/{published}/"),
        format!(
            "https://github.com/agentofreef/sairn-skill/releases/download/runtime-v{published}/"
        ),
    ]);
    let team = &pin["macosTeamId"];
    if pin["schema"] != 1
        || pin["bases"] != bases
        || !(team.is_null()
            || team.as_str().is_some_and(|id| {
                id.len() == 10
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            }))
    {
        return Err(invalid());
    }
    let platform = if cfg!(windows) { "windows" } else { "macos" };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let target = format!("{platform}-{arch}");
    if !valid_suite(&target, &pin["targets"][&target]) {
        return Err(Error::new(
            7,
            "update_unavailable",
            format!(
                "The published SAIRN {published} pin does not list the complete {target} suite. Nothing was changed."
            ),
        ));
    }
    let (status, message) = match remote.cmp(&version_key(VERSION).expect("stable Kit version")) {
        Ordering::Greater => (
            "update-available",
            format!(
                "SAIRN {published} is available (CLI {VERSION}). Run 'sairn update' to install it."
            ),
        ),
        Ordering::Equal => (
            "already-current",
            format!("SAIRN CLI {VERSION} matches the published release."),
        ),
        Ordering::Less => (
            "installed-newer",
            format!("SAIRN CLI {VERSION} is newer than the published release {published}."),
        ),
    };
    if style.json {
        Ok(Reply::Json(
            json!({"status": status, "version": VERSION, "pinned_version": published}),
        ))
    } else {
        Ok(Reply::Text(format!("{message}\n")))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Report {
    status: String,
    previous_version: String,
    version: String,
    update_check: String,
    skill_refresh: String,
    recovery: Option<String>,
}

fn update_result(output: Output, style: Style) -> Result<Reply> {
    let body: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    if body["Status"] == "skill-refresh-failed" {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = body["Detail"].as_str().unwrap_or(&stderr);
        let message = if detail.contains("npx was not found")
            || detail.contains("npx-cli.js not found")
        {
            "Could not refresh the SAIRN Skills: npx is missing. Check the Node.js and npm installation."
        } else if detail.contains("did not finish within") {
            "The SAIRN Skill refresh timed out. The files may still be changing; wait before retrying."
        } else if body["Reason"] == "copy-reference" {
            "Could not verify the official SAIRN Skill source for the installed version. Check the connection and the recorded version. The installed Skills and suite were not replaced."
        } else if body["Reason"] == "copy-source" || body["Reason"] == "copy-lock" {
            let lock_failed = body["Reason"] == "copy-lock";
            if let (
                Some(agent @ ("claude-code" | "codex")),
                Some(skill @ ("sairn-init" | "sairn" | "sairn-update" | "sairn-artifact")),
            ) = (body["Agent"].as_str(), body["Skill"].as_str())
            {
                let folder = if agent == "claude-code" {
                    ".claude"
                } else {
                    ".agents"
                };
                let message = if lock_failed {
                    format!(
                        "Could not verify {folder}/skills/{skill} against its Skill lock after refresh. The Skill files may have changed, but the suite was not replaced. Check the lock and connection before retrying."
                    )
                } else {
                    format!(
                        "Could not verify {folder}/skills/{skill}. Back up any local edits and check the original Skill source before retrying. The suite was not replaced."
                    )
                };
                return Err(Error::new(7, "skill_refresh_failed", message));
            }
            if lock_failed {
                "Could not verify the Skill lock after refresh. The Skill files may have changed, but the suite was not replaced."
            } else {
                "Could not match the Claude Code and shared copies to one SAIRN installation. Check for local changes, conflicting project and global locks, or a different source. The suite was not replaced."
            }
        } else if let (Some(local), Some(remote)) = (
            body["LocalPinVersion"]
                .as_str()
                .filter(|version| version_key(version).is_some()),
            body["RemoteVersion"]
                .as_str()
                .filter(|version| version_key(version).is_some()),
        ) {
            let guidance = match body["Pinned"].as_bool() {
                Some(true) => {
                    let lock = match body["Scope"].as_str() {
                        Some("project") => "project lock (skills-lock.json)",
                        Some("global") => "global lock (.agents/.skill-lock.json)",
                        _ => "original Skill lock",
                    };
                    format!(
                        "The {lock} pins sairn-init to a branch or tag. 'skills update' preserves that choice. \
                         Use 'skills add' only if you choose to return to the default branch. \
                         Follow the Windows setup guide to re-add only the previously installed Skills \
                         from agentofreef/sairn-skill in the same scope."
                    )
                }
                Some(false) if body["Agent"] == "claude-code" => {
                    "See 'Repair an older Claude Code copy' in the Windows setup guide to refresh this standalone copy with 'skills add'.".to_owned()
                }
                _ => "Check the original Skill folder, source and branch before retrying.".to_owned(),
            };
            return Err(Error::new(
                7,
                "skill_refresh_failed",
                format!(
                    "The active sairn-init copy still points to {local}, but the published release is {remote}. {guidance}"
                ),
            ));
        } else if body["Agent"] == "claude-code" {
            "Could not refresh and verify the Claude Code copy in .claude/skills. Check the original Skill folder and connection. The suite was not replaced."
        } else if body["Agent"] == "codex" {
            "Could not refresh and verify the shared copy in .agents/skills. Check the original Skill folder and connection. The suite was not replaced."
        } else {
            "The SAIRN Skills failed to refresh or still point to an older release. Check your connection and Skill installation before retrying."
        };
        return Err(Error::new(7, "skill_refresh_failed", message));
    }
    if !output.status.success() {
        return Err(installer_error(&output));
    }
    let unverified = || {
        Error::new(
            7,
            "update_unconfirmed",
            "The installer did not return a verified SAIRN update result. Check 'sairn --version' and 'sairn runtime info --json' before retrying.",
        )
    };
    let report: Report = serde_json::from_value(body).map_err(|_| unverified())?;
    let version = &report.version;
    let previous = &report.previous_version;
    let confirmed = report.skill_refresh == "confirmed";
    if report.status != "verified" || (!confirmed && report.skill_refresh != "unconfirmed") {
        return Err(unverified());
    }
    let current = version_key(version).ok_or_else(unverified)?;
    let old = version_key(previous).ok_or_else(unverified)?;
    let message = match report.update_check.as_str() {
        "updated" if old < current => {
            format!("Updated SAIRN from {previous} to {version}.")
        }
        "repaired" if old == current => format!("Repaired Jcode for SAIRN {version}."),
        "installed-newer" if old == current => {
            format!("SAIRN {version} is newer than the Skill's release. No downgrade.")
        }
        "already-current" if old == current && confirmed => {
            format!("SAIRN {version} is up to date.")
        }
        "current-unconfirmed" if old == current && !confirmed => {
            return Err(Error::new(
                7,
                "update_unconfirmed",
                format!(
                    "SAIRN {version} matches the local pin, but GitHub could not confirm the published release. The suite was not replaced."
                ),
            ));
        }
        _ => return Err(unverified()),
    };
    let recovered = match report.recovery.as_deref() {
        None => false,
        Some("verified-existing") => true,
        Some(_) => return Err(unverified()),
    };
    if style.json {
        let mut result = json!({"status": report.update_check, "previous_version": previous, "version": version, "skill_refresh": report.skill_refresh});
        if recovered {
            result["recovery"] = json!("verified-existing");
        }
        return Ok(Reply::Json(result));
    }
    let message = if recovered {
        format!("Verified the installation left by an interrupted update. {message}")
    } else {
        message
    };
    if confirmed {
        Ok(Reply::Text(format!("{message}\n")))
    } else {
        Ok(Reply::Text(format!(
            "{message}\nCould not confirm the latest published release.\n"
        )))
    }
}

fn powershell_failure(detail: &str) -> String {
    for line in detail.lines().rev() {
        let Some(fields) = line.strip_prefix("SAIRN_POWERSHELL operation=") else {
            continue;
        };
        let Some((operation, result)) = fields.split_once(" result=") else {
            continue;
        };
        let Some((outcome, seconds)) = result.split_once(" timeout_seconds=") else {
            continue;
        };
        let step = match operation {
            "host-probe" => "checking the Windows session",
            "read-path" | "resolve-commands" | "write-path" => "checking or updating PATH",
            "list-processes" | "inspect-process" | "probe-console" => "checking running programs",
            "lock-owner" => "checking the setup lock",
            "start-daemon" => "starting the Daemon",
            "stop-daemon" => "stopping the Daemon",
            "start-desktop" => "starting Desktop",
            "desktop-owner" | "desktop-receipt" | "desktop-version" => "verifying Desktop",
            "move-directory" | "move-file" => "moving installation files",
            "read-registry" | "restore-registry" => "checking or restoring the registry",
            "create-stage" | "extract-runtime" => "preparing the new installation",
            "install-desktop" => "installing Desktop",
            "cleanup-desktop" => "cleaning up Desktop",
            "known-folders" | "find-winget" | "check-webview2" => "checking prerequisites",
            _ => continue,
        };
        match outcome {
            "timeout" if matches!(seconds, "60" | "90" | "300") => {
                return format!(
                    "PowerShell timed out after {seconds} seconds while {step} ({operation}). "
                );
            }
            "failed" => return format!("PowerShell failed while {step} ({operation}). "),
            _ => continue,
        }
    }
    if detail.contains("Could not run powershell.exe (ETIMEDOUT)") {
        return "PowerShell timed out during Windows setup. ".into();
    }
    String::new()
}

fn installer_error(output: &Output) -> Error {
    let detail = String::from_utf8_lossy(&output.stderr);
    let stage = detail
        .lines()
        .rev()
        .find_map(update_stage)
        .map(|name| format!("Last step: {name}. "))
        .unwrap_or_default();
    let step = powershell_failure(&detail);
    let mentions = |markers: &[&str]| markers.iter().any(|marker| detail.contains(marker));
    if mentions(&[
        "Recovery is unconfirmed",
        "recovery unconfirmed",
        "activation or recovery",
        "may need to be restored",
        "Do not retry automatically",
    ]) {
        let reason = if mentions(&[
            "without a readable owner",
            "Could not confirm the setup lock owner",
        ]) {
            "Windows could not identify the previous installer. "
        } else if detail.contains("installation receipt is missing") {
            "The installation receipt is missing. "
        } else if mentions(&[
            "interrupted update backup",
            "backup receipt",
            "registry backup",
            "The backup ",
        ]) {
            "The update backup is missing, incomplete or inconsistent. "
        } else if detail.contains("does not match the pinned release") {
            "The replacement differs from the pinned release. "
        } else if mentions(&["does not match this release", "SHA-256 mismatch"]) {
            "The installed files do not match the recorded checksums. "
        } else if mentions(&[
            "version mismatch",
            "version probe failed",
            "known release installation",
        ]) {
            "The installed components could not be verified as one release. "
        } else if mentions(&[
            "Desktop registry",
            "Desktop uninstall receipt",
            "Desktop path or per-user receipt",
        ]) {
            "The Desktop installation or registration is incomplete or changed. "
        } else if detail.contains("replacement Daemon has not confirmed") {
            "The new Daemon is not responding. Check 'sairn runtime info --json'. "
        } else if detail.contains("original Daemon shutdown") {
            "Windows did not confirm that the old Daemon stopped. "
        } else if detail.contains("Runtime restore path is occupied") {
            "Another installation occupies the Runtime folder. "
        } else if detail.contains("Worker does not belong") {
            "A Worker is not owned by the expected Daemon. "
        } else if detail.contains("Close other SAIRN CLI processes") {
            "Another SAIRN command is still running. Let it finish. "
        } else if mentions(&["not the installed SAIRN CLI", "waiting SAIRN CLI"]) {
            "The calling CLI could not be verified. Check 'where.exe sairn'. "
        } else if detail.contains("lock changed") {
            "Another process changed the setup lock. "
        } else {
            ""
        };
        return Error::new(
            7,
            "update_recovery_unconfirmed",
            format!(
                "{stage}{step}{reason}Recovery could not be verified. Keep the installer backups and any setup lock. Do not retry automatically."
            ),
        );
    }
    let message = if mentions(&["previous install restored", "Previous suite verified"]) {
        "The replacement failed. The installer verified the previous suite."
    } else if mentions(&["Quit SAIRN Desktop", "Desktop did not quit"]) {
        "Quit SAIRN Desktop completely (on Windows, use Quit SAIRN in the tray), then retry."
    } else if detail.contains("Close other SAIRN CLI processes") {
        "Another SAIRN command is still running. Let it finish before updating."
    } else if detail.contains("Another SAIRN setup is running") {
        "Another SAIRN installation is in progress. Wait for it to finish before updating."
    } else if mentions(&[
        "not the installed SAIRN CLI",
        "different sairn on PATH",
        "Could not confirm the waiting SAIRN CLI",
    ]) {
        "Could not verify the installed SAIRN CLI. Run 'where.exe sairn' and check that the per-user SAIRN installation comes first on PATH."
    } else if detail.contains("No SAIRN installation receipt") {
        "No SAIRN installation receipt was found for this user. Check the original installation with sairn-init; no fresh setup was started."
    } else if mentions(&[
        "sairn resolves to a different installation",
        "CLI did not resolve to ~/.local/bin",
    ]) {
        "The sairn on PATH belongs to another installation. Check 'command -v sairn' in your login shell."
    } else if mentions(&[
        "no running Runtime or existing state",
        "unrecognized installation",
    ]) {
        "No verified SAIRN installation was found for this user. Check the original installation before running setup."
    } else if mentions(&["custom Runtime state directory", "Existing AGENT_SOCIAL_"]) {
        "The installer cannot update a customized SAIRN environment. Use the standard per-user installation."
    } else if detail.contains("Command Line Tools") {
        "Finish installing Apple's Command Line Tools, then retry."
    } else if detail.contains("Git for Windows") {
        "Verify or repair Git for Windows before updating SAIRN."
    } else if detail.contains("WebView2 Runtime") {
        "Verify or repair the WebView2 Runtime before updating SAIRN."
    } else if mentions(&["SHA-256 mismatch", "size mismatch"]) {
        "The downloaded package did not match the published size or checksum. Do not install it manually."
    } else if mentions(&[
        "download failed",
        "Could not download",
        "No usable pinned release",
    ]) {
        "Could not download or verify the pinned SAIRN release. Check your connection and package availability."
    } else if mentions(&["security policy", "policy restricts", "no policy bypass"]) {
        "The operating system blocked the update. Use the approved installation method without changing security policy."
    } else {
        "The installer could not confirm the update. Check 'sairn --version' and 'sairn runtime info --json' before retrying."
    };
    Error::new(
        1,
        "update_failed",
        format!("{stage}{step}{message} (Installer {})", output.status),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_progress_accepts_only_the_fixed_protocol() {
        for line in [
            "download=Runtime source=R2 progress=100 hidden",
            "download=private source=R2 progress=0",
            "download=Jcode source=https://private progress=10",
            "download=Desktop source=GitHub progress=101",
            "download=Desktop source=GitHub progress=+25",
            "download=Desktop source=R2 progress=2\x1b[1A",
            "download=Desktop source=R2 progress=",
            "download=Desktop source=R2 progress=unknown",
        ] {
            assert!(progress_event(&format!("SAIRN_UPDATE {line}")).is_none());
        }
        assert!(progress_event("SAIRN_UPDATE download=Jcode source=R2 progress=100").is_some());
    }

    #[test]
    fn download_progress_redraws_only_in_a_terminal_and_ends_before_next_stage() {
        let render = |terminal| {
            let (sender, receiver) = mpsc::channel();
            for percent in ["0", "50", "51", "100"] {
                let line =
                    format!("SAIRN_UPDATE download=Desktop source=GitHub progress={percent}");
                sender.send(progress_event(&line).unwrap()).unwrap();
            }
            sender
                .send(progress_event("SAIRN_UPDATE stage=preflight").unwrap())
                .unwrap();
            drop(sender);
            let mut text = Vec::new();
            show_progress(receiver, &mut text, terminal, Duration::from_secs(20));
            String::from_utf8(text).unwrap()
        };
        let terminal = render(true);
        assert!(terminal.contains("Desktop [GitHub] [##########----------]  50%\r"));
        assert!(terminal.contains("100%\nChecking running programs"));
        let plain = render(false);
        assert!(!plain.contains('\r'));
        assert!(plain.contains("50%") && !plain.contains("51%"));
        assert!(plain.contains("100%\nChecking running programs"));
    }

    #[test]
    fn download_progress_failure_erases_the_entire_bar() {
        let (sender, receiver) = mpsc::channel();
        for value in ["52", "failed"] {
            let event = format!("SAIRN_UPDATE download=Runtime source=R2 progress={value}");
            sender.send(progress_event(&event).unwrap()).unwrap();
        }
        drop(sender);
        let mut text = Vec::new();
        show_progress(receiver, &mut text, true, Duration::from_secs(20));
        let output = String::from_utf8(text).unwrap();
        let (bar, failure) = output.trim_end_matches('\n').split_once('\r').unwrap();
        assert_eq!(failure.trim_end(), "Runtime [R2] failed");
        assert_eq!(bar.len(), failure.len());
    }

    #[test]
    fn download_progress_hidden_ticks_do_not_postpone_heartbeat() {
        let (sender, receiver) = mpsc::channel();
        let writer = thread::spawn(move || {
            for percent in 0..20 {
                let line = format!("SAIRN_UPDATE download=Runtime source=R2 progress={percent}");
                sender.send(progress_event(&line).unwrap()).unwrap();
                thread::sleep(Duration::from_millis(10));
            }
        });
        let mut text = Vec::new();
        show_progress(receiver, &mut text, false, Duration::from_millis(80));
        writer.join().unwrap();
        let output = String::from_utf8(text).unwrap();
        assert!(output.contains("s elapsed)"), "{output}");
    }

    #[test]
    fn reports_only_known_recovery_stages_and_reasons() {
        assert_eq!(update_stage("SAIRN_UPDATE stage=private"), None);
        assert_eq!(update_stage("SAIRN_UPDATE stage=download private"), None);
        let error = installer_error(&Output {
            status: Default::default(),
            stdout: Vec::new(),
            stderr: b"SAIRN_UPDATE stage=verify-owner\r\nSAIRN_UPDATE stage=verify-files\r\nSAIRN_UPDATE stage=private\nRecovery is unconfirmed: The installed agent-social-worker.exe does not match this release; private".to_vec(),
        });
        let report = serde_json::to_value(error).unwrap();
        assert_eq!(report["code"], "update_recovery_unconfirmed");
        let message = report["message"].as_str().unwrap();
        assert!(message.contains("Verifying the installed files"));
        assert!(message.contains("checksums"));
        assert!(!message.contains("private"));
    }

    #[test]
    fn verified_recovery_is_reported_without_installation_details() {
        let mut output = Output {
            status: Default::default(),
            stdout: serde_json::to_vec(&json!({
                "Status":"verified", "PreviousVersion":"0.3.7", "Version":"0.3.7",
                "UpdateCheck":"already-current", "SkillRefresh":"confirmed",
                "Recovery":"verified-existing", "Backup":"private"
            }))
            .unwrap(),
            stderr: b"SAIRN_UPDATE stage=verify-files\nprivate".to_vec(),
        };
        let style = Style {
            json: true,
            prompt: false,
        };
        let Reply::Json(report) = update_result(output.clone(), style).unwrap() else {
            panic!()
        };
        assert_eq!(report["recovery"], "verified-existing");
        assert!(!report.to_string().contains("private"));
        let mut body: Value = serde_json::from_slice(&output.stdout).unwrap();
        body["Recovery"] = json!("unconfirmed");
        output.stdout = serde_json::to_vec(&body).unwrap();
        let error = update_result(output, style).err().unwrap();
        assert_eq!(
            serde_json::to_value(error).unwrap()["code"],
            "update_unconfirmed"
        );
    }

    #[test]
    fn recovery_errors_explain_the_blocker_but_never_echo_paths() {
        for (detail, reason) in [
            (
                "The interrupted update backup is incomplete or inconsistent.",
                "update backup",
            ),
            (
                "The replacement Daemon has not confirmed activation over private IPC.",
                "sairn runtime info",
            ),
            ("The previous Desktop registry changed.", "registration"),
            (
                "The replacement does not match the pinned release.",
                "pinned release",
            ),
            (
                "Could not confirm the setup lock owner.",
                "previous installer",
            ),
        ] {
            let error = installer_error(&Output {
                status: Default::default(),
                stdout: Vec::new(),
                stderr: format!("Recovery is unconfirmed: {detail} C:\\private\\logs").into_bytes(),
            });
            let report = serde_json::to_value(error).unwrap();
            assert_eq!(report["code"], "update_recovery_unconfirmed");
            let message = report["message"].as_str().unwrap();
            assert!(message.contains(reason), "{message}");
            assert!(!message.contains("private"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn live_progress_drains_both_pipes_and_preserves_the_result() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "head -c 262144 /dev/zero; printf 'SAIRN_UPDATE stage=download\\n' >&2; head -c 262144 /dev/zero >&2"]);
        let output = run_installer(&mut command, true).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 262144);
        assert_eq!(
            output.stderr.len(),
            262144 + b"SAIRN_UPDATE stage=download\n".len()
        );
    }

    #[test]
    fn reports_the_powershell_step_without_losing_recovery_instructions() {
        for (step, reminder, reason, code) in [
            (
                "start-daemon",
                "Recovery is unconfirmed",
                "Do not retry",
                "update_recovery_unconfirmed",
            ),
            ("read-path", "", "sairn runtime info", "update_failed"),
            (
                "desktop-owner",
                "Previous suite verified",
                "verified the previous suite",
                "update_failed",
            ),
        ] {
            let error = installer_error(&Output {
                status: Default::default(),
                stdout: Vec::new(),
                stderr: format!("private log\r\nSAIRN_POWERSHELL operation={step} result=timeout timeout_seconds=60\r\nWindows setup stopped: Could not run powershell.exe (ETIMEDOUT). {reminder}").into_bytes(),
            });
            let report = serde_json::to_value(error).unwrap();
            assert_eq!(report["code"], code);
            let message = report["message"].as_str().unwrap();
            for expected in [step, "60 seconds", reason] {
                assert!(message.contains(expected), "{message}");
            }
            assert!(!message.contains("private"));
        }
        let error = installer_error(&Output {
            status: Default::default(),
            stdout: Vec::new(),
            stderr: b"SAIRN_POWERSHELL operation=secret result=timeout timeout_seconds=60\nSAIRN_POWERSHELL operation=start-daemon result=failed timeout_seconds=secret".to_vec(),
        });
        assert!(!serde_json::to_string(&error).unwrap().contains("secret"));
    }

    #[test]
    fn reports_copy_mismatches_without_repeating_installer_output() {
        for (fields, reason) in [
            (json!({"Reason":"copy-source"}), "Claude Code"),
            (
                json!({"Reason":"copy-source","Agent":"claude-code","Skill":"sairn-init"}),
                ".claude/skills/sairn-init",
            ),
            (
                json!({"Reason":"copy-source","Agent":"codex","Skill":"sairn"}),
                ".agents/skills/sairn",
            ),
            (
                json!({"Reason":"copy-source","Agent":"codex","Skill":"../secret"}),
                "Claude Code",
            ),
            (
                json!({"Reason":"copy-reference"}),
                "official SAIRN Skill source",
            ),
            (
                json!({"Reason":"copy-lock","Agent":"claude-code","Skill":"sairn-init"}),
                ".claude/skills/sairn-init against its Skill lock",
            ),
            (
                json!({"Reason":"copy-lock","Agent":"codex","Skill":"sairn"}),
                ".agents/skills/sairn against its Skill lock",
            ),
            (
                json!({"Reason":"copy-lock","Agent":"codex","Skill":"../secret"}),
                "Skill lock",
            ),
            (json!({"Agent":"claude-code"}), "Claude Code"),
            (json!({"Agent":"codex"}), ".agents"),
            (
                json!({"LocalPinVersion":"0.2.66","RemoteVersion":"0.2.67"}),
                "0.2.66",
            ),
            (
                json!({"LocalPinVersion":"0.2.66","RemoteVersion":"0.2.67","Pinned":true}),
                "branch or tag",
            ),
            (
                json!({"LocalPinVersion":"secret","RemoteVersion":"0.2.67"}),
                "failed to refresh",
            ),
        ] {
            let mut body = fields;
            body["Status"] = json!("skill-refresh-failed");
            body["Command"] = json!("secret");
            let output = Output {
                status: Default::default(),
                stdout: serde_json::to_vec(&body).unwrap(),
                stderr: b"secret".to_vec(),
            };
            let style = Style {
                json: true,
                prompt: false,
            };
            let error = update_result(output, style).err().unwrap();
            let report = serde_json::to_string(&error).unwrap();
            assert!(report.contains(reason), "{report}");
            assert!(!report.contains("secret"));
        }
    }

    fn stale_skill_message(mut body: Value) -> String {
        body["Status"] = json!("skill-refresh-failed");
        body["LocalPinVersion"] = json!("0.3.15");
        body["RemoteVersion"] = json!("0.3.16");
        body["Directory"] = json!(r"C:\private\project");
        body["Command"] = json!("npx.cmd skills add private");
        body["Ref"] = json!("private-branch");
        body["Detail"] = json!("private detail");
        let output = Output {
            status: Default::default(),
            stdout: serde_json::to_vec(&body).unwrap(),
            stderr: b"private".to_vec(),
        };
        let style = Style {
            json: true,
            prompt: false,
        };
        let error = update_result(output, style).err().unwrap();
        assert_eq!(error.exit, 7);
        let report = serde_json::to_value(error).unwrap();
        assert_eq!(report["code"], "skill_refresh_failed");
        let message = report["message"].as_str().unwrap();
        assert!(message.contains("0.3.15") && message.contains("0.3.16"));
        assert!(!message.contains("private"));
        message.to_owned()
    }

    #[test]
    fn stale_pins_explain_the_lock_and_how_to_choose_the_default_branch() {
        for mut fields in [
            json!({"Scope":"project","Agent":"codex"}),
            json!({"Scope":"global","Agent":"claude-code"}),
            json!({"Scope":"private"}),
            json!({}),
        ] {
            fields["Pinned"] = json!(true);
            let message = stale_skill_message(fields.clone());
            for expected in [
                "branch or tag",
                "lock",
                "skills update",
                "preserves",
                "default branch",
                "skills add",
                "agentofreef/sairn-skill",
                "only the previously installed Skills",
                "same scope",
                "Windows setup guide",
            ] {
                assert!(message.contains(expected), "{message}");
            }
            assert_eq!(
                message.contains("skills-lock.json"),
                fields["Scope"] == "project"
            );
            assert_eq!(
                message.contains(".agents/.skill-lock.json"),
                fields["Scope"] == "global"
            );
            assert!(!message.contains("Claude"));
        }
    }

    #[test]
    fn stale_copy_repair_requires_an_explicitly_unpinned_claude_copy() {
        for fields in [
            json!({}),
            json!({"Pinned":false}),
            json!({"Pinned":false,"Scope":"project","Agent":"codex"}),
            json!({"Pinned":false,"Agent":"private"}),
            json!({"Agent":"claude-code"}),
            json!({"Pinned":"false","Agent":"claude-code"}),
        ] {
            let message = stale_skill_message(fields);
            assert!(!message.contains("Claude"), "{message}");
            assert!(!message.contains("skills add"), "{message}");
        }
        let message = stale_skill_message(json!({"Pinned":false,"Agent":"claude-code"}));
        assert!(message.contains("Repair an older Claude Code copy"));
        assert!(message.contains("Windows setup guide"));
    }

    #[test]
    fn failures_report_blockers_without_disclosing_installer_logs() {
        for (detail, reason) in [
            (
                "Close other SAIRN CLI processes",
                "command is still running",
            ),
            ("Quit SAIRN Desktop from the tray", "Quit SAIRN Desktop"),
            ("This is not the installed SAIRN CLI", "where.exe sairn"),
            ("A different sairn on PATH", "where.exe sairn"),
            ("No SAIRN installation receipt", "installation receipt"),
            ("Could not download package: SHA-256 mismatch", "checksum"),
            ("previous install restored", "verified the previous suite"),
            (
                "Quit SAIRN Desktop. Recovery is unconfirmed",
                "Do not retry",
            ),
            ("Runtime handoff or recovery unconfirmed", "Do not retry"),
            (
                "The setup lock changed while checking its owner. Do not retry automatically.",
                "Do not retry",
            ),
        ] {
            let error = installer_error(&Output {
                status: Default::default(),
                stdout: Vec::new(),
                stderr: format!("sensitive log {detail}").into_bytes(),
            });
            let report = serde_json::to_string(&error).unwrap();
            assert!(report.contains(reason), "{report}");
            assert!(!report.contains("sensitive"));
        }
    }

    #[test]
    fn compares_the_published_pin_numerically_for_this_target() {
        let style = Style {
            json: true,
            prompt: false,
        };
        let mut pin: Value = serde_json::from_str(include_str!(
            "../../../skills/sairn-init/scripts/release-pin.json"
        ))
        .unwrap();
        for (version, status) in [
            ("0.0.0", "installed-newer"),
            (VERSION, "already-current"),
            ("100.1.0", "update-available"),
        ] {
            pin["version"] = json!(version);
            pin["bases"] = json!([
                format!("https://social.foundry-router.online/release/{version}/"),
                format!(
                    "https://github.com/agentofreef/sairn-skill/releases/download/runtime-v{version}/"
                ),
            ]);
            let result = check_result(&serde_json::to_vec(&pin).unwrap(), style)
                .unwrap()
                .into_json()
                .unwrap();
            assert_eq!(
                result,
                json!({"status":status, "version":VERSION, "pinned_version":version})
            );
        }
        assert!(version_key("0.2.10") > version_key("0.2.9"));
        for bad in [
            "",
            "+1.2.3",
            "1.02.3",
            "1.2",
            "1.2.3.4",
            "1.2.3-dev",
            "1.2.3\n",
        ] {
            pin["version"] = json!(bad);
            assert!(check_result(&serde_json::to_vec(&pin).unwrap(), style).is_err());
        }
        assert!(check_result(br#"{"version":"1.2.3","targets":{}}"#, style).is_err());
        assert!(check_result(b"not a pin", style).is_err());
    }

    #[test]
    fn check_rejects_incomplete_or_invalid_release_metadata() {
        let style = Style {
            json: true,
            prompt: false,
        };
        let pin: Value = serde_json::from_str(include_str!(
            "../../../skills/sairn-init/scripts/release-pin.json"
        ))
        .unwrap();
        let rejects = |bad: &Value| {
            assert!(check_result(&serde_json::to_vec(bad).unwrap(), style).is_err());
        };
        for (field, value) in [
            ("schema", json!(2)),
            ("bases", json!([])),
            ("macosTeamId", json!("wrong")),
        ] {
            let mut bad = pin.clone();
            bad[field] = value;
            rejects(&bad);
        }
        for (target, suite) in pin["targets"].as_object().unwrap() {
            assert!(valid_suite(target, suite));
            if target.starts_with("windows-") {
                for key in [
                    "uninstallKey",
                    "appSha256",
                    "uninstallerSha256",
                    "noticeSha256",
                ] {
                    let mut bad = suite.clone();
                    bad["desktop"][key] = Value::Null;
                    assert!(!valid_suite(target, &bad));
                }
            }
        }
        for (path, value) in [
            ("/runtime", json!({})),
            ("/desktop", json!({})),
            ("/runtime/name", json!("other.zip")),
            ("/desktop/sha256", json!("F".repeat(64))),
            ("/runtime/sha256", json!("deadbeef")),
            ("/desktop/size", json!(0)),
            ("/runtime/size", json!(268435457)),
        ] {
            let mut bad = pin.clone();
            for suite in bad["targets"].as_object_mut().unwrap().values_mut() {
                *suite.pointer_mut(path).unwrap() = value.clone();
            }
            rejects(&bad);
        }
    }
}
