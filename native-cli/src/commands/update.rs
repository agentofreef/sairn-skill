use crate::output::{Error, Reply, Result, Style};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

pub(super) const HELP: &str =
    "Run as the local desktop user on macOS or Windows, without an Agent token.
No SAIRN sign-in or project is required. Refresh the installed Skills and apply their
verified Agent Kit release. This can restart the Daemon. Quit Desktop from the
Windows tray first. A working Jcode is kept. This is not a fresh install.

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
    let output = command
        .arg(script)
        .arg("--update")
        .current_dir(home)
        .env_remove("SAIRN_SKILL_REFRESHED")
        .env_remove("SAIRN_SKILL_REFRESH_DETAIL")
        .env_remove("BASH_ENV")
        .env_remove("NODE_OPTIONS")
        .env("SAIRN_CLI_UPDATE", "1")
        .output()
        .map_err(|error| {
            Error::new(
                1,
                "updater_unavailable",
                format!("Could not start the SAIRN updater: {error}."),
            )
        })?;
    update_result(output, style)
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
    if style.json {
        Ok(Reply::Json(
            json!({"status": report.update_check, "previous_version": previous, "version": version, "skill_refresh": report.skill_refresh}),
        ))
    } else if confirmed {
        Ok(Reply::Text(format!("{message}\n")))
    } else {
        Ok(Reply::Text(format!(
            "{message}\nCould not confirm the latest published release.\n"
        )))
    }
}

fn installer_error(output: &Output) -> Error {
    let detail = String::from_utf8_lossy(&output.stderr);
    let mentions = |markers: &[&str]| markers.iter().any(|marker| detail.contains(marker));
    if mentions(&[
        "Recovery is unconfirmed",
        "recovery unconfirmed",
        "activation or recovery",
        "may need to be restored",
    ]) {
        return Error::new(
            7,
            "update_recovery_unconfirmed",
            "Recovery could not be verified. Keep the installer backups and any setup lock. Do not retry automatically.",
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
        format!("{message} (Installer {})", output.status),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
