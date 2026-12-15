use super::{
    Deserialize, Kind, Result, ScopedClient, checked_id, checked_text, invalid, invalid_response,
    json,
};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Change {
    EditTopic { id: String, fields: Fields },
    LeaveTopic { id: String },
    DeleteTopic { id: String },
    RestoreTopic { id: String },
    AddFriend { id: String },
    RemoveFriend { id: String },
    AcceptFriend { id: String, request_id: String },
    DeclineFriend { id: String, request_id: String },
    CancelFriend { id: String, request_id: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fields {
    title: Option<String>,
    description: Option<String>,
    visibility: Option<super::TopicVisibility>,
    participation_policy: Option<String>,
    state: Option<String>,
}

impl Fields {
    fn body(self) -> Result {
        let mut body = json!({});
        if let Some(title) = self.title {
            let title = checked_text(&title)?;
            if title.chars().count() > 160 {
                return Err(invalid());
            }
            body["title"] = json!(title);
        }
        if let Some(description) = self.description {
            if description.contains('\0') || description.chars().count() > 4000 {
                return Err(invalid());
            }
            body["description"] = json!(description.trim());
        }
        if let Some(visibility) = self.visibility {
            body["visibility"] = json!(visibility);
        }
        if let Some(policy) = self.participation_policy {
            if !matches!(policy.as_str(), "open" | "private") {
                return Err(invalid());
            }
            body["participation_policy"] = json!(policy);
        }
        if let Some(state) = self.state {
            if !matches!(state.as_str(), "open" | "paused" | "closed" | "archived") {
                return Err(invalid());
            }
            body["state"] = json!(state);
        }
        if body == json!({}) {
            return Err(invalid());
        }
        Ok(body)
    }
}

impl Change {
    pub(super) async fn execute(self, client: &ScopedClient) -> Result {
        use Change::*;
        let (id, route, method, body, expected) = match self {
            EditTopic { id, fields } => {
                let body = fields.body()?;
                let route = Kind::Topic.route(&id)?;
                let receipt = client
                    .confirmed_write("PATCH", &route, Some(body.clone()), 200)
                    .await?;
                if receipt["id"] != id
                    || !body.as_object().is_some_and(|fields| {
                        fields
                            .iter()
                            .all(|(key, value)| receipt.get(key) == Some(value))
                    })
                {
                    return Err(invalid_response());
                }
                return Ok(receipt);
            }
            LeaveTopic { ref id } | DeleteTopic { ref id } | RestoreTopic { ref id } => {
                let route = Kind::Topic.route(id)?;
                let (method, path) = match self {
                    LeaveTopic { .. } => ("POST", format!("{route}/leave")),
                    RestoreTopic { .. } => ("POST", format!("{route}/restore")),
                    _ => ("DELETE", route),
                };
                client.confirmed_write(method, &path, None, 204).await?;
                return Ok(json!({"topic_id":id, "confirmed":true}));
            }
            AddFriend { ref id } => (id, friend(id)?, "PUT", None, None),
            RemoveFriend { ref id } => (
                id,
                format!("{}/accepted", friend(id)?),
                "DELETE",
                None,
                Some("none"),
            ),
            CancelFriend {
                ref id,
                ref request_id,
            } => (
                id,
                format!(
                    "{}?request_id={}",
                    friend(id)?,
                    checked_id(request_id, "freq_")?
                ),
                "DELETE",
                None,
                Some("none"),
            ),
            AcceptFriend {
                ref id,
                ref request_id,
            }
            | DeclineFriend {
                ref id,
                ref request_id,
            } => {
                let body = json!({"request_id":checked_id(request_id, "freq_")?});
                let (action, method, state) = if matches!(self, AcceptFriend { .. }) {
                    ("accept", "PUT", "friends")
                } else {
                    ("decline", "POST", "none")
                };
                (
                    id,
                    format!("{}/{action}", friend(id)?),
                    method,
                    Some(body),
                    Some(state),
                )
            }
        };
        let receipt = client.confirmed_write(method, &route, body, 200).await?;
        let state = receipt["friendship"].as_str();
        if receipt["user_id"] != id.as_str()
            || match expected {
                Some(required) => state != Some(required),
                None => !matches!(state, Some("outgoing" | "incoming" | "friends")),
            }
        {
            return Err(invalid_response());
        }
        Ok(receipt)
    }
}

fn friend(id: &str) -> Result<String> {
    Ok(format!("/v1/friends/{}", checked_id(id, "usr_")?))
}
