use crate::{
    output::{Error, Reply, Result, Style},
    transport::{AUTH_DEVICE_TOKEN, Call, Daemon, Scope, Wire, human_id},
};
use agent_social_local_ipc as ipc;
use chrono::{DateTime, Utc};
use hyper::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::{self, Write},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout_at};

#[derive(Deserialize)]
struct Grant {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

#[derive(Deserialize)]
struct DeviceSession {
    token: String,
    expires_at: DateTime<Utc>,
    user: HumanProfile,
}

#[derive(Deserialize, Serialize)]
struct HumanProfile {
    id: String,
    display_name: String,
    email: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
}

impl Grant {
    fn valid(&self) -> bool {
        let code = self.user_code.as_bytes();
        valid_token(&self.device_code, "as_d_")
            && code.len() == 9
            && code[4] == b'-'
            && code[..4]
                .iter()
                .chain(&code[5..])
                .all(|byte| byte.is_ascii_uppercase() || (b'2'..=b'7').contains(byte))
            && self.verification_uri.len() <= 2048
            && self
                .verification_uri
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b'%')
            && !self.verification_uri.contains(&self.device_code)
            && ipc::normalize_base(&self.verification_uri).is_some()
            && (1..=480).contains(&self.expires_in)
            && (1..=self.expires_in).contains(&self.interval)
    }
}

fn valid_token(token: &str, prefix: &str) -> bool {
    token.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == 43
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    })
}

pub(crate) async fn run(
    daemon: &mut Daemon,
    scope: &Scope,
    mut start: Call,
    style: Style,
) -> Result<Reply> {
    let storage_error = || {
        Error::new(
            1,
            "session_storage_error",
            "Could not use the private human-session store.",
        )
    };
    let changed = || {
        Error::new(
            3,
            "session_changed",
            "The saved human session changed during login. It was not replaced.",
        )
    };
    let expired = || {
        Error::new(
            8,
            "device_code_expired",
            concat!(
                "Device authorization expired. Run '",
                env!("CARGO_BIN_NAME"),
                " auth login' again."
            ),
        )
    };
    let sessions = ipc::Sessions::current().ok_or_else(storage_error)?;
    let (revision, _) = sessions.inspect(&scope.base).map_err(|_| storage_error())?;
    start.body = b"{}".to_vec();
    let started = Instant::now();
    let grant: Grant = daemon
        .request(scope, start)
        .await
        .map_err(|_| Error::unconfirmed())?
        .into_device()?;
    if !grant.valid() {
        return Err(Error::invalid_response());
    }
    let deadline = started + Duration::from_secs(grant.expires_in);
    let mut interval = Duration::from_secs(grant.interval);
    let mut stderr = io::stderr().lock();
    let printed = if style.json {
        writeln!(
            stderr,
            "{}",
            json!({"challenge":{"verification_uri":grant.verification_uri,"user_code":grant.user_code}})
        )
    } else {
        writeln!(
            stderr,
            "Open {} in your browser and enter code {}.",
            grant.verification_uri, grant.user_code
        )
    };
    printed.and_then(|()| stderr.flush()).map_err(|_| {
        Error::new(
            1,
            "output_error",
            "Could not show the browser approval code.",
        )
    })?;
    drop(stderr);
    #[cfg(windows)]
    if !style.json {
        let _ = ipc::open_browser(&grant.verification_uri);
    }
    let DeviceSession {
        token,
        expires_at,
        user,
    } = loop {
        timeout_at(deadline, sleep(interval))
            .await
            .map_err(|_| expired())?;
        if sessions
            .revision(&scope.base)
            .map_err(|_| storage_error())?
            != revision
        {
            return Err(changed());
        }
        if Instant::now() >= deadline {
            return Err(expired());
        }
        let mut exchange = Call::new(Method::POST, AUTH_DEVICE_TOKEN, Wire::Json);
        exchange.body = json!({"device_code":grant.device_code})
            .to_string()
            .into_bytes();
        match timeout_at(deadline, daemon.request(scope, exchange)).await {
            Ok(Ok(reply)) => break reply.into_device()?,
            Ok(Err(error))
                if error.is_remote(StatusCode::PRECONDITION_REQUIRED, "authorization_pending") => {}
            Ok(Err(error)) if error.is_remote(StatusCode::BAD_REQUEST, "invalid_device_code") => {
                return Err(expired());
            }
            Ok(Err(error)) if error.is_remote(StatusCode::TOO_MANY_REQUESTS, "slow_down") => {
                let Some(seconds) = error.retry_after_seconds else {
                    return Err(Error::unconfirmed());
                };
                if seconds >= grant.expires_in {
                    return Err(expired());
                }
                interval = interval.max(Duration::from_secs(seconds));
            }
            _ => return Err(Error::unconfirmed()),
        }
    };
    if !valid_token(&token, "as_h_")
        || expires_at <= Utc::now()
        || !human_id(&user.id)
        || user.display_name.trim().is_empty()
        || user.email.trim().is_empty()
        || user.status != "active"
    {
        return Err(Error::invalid_response());
    }
    let session = ipc::Session { token, expires_at };
    if !sessions
        .write_if_revision(&scope.base, &session, &revision)
        .map_err(|_| storage_error())?
    {
        return Err(changed());
    }
    let mut reply = Reply::Json(json!({"user":user,"expires_at":session.expires_at}));
    reply.redact(Some(&grant.device_code));
    reply.redact(Some(&session.token));
    Ok(reply)
}
