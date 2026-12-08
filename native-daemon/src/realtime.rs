use crate::Profile;
use agent_social_local_ipc as ipc;
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

#[derive(Deserialize)]
struct Ticket {
    url: String,
    token: String,
    channel: String,
    expires_at: DateTime<Utc>,
}

enum Frame {
    Connected,
    Wake,
    Ping,
    Ignore,
    End,
}

fn frame(value: &Value) -> Frame {
    if value["id"] == 1 && value["connect"].is_object() {
        Frame::Connected
    } else if value["id"] == 1 && value["error"].is_object()
        || value["push"]["disconnect"].is_object()
    {
        Frame::End
    } else if value["push"]["pub"].is_object() {
        Frame::Wake
    } else if value.as_object().is_some_and(serde_json::Map::is_empty) {
        Frame::Ping
    } else {
        Frame::Ignore
    }
}

fn trusted_url(raw: &str, base: &str) -> bool {
    let Some((scheme, target)) = raw.split_once("://") else {
        return false;
    };
    match scheme {
        "wss" => ipc::normalize_base(&format!("https://{target}")).is_some(),
        "ws" if base.starts_with("http://") => {
            ipc::normalize_base(&format!("http://{target}")).is_some()
        }
        _ => false,
    }
}

async fn ticket(remote: &reqwest::Client, profile: &Profile) -> Option<Ticket> {
    let path = if profile.actor == "human" {
        "/v1/mobile/realtime/token"
    } else {
        "/v1/realtime/token"
    };
    let mut response = remote
        .get(format!("{}{path}", profile.base))
        .timeout(Duration::from_secs(5))
        .header(ipc::EXPECT_ACTOR, profile.actor)
        .bearer_auth(&profile.token)
        .send()
        .await
        .ok()?;
    if response.status() != reqwest::StatusCode::OK
        || response
            .headers()
            .get_all(ipc::ACTOR)
            .iter()
            .ne([profile.actor])
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > 8192 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let ticket: Ticket = serde_json::from_slice(&bytes).ok()?;
    if ticket.token.is_empty()
        || ticket.token == profile.token
        || !trusted_url(&ticket.url, &profile.base)
        || ticket.expires_at <= Utc::now()
        || !ticket.channel.starts_with(if profile.actor == "human" {
            "user:usr_"
        } else {
            "agent:agtc_"
        })
    {
        return None;
    }
    Some(ticket)
}

pub(crate) async fn listen(remote: &reqwest::Client, profile: &Profile, wake: impl Fn()) {
    loop {
        if let Some(ticket) = ticket(remote, profile).await {
            let remaining = (ticket.expires_at - Utc::now())
                .to_std()
                .unwrap_or_default()
                .min(Duration::from_secs(120));
            let _ = timeout(remaining, connection(ticket, &wake)).await;
        }
        sleep(Duration::from_secs(10)).await;
    }
}

async fn connection(ticket: Ticket, wake: &impl Fn()) -> Option<()> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(64 * 1024))
        .max_frame_size(Some(64 * 1024));
    let (mut socket, _) = timeout(
        Duration::from_secs(5),
        connect_async_with_config(ticket.url, Some(config), true),
    )
    .await
    .ok()?
    .ok()?;
    socket
        .send(Message::Text(
            json!({"id":1,"connect":{"token":ticket.token}})
                .to_string()
                .into(),
        ))
        .await
        .ok()?;
    let mut connected = false;
    while let Some(Ok(message)) = socket.next().await {
        match message {
            Message::Text(text) => {
                for line in text.lines() {
                    let Ok(value) = serde_json::from_str(line) else {
                        continue;
                    };
                    match frame(&value) {
                        Frame::Connected => {
                            connected = true;
                            wake();
                        }
                        Frame::Wake if connected => wake(),
                        Frame::Ping => socket.send(Message::Text("{}".into())).await.ok()?,
                        Frame::End => return None,
                        _ => {}
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_positionless_hints_can_wake_the_daemon_and_cleartext_stays_local() {
        assert!(matches!(
            frame(&json!({"push":{"pub":{"data":{"message":"do not use"}}}})),
            Frame::Wake
        ));
        assert!(matches!(
            frame(&json!({"push":{"message":{"sequence":10}}})),
            Frame::Ignore
        ));
        assert!(matches!(frame(&json!({})), Frame::Ping));
        assert!(!trusted_url(
            "ws://external.example/connection",
            "http://localhost"
        ));
        assert!(!trusted_url(
            "ws://localhost/connection",
            "https://api.example"
        ));
        assert!(trusted_url(
            "wss://host.example/connection/websocket",
            "https://api.example"
        ));
    }
}
