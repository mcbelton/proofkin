//! The owner's name, as Settings › General and the Stand-in dialog's General tab show it and
//! change it (`proofkin profile set name`, see [`Profile::display_name`]): what the
//! stand-in's replies, its default label, its digest and Try it call them. It is the
//! profile's, not the stand-in's, and setting it renames nothing.

use axum::Json;
use axum::extract::State;
use serde_json::{Value, json};

use super::standin::{object, only, refused, text};
use super::{ApiError, AppState, internal};
use crate::profile::{MAX_DISPLAY_NAME_CHARS, Profile, check_display_name};

/// The owner's name in `profile`: the name they are called (`name`), the one they gave
/// themselves (`set`, null for none), the one they have without it (`default`) and where that
/// comes from (`default_from`: `workiq`, the display name of their Work IQ account, or
/// `profile`, the profile's name), the profile's name, and the most characters a name may
/// have (`max_chars`).
pub(super) fn view(profile: &Profile) -> Value {
    let workiq = profile.workiq_name();
    let default_from = if workiq.is_some() {
        "workiq"
    } else {
        "profile"
    };
    json!({
        "name": profile.display_name(),
        "set": profile.config.display_name,
        "default": workiq.unwrap_or_else(|| profile.name.clone()),
        "default_from": default_from,
        "profile": profile.name,
        "max_chars": MAX_DISPLAY_NAME_CHARS,
    })
}

/// `value`, the field `name` of a request, as the name to set: text, trimmed, or empty (or
/// null) to clear it. Refused, naming the field `name`, as [`check_display_name`] says.
pub(super) fn checked(value: &Value) -> Result<String, ApiError> {
    let name = match value {
        Value::Null => String::new(),
        name => text("name", name)?,
    };
    let checked = check_display_name(&name).map_err(|e| refused("name", format!("{e:#}")))?;
    Ok(checked.unwrap_or_default())
}

/// The owner's name (see [`view`]).
pub(super) async fn get(State(s): State<AppState>) -> Json<Value> {
    Json(view(&s.profile_now()))
}

/// Sets the owner's name, `{"name"}`, as `proofkin profile set name` does: empty or null
/// clears it. Refuses a name of more than one line or [`MAX_DISPLAY_NAME_CHARS`] characters,
/// naming the field `name` and changing nothing. Answers the name as [`view`] gives it.
pub(super) async fn put(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("name", &body)?;
    only("name", body, &["name"])?;
    let name = checked(body.get("name").unwrap_or(&Value::Null))?;
    s.profile_now()
        .set_display_name(&name)
        .map_err(|e| internal(format!("{e:#}")))?;
    s.owner_name_changed();
    Ok(Json(view(&s.profile_now())))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::images::tests::{Boss, boss};
    use super::super::peer_names::tests::{connected, until};

    /// The page's state.
    async fn page_state(boss: &Boss) -> Value {
        let (status, state) = boss.get("/api/state").await;
        assert_eq!(status, 200, "{state}");
        state
    }

    /// A display name the owner sets shows in the header's data (`me.display_name`) and on
    /// their own lines in the feed, while the agent's name and `me.profile`, what `--profile`
    /// takes, keep the profile's name. Cleared, the header's data has none, as before.
    #[tokio::test]
    async fn a_display_name_that_is_set_shows_in_the_header_while_the_profile_keeps_its_name() {
        let boss = boss().await;
        let me = &page_state(&boss).await["me"];
        assert_eq!(
            (&me["name"], &me["profile"], &me["display_name"]),
            (&json!("boss"), &json!("boss"), &Value::Null)
        );
        let set = json!({ "name": " Belton Albert " });
        let (status, named) = boss
            .call(reqwest::Method::PUT, "/api/profile/name", set)
            .await;
        assert_eq!((status, &named["name"]), (200, &json!("Belton Albert")));
        let me = &page_state(&boss).await["me"];
        assert_eq!(
            (&me["name"], &me["profile"], &me["display_name"]),
            (&json!("boss"), &json!("boss"), &json!("Belton Albert"))
        );
        let (status, _) = boss.post("/api/chat", json!({ "text": "Shipping" })).await;
        assert_eq!(status, 200);
        let state = page_state(&boss).await;
        let line = state["feed"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["kind"] == "chat" && item["text"] == "Shipping")
            .unwrap_or_else(|| panic!("{state}"));
        assert_eq!(
            (&line["from"], &line["display_name"], &line["self"]),
            (&json!("boss"), &json!("Belton Albert"), &json!(true))
        );
        assert_eq!(boss.server.shared.info.profile.name, "boss");

        let clear = json!({ "name": "" });
        let (status, _) = boss
            .call(reqwest::Method::PUT, "/api/profile/name", clear)
            .await;
        assert_eq!(status, 200);
        assert_eq!(state_me(&boss).await["display_name"], Value::Null);
        boss.agent.shutdown().await;
    }

    async fn state_me(boss: &Boss) -> Value {
        page_state(boss).await["me"].clone()
    }

    /// A peer's hello says its owner's display name, which the page shows with the peer
    /// (`display_name`, its real name staying `name`) and on its lines in the feed. The
    /// owner's own name, set while connected, reaches the peer, which keeps it to show; cleared,
    /// the peer has none for it again.
    #[tokio::test]
    async fn a_peer_receives_the_owners_display_name_and_keeps_it_for_display() {
        let boss = boss().await;
        let (laptop, _events) = connected(&boss, "laptop", Some("Ada Lovelace")).await;
        let (unnamed, _unnamed_events) = connected(&boss, "desk", None).await;
        let state = page_state(&boss).await;
        let peer = |name: &str| {
            state["peers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|peer| peer["name"] == name)
                .cloned()
                .unwrap_or_else(|| panic!("{state}"))
        };
        assert_eq!(peer("laptop")["display_name"], "Ada Lovelace");
        assert_eq!(peer("desk")["display_name"], Value::Null);
        laptop.broadcast("Built it");
        let line = loop {
            let state = page_state(&boss).await;
            let found = state["feed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["kind"] == "chat" && item["text"] == "Built it")
                .cloned();
            if let Some(line) = found {
                break line;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(
            (&line["from"], &line["display_name"]),
            (&json!("laptop"), &json!("Ada Lovelace"))
        );

        assert!(laptop.peer_display_names().is_empty());
        let set = json!({ "name": "Belton Albert" });
        let (status, _) = boss
            .call(reqwest::Method::PUT, "/api/profile/name", set)
            .await;
        assert_eq!(status, 200);
        let boss_id = boss.agent.id();
        for peer in [&laptop, &unnamed] {
            until(|| {
                peer.peer_display_names().get(&boss_id).map(String::as_str) == Some("Belton Albert")
            })
            .await;
            // Its allowlist name stays the boss's identity.
            assert_eq!(peer.peers()[0].name, "boss");
        }
        let clear = json!({ "name": null });
        let (status, _) = boss
            .call(reqwest::Method::PUT, "/api/profile/name", clear)
            .await;
        assert_eq!(status, 200);
        until(|| laptop.peer_display_names().is_empty()).await;
        boss.agent.shutdown().await;
        laptop.shutdown().await;
        unnamed.shutdown().await;
    }
}
