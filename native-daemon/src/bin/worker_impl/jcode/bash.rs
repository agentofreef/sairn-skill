use super::{ManagedProcess, TurnError};
use crate::{codex::darwin::isolated_jcode_bash, jcode::WorkspaceAccess};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

const MAX_BYTES: usize = 64 << 10;
const MAX_MS: u64 = 90_000;

#[cfg(test)]
#[path = "bash_tests.rs"]
mod tests;

pub(crate) struct Shell<'a> {
    pub(crate) binary: &'a str,
    pub(crate) cwd: &'a str,
    pub(crate) access: WorkspaceAccess,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    command: String,
    timeout: Option<u64>,
    #[serde(rename = "description")]
    _description: Option<String>,
    #[serde(default)]
    run_in_background: bool,
}

pub(super) fn definition() -> Value {
    json!({
        "name":"bash",
        "description":"Run a noninteractive foreground Bash command in this session's sandbox. No network or persistent background processes. Timeout in milliseconds (default 30000, maximum 90000).",
        "parameters":{"type":"object","required":["command"],"additionalProperties":false,
            "properties":{
                "command":{"type":"string","minLength":1,"maxLength":MAX_BYTES},
                "timeout":{"type":"integer","minimum":1,"maximum":MAX_MS},
                "description":{"type":"string"}
            }
        }
    })
}

async fn capture(pipe: impl AsyncRead + Unpin) -> Result<String, TurnError> {
    let mut data = Vec::new();
    pipe.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .await
        .map_err(|_| TurnError::Execution)?;
    if data.len() > MAX_BYTES {
        return Err(TurnError::Execution);
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

impl Shell<'_> {
    pub(super) async fn result(
        &self,
        id: &str,
        input: &Value,
        secrets: &[&str],
    ) -> Result<Value, TurnError> {
        let error =
            |message: &str| json!({"type":"tool_result","call_id":id,"output":"","error":message});
        let Ok(input) = serde_json::from_value::<Input>(input.clone()) else {
            return Ok(error(
                "Expected a foreground Bash command and optional timeout in milliseconds",
            ));
        };
        let millis = input.timeout.unwrap_or(30_000);
        if input.command.trim().is_empty()
            || input.command.contains('\0')
            || input.command.len() > MAX_BYTES
            || input.run_in_background
            || !(1..=MAX_MS).contains(&millis)
        {
            return Ok(error(
                "Use a foreground command up to 64 KiB and a timeout of 1–90000 ms",
            ));
        }
        match timeout(
            Duration::from_millis(millis),
            self.run(&input.command, secrets),
        )
        .await
        {
            Err(_) => Ok(error("Bash timed out; the process group was stopped")),
            Ok(Err(TurnError::Execution)) => Ok(error(
                "Bash failed to run or exceeded 64 KiB per output stream",
            )),
            Ok(Err(other)) => Err(other),
            Ok(Ok((status, output))) if status.success() => {
                Ok(json!({"type":"tool_result","call_id":id,"output":output}))
            }
            Ok(Ok((status, output))) => Ok(error(&format!("Bash {status}: {output}"))),
        }
    }

    async fn run(
        &self,
        script: &str,
        secrets: &[&str],
    ) -> Result<(std::process::ExitStatus, String), TurnError> {
        let scratch = tempfile::Builder::new()
            .prefix("sairn-bash-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/private/tmp")
            .map_err(|_| TurnError::Isolation)?;
        let child =
            isolated_jcode_bash(self.binary, self.cwd, scratch.path(), self.access, secrets)?
                .spawn()
                .map_err(|_| TurnError::Isolation)?;
        let pid = child.id().ok_or(TurnError::Isolation)?;
        let mut process = ManagedProcess { child, pid };
        let mut stdin = process.child.stdin.take().ok_or(TurnError::Execution)?;
        let stdout = process.child.stdout.take().ok_or(TurnError::Execution)?;
        let stderr = process.child.stderr.take().ok_or(TurnError::Execution)?;
        let write = async move {
            stdin
                .write_all(script.as_bytes())
                .await
                .map_err(|_| TurnError::Execution)
        };
        let (status, _, mut output, errors) =
            tokio::try_join!(process.finish(), write, capture(stdout), capture(stderr))?;
        output.push_str(&errors);
        Ok((status, output))
    }
}
