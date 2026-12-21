#[path = "worker_impl/codex.rs"]
mod codex;
#[path = "worker_impl/enroll.rs"]
mod enroll;
#[path = "worker_impl/fixture.rs"]
mod fixture;
#[path = "worker_impl/inbox.rs"]
mod inbox;
#[path = "worker_impl/jcode.rs"]
mod jcode;
#[path = "worker_impl/journal.rs"]
mod journal;
#[path = "worker_impl/lifecycle.rs"]
mod lifecycle;
#[path = "worker_impl/local.rs"]
mod local;
#[path = "worker_impl/management.rs"]
mod management;
#[path = "worker_impl/project.rs"]
mod project;
#[path = "worker_impl/registry.rs"]
mod registry;
#[path = "worker_impl/repository.rs"]
mod repository;
#[path = "worker_impl/state.rs"]
mod state;
#[path = "worker_impl/turn.rs"]
mod turn;
#[path = "../worker_remote.rs"]
mod worker_remote;
#[path = "../worker_worktree.rs"]
mod worker_worktree;

use management::{BODY_LIMIT, SetError};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};

#[cfg(unix)]
fn pipe(input: bool) -> bool {
    let (descriptor, access) = if input {
        (libc::STDIN_FILENO, libc::O_RDONLY)
    } else {
        (libc::STDOUT_FILENO, libc::O_WRONLY)
    };
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    unsafe {
        if libc::fstat(descriptor, info.as_mut_ptr()) != 0 {
            return false;
        }
        let info = info.assume_init();
        let flags = libc::fcntl(descriptor, libc::F_GETFL);
        info.st_mode & libc::S_IFMT == libc::S_IFIFO
            && info.st_nlink == 0
            && info.st_uid == libc::geteuid()
            && flags >= 0
            && flags & libc::O_ACCMODE == access
    }
}

#[cfg(windows)]
use agent_social_local_ipc::windows::valid_stdio_pipe as pipe;

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    ExitCode::from(run(&arguments))
}

fn run(arguments: &[std::ffi::OsString]) -> u8 {
    #[cfg(all(windows, target_pointer_width = "64", feature = "native-worker"))]
    if matches!(arguments, [flag, command] if flag == "-c" && command == "sairn-jcode-exec") {
        return u8::from(jcode::bridge().is_err());
    }
    let release = env!("CARGO_BIN_NAME") == "agent-social-worker";
    if matches!(arguments, [flag] if flag == "--version") {
        println!(
            "{} {}{}",
            env!("CARGO_BIN_NAME"),
            env!("CARGO_PKG_VERSION"),
            if release { "" } else { "-preview.2" }
        );
        return 0;
    }
    let [directory, command, rest @ ..] = arguments else {
        return 1;
    };
    let directory = Path::new(directory);
    let stdout = io::stdout();
    let mut output = stdout.lock();
    match (command.to_str(), rest) {
        (Some("rehearse" | "run"), [base, connection])
            if (!release || command == "run") && pipe(true) =>
        {
            match (base.to_str(), connection.to_str()) {
                (Some(base), Some(connection)) => {
                    match fixture::run(directory, base, connection, command == "run", release) {
                        Ok(()) => 0,
                        Err(error) => {
                            eprintln!("Worker stopped: {error}");
                            1
                        }
                    }
                }
                _ => 2,
            }
        }
        (Some("roster"), args) if pipe(false) => {
            let report = match args {
                [] => registry::roster(directory),
                [base, owner] => {
                    let (Some(base), Some(owner)) = (base.to_str(), owner.to_str()) else {
                        return 2;
                    };
                    if !fixture::supports_base(base, release) || !registry::valid_id(owner, "usr_")
                    {
                        return 2;
                    }
                    registry::roster_for(directory, Some((base, owner)))
                }
                _ => return 2,
            };
            let Some(data) = report
                .ok()
                .and_then(|value| serde_json::to_vec(&value).ok())
            else {
                return 1;
            };
            if data.len() <= 4 << 20 && output.write_all(&data).is_ok() {
                0
            } else {
                1
            }
        }
        (Some("manage"), [base, owner]) if pipe(true) && pipe(false) => {
            let (Some(base), Some(owner)) = (
                base.to_str()
                    .filter(|base| fixture::supports_base(base, release)),
                owner.to_str(),
            ) else {
                return 2;
            };
            let mut bytes = Vec::new();
            if io::stdin()
                .take((BODY_LIMIT + 1) as u64)
                .read_to_end(&mut bytes)
                .is_err()
            {
                return 1;
            }
            if bytes.len() > BODY_LIMIT {
                return 2;
            }
            let action = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|request| request["action"].as_str().map(str::to_owned));
            let outcome = match action.as_deref() {
                Some("prepare" | "add" | "access") => {
                    enroll::manage(directory, base, owner, &bytes)
                }
                Some("pause" | "resume") => state::State::open(directory)
                    .map_err(|_| SetError::State)
                    .and_then(|state| lifecycle::manage(&state, base, owner, &bytes)),
                _ => Err(SetError::Invalid),
            };
            match outcome {
                Ok(receipt) if serde_json::to_writer(&mut output, &receipt).is_ok() => 0,
                Err(SetError::Enrollment(reason))
                    if serde_json::to_writer(&mut output, &reason).is_ok() =>
                {
                    2
                }
                Err(SetError::Invalid) => 2,
                Err(SetError::Missing) => 3,
                Err(SetError::SessionExpired) => 4,
                Err(SetError::JcodeModelSettingsRequired) => 5,
                Err(SetError::InvalidJcodeEnvFile) => 6,
                Err(SetError::Changed) => 7,
                Err(SetError::Registration(response, rejection)) => {
                    let mut diagnostic = serde_json::json!({"cause":"api_response"});
                    response.describe(&mut diagnostic);
                    if let Some(id) = response.request_id() {
                        diagnostic["request_id"] = serde_json::json!(id);
                    }
                    if let Some(reason) = rejection {
                        diagnostic["rejection"] = serde_json::json!(reason);
                    }
                    let _ = serde_json::to_writer(&mut output, &diagnostic);
                    if rejection.is_some() { 2 } else { 1 }
                }
                Err(SetError::Unconfirmed(cause)) => {
                    let _ = serde_json::to_writer(&mut output, &cause);
                    1
                }
                Err(SetError::State) => {
                    let _ = serde_json::to_writer(
                        &mut output,
                        &agent_social_local_ipc::RegistrationCause::RuntimeStorage,
                    );
                    1
                }
                _ => 1,
            }
        }
        (Some("set" | "detach"), [base, connection]) if pipe(false) => {
            let (Some(base), Some(connection), Ok(state)) = (
                base.to_str(),
                connection.to_str(),
                state::State::open(directory),
            ) else {
                return 1;
            };
            if command == OsStr::new("detach") {
                return if management::detach(&state, base, connection).is_ok() {
                    0
                } else {
                    1
                };
            }
            if !pipe(true) {
                return 1;
            }
            let mut bytes = Vec::new();
            if io::stdin()
                .take((BODY_LIMIT + 1) as u64)
                .read_to_end(&mut bytes)
                .is_err()
            {
                return 1;
            }
            match management::set(&state, base, connection, &bytes) {
                Ok(settings)
                    if serde_json::to_writer(&mut output, &settings).is_ok()
                        && writeln!(output).is_ok() =>
                {
                    0
                }
                Err(SetError::Changed) => {
                    let _ = writeln!(output, "settings_changed");
                    1
                }
                Err(SetError::Invalid) => 2,
                Err(SetError::Missing) => 3,
                _ => 1,
            }
        }
        _ => 1,
    }
}

#[cfg(test)]
mod entry_tests {
    use super::fixture::supports_base;

    #[test]
    fn only_release_admits_canonical_https_saas_origins() {
        assert!(!supports_base("https://social.example.test", false));
        let loopback =
            !cfg!(windows) || cfg!(all(target_pointer_width = "64", feature = "native-worker"));
        assert_eq!(supports_base("https://social.example.test", true), loopback);
        assert_eq!(supports_base("http://127.0.0.1:8888", true), loopback);
        assert_eq!(supports_base("http://127.0.0.1:8888", false), loopback);
        for base in [
            "http://social.example.test",
            "https://social.example.test/api",
            "https://owner@social.example.test",
            "https://social.example.test?other=value",
        ] {
            assert!(!supports_base(base, true));
        }
    }
}
