//! The owner's routes that keep lead sessions in order (see [`crate::develop::Sessions`]):
//! renaming and pinning a session, archiving and restoring one, undoing a deletion, the
//! archived sessions, and a search over the sessions' titles and messages. A deleted session
//! is removed from the disk when its undo time ends, whether the page is opened again or not
//! (see [`watch`]).

use axum::extract::Query;

use super::routes::{listed, running};
use super::*;

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

/// A session was deleted: it is removed when its undo time ends (see [`watch`]).
pub(super) fn deleted(s: &Shared) {
    s.develop.deleted.notify_one();
}

/// Removes the deleted sessions from the disk as their undo time ([`develop::UNDO_MS`]) ends,
/// whether the page is opened again or not: once when the agent starts (those whose time
/// ended while it was stopped), then when the first of those left ends, and again after each
/// deletion (see [`deleted`]), until the agent stops.
pub(in crate::ui) fn watch(s: &AppState) {
    let shared = Arc::downgrade(s);
    let (deleted, agent) = (s.develop.deleted.clone(), s.agent.clone());
    tokio::spawn(async move {
        loop {
            let Some(s) = shared.upgrade() else { return };
            let next = purge(&s);
            drop(s);
            let due = async {
                match next {
                    Some(at) => {
                        tokio::time::sleep(Duration::from_millis(at.saturating_sub(now()))).await;
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = due => {}
                () = deleted.notified() => {}
            }
        }
    });
}

/// Removes the deleted sessions whose undo time ended; returns when the first of those left
/// ends. When that fails, the feed says so, and it is tried again after the undo time.
fn purge(s: &Shared) -> Option<u64> {
    let at = now();
    match Sessions::of(&s.info.profile).purge_deleted(at) {
        Ok(next) => next,
        Err(e) => {
            s.system(
                "warn",
                format!(
                    "Deleted lead sessions whose undo time ended couldn't be removed from the \
                     disk: {e:#}. The agent tries again in {} minutes.",
                    develop::UNDO_MS / 60_000
                ),
            );
            Some(at.saturating_add(develop::UNDO_MS))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct TitleBody {
    pub(super) title: String,
}

/// `POST /api/develop/sessions/{id}/title`: the owner renames a session, at hand or
/// archived; the lead doesn't name it after that.
pub(in crate::ui) async fn rename(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<TitleBody>,
) -> Result<Json<Value>, ApiError> {
    if !develop::is_id(&id) {
        return Err(not_found());
    }
    let session = Sessions::of(&s.info.profile)
        .rename(&id, &body.title)
        .map_err(refused)?
        .ok_or_else(not_found)?;
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(view(&s, &session)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct PinBody {
    pub(super) pinned: bool,
}

/// `POST /api/develop/sessions/{id}/pin`: pins a session at hand, so it is never archived to
/// make room, or unpins it.
pub(in crate::ui) async fn pin(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PinBody>,
) -> Result<Json<Value>, ApiError> {
    if !develop::is_id(&id) {
        return Err(not_found());
    }
    let session = Sessions::of(&s.info.profile)
        .pin(&id, body.pinned)
        .map_err(refused)?
        .ok_or_else(not_found)?;
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(view(&s, &session)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct ArchiveBody {
    pub(super) archived: bool,
}

/// `POST /api/develop/sessions/{id}/archive`: archives a session (not while its lead answers
/// or waits for approval: it follows nothing while archived), or restores an archived one,
/// which may archive another to make room (`archived`).
pub(in crate::ui) async fn set_archived(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ArchiveBody>,
) -> Result<Json<Value>, ApiError> {
    if !develop::is_id(&id) {
        return Err(not_found());
    }
    if body.archived {
        routes::current(&s, &id).await?;
    }
    let running = running(&s);
    let (session, other) = Sessions::of(&s.info.profile)
        .set_archived(&id, body.archived, now(), |id| running.contains(id))
        .map_err(refused)?
        .ok_or_else(not_found)?;
    moved(&s, &session, other.as_deref());
    let mut view = view(&s, &session);
    view["archived"] = json!(other);
    Ok(Json(view))
}

/// `POST /api/develop/sessions/{id}/undelete`: brings a session deleted less than
/// [`develop::UNDO_MS`] ago back where it was; at hand, that may archive another to make
/// room (`archived`).
pub(in crate::ui) async fn undelete(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let gone = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": format!(
                    "this session can't be brought back: a deleted session can be for {} \
                     minutes",
                    develop::UNDO_MS / 60_000
                ),
            })),
        )
    };
    if !develop::is_id(&id) {
        return Err(gone());
    }
    let running = running(&s);
    let (session, other) = Sessions::of(&s.info.profile)
        .undelete(&id, now(), |id| running.contains(id))
        .map_err(refused)?
        .ok_or_else(gone)?;
    moved(&s, &session, other.as_deref());
    let mut view = view(&s, &session);
    view["archived"] = json!(other);
    Ok(Json(view))
}

/// Session `session` was archived or came back, and `other` was archived to make room: what
/// they follow, the merge holds their leads took for reviews they didn't post (see
/// [`holds::archived`]), and the page, are told.
fn moved(s: &AppState, session: &Session, other: Option<&str>) {
    if session.archived_ms.is_some() {
        follow::forget(s, &session.id);
        holds::archived(s, &session.id);
    } else {
        follow::restored(s, session);
    }
    if let Some(other) = other {
        follow::forget(s, other);
        holds::archived(s, other);
        s.send(json!({ "type": "develop", "session": other }));
    }
    s.send(json!({ "type": "develop", "session": session.id }));
}

/// `GET /api/develop/archive`: the archived sessions, the latest changed first, and how
/// sessions are kept.
pub(in crate::ui) async fn list_archived(
    State(s): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let store = Sessions::of(&s.info.profile);
    let kept = store.kept(now()).map_err(internal)?;
    let sessions: Vec<Value> = store
        .archived()
        .map_err(internal)?
        .iter()
        .map(|session| listed(session.summary(), false))
        .collect();
    Ok(Json(json!({ "sessions": sessions, "kept": kept })))
}

#[derive(Deserialize)]
pub(in crate::ui) struct SearchQuery {
    #[serde(default)]
    pub(super) q: String,
}

/// `GET /api/develop/search?q=…`: the sessions, at hand and archived, whose title or
/// messages have `q`, whatever its case, the latest active first (at most
/// [`develop::MAX_FOUND`]; `more` says whether there were more).
pub(in crate::ui) async fn search(
    State(s): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let q = develop::check_query(&query.q).map_err(refused)?;
    let mut found = Sessions::of(&s.info.profile).search(&q).map_err(internal)?;
    let more = found.len() > develop::MAX_FOUND;
    found.truncate(develop::MAX_FOUND);
    let mut waiting = found
        .iter()
        .filter(|hit| hit.session.waiting)
        .map(|hit| find(&s, &hit.session.id))
        .collect::<Result<Vec<_>, _>>()?;
    holds::refresh(&s, &mut waiting).await;
    for session in &waiting {
        if let Some(hit) = found.iter_mut().find(|hit| hit.session.id == session.id) {
            hit.session = session.summary();
        }
    }
    let running = running(&s);
    let found: Vec<Value> = found
        .into_iter()
        .map(|found| {
            let answering = running.contains(&found.session.id);
            let mut shown = serde_json::to_value(&found).unwrap_or_else(|_| json!({}));
            shown["session"] = listed(found.session, answering);
            shown
        })
        .collect();
    Ok(Json(json!({ "query": q, "found": found, "more": more })))
}

#[cfg(test)]
mod tests {
    use super::super::routes::delete;
    use super::super::tests::fixture;
    use super::*;

    fn error_of(refused: ApiError) -> String {
        refused.1["error"].as_str().unwrap_or_default().to_owned()
    }

    /// The list says how sessions are kept, and gives each its title, folder, last activity
    /// and state; the owner renames, pins and archives one, restores it, deletes one and
    /// undoes it, and finds sessions by what their messages say.
    #[tokio::test]
    async fn the_owner_renames_pins_archives_deletes_with_undo_and_searches_sessions() {
        let f = fixture(false).await;
        let id = f.session().await;
        Sessions::of(&f.server.shared.info.profile)
            .update(&id, |s| {
                s.ask("Why does the parser fail on tabs?", 10)?;
                s.answer(Message::answer("It is open.", None, Vec::new(), 11));
                Ok(())
            })
            .unwrap()
            .unwrap();
        let Json(listed) = list(State(f.shared())).await.unwrap();
        let kept = &listed["kept"];
        assert_eq!(kept["how"], "archive", "{kept}");
        assert_eq!(
            (kept["at_hand"].as_u64(), kept["archived"].as_u64()),
            (Some(1), Some(0))
        );
        assert_eq!(kept["most_at_hand"], develop::MAX_SESSIONS);
        let first = &listed["sessions"][0];
        assert_eq!(first["folder"], "app");
        assert_eq!(first["title"], "Why does the parser fail on tabs?");
        assert_eq!(first["named_by"], "message");
        assert_eq!(first["state"], "idle");
        assert_eq!(first["last_activity_ms"], 11);

        let rename = |title: &str| {
            super::rename(
                State(f.shared()),
                Path(id.clone()),
                Json(TitleBody {
                    title: title.to_owned(),
                }),
            )
        };
        let Json(renamed) = rename("Tabs in the parser").await.unwrap();
        assert_eq!(renamed["title"], "Tabs in the parser");
        assert_eq!(renamed["named_by"], "owner");
        assert!(error_of(rename(" ").await.unwrap_err()).contains("empty"));

        let pin = |pinned| {
            super::pin(
                State(f.shared()),
                Path(id.clone()),
                Json(PinBody { pinned }),
            )
        };
        let Json(pinned) = pin(true).await.unwrap();
        assert_eq!(pinned["pinned"], true);
        let archive = |archived| {
            set_archived(
                State(f.shared()),
                Path(id.clone()),
                Json(ArchiveBody { archived }),
            )
        };
        let Json(archived) = archive(true).await.unwrap();
        assert!(archived["archived_ms"].is_u64(), "{archived}");
        assert!(error_of(pin(true).await.unwrap_err()).contains("restore it"));
        let (_, Json(error)) = f.ask(&id, "And now?").await.unwrap_err();
        assert!(
            error["error"].as_str().unwrap().contains("archived"),
            "{error}"
        );
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(listed["sessions"], json!([]));
        assert_eq!(listed["kept"]["archived"], 1);
        let Json(shelf) = list_archived(State(f.shared())).await.unwrap();
        assert_eq!(shelf["sessions"][0]["id"], id.as_str());

        let search =
            |q: &str| super::search(State(f.shared()), Query(SearchQuery { q: q.to_owned() }));
        let Json(found) = search("PARSER fail").await.unwrap();
        assert_eq!(found["found"][0]["session"]["id"], id.as_str());
        assert_eq!(found["found"][0]["session"]["state"], "idle");
        assert_eq!(found["found"][0]["in_title"], false);
        assert_eq!(found["found"][0]["messages"], 1);
        assert_eq!(found["more"], false);
        assert!(error_of(search("  ").await.unwrap_err()).contains("search"));

        let Json(restored) = archive(false).await.unwrap();
        assert!(restored["archived_ms"].is_null(), "{restored}");
        let Json(deleted) = delete(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(deleted["undo_ms"], develop::UNDO_MS);
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(listed["sessions"], json!([]));
        let Json(back) = undelete(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(back["title"], "Tabs in the parser");
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(listed["sessions"][0]["id"], id.as_str());
        let (status, _) = undelete(State(f.shared()), Path(id.clone()))
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::NOT_FOUND);
        f.agent.shutdown().await;
    }

    /// The list says whether a session's lead waits for the owner's approval or is answering;
    /// such a session isn't archived.
    #[tokio::test]
    async fn the_list_says_whether_a_session_is_answering_or_waiting_for_approval() {
        let f = fixture(true).await;
        let waiting = f.session().await;
        let asking = Approval {
            id: develop::new_id(),
            tool: "cancel_task".to_owned(),
            arguments: json!({ "task_id": 99 }),
            summary: "cancel task 99".to_owned(),
            state: Decision::Waiting,
            why: None,
            note: None,
            outcome: None,
            decided_ms: None,
            error: None,
        };
        Sessions::of(&f.server.shared.info.profile)
            .update(&waiting, |s| {
                s.ask("Stop the old plan", 10)?;
                s.answer(Message::asking(asking, Vec::new(), 11));
                Ok(())
            })
            .unwrap()
            .unwrap();
        let archive = |id: &str| {
            set_archived(
                State(f.shared()),
                Path(id.to_owned()),
                Json(ArchiveBody { archived: true }),
            )
        };
        assert!(error_of(archive(&waiting).await.unwrap_err()).contains("approval"));

        let answering = f.session().await;
        let started = f.lead.started.notified();
        let _ = f.ask(&answering, "What is running?").await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), started)
            .await
            .unwrap();
        let Json(listed) = list(State(f.shared())).await.unwrap();
        let state = |id: &str| {
            let sessions = listed["sessions"].as_array().unwrap();
            let session = sessions.iter().find(|s| s["id"] == id).unwrap();
            (session["state"].clone(), session["running"].clone())
        };
        assert_eq!(state(&waiting), (json!("waiting"), json!(false)));
        assert_eq!(state(&answering), (json!("answering"), json!(true)));
        assert!(error_of(archive(&answering).await.unwrap_err()).contains("answering"));
        let Json(cancelled) = cancel(State(f.shared()), Path(answering)).await.unwrap();
        assert!(cancelled["turn"].is_null(), "{cancelled}");
        f.agent.shutdown().await;
    }
}
