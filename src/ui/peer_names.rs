//! A peer's shown-as name (#1890, see [`crate::peer_names`]): **Rename…** on the Peers list
//! sets the name this agent's web UI shows a peer by, or clears it. Like every route of the web
//! UI's API but the sign-in ones, it answers only the owner's own session; no tool offers it to
//! agents connected over MCP or A2A. It is kept in the profile under the peer's real name and
//! audited there, and nothing of it goes to the peer.

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::standin::refused;
use super::{ApiError, AppState, bad_request, internal};
use crate::audit::{AuditLog, PeerNameChange, PeerNameRecord};
use crate::peer_names::Refused;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShownAs {
    /// The name to show the peer by; empty or null shows its real name again.
    #[serde(default)]
    name: Option<String>,
}

/// `PUT /api/peers/{id}/shown-as`, `{"name"}`: shows the peer on the allowlist with endpoint
/// id `id` by `name`, trimmed, from now on; empty, null or its real name clears it. Refuses a
/// name that is more than one line or longer than 64 characters, that has `@`, `#` or `:` in a
/// target's place, is `me` or `workiq`, is already this agent's or another peer's real or
/// shown-as name, or that a step's target could read as another name (see
/// [`crate::peer_names::Names::check`]), naming the field `name` and changing nothing; a 404
/// for a peer not on the allowlist. Audited under its real name, said in the feed, and the
/// page's peers sent again.
/// Answers `{"id", "name", "shown_as"}`: its real name, and the name it is shown by (null:
/// its real name).
pub(super) async fn put(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ShownAs>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let id: iroh::EndpointId = id
        .parse()
        .map_err(|_| bad_request("give the peer's full endpoint id"))?;
    let trust = s.agent.trusted();
    let Some(real) = trust.get(&id).map(|peer| peer.name.clone()) else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "that peer is not on the allowlist" })),
        ));
    };
    let allowlisted: Vec<String> = trust.peers.iter().map(|peer| peer.name.clone()).collect();
    let name = body.name.unwrap_or_default();
    let (was, now) = s
        .info
        .profile
        .set_peer_name(&real, &name, &allowlisted)
        .map_err(|error| match error.downcast_ref::<Refused>() {
            Some(why) => refused("name", why),
            None => internal(format!("{error:#}")),
        })?;
    {
        let mut names = s.peer_names.lock().unwrap();
        match &now {
            Some(shown) => names.insert(real.clone(), shown.clone()),
            None => names.remove(&real),
        };
    }
    if was != now {
        let record = PeerNameRecord {
            // Set as it is recorded.
            ts_ms: 0,
            peer_name: if now.is_some() {
                PeerNameChange::Set
            } else {
                PeerNameChange::Cleared
            },
            peer: real.clone(),
            peer_id: id,
            shown_as: now.clone(),
            was,
            by: s.info.profile.name.clone(),
        };
        AuditLog::new(s.info.profile.audit_path()).record_peer_name(record);
        s.system(
            "info",
            match &now {
                Some(shown) => format!("You now see peer {real} as {shown:?}"),
                None => format!("You see peer {real} by its real name again"),
            },
        );
        s.broadcast_peers();
    }
    Ok(Json(
        json!({ "id": id.to_string(), "name": real, "shown_as": now }),
    ))
}

#[cfg(test)]
pub(in crate::ui) mod tests {
    use std::time::Duration;

    use reqwest::Method;
    use serde_json::{Value, json};

    use super::super::develop::tests::trusted;
    use super::super::images::tests::{Boss, boss};
    use crate::agent::{Agent, AgentConfig, Event, Network};
    use crate::audit::{AuditLog, AuditRecord, PeerNameChange, PeerNameRecord};

    /// Peer `name`, on `boss`'s allowlist and `boss` on its, connected to it; its owner is read
    /// as `display_name`, if any. Its events, which keep it running.
    pub(in crate::ui) async fn connected(
        boss: &Boss,
        name: &str,
        display_name: Option<&str>,
    ) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<Event>) {
        let mut config = AgentConfig::new(name, iroh::SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.display_name = display_name.map(str::to_owned);
        config
            .trust
            .allow(trusted("boss", boss.agent.id(), Vec::new()));
        let (peer, events) = Agent::bind(config).await.unwrap();
        boss.agent.allow(trusted(name, peer.id(), Vec::new()));
        boss.agent.connect(peer.addr()).await.unwrap();
        until(|| boss.agent.peers().iter().any(|p| p.name == name)).await;
        boss.server.shared.page_state.refreshed().await;
        (peer, events)
    }

    /// Waits until `done`, for at most 30 seconds.
    pub(in crate::ui) async fn until(done: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("it never happened");
    }

    /// The status `boss`'s web UI answers `PUT path` with `body`, without its access token.
    async fn anonymous(boss: &Boss, path: &str, body: Value) -> u16 {
        let port = boss
            .server
            .shared
            .port
            .load(std::sync::atomic::Ordering::Relaxed);
        crate::workiq::client::http_client_builder(Duration::from_secs(60))
            .unwrap()
            .no_proxy()
            .build()
            .unwrap()
            .put(format!("http://127.0.0.1:{port}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    /// The changes of shown-as names `boss`'s audit has, oldest first.
    fn audited(boss: &Boss) -> Vec<PeerNameRecord> {
        AuditLog::read_records(&boss.server.shared.info.profile.audit_path(), 100)
            .unwrap()
            .into_iter()
            .filter_map(|record| match record {
                AuditRecord::PeerName(record) => Some(*record),
                _ => None,
            })
            .collect()
    }

    /// The entry of peer `name` in list `list` of the page's state `state`.
    fn entry<'a>(state: &'a Value, list: &str, name: &str) -> &'a Value {
        state[list]
            .as_array()
            .unwrap()
            .iter()
            .find(|peer| peer["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {list}: {state}"))
    }

    fn record(peer: &Agent, shown_as: Option<&str>, was: Option<&str>) -> PeerNameRecord {
        PeerNameRecord {
            ts_ms: 0,
            peer_name: if shown_as.is_some() {
                PeerNameChange::Set
            } else {
                PeerNameChange::Cleared
            },
            peer: "belton-devbox-office2".into(),
            peer_id: peer.id(),
            shown_as: shown_as.map(str::to_owned),
            was: was.map(str::to_owned),
            by: "boss".into(),
        }
    }

    fn untimed(records: Vec<PeerNameRecord>) -> Vec<PeerNameRecord> {
        records
            .into_iter()
            .map(|record| PeerNameRecord { ts_ms: 0, ..record })
            .collect()
    }

    /// Only the owner, with the web UI's access token, sets the name a peer is shown by: kept
    /// under its real name and audited there, by the profile's name, on its card and in the
    /// feed, and refused for a name another peer has. A plan saved naming the peer by it is
    /// saved with its real name.
    #[tokio::test]
    async fn only_the_owner_sets_a_peers_shown_as_name_and_each_change_is_audited() {
        let boss = boss().await;
        let (office, _events) = connected(&boss, "belton-devbox-office2", None).await;
        let w1 = iroh::SecretKey::generate().public();
        boss.agent.allow(trusted("w1", w1, Vec::new()));
        let path = format!("/api/peers/{}/shown-as", office.id());
        let body = json!({ "name": " Office 2 " });
        assert_eq!(anonymous(&boss, &path, body.clone()).await, 401);
        assert!(audited(&boss).is_empty());
        let (_, state) = boss.get("/api/state").await;
        assert_eq!(
            entry(&state, "trusted", "belton-devbox-office2")["shown_as"],
            Value::Null
        );

        let (status, set) = boss.call(Method::PUT, &path, body.clone()).await;
        let id = office.id().to_string();
        let answer = json!({ "id": id, "name": "belton-devbox-office2", "shown_as": "Office 2" });
        assert_eq!((status, set), (200, answer.clone()));
        let saved = boss.server.shared.info.profile.reload().unwrap();
        assert_eq!(
            saved.config.peer_names,
            [("belton-devbox-office2".to_owned(), "Office 2".to_owned())].into()
        );
        assert_eq!(
            untimed(audited(&boss)),
            [record(&office, Some("Office 2"), None)]
        );
        // The same name again changes nothing, and isn't audited again.
        assert_eq!(boss.call(Method::PUT, &path, body).await, (200, answer));
        assert_eq!(audited(&boss).len(), 1);

        // Its card, its allowlist entry, the squads and every other place the page names it
        // (the map), and the feed show it by both names.
        let (_, state) = boss.get("/api/state").await;
        assert_eq!(
            entry(&state, "peers", "belton-devbox-office2")["shown_as"],
            "Office 2"
        );
        assert_eq!(
            entry(&state, "trusted", "belton-devbox-office2")["shown_as"],
            "Office 2"
        );
        assert_eq!(entry(&state, "trusted", "w1")["shown_as"], Value::Null);
        let any = &state["squads"][0];
        assert_eq!(any["name"], "any");
        assert_eq!(
            entry(any, "members", "belton-devbox-office2")["shown_as"],
            "Office 2"
        );
        assert_eq!(
            state["peer_names"],
            json!({ "belton-devbox-office2": "Office 2" })
        );
        let said = "You now see peer belton-devbox-office2 as \"Office 2\"";
        let feed = state["feed"].as_array().unwrap();
        assert!(feed.iter().any(|item| item["text"] == said), "{feed:?}");
        office.broadcast("Built it");
        let chat = loop {
            let (_, state) = boss.get("/api/state").await;
            let found = state["feed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["kind"] == "chat" && item["text"] == "Built it");
            if let Some(chat) = found {
                break chat.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(
            (&chat["from"], &chat["shown_as"]),
            (&json!("belton-devbox-office2"), &json!("Office 2"))
        );
        // The peer is told nothing: its allowlist still names the boss, and its peers too.
        assert_eq!(office.peers()[0].name, "boss");

        // A name that already points to another peer, or to this agent, is refused.
        let w1_path = format!("/api/peers/{w1}/shown-as");
        for (name, why) in [
            (
                "office 2",
                "peer belton-devbox-office2 is already shown as \"office 2\": pick another name",
            ),
            (
                "Belton-devbox-office2",
                "\"Belton-devbox-office2\" is already the name of peer belton-devbox-office2: \
                 pick another name",
            ),
            (
                "boss",
                "\"boss\" is this agent's own name: pick another name",
            ),
        ] {
            let refused = boss
                .call(Method::PUT, &w1_path, json!({ "name": name }))
                .await;
            assert_eq!(
                refused,
                (400, json!({ "error": why, "field": "name" })),
                "{name}"
            );
        }
        let stranger = iroh::SecretKey::generate().public();
        let path = format!("/api/peers/{stranger}/shown-as");
        let (status, _) = boss.call(Method::PUT, &path, json!({ "name": "X" })).await;
        assert_eq!(status, 404);
        assert_eq!(audited(&boss).len(), 1);

        // A plan the page saves naming it by its shown-as name keeps its real name.
        let playbook = json!({
            "name": "ship",
            "description": "Ship it",
            "text": "impl @Office 2:data Build it\ncheck after impl @w1 Check it",
        });
        let (status, saved) = boss.post("/api/playbooks", playbook).await;
        assert_eq!(status, 200, "{saved}");
        let (_, listed) = boss.get("/api/playbooks").await;
        let ship = entry(&listed, "playbooks", "ship");
        assert_eq!(
            ship["text"],
            "impl @belton-devbox-office2:data Build it\ncheck after impl @w1 Check it"
        );
        boss.agent.shutdown().await;
        office.shutdown().await;
    }

    /// Clearing a peer's shown-as name, with an empty name, null or its real name, shows it by
    /// its real name again everywhere, audited; a step can't name it by the old name any more.
    #[tokio::test]
    async fn clearing_a_shown_as_name_brings_back_the_real_one() {
        let boss = boss().await;
        let (office, _events) = connected(&boss, "belton-devbox-office2", None).await;
        let path = format!("/api/peers/{}/shown-as", office.id());
        let id = office.id().to_string();
        let names = || boss.server.shared.shown_names();
        for clear in [
            json!({ "name": "" }),
            json!({}),
            json!({ "name": "belton-devbox-office2" }),
        ] {
            let set = json!({ "name": "Office 2" });
            assert_eq!(boss.call(Method::PUT, &path, set).await.0, 200);
            assert_eq!(
                names().real_move_target("Office 2"),
                "@belton-devbox-office2"
            );
            let (status, cleared) = boss.call(Method::PUT, &path, clear.clone()).await;
            assert_eq!(
                (status, cleared),
                (
                    200,
                    json!({ "id": id, "name": "belton-devbox-office2", "shown_as": null })
                ),
                "{clear}"
            );
            let (_, state) = boss.get("/api/state").await;
            assert_eq!(
                entry(&state, "peers", "belton-devbox-office2")["shown_as"],
                Value::Null
            );
            assert_eq!(
                entry(&state, "trusted", "belton-devbox-office2")["shown_as"],
                Value::Null
            );
            assert_eq!(state["peer_names"], json!({}));
            let saved = boss.server.shared.info.profile.reload().unwrap();
            assert!(saved.config.peer_names.is_empty());
            assert_eq!(names().real_move_target("Office 2"), "Office 2");
            let text = "impl @Office 2:data Build it";
            assert_eq!(names().real_targets(text), text);
        }
        let set = record(&office, Some("Office 2"), None);
        let cleared = record(&office, None, Some("Office 2"));
        assert_eq!(
            untimed(audited(&boss)),
            [
                set.clone(),
                cleared.clone(),
                set.clone(),
                cleared.clone(),
                set,
                cleared
            ]
        );
        let said = "You see peer belton-devbox-office2 by its real name again";
        let (_, state) = boss.get("/api/state").await;
        let feed = state["feed"].as_array().unwrap();
        assert!(feed.iter().any(|item| item["text"] == said), "{feed:?}");
        boss.agent.shutdown().await;
        office.shutdown().await;
    }
}
