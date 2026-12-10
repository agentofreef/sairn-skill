use crate::codex::{Turn, TurnError, TurnResult};
use agent_social_runtime::llm::Provider;
use std::path::Path;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum WorkspaceAccess {
    None,
    Read,
    Full,
}

pub(crate) async fn validate_setup(
    executable: &Path,
    env_file: &Path,
    state_dir: &Path,
    repo: &Path,
    allow_loopback: bool,
) -> Result<(), TurnError> {
    #[cfg(target_os = "macos")]
    {
        let _ = allow_loopback;
        crate::codex::darwin::validate_jcode(executable, env_file, state_dir, repo).await
    }
    #[cfg(all(windows, target_pointer_width = "64", feature = "native-worker"))]
    return windows::validate_setup(executable, env_file, state_dir, repo, allow_loopback).await;
    #[cfg(not(any(
        target_os = "macos",
        all(windows, target_pointer_width = "64", feature = "native-worker")
    )))]
    {
        let _ = (executable, env_file, state_dir, repo, allow_loopback);
        Err(TurnError::Unsupported)
    }
}

pub(crate) struct ProviderSnapshot {
    connection: Provider,
    #[cfg(all(windows, target_pointer_width = "64", feature = "native-worker"))]
    boundary: windows::Boundary,
}

impl ProviderSnapshot {
    pub(crate) fn fingerprint(&self) -> String {
        self.connection.fingerprint()
    }
}

pub(crate) fn prepare_provider(
    file: &Path,
    runtime: &Path,
    repo: &Path,
    workspace: Option<&Path>,
    allow_loopback: bool,
) -> Result<ProviderSnapshot, TurnError> {
    #[cfg(target_os = "macos")]
    return Ok(ProviderSnapshot {
        connection: crate::codex::darwin::resolve_jcode_provider(
            file,
            runtime,
            repo,
            workspace,
            allow_loopback,
        )?,
    });
    #[cfg(all(windows, target_pointer_width = "64", feature = "native-worker"))]
    {
        let boundary = windows::Boundary::open(runtime, repo, workspace)?;
        let connection = boundary.provider(file, allow_loopback)?;
        Ok(ProviderSnapshot {
            connection,
            boundary,
        })
    }
    #[cfg(not(any(
        target_os = "macos",
        all(windows, target_pointer_width = "64", feature = "native-worker")
    )))]
    {
        let _ = (file, runtime, repo, workspace, allow_loopback);
        Err(TurnError::Unsupported)
    }
}

pub(crate) async fn run_prepared(
    turn: Turn<'_>,
    access: WorkspaceAccess,
    state_dir: &Path,
    repo: &Path,
    provider: ProviderSnapshot,
) -> Result<TurnResult, TurnError> {
    #[cfg(target_os = "macos")]
    return crate::codex::darwin::run_jcode(turn, access, state_dir, repo, provider.connection)
        .await;
    #[cfg(all(windows, target_pointer_width = "64", feature = "native-worker"))]
    {
        let _ = (state_dir, repo);
        if access != WorkspaceAccess::None {
            return Err(TurnError::ToolUnavailable);
        }
        windows::run(turn, provider).await
    }
    #[cfg(not(any(
        target_os = "macos",
        all(windows, target_pointer_width = "64", feature = "native-worker")
    )))]
    {
        let _ = (turn, access, state_dir, repo, provider);
        Err(TurnError::Unsupported)
    }
}

#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(windows, target_pointer_width = "64", feature = "native-worker")
    )
))]
async fn run(
    turn: Turn<'_>,
    access: WorkspaceAccess,
    runtime: &Path,
    repo: &Path,
    allow_loopback: bool,
) -> Result<TurnResult, TurnError> {
    let provider = prepare_provider(
        turn.provider_file,
        runtime,
        repo,
        turn.workspace,
        allow_loopback,
    )?;
    run_prepared(turn, access, runtime, repo, provider).await
}

pub(crate) fn session_id(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

#[cfg(target_os = "macos")]
pub(crate) use darwin::*;

#[cfg(any(
    target_os = "macos",
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
#[path = "jcode/chat.rs"]
mod chat;
#[cfg(any(
    all(windows, target_pointer_width = "64", feature = "native-worker"),
    all(test, target_os = "macos"),
))]
#[path = "jcode/prompt_refs.rs"]
mod prompt_refs;
#[cfg(any(
    target_os = "macos",
    all(windows, target_pointer_width = "64", feature = "native-worker")
))]
pub(crate) use chat::Chat;

#[cfg(all(windows, target_pointer_width = "64", feature = "native-worker"))]
#[path = "jcode/windows.rs"]
mod windows;

#[cfg(target_os = "macos")]
#[path = "jcode/bridge.rs"]
pub(crate) mod bridge;

#[cfg(target_os = "macos")]
mod darwin {
    use super::{Path, TurnError, session_id};
    use sha2::{Digest, Sha256};
    use std::{
        fs::{self, OpenOptions},
        io::{Read as _, Write},
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    use tokio::process::Command;

    const PROFILE: &str = "sairn-runtime";
    const STOCK_1_4_MACOS: [&str; 2] = [
        "85b990e267e90a425b328444371be6c0c4501e45078562c2aa2149c7570d966d",
        "46d7e4c0772d7d8c4dc0ff2151f3a6cdd127e525ab300af5a0f9e4001d1f1794",
    ];
    const BUILT_JCODE_SHA256: Option<&str> = option_env!("SAIRN_MACOS_JCODE_SHA256");
    const BINARY_CAP: u64 = 256 << 20;

    pub(crate) async fn verify_stock(path: &Path) -> Result<(), TurnError> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            let invalid = |_| TurnError::JcodeStockRequired;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)
                .map_err(invalid)?;
            let info = file.metadata().map_err(invalid)?;
            if !info.is_file()
                || info.nlink() != 1
                || info.mode() & 0o6022 != 0
                || (info.uid() != 0 && info.uid() != unsafe { libc::geteuid() })
                || info.len() > BINARY_CAP
            {
                return Err(TurnError::JcodeStockRequired);
            }
            let mut digest = Sha256::new();
            let len =
                std::io::copy(&mut file.take(BINARY_CAP + 1), &mut digest).map_err(invalid)?;
            let hex = format!("{:x}", digest.finalize());
            if len == info.len()
                && (BUILT_JCODE_SHA256 == Some(hex.as_str())
                    || STOCK_1_4_MACOS.contains(&hex.as_str()))
            {
                Ok(())
            } else {
                Err(TurnError::JcodeStockRequired)
            }
        })
        .await
        .map_err(|_| TurnError::JcodeStockRequired)?
    }

    pub(crate) fn command_env(command: &mut Command, home: &Path, scratch: &Path, socket: &str) {
        command.args([
            "--no-update",
            "--no-selfdev",
            "--quiet",
            "--provider-profile",
            PROFILE,
            "--socket",
            socket,
        ]);
        command
            .env("JCODE_HOME", home)
            .env("JCODE_RUNTIME_DIR", scratch)
            .env("JCODE_SOCKET", socket)
            .envs([
                ("JCODE_NON_INTERACTIVE", "1"),
                ("JCODE_NO_TELEMETRY", "1"),
                ("JCODE_AUTO_POKE", "0"),
                ("JCODE_DISABLE_CLAUDE_MCP", "1"),
                ("NO_PROXY", "127.0.0.1"),
            ]);
    }

    pub(crate) fn configure(home: &Path, authority: &str, model: &str) -> Result<(), TurnError> {
        let write = || -> std::io::Result<()> {
            let mut file = tempfile::NamedTempFile::new_in(home)?;
            write!(
                file,
                r#"[providers.{PROFILE}]
type = "openai-compatible"
base_url = "http://{authority}/v1"
default_model = "{model}"
auth = "none"
model_catalog = false
provider_routing = false
"#
            )?;
            file.persist(home.join("config.toml"))?;
            Ok(())
        };
        write().map_err(|_| TurnError::InvalidState)
    }

    pub(crate) fn exact_session(home: &Path, id: &str) -> Result<(), TurnError> {
        if !session_id(id) {
            return Err(TurnError::InvalidSession);
        }
        let directory = home.join("sessions");
        if !fs::symlink_metadata(&directory).is_ok_and(|info| info.is_dir()) {
            return Err(TurnError::InvalidSession);
        }
        let snapshot = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(directory.join(format!("{id}.json")))
            .and_then(|file| file.metadata());
        if !snapshot.is_ok_and(|info| {
            info.is_file() && info.nlink() == 1 && info.uid() == unsafe { libc::geteuid() }
        }) {
            return Err(TurnError::InvalidSession);
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "jcode/tests.rs"]
mod tests;
