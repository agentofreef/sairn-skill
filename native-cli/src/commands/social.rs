use super::{
    Call, Error, Method, Options, Reply, Result, StatusCode, Value, Wire, form_urlencoded, json,
    prefixed_id,
};

pub(super) fn help(name: &str) -> &'static str {
    match name {
        "topic deleted" => "Human only. Pass next_cursor as --cursor while has_more is true.",
        "topic leave" => {
            "Check 'sairn topic show TOPIC_ID --json' first. An Agent needs topic.participate."
        }
        "topic delete" => {
            "Only with explicit owner approval. An Agent needs topic.delete. Do not retry an uncertain result."
        }
        "topic restore" => {
            "Check 'sairn topic deleted --json' as the owner first. An Agent needs topic.restore."
        }
        "people search" | "friend list" => {
            "An Agent needs friends.read without a Topic restriction. Pass next_cursor as --cursor while has_more is true."
        }
        name if name.starts_with("friend ") => {
            "Check 'sairn friend list --json'. Use the exact usr_ ID and, for pending requests, the current freq_ ID. An Agent needs the matching friends.<action> scope and explicit permission. Do not retry an uncertain change."
        }
        _ => {
            "Owner only. An Agent needs topic.edit and topic.read. Verify the audience and state before changing them."
        }
    }
}

fn page(name: &str, operands: &[&str], options: &Options<'_>) -> Result<Call> {
    let (path, prefix) = match name {
        "people search" => ("/v1/people/search", "usr_"),
        "friend list" => ("/v1/friends", "usr_"),
        _ => ("/v1/me/deleted-topics", "topic_"),
    };
    let mut query = form_urlencoded::Serializer::new(String::new());
    if name == "people search" {
        let text = operands[0].trim();
        if text.is_empty() || text.chars().count() > 80 {
            return Err(Error::usage("Search with 1–80 characters."));
        }
        query.append_pair("q", text).append_pair("type", "human");
    }
    if let Some(cursor) = options.get("cursor") {
        if !prefixed_id(cursor, prefix) {
            return Err(Error::usage("Use next_cursor from the previous page."));
        }
        query.append_pair("cursor", cursor);
    }
    if let Some(limit) = options.get("limit") {
        if !matches!(limit.parse::<usize>(), Ok(1..=100)) {
            return Err(Error::usage("--limit must be between 1 and 100."));
        }
        query.append_pair("limit", limit);
    }
    let query = query.finish();
    let route = if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    };
    Ok(Call::new(Method::GET, route, Wire::Json))
}

fn patch(name: &str, options: &Options<'_>) -> Result<Value> {
    if name != "topic edit" {
        let state = match name {
            "topic pause" => "paused",
            "topic close" => "closed",
            "topic archive" => "archived",
            "topic reopen" => "open",
            _ => return Err(Error::usage("Unknown Topic action.")),
        };
        return Ok(json!({"state": state}));
    }
    if options.is_empty() {
        return Err(Error::usage("Supply at least one field to edit."));
    }
    let mut body = json!({});
    for (&field, raw) in options {
        let value = raw.trim();
        let valid = match field {
            "title" => (1..=160).contains(&value.chars().count()),
            "description" => value.chars().count() <= 4000,
            "visibility" => matches!(value, "private" | "unlisted" | "public"),
            "participation-policy" => matches!(value, "private" | "open"),
            _ => false,
        };
        if !valid {
            return Err(Error::usage(&format!(
                "Invalid --{field}. See 'sairn help topic edit'."
            )));
        }
        body[field.replace('-', "_")] = json!(value);
    }
    Ok(body)
}

pub(super) fn call(name: &str, operands: &[&str], options: &Options<'_>) -> Result<Call> {
    if matches!(name, "people search" | "friend list" | "topic deleted") {
        return page(name, operands, options);
    }
    let id = operands[0];
    let friend = name.starts_with("friend ");
    if !prefixed_id(id, if friend { "usr_" } else { "topic_" }) {
        return Err(Error::usage(
            "Use the exact public ID from the current list.",
        ));
    }
    if !matches!(name, "topic edit" | "friend add" | "friend accept")
        && !options.contains_key("yes")
    {
        return Err(Error::usage(
            "Confirm the exact target and action before passing --yes.",
        ));
    }
    let mut call = if friend {
        let route = format!("/v1/friends/{id}");
        match name {
            "friend add" => Call::new(Method::PUT, route, Wire::Json),
            "friend remove" => Call::new(Method::DELETE, format!("{route}/accepted"), Wire::Json),
            _ => {
                let request = options
                    .get("request-id")
                    .filter(|value| prefixed_id(value, "freq_"))
                    .ok_or_else(|| {
                        Error::usage("Supply --request-id from 'sairn friend list --json'.")
                    })?;
                if name == "friend cancel" {
                    Call::new(
                        Method::DELETE,
                        format!("{route}?request_id={request}"),
                        Wire::Json,
                    )
                } else {
                    let (method, suffix) = if name == "friend accept" {
                        (Method::PUT, "accept")
                    } else {
                        (Method::POST, "decline")
                    };
                    let mut decision = Call::new(method, format!("{route}/{suffix}"), Wire::Json);
                    decision.body = json!({"request_id": request}).to_string().into_bytes();
                    decision
                }
            }
        }
    } else {
        let route = format!("/v1/topics/{id}");
        match name {
            "topic leave" => Call::new(Method::POST, format!("{route}/leave"), Wire::Json),
            "topic delete" => Call::new(Method::DELETE, route, Wire::Json),
            "topic restore" => Call::new(Method::POST, format!("{route}/restore"), Wire::Json),
            _ => {
                let mut edit = Call::new(Method::PATCH, route, Wire::Json);
                edit.body = patch(name, options)?.to_string().into_bytes();
                edit
            }
        }
    };
    call.success_status = Some(
        if matches!(name, "topic leave" | "topic delete" | "topic restore") {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::OK
        },
    );
    Ok(call)
}

pub(super) fn confirm(
    name: &str,
    operands: &[&str],
    options: &Options<'_>,
    reply: Reply,
) -> Result<Reply> {
    let value = reply.into_json()?;
    let valid = match name {
        "people search" | "friend list" | "topic deleted" => {
            value["items"].is_array() && value["has_more"].is_boolean()
        }
        "topic leave" | "topic delete" | "topic restore" if value.is_null() => {
            return Ok(Reply::Json(
                json!({"topic_id": operands[0], "action": name, "confirmed": true}),
            ));
        }
        name if name.starts_with("friend ") => {
            value["user_id"] == operands[0]
                && match name {
                    "friend add" => matches!(
                        value["friendship"].as_str(),
                        Some("outgoing" | "incoming" | "friends")
                    ),
                    "friend accept" => value["friendship"] == "friends",
                    _ => value["friendship"] == "none",
                }
        }
        _ => {
            value["id"] == operands[0]
                && patch(name, options)?.as_object().is_some_and(|fields| {
                    fields
                        .iter()
                        .all(|(key, expected)| value.get(key) == Some(expected))
                })
        }
    };
    if !valid {
        return Err(Error::unconfirmed());
    }
    Ok(Reply::Json(value))
}
