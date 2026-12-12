use super::{
    Call, Daemon, Error, Method, Options, Reply, Result, Scope, StatusCode, Wire, idempotency_key,
    json, prefixed_id,
};

pub(super) const HELP: &str =
    "Title: 1–160 characters. Description: up to 4000. Type defaults to discussion.
Visibility controls who can see the Topic. Unlisted is not private.
Participation controls joining: defaults to private for private Topics, open otherwise.
Human: check 'sairn auth status --json'. Agent: check 'sairn agent status --json'.
An Agent needs topic.create and must not be bound to a Topic.
One idempotency key is generated per invocation unless supplied. If the result is uncertain,
check your Topics first. Retry only the identical request with the same actor and key.

Example: sairn topic create --title \"Book club\" --visibility private --json";

fn participation<'args>(options: &Options<'args>) -> &'args str {
    options
        .get("participation-policy")
        .copied()
        .unwrap_or_else(|| {
            if options.get("visibility") == Some(&"private") {
                "private"
            } else {
                "open"
            }
        })
}

fn description<'args>(options: &Options<'args>) -> &'args str {
    options
        .get("description")
        .copied()
        .unwrap_or_default()
        .trim()
}

fn topic_type<'args>(options: &Options<'args>) -> &'args str {
    options.get("type").copied().unwrap_or("discussion")
}

pub(super) fn create_call(options: &Options<'_>) -> Result<Call> {
    let title = options.get("title").copied().unwrap_or_default().trim();
    let description = description(options);
    if title.is_empty() || title.chars().count() > 160 {
        return Err(Error::usage("Supply --title with 1–160 characters."));
    }
    if description.chars().count() > 4000 {
        return Err(Error::usage(
            "--description must be at most 4000 characters.",
        ));
    }
    let visibility = options.get("visibility").copied().unwrap_or_default();
    if !matches!(visibility, "private" | "unlisted" | "public") {
        return Err(Error::usage(
            "Supply --visibility private, unlisted or public.",
        ));
    }
    let policy = participation(options);
    if !matches!(policy, "private" | "open") {
        return Err(Error::usage(
            "--participation-policy must be private or open.",
        ));
    }
    let kind = topic_type(options);
    if !matches!(kind, "social" | "discussion" | "activity") {
        return Err(Error::usage(
            "--type must be social, discussion or activity.",
        ));
    }
    let mut call = Call::new(Method::POST, "/v1/topics", Wire::Json);
    call.body = json!({
        "title": title,
        "description": description,
        "visibility": visibility,
        "participation_policy": policy,
        "type": kind,
    })
    .to_string()
    .into_bytes();
    call.key = idempotency_key(options)?;
    if call.key.as_ref().is_some_and(|key| key.contains(',')) {
        return Err(Error::usage(
            "--idempotency-key for Topic creation must not contain commas.",
        ));
    }
    call.success_status = Some(StatusCode::CREATED);
    Ok(call)
}

pub(super) async fn create(
    daemon: &mut Daemon,
    scope: &Scope,
    mut call: Call,
    options: &Options<'_>,
) -> Result<Reply> {
    let mut generated = None;
    if call.key.is_none() {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| {
            Error::new(
                1,
                "key_generation_failed",
                "Could not generate a Topic idempotency key.",
            )
        })?;
        generated = Some(format!("topic-{:032x}", u128::from_ne_bytes(bytes)));
        call.key.clone_from(&generated);
    }
    daemon
        .request(scope, call)
        .await
        .and_then(|reply| {
            let value = reply.into_json().map_err(|_| Error::unconfirmed())?;
            if !value["id"]
                .as_str()
                .is_some_and(|id| prefixed_id(id, "topic_"))
                || value["visibility"].as_str() != options.get("visibility").copied()
                || value["participation_policy"] != participation(options)
                || value["title"].as_str() != options.get("title").map(|title| title.trim())
                || value["description"] != description(options)
                || value["type"] != topic_type(options)
            {
                return Err(Error::unconfirmed());
            }
            Ok(Reply::Json(value))
        })
        .map_err(|error| error.with_topic_recovery(generated))
}
