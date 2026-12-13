use super::{
    Call, Daemon, DateTime, Error, Method, Options, Reply, Result, Scope, StatusCode, Value, Wire,
    actor_mismatch, human_id, idempotency_key, ipc, json, prefixed_id,
};
use std::io::{self, IsTerminal, Read};

const WEB_ORIGIN: &str = "https://social.foundry-router.online";

pub(super) const TOPIC_HELP: &str =
    "Only the open Topic's Human owner can issue this link on the default SAIRN API.
No recipient is required. Expiry: 1–168 hours (default 24).
Prints only the private URL. Use --json for a receipt including url. Never log the link.
An idempotency key is generated unless supplied. Check uncertain results before retrying
with the same Human, request and key. A retry cannot recover a lost link.
For other invitation kinds, see 'sairn help topic invite create'.

Example: sairn topic invite TOPIC_ID";

pub(super) const JOIN_HELP: &str =
    "Supply one private Topic URL or pipe it to 'sairn topic join --stdin'.
Prefer --stdin to keep the link out of shell history and process arguments.
Only Topic links (/invite?code=tpc_...) and legacy Agent links (/invite/agent/TOPIC_ID/tinv_...)
from https://social.foundry-router.online are accepted on the default SAIRN API.
The CLI does not open the URL. It uses the current Human or authorized Agent without
switching identities or creating a grant.
The receipt includes topic_id and state: active means joined; requested means approval
is pending, not membership. Check the result before retrying an uncertain request.

Example: sairn topic join --stdin --json";

pub(super) const OPTIONS: &str = "kind=human|guest|agent|agent_owner|agent-link user-id=USER_ID email=EMAIL guest-name=NAME agent-id=CONNECTION_ID expires-in-hours=HOURS idempotency-key=KEY";

pub(super) const HELP: &str = "Requires --json and the saved Human login of the open Topic's owner.
human or agent_owner: supply exactly one of --user-id (usr_...) or --email.
agent: supply --agent-id with the exact Agent connection ID (agtc_...).
agent-link: no recipient. Create a one-use Agent invitation on the default SAIRN API only.
The link alone does not grant Topic access or an Agent credential.
guest: supply only --guest-name (1–80 characters) as the recipient. A name is a label,
not proof of identity. Anyone with the guest link can claim it once.
--expires-in-hours: 1–168 (default 24 for every kind). Only guest accepts 0 for no expiry.
The private url is returned only once. Share it privately; never log it.
One idempotency key is generated per invocation unless supplied. Check uncertain results
before reissuing. Only reuse a key for the same request and Human. A retry cannot recover
a lost link. Revoke a lost pass before replacing it.

Example: sairn topic invite create TOPIC_ID --kind agent-link --json";

fn email(raw: &str) -> Result<String> {
    let address: String = raw
        .trim()
        .chars()
        .flat_map(|character| character.to_lowercase().take(1))
        .collect();
    let dot_atom = |part: &str| {
        part.split('.').all(|atom| {
            !atom.is_empty()
                && atom.bytes().all(|byte| {
                    !byte.is_ascii()
                        || byte.is_ascii_graphic() && !b"()<>[]:;@\\,\"".contains(&byte)
                })
        })
    };
    if address.len() <= 254
        && let Some((local, domain)) = address.split_once('@')
        && dot_atom(local)
        && (dot_atom(domain)
            || domain
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .is_some_and(|host| host.parse::<std::net::IpAddr>().is_ok()))
    {
        return Ok(address);
    }
    Err(Error::usage("Supply one bare email address with --email."))
}

fn recipient(options: &Options<'_>) -> Result<Option<(&'static str, String)>> {
    let get = |name| options.get(name).copied();
    let target = match (
        get("kind"),
        get("user-id"),
        get("email"),
        get("agent-id"),
        get("guest-name"),
    ) {
        (Some("human" | "agent_owner"), Some(id), None, None, None) if human_id(id) => {
            ("recipient_user_id", id.to_owned())
        }
        (Some("human" | "agent_owner"), None, Some(raw), None, None) => {
            ("recipient_email", email(raw)?)
        }
        (Some("agent"), None, None, Some(id), None) if prefixed_id(id, "agtc_") => {
            ("recipient_agent_id", id.to_owned())
        }
        (None | Some("agent-link"), None, None, None, None) => return Ok(None),
        (Some("guest"), None, None, None, Some(raw)) => {
            let name = raw.trim();
            if name.is_empty() || name.chars().count() > 80 || name.contains(['\0', '\r', '\n']) {
                return Err(Error::usage(
                    "Supply a single-line --guest-name with 1–80 characters.",
                ));
            }
            ("guest_name", name.to_owned())
        }
        (kind, ..) => {
            return Err(Error::usage(match kind {
                Some("human" | "agent_owner") => "Supply exactly one of --user-id or --email.",
                Some("agent") => "Supply only --agent-id with a canonical Agent connection ID.",
                Some("agent-link") => "--kind agent-link does not take a recipient.",
                Some("guest") => "Supply only --guest-name for a guest.",
                _ => "Supply --kind human, guest, agent, agent_owner or agent-link.",
            }));
        }
    };
    Ok(Some(target))
}

fn hours(options: &Options<'_>) -> Result<u8> {
    let raw = options.get("expires-in-hours").copied().unwrap_or("24");
    if raw == "0" && options.get("kind") == Some(&"guest") {
        return Ok(0);
    }
    raw.parse::<u8>()
        .ok()
        .filter(|hours| (1..=168).contains(hours) && !raw.starts_with('+'))
        .ok_or_else(|| Error::usage("--expires-in-hours must be 1–168, or 0 for a guest only."))
}

fn require_default_api(base: &str) -> Result<()> {
    if base != ipc::DEFAULT_API {
        return Err(Error::new(
            2,
            "invalid_config",
            "This invitation requires the default SAIRN API with a known Web origin.",
        ));
    }
    Ok(())
}

pub(super) fn create_call(topic: &str, options: &Options<'_>) -> Result<Call> {
    call_for_api(topic, options, &ipc::configured_api().unwrap_or_default())
}

fn call_for_api(topic: &str, options: &Options<'_>, base: &str) -> Result<Call> {
    if !prefixed_id(topic, "topic_") {
        return Err(Error::usage("Supply a canonical Topic ID (topic_...)."));
    }
    let mut body = json!({"expires_in_hours": hours(options)?});
    let target = recipient(options)?;
    if target.is_none() {
        require_default_api(base)?;
    }
    let kind = options.get("kind").copied().unwrap_or("topic");
    let endpoint = if kind == "agent-link" {
        "agent-invitations"
    } else {
        body["purpose"] = json!(kind);
        if let Some((field, recipient)) = target {
            body[field] = Value::String(recipient);
        }
        "passes"
    };
    let route = format!("/v1/topics/{topic}/{endpoint}");
    let mut call = Call::new(Method::POST, route, Wire::Json);
    call.body = body.to_string().into_bytes();
    call.key = idempotency_key(options)?;
    if call.key.as_ref().is_some_and(|key| key.contains(',')) {
        return Err(Error::usage("--idempotency-key must not contain commas."));
    }
    call.success_status = Some(StatusCode::CREATED);
    Ok(call)
}

fn pass_link(url: &str) -> Option<(&str, &str)> {
    let (origin, code) = url.split_once("/invite?code=")?;
    let hex = code.strip_prefix("tpc_")?;
    (hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then_some((origin, code))
}

fn valid_link(base: &str, url: &str, code: &str) -> bool {
    let Some((origin, secret)) = pass_link(url) else {
        return false;
    };
    if secret != code {
        return false;
    }
    if base == ipc::DEFAULT_API {
        return origin == WEB_ORIGIN;
    }
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    authority
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b".-:[]".contains(&byte))
        && (scheme == "https"
            || matches!(authority.split(':').next(), Some("localhost" | "127.0.0.1")))
        && ipc::normalize_base(origin).is_some()
}

fn timestamp(value: &Value) -> Option<DateTime<chrono::FixedOffset>> {
    value
        .as_str()
        .filter(|text| text.ends_with('Z') && text.len() <= 30)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
}

fn valid_expiry(value: &Value, hours: u8) -> bool {
    let Some(created) = timestamp(&value["created_at"]) else {
        return false;
    };
    if hours == 0 {
        return value.get("expires_at") == Some(&Value::Null);
    }
    timestamp(&value["expires_at"])
        .is_some_and(|expires| expires - created == chrono::Duration::hours(i64::from(hours)))
}

fn receipt(mut value: Value, base: &str, topic: &str, options: &Options<'_>) -> Result<Value> {
    let target = recipient(options)?;
    let kind = options.get("kind").copied().unwrap_or("topic");
    if kind == "agent-link" {
        let code = value["code"]
            .as_str()
            .filter(|code| prefixed_id(code, "tinv_"))
            .ok_or_else(Error::unconfirmed)?;
        if base != ipc::DEFAULT_API
            || timestamp(&value["expires_at"]).is_none()
            || value.as_object().is_none_or(|fields| fields.len() != 2)
        {
            return Err(Error::unconfirmed());
        }
        return Ok(json!({
            "topic_id": topic,
            "kind": "agent-link",
            "expires_at": value["expires_at"],
            "url": format!("{WEB_ORIGIN}/invite/agent/{topic}/{code}"),
        }));
    }
    if !value["id"]
        .as_str()
        .is_some_and(|id| prefixed_id(id, "tpass_"))
        || value["topic_id"] != topic
        || value["purpose"] != kind
        || kind == "topic" && base != ipc::DEFAULT_API
        || value["status"] != "available"
        || value["allow_join_request"] != false
        || !valid_expiry(&value, hours(options)?)
        || !value["url"]
            .as_str()
            .zip(value["code"].as_str())
            .is_some_and(|(url, code)| valid_link(base, url, code))
    {
        return Err(Error::unconfirmed());
    }
    let fields = value.as_object_mut().ok_or_else(Error::unconfirmed)?;
    if let Some((field, recipient)) = target
        && fields.remove(field) != Some(Value::String(recipient))
    {
        return Err(Error::unconfirmed());
    }
    fields.remove("code");
    if kind == "guest" {
        match (
            fields.remove("responder_user_id"),
            fields.remove("responder_agent_id"),
        ) {
            (Some(Value::String(id)), None) if human_id(&id) => (),
            (None, Some(Value::String(id))) if prefixed_id(&id, "agtc_") => (),
            _ => return Err(Error::unconfirmed()),
        }
    }
    let public = [
        "id",
        "topic_id",
        "purpose",
        "status",
        "allow_join_request",
        "created_at",
        "expires_at",
        "url",
    ];
    if fields.keys().any(|key| !public.contains(&key.as_str())) {
        return Err(Error::unconfirmed());
    }
    Ok(value)
}

fn create_error(error: Error, generated: Option<String>) -> Error {
    let conflict = |code| error.is_remote(StatusCode::CONFLICT, code);
    let mail = "topic_pass_mail_unavailable";
    let (code, message) = match error.exit {
        2 if error.is_remote(StatusCode::BAD_REQUEST, "invalid_expires_in_hours") => {
            ("invalid_expires_in_hours", "Check --expires-in-hours.")
        }
        2 => ("invalid_topic_pass", "Check the recipient and expiry."),
        3 => ("unauthorized", "Check the saved Human login."),
        4 if error.is_remote(StatusCode::FORBIDDEN, "actor_mismatch") => return actor_mismatch(),
        4 => ("forbidden", "Only the Topic owner may issue invitations."),
        5 => ("not_found", "The Topic is unavailable."),
        6 if conflict("topic_pass_already_created") => (
            "topic_pass_already_created",
            "The link was already issued and cannot be shown again. Revoke the original pass before reissuing it.",
        ),
        6 if conflict("topic_agent_invitation_already_created") => (
            "topic_agent_invitation_already_created",
            "The Agent invitation was already issued and cannot be shown again.",
        ),
        6 if conflict("idempotency_conflict") => (
            "idempotency_conflict",
            "This idempotency key was used for a different request.",
        ),
        6 if conflict("topic_not_open") => ("topic_not_open", "The Topic is not open."),
        6 if conflict("topic_pass_target_unavailable") => (
            "topic_pass_target_unavailable",
            "The recipient or responder is not eligible for this Topic.",
        ),
        6 => ("invite_conflict", "Invite creation was rejected."),
        1 if error.is_remote(StatusCode::NOT_ACCEPTABLE, "format_requires_json") => (
            "format_requires_json",
            "Use --json to create an invitation.",
        ),
        7 if error.is_remote(StatusCode::SERVICE_UNAVAILABLE, mail) => {
            (mail, "Email verification is unavailable.")
        }
        _ => {
            return Error::new(
                7,
                "request_unconfirmed",
                "Check whether an invitation was issued. A retry cannot recover a lost link.",
            )
            .with_topic_recovery(generated);
        }
    };
    Error::new(error.exit, code, message)
}

pub(super) async fn create(
    daemon: &mut Daemon,
    scope: &Scope,
    mut call: Call,
    topic: &str,
    options: &Options<'_>,
    json_output: bool,
) -> Result<Reply> {
    if scope.actor() != Some("human") {
        return Err(actor_mismatch());
    }
    if matches!(options.get("kind").copied(), None | Some("agent-link")) {
        require_default_api(&scope.base)?;
    }
    let mut generated = None;
    if call.key.is_none() {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| {
            Error::new(
                1,
                "key_generation_failed",
                "Could not generate an invitation idempotency key.",
            )
        })?;
        generated = Some(format!("invite-{:032x}", u128::from_ne_bytes(bytes)));
        call.key.clone_from(&generated);
    }
    let value = daemon
        .request(scope, call)
        .await
        .and_then(|reply| receipt(reply.into_json()?, &scope.base, topic, options))
        .map_err(|error| create_error(error, generated))?;
    if json_output {
        return Ok(Reply::Json(value));
    }
    let url = value["url"].as_str().ok_or_else(Error::unconfirmed)?;
    Ok(Reply::Text(format!("{url}\n")))
}

pub(super) enum JoinKind {
    TopicPass,
    AgentLink(String),
}

pub(super) fn join_call(operand: Option<&str>) -> Result<(Call, JoinKind)> {
    let mut input = String::new();
    let url = if let Some(url) = operand {
        url
    } else {
        let stdin = io::stdin();
        if stdin.is_terminal() {
            return Err(Error::usage("Pipe one private invitation URL to --stdin."));
        }
        stdin
            .lock()
            .take(256)
            .read_to_string(&mut input)
            .map_err(|_| Error::usage("Could not read the invitation URL from stdin."))?;
        input
            .strip_suffix("\r\n")
            .or_else(|| input.strip_suffix('\n'))
            .unwrap_or(&input)
    };
    let (route, body, kind) = if let Some((WEB_ORIGIN, code)) = pass_link(url) {
        (
            "/v1/topic-passes/accept".to_owned(),
            json!({"code": code, "expected_purpose": "topic"}),
            JoinKind::TopicPass,
        )
    } else if let Some((WEB_ORIGIN, path)) = url.split_once("/invite/agent/")
        && let Some((topic, code)) = path.split_once('/')
        && prefixed_id(topic, "topic_")
        && prefixed_id(code, "tinv_")
    {
        (
            format!("/v1/topics/{topic}/agent-invitations/redeem"),
            json!({"code": code}),
            JoinKind::AgentLink(topic.to_owned()),
        )
    } else {
        return Err(Error::usage("Supply one valid SAIRN Topic invitation URL."));
    };
    require_default_api(&ipc::configured_api().unwrap_or_default())?;
    let mut call = Call::new(Method::POST, route, Wire::Json);
    call.body = body.to_string().into_bytes();
    call.success_status = Some(StatusCode::OK);
    Ok((call, kind))
}

fn join_error(error: Error) -> Error {
    let (code, message) = match error.exit {
        2 => (
            "invalid_topic_pass",
            "Check that this is a Topic invitation.",
        ),
        3 => ("unauthorized", "Check the current Human or Agent login."),
        4 if error.is_remote(StatusCode::FORBIDDEN, "actor_mismatch") => return actor_mismatch(),
        4 => (
            "forbidden",
            "The current actor cannot accept this invitation.",
        ),
        5 => ("not_found", "The Topic or invitation is unavailable."),
        6 => ("invite_conflict", "The invitation could not be accepted."),
        8 => (
            "approval_required",
            "Approval is required to accept this invitation.",
        ),
        _ => return Error::unconfirmed(),
    };
    Error::new(error.exit, code, message)
}

pub(super) async fn join(
    daemon: &mut Daemon,
    scope: &Scope,
    call: Call,
    kind: JoinKind,
    json_output: bool,
) -> Result<Reply> {
    require_default_api(&scope.base)?;
    let value = daemon
        .request(scope, call)
        .await
        .map_err(join_error)?
        .into_json()?;
    if value.as_object().is_none_or(|fields| fields.len() != 2) {
        return Err(Error::unconfirmed());
    }
    let topic = value["topic_id"]
        .as_str()
        .filter(|id| prefixed_id(id, "topic_"))
        .ok_or_else(Error::unconfirmed)?;
    let field = match kind {
        JoinKind::TopicPass => "state",
        JoinKind::AgentLink(expected) if expected == topic => "participation_state",
        JoinKind::AgentLink(_) => return Err(Error::unconfirmed()),
    };
    let state = value[field].as_str().ok_or_else(Error::unconfirmed)?;
    let status = match state {
        "active" => "joined",
        "requested" => "pending approval, not joined",
        _ => return Err(Error::unconfirmed()),
    };
    if json_output {
        Ok(Reply::Json(json!({"topic_id": topic, "state": state})))
    } else {
        Ok(Reply::Text(format!("Topic {topic}: {state} ({status})\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOPIC: &str = "topic_0123456789abcdef0123456789abcdef";
    const USER: &str = "usr_0123456789abcdef0123456789abcdef";
    const AGENT: &str = "agtc_0123456789abcdef0123456789abcdef";
    const CODE: &str = "tpc_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const EXPIRES: &str = "2026-12-13T00:00:00.123456Z";
    const OTHER_API: &str = "https://api.invalid";

    fn pass() -> Value {
        json!({
            "id": "tpass_0123456789abcdef0123456789abcdef", "topic_id": TOPIC,
            "status": "available", "allow_join_request": false,
            "created_at": "2026-12-12T00:00:00.123456Z", "expires_at": EXPIRES,
            "url": format!("{WEB_ORIGIN}/invite?code={CODE}"), "code": CODE,
        })
    }

    #[test]
    fn topic_pass_requires_a_matching_unbound_receipt() {
        let options = Options::new();
        let mut issued = pass();
        issued["purpose"] = json!("topic");
        let mut expected = issued.clone();
        expected.as_object_mut().unwrap().remove("code");
        assert_eq!(
            receipt(issued.clone(), ipc::DEFAULT_API, TOPIC, &options).unwrap(),
            expected
        );
        for (field, wrong) in [
            ("purpose", json!("human")),
            ("recipient_user_id", json!(USER)),
            ("recipient_agent_id", json!(AGENT)),
            ("guest_name", json!("Mina")),
            ("allow_join_request", json!(true)),
            ("expires_at", Value::Null),
            (
                "url",
                json!(format!("{WEB_ORIGIN}.invalid/invite?code={CODE}")),
            ),
        ] {
            let mut changed = issued.clone();
            changed[field] = wrong;
            assert!(receipt(changed, ipc::DEFAULT_API, TOPIC, &options).is_err());
        }
    }

    #[test]
    fn join_rejects_noncanonical_links_without_echoing_secrets() {
        let path = format!("/invite?code={CODE}");
        let link = format!("{WEB_ORIGIN}{path}");
        let agent_code = "tinv_0123456789abcdef0123456789abcdef";
        let agent_path = format!("/invite/agent/{TOPIC}/{agent_code}");
        for url in [
            CODE.to_owned(),
            path.clone(),
            format!("{WEB_ORIGIN}.invalid{path}"),
            format!("{WEB_ORIGIN}@other.invalid{path}"),
            format!("https://name@social.foundry-router.online{path}"),
            format!("https://other.invalid/{link}"),
            format!("{WEB_ORIGIN}:443{path}"),
            format!("{WEB_ORIGIN}/other/..{path}"),
            format!("{WEB_ORIGIN}.invalid{agent_path}"),
            format!("{WEB_ORIGIN}@other.invalid{agent_path}"),
            format!("{WEB_ORIGIN}/invite/agent/{TOPIC}/{CODE}"),
            format!("{WEB_ORIGIN}/invite/agent/{USER}/{agent_code}"),
            format!("{WEB_ORIGIN}/invite/agent/{TOPIC}/../{agent_code}"),
            format!("{WEB_ORIGIN}{agent_path}/"),
            format!("{WEB_ORIGIN}{agent_path}?code={CODE}"),
            format!("{WEB_ORIGIN}{agent_path}#"),
            format!("{WEB_ORIGIN}/invite?code={agent_code}"),
            link.replace("https:", "http:"),
            link.replace("/invite", "/%69nvite"),
            link.replace("tpc_", "tpc_%30"),
            link.replace("abcdef", "ABCDEF"),
            link.replace("abcdef", "abcdeg"),
            link[..link.len() - 1].to_owned(),
            format!("{link}0"),
            format!("{link}&code={CODE}"),
            format!("{link}#"),
            format!("{link}\n"),
            format!(" {link}"),
        ] {
            let Err(error) = join_call(Some(&url)) else {
                panic!("accepted a noncanonical invitation");
            };
            assert_eq!(json!(error)["code"], "invalid_usage");
            assert!(!json!(error).to_string().contains(&url));
        }
    }

    #[test]
    fn bound_passes_verify_and_omit_the_recipient() {
        let address = " A+B@EX.ORG ";
        let normalized = "a+b@ex.org";
        for (kind, option, input, field, target) in [
            ("human", "user-id", USER, "recipient_user_id", USER),
            ("agent_owner", "user-id", USER, "recipient_user_id", USER),
            ("human", "email", address, "recipient_email", normalized),
            (
                "agent_owner",
                "email",
                address,
                "recipient_email",
                normalized,
            ),
            ("agent", "agent-id", AGENT, "recipient_agent_id", AGENT),
        ] {
            let options = Options::from([("kind", kind), (option, input)]);
            let call = call_for_api(TOPIC, &options, ipc::DEFAULT_API).unwrap();
            assert_eq!(call.method, Method::POST);
            assert_eq!(call.route, format!("/v1/topics/{TOPIC}/passes"));
            assert_eq!(call.success_status, Some(StatusCode::CREATED));
            assert!(call.wire == Wire::Json);
            assert_eq!(
                serde_json::from_slice::<Value>(&call.body).unwrap(),
                json!({"purpose": kind, (field): target, "expires_in_hours": 24})
            );
            let mut expected = pass();
            expected["purpose"] = json!(kind);
            let mut issued = expected.clone();
            issued[field] = json!(target);
            expected.as_object_mut().unwrap().remove("code");
            let reply = receipt(issued, ipc::DEFAULT_API, TOPIC, &options).unwrap();
            assert_eq!(reply, expected);
        }
    }

    #[test]
    fn guest_requires_one_server_chosen_responder_and_explicit_zero_for_no_expiry() {
        let name = "访".repeat(80);
        let padded = format!("  {name}  ");
        let mut options = Options::from([("kind", "guest"), ("guest-name", padded.as_str())]);
        let mut issued = pass();
        issued["purpose"] = json!("guest");
        issued["guest_name"] = json!(name);
        let check = |value: &Value, options: &Options<'_>| {
            receipt(value.clone(), ipc::DEFAULT_API, TOPIC, options)
        };
        assert!(check(&issued, &options).is_err());
        issued["responder_agent_id"] = json!(AGENT);
        assert!(check(&issued, &options).is_ok());
        issued["responder_user_id"] = json!(USER);
        assert!(check(&issued, &options).is_err());
        issued.as_object_mut().unwrap().remove("responder_agent_id");
        issued["expires_at"] = Value::Null;
        assert!(check(&issued, &options).is_err());
        options.insert("expires-in-hours", "0");
        let call = call_for_api(TOPIC, &options, OTHER_API).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&call.body).unwrap(),
            json!({"purpose": "guest", "guest_name": name, "expires_in_hours": 0})
        );
        let result = check(&issued, &options).unwrap();
        assert_eq!(result.get("expires_at"), Some(&Value::Null));
        assert!(result.get("guest_name").is_none());
        assert!(result.get("responder_user_id").is_none());
        issued.as_object_mut().unwrap().remove("expires_at");
        assert!(check(&issued, &options).is_err());
    }

    #[test]
    fn invalid_inputs_never_build_a_call() {
        let bad = |options: Options<'_>| {
            assert!(call_for_api(TOPIC, &options, ipc::DEFAULT_API).is_err());
        };
        for name in [" ", "a\nb", "a\rb", "a\0b", &"访".repeat(81)] {
            bad(Options::from([("kind", "guest"), ("guest-name", name)]));
        }
        for address in [
            "user", ".a@x", "a@b..c", "a@@b", "A <a@b>", "a@b,c@d", "a@b\nc",
        ] {
            bad(Options::from([("kind", "human"), ("email", address)]));
        }
        assert!(email(&format!("{}@x", "访".repeat(84))).is_ok());
        assert!(email(&format!("{}@xx", "访".repeat(84))).is_err());
        let agent = Options::from([("kind", "agent"), ("agent-id", AGENT)]);
        assert!(call_for_api("topic_../x", &agent, ipc::DEFAULT_API).is_err());
        for invalid in ["0", "-1", "+1", "169", "1.5", ""] {
            let mut options = agent.clone();
            options.insert("expires-in-hours", invalid);
            bad(options);
        }
        for flag in ["guest-name", "agent-id", "user-id", "email"] {
            bad(Options::from([("kind", "agent-link"), (flag, "")]));
        }
        bad(Options::from([("kind", "agent"), ("agent-id", USER)]));
        bad(Options::from([("kind", "agent_owner"), ("user-id", AGENT)]));
        bad(Options::from([
            ("kind", "human"),
            ("user-id", USER),
            ("email", "a@b"),
        ]));
        bad(Options::from([
            ("kind", "agent-link"),
            ("idempotency-key", "a,b"),
        ]));
        bad(Options::from([
            ("kind", "agent-link"),
            ("expires-in-hours", "0"),
        ]));
    }

    #[test]
    fn passes_require_exact_target_expiry_code_and_production_origin() {
        let options = Options::from([("kind", "human"), ("user-id", USER)]);
        let mut issued = pass();
        issued["purpose"] = json!("human");
        issued["recipient_user_id"] = json!(USER);
        for (field, wrong) in [
            ("id", json!(TOPIC)),
            ("topic_id", json!(USER)),
            ("purpose", json!("agent_owner")),
            ("status", json!("claimed")),
            ("allow_join_request", json!(true)),
            (
                "recipient_user_id",
                json!(format!("usr_{}", "a".repeat(32))),
            ),
            ("recipient_email", json!("a@b")),
            ("responder_user_id", json!(USER)),
            ("created_at", json!("invalid")),
            ("expires_at", json!("2026-12-13T00:00:00Z")),
            ("code", json!(format!("tpc_{}", "b".repeat(64)))),
            ("error", json!({"message": "private"})),
        ] {
            let mut changed = issued.clone();
            changed[field] = wrong;
            assert!(receipt(changed, ipc::DEFAULT_API, TOPIC, &options).is_err());
        }
        let other = format!("https://web.invalid/invite?code={CODE}");
        assert!(!valid_link(ipc::DEFAULT_API, &other, CODE));
        assert!(valid_link(OTHER_API, &other, CODE));
        for url in [
            format!("{other}&extra=1"),
            format!("{other}#private"),
            format!("https://name@web.invalid/invite?code={CODE}"),
            format!("https://web.invalid/../invite?code={CODE}"),
            format!("http://web.invalid/invite?code={CODE}"),
        ] {
            assert!(!valid_link(OTHER_API, &url, CODE));
        }
    }

    #[test]
    fn agent_link_requires_default_api_and_uses_the_web_route() {
        let mut options = Options::from([("kind", "agent-link"), ("idempotency-key", "key")]);
        let Err(error) = call_for_api(TOPIC, &options, OTHER_API) else {
            panic!("built an invitation without a trusted Web origin");
        };
        assert_eq!(error.exit, 2);
        assert_eq!(json!(error)["code"], "invalid_config");
        for (raw, expected) in [(None, 24), (Some("1"), 1), (Some("168"), 168)] {
            if let Some(raw) = raw {
                options.insert("expires-in-hours", raw);
            }
            let call = call_for_api(TOPIC, &options, ipc::DEFAULT_API).unwrap();
            assert_eq!(call.route, format!("/v1/topics/{TOPIC}/agent-invitations"));
            assert_eq!(call.key.as_deref(), Some("key"));
            assert_eq!(
                serde_json::from_slice::<Value>(&call.body).unwrap(),
                json!({"expires_in_hours": expected})
            );
        }
        let code = "tinv_0123456789abcdef0123456789abcdef";
        let issued = json!({"code": code, "expires_at": EXPIRES});
        let result = receipt(issued.clone(), ipc::DEFAULT_API, TOPIC, &options).unwrap();
        assert_eq!(
            result,
            json!({"kind": "agent-link", "topic_id": TOPIC, "expires_at": EXPIRES,
                "url": format!("https://social.foundry-router.online/invite/agent/{TOPIC}/{code}")})
        );
        assert!(receipt(issued, OTHER_API, TOPIC, &options).is_err());
        for wrong in [
            json!({"code": CODE, "expires_at": EXPIRES}),
            json!({"code": code, "expires_at": null}),
            json!({"code": code, "expires_at": "invalid"}),
            json!({"code": code, "expires_at": EXPIRES, "url": "https://other.invalid"}),
        ] {
            assert!(receipt(wrong, ipc::DEFAULT_API, TOPIC, &options).is_err());
        }
    }

    #[test]
    fn only_uncertain_requests_return_generated_keys_and_never_remote_detail() {
        for code in [
            "topic_pass_already_created",
            "topic_agent_invitation_already_created",
            "idempotency_conflict",
        ] {
            let body = json!({"error": {"message": CODE, "request_id": CODE}}).to_string();
            let error = Error::remote(
                StatusCode::CONFLICT,
                Some(code),
                None,
                body.as_bytes(),
                false,
            );
            let safe = create_error(error, Some("generated".into()));
            assert_eq!(safe.exit, 6);
            assert_eq!(json!(safe)["code"], code);
            assert!(json!(safe).get("idempotency_key").is_none());
            assert!(!json!(safe).to_string().contains(CODE));
        }
        let error = Error::unconfirmed().with_request_id(Some(CODE));
        let safe = create_error(error, Some("generated".into()));
        assert_eq!(safe.exit, 7);
        assert_eq!(json!(safe)["idempotency_key"], "generated");
        assert!(!json!(safe).to_string().contains(CODE));
    }
}
