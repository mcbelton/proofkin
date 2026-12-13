//! The owner's routes for lead sessions (`/api/develop/...`): listing, starting and
//! deleting sessions, sending a message, cancelling a turn, answering the lead's requests
//! for approval, and the session's mode and the lead's budgets; and the peers a session
//! may run its turns on.

use super::*;

fn trimmed(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Refuses Codex for a lead: it can't reach the lead tools.
pub(super) fn no_codex(provider: Provider) -> Result<(), ApiError> {
    if provider == Provider::Codex {
        return Err(bad_request(
            "a lead reads through the lead tools, and Codex tasks can't use MCP servers here: \
             use Copilot or Claude",
        ));
    }
    Ok(())
}

/// What runs a lead's turn with `provider` on this agent: its executor, if it serves it, else
/// one started for the turn with the profile's own sign-in to it (see [`here`]). Refused,
/// with the sign-in command, when the profile isn't signed in to it.
pub(super) fn executor_for(s: &Shared, provider: Provider) -> Result<here::Runner, ApiError> {
    no_codex(provider)?;
    if let Some(executor) = s
        .executor
        .clone()
        .filter(|e| e.providers().contains(&provider))
    {
        return Ok(here::Runner::Own(executor));
    }
    let profile = s.profile_now();
    if crate::plan_draft::signed_in(&profile).contains(&provider) {
        return Ok(here::Runner::Start(provider));
    }
    Err(bad_request(here::refusal(&profile, provider)))
}

/// Peer `name`, connected, which runs lead turns with `provider` in folder `folder` it shares
/// with this agent.
pub(super) fn lead_peer(
    s: &Shared,
    name: &str,
    provider: Provider,
    folder: &str,
) -> Result<PeerInfo, ApiError> {
    no_codex(provider)?;
    let peer = s
        .agent
        .peers()
        .into_iter()
        .find(|peer| peer.name == name)
        .ok_or_else(|| {
            bad_request(format!(
                "{name} isn't connected: the lead's turns run there, so ask when it is"
            ))
        })?;
    if !s.agent.lead_turn_peers().contains(&peer.id) {
        return Err(bad_request(format!(
            "{name} doesn't run lead turns: update it to a newer Proofkin"
        )));
    }
    if !peer.capabilities.contains(&provider) {
        return Err(bad_request(format!("{name} doesn't serve {provider}")));
    }
    let Some(share) = peer.shares.iter().find(|share| share.name == folder) else {
        return Err(bad_request(format!(
            "{name} shares no folder {folder:?} with this agent"
        )));
    };
    if share.repo.is_none() {
        return Err(bad_request(format!(
            "{name}'s folder {folder} isn't linked to a repository: a lead reads a repository's \
             code"
        )));
    }
    Ok(peer)
}

/// The peers a lead's turns may run on, each with its `state`: `ready`, `paused` (by this
/// agent's owner or its own: it takes no new work) or `offline` (on standby, or not
/// connected). The connected peers that run lead turns with a provider that takes the lead
/// tools, in a folder they share with this agent that is linked to a repository: their name,
/// those providers and those folders (each with its repository). Then the trusted peers that
/// `sessions` ran on that aren't connected now: offline, with the providers those sessions
/// used, and no folders (what they share is known once they connect).
fn lead_peers(s: &Shared, sessions: &[Session]) -> Vec<Value> {
    let running = s.agent.lead_turn_peers();
    let connected = s.agent.peers();
    let mut peers: Vec<Value> = connected
        .iter()
        .filter(|peer| running.contains(&peer.id))
        .filter_map(|peer| {
            let providers: Vec<Provider> = peer
                .capabilities
                .iter()
                .copied()
                .filter(|p| *p != Provider::Codex)
                .collect();
            let folders: Vec<Value> = peer
                .shares
                .iter()
                .filter_map(|share| {
                    let repo = share.repo.as_deref()?;
                    Some(json!({ "name": share.name, "repo": repo }))
                })
                .collect();
            if providers.is_empty() || folders.is_empty() {
                return None;
            }
            let state = if peer.availability.standby {
                "offline"
            } else if peer.pause().is_some() {
                "paused"
            } else {
                "ready"
            };
            Some(json!({
                "name": peer.name,
                "providers": providers,
                "folders": folders,
                "state": state,
            }))
        })
        .collect();
    let trusted = s.agent.trusted();
    let mut offline: BTreeMap<&str, Vec<Provider>> = BTreeMap::new();
    for session in sessions {
        let Some(name) = session.peer.as_deref() else {
            continue;
        };
        if session.provider == Provider::Codex
            || connected.iter().any(|peer| peer.name == name)
            || trusted.get_by_name(name).is_none()
        {
            continue;
        }
        let providers = offline.entry(name).or_default();
        if !providers.contains(&session.provider) {
            providers.push(session.provider);
        }
    }
    peers.extend(offline.into_iter().map(|(name, providers)| {
        json!({ "name": name, "providers": providers, "folders": [], "state": "offline" })
    }));
    peers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    peers
}

pub(in crate::ui) fn find(s: &Shared, id: &str) -> Result<Session, ApiError> {
    if !develop::is_id(id) {
        return Err(not_found());
    }
    Sessions::of(&s.info.profile)
        .get(id)
        .map_err(internal)?
        .ok_or_else(not_found)
}

/// A session as the page shows it, with its running turn's live status, the plans its lead is
/// drafting (`drafting`, see [`drafts`]), what its turns used (and each turn's cost: see
/// [`cost::costs`]), the change its lead waits for the owner to approve, and its watch (see
/// [`watch::view`]).
pub(super) fn view(s: &Shared, session: &Session) -> Value {
    let mut view = serde_json::to_value(session).unwrap_or_else(|_| json!({}));
    view["turn"] = s.develop.turn_view(&session.id).unwrap_or(Value::Null);
    view["drafting"] = json!(session.follow.drafts);
    view["usage"] = json!(session.usage());
    view["waiting"] = json!(session.waiting());
    view["follow"] = follow::view(session);
    view["watch"] = watch::view(s, session);
    let costs = cost::costs(session, &cost::offered(s, session));
    if let Some(messages) = view["messages"].as_array_mut() {
        for (message, cost) in messages.iter_mut().zip(costs) {
            if let Some(cost) = cost {
                message["cost"] = cost;
            }
        }
        // The owner's images, each with the link that serves it.
        for (at, (message, kept)) in messages.iter_mut().zip(&session.messages).enumerate() {
            if !kept.images.is_empty() {
                let base = format!("/api/develop/sessions/{}/messages/{at}/images", session.id);
                message["images"] = json!(crate::images::shown(&kept.images, &base));
            }
        }
    }
    view
}

/// `GET /api/develop/sessions`: the sessions at hand, the latest changed first, each with
/// whether it is answering or waiting for the owner's approval (`state`), and how sessions
/// are kept (`kept`: those past the most at hand are archived, and how many are); whether a
/// lead runs on this agent (`here`: see [`here::view`]), the peers it may run on, and the
/// session keeping watch (`watching`, see [`watch`]).
pub(in crate::ui) async fn list(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let store = Sessions::of(&s.info.profile);
    let kept = store.kept(now()).map_err(internal)?;
    let sessions = store.list().map_err(internal)?;
    let running = running(&s);
    let listed: Vec<Value> = sessions
        .iter()
        .map(|session| listed(session.summary(), running.contains(&session.id)))
        .collect();
    Ok(Json(json!({
        "sessions": listed,
        "kept": kept,
        "here": here::view(&s),
        "peers": lead_peers(&s, &sessions),
        "watching": follow::watching(&s),
        "limits": {
            "sessions": develop::MAX_SESSIONS,
            "archived": develop::MAX_ARCHIVED,
            "messages": develop::MAX_MESSAGES,
            "message_chars": develop::MAX_MESSAGE_CHARS,
        },
    })))
}

/// The sessions whose lead is answering now.
pub(super) fn running(s: &Shared) -> HashSet<String> {
    s.develop.turns().keys().cloned().collect()
}

/// A session as a list shows it: its summary, whether its lead is answering (`running`),
/// and its `state`: `answering`, `waiting` (for the owner's approval) or `idle`.
pub(super) fn listed(summary: develop::Summary, running: bool) -> Value {
    let state = if running {
        "answering"
    } else if summary.waiting {
        "waiting"
    } else {
        "idle"
    };
    let mut listed = serde_json::to_value(summary).unwrap_or_else(|_| json!({}));
    listed["running"] = json!(running);
    listed["state"] = json!(state);
    listed
}

#[derive(Deserialize)]
pub(in crate::ui) struct CreateBody {
    pub(super) folder: String,
    pub(super) provider: Provider,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) effort: Option<String>,
    #[serde(default)]
    pub(super) title: Option<String>,
    #[serde(default)]
    pub(super) mode: Mode,
    /// The peer that runs its turns, in a folder it shares with this agent; none: this agent.
    #[serde(default)]
    pub(super) peer: Option<String>,
    /// The project of several repositories it plans in.
    #[serde(default)]
    pub(super) project: Option<String>,
}

/// `POST /api/develop/sessions`: starts a session in a folder this agent shares, a Git
/// repository, or in one a peer that runs lead turns shares with it.
pub(in crate::ui) async fn create(
    State(s): State<AppState>,
    Json(body): Json<CreateBody>,
) -> Result<Json<Value>, ApiError> {
    let folder = body.folder.trim();
    let peer = trimmed(body.peer);
    let share = match &peer {
        Some(name) => {
            lead_peer(&s, name, body.provider, folder)?;
            None
        }
        None => {
            let share =
                s.agent.shares().get(folder).cloned().ok_or_else(|| {
                    bad_request(format!("this agent shares no folder {folder:?}"))
                })?;
            executor_for(&s, body.provider)?;
            Some(share)
        }
    };
    let model = trimmed(body.model);
    if let Some(model) = &model {
        crate::models::check_name(model).map_err(|e| bad_request(format!("{e:#}")))?;
    }
    let effort = trimmed(body.effort).map(|e| e.to_ascii_lowercase());
    if let Some(effort) = &effort {
        crate::models::check_effort(effort).map_err(|e| bad_request(format!("{e:#}")))?;
    }
    if let Some(share) = &share
        && Worktree::check_base(&share.path).await.is_err()
    {
        return Err(bad_request(format!(
            "folder {folder} isn't a Git repository with a commit: a lead reads a checkout of it"
        )));
    }
    let project = trimmed(body.project);
    if let Some(name) = &project {
        crate::project::ProjectStore::load(&s.profile_now().projects_path())
            .map_err(internal)?
            .find(name)
            .map_err(|e| bad_request(format!("{e:#}")))?;
    }
    let running = running(&s);
    let (session, archived) = Sessions::of(&s.info.profile)
        .start(
            NewSession {
                title: body.title.unwrap_or_default(),
                folder: share.map_or_else(|| folder.to_owned(), |share| share.name),
                provider: body.provider,
                model,
                effort,
                mode: body.mode,
                peer,
                project,
            },
            now(),
            |id| running.contains(id),
        )
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if let Some(archived) = &archived {
        follow::forget(&s, archived);
        holds::archived(&s, archived);
    }
    s.send(json!({ "type": "develop", "session": session.id }));
    let mut view = view(&s, &session);
    view["archived"] = json!(archived);
    Ok(Json(view))
}

/// `GET /api/develop/sessions/{id}`: a session with its messages and running turn.
pub(in crate::ui) async fn get(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let session = find(&s, &id)?;
    Ok(Json(view(&s, &session)))
}

/// `DELETE /api/develop/sessions/{id}`: stops its turn, if one runs, and the plans its lead is
/// drafting, and deletes it (at hand or archived), releasing the merges its lead held for its
/// reviews (see [`holds`]); `POST /api/develop/sessions/{id}/undelete` brings it back within
/// `undo_ms`, after which it is removed from the disk (see [`kept::watch`]).
pub(in crate::ui) async fn delete(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if !develop::is_id(&id) {
        return Err(not_found());
    }
    stop_turn(&s, &id);
    let at = now();
    if !Sessions::of(&s.info.profile)
        .delete(&id, at)
        .map_err(internal)?
    {
        return Err(not_found());
    }
    drafts::session_deleted(&s, &id);
    follow::forget(&s, &id);
    holds::session_deleted(&s, &id);
    kept::deleted(&s);
    s.send(json!({ "type": "develop", "session": id, "deleted": true }));
    Ok(Json(json!({
        "deleted": id,
        "undo_ms": develop::UNDO_MS,
        "undo_until_ms": at.saturating_add(develop::UNDO_MS),
    })))
}

/// Stops session `id`'s running turn, unless its answer is being saved: closes its lead tools
/// and aborts it. Returns the tool calls it made, if it stopped one.
fn stop_turn(s: &Shared, id: &str) -> Option<Vec<ToolCall>> {
    let turn = {
        let mut turns = s.develop.turns();
        if turns.get(id).is_none_or(|t| t.finishing) {
            return None;
        }
        turns.remove(id)?
    };
    let (calls, _) = s.develop.close_tools(&turn.id);
    if let Some(abort) = turn.abort {
        abort.abort();
    }
    Some(calls)
}

/// `POST /api/develop/sessions/{id}/cancel`: cancels the lead's running turn.
pub(in crate::ui) async fn cancel(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let session = find(&s, &id)?;
    let Some(calls) = stop_turn(&s, &id) else {
        return Err(bad_request("the lead isn't answering in this session"));
    };
    let message = Message::ended(Ended::Cancelled, "You cancelled this turn.", calls, now());
    let session = Sessions::of(&s.info.profile)
        .update(&id, |session| {
            session.answer(message);
            Ok(())
        })
        .map_err(internal)?
        .map_or(session, |(session, ())| session);
    holds::turn_ended(&s, &session);
    s.send(json!({ "type": "develop", "session": id }));
    follow::after_turn(&s, &id);
    Ok(Json(view(&s, &session)))
}

#[derive(Deserialize)]
pub(in crate::ui) struct MessageBody {
    pub(super) text: String,
    /// The images sent with it (see [`crate::ui::images`]).
    #[serde(default)]
    pub(super) images: Vec<crate::images::NewImage>,
    /// The documents, topics and links attached to it (see [`crate::attachments`]).
    #[serde(default)]
    pub(super) attachments: crate::attachments::Attachments,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct DecideBody {
    pub(super) approve: bool,
    #[serde(default)]
    pub(super) note: Option<String>,
    /// The owner's own wording of the decision the lead proposed to remember or update (see
    /// [`remember`]), which they approve as they reworded it.
    #[serde(default)]
    pub(super) decision: Option<String>,
}

/// `POST /api/develop/approvals/{id}`: the owner approves the change the lead asked for (it
/// is made now) or rejects it, with a note if they like. A decision the lead proposed to
/// remember or update may be approved as the owner rewords it (`decision`). What came of it is
/// the lead's next turn.
pub(in crate::ui) async fn approve(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<DecideBody>,
) -> Result<Json<Value>, ApiError> {
    let note = trimmed(body.note)
        .map(|note| develop::check_message(&note))
        .transpose()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let answer = match (body.approve, body.decision) {
        (true, Some(decision)) => Answer::Reworded {
            decision: decisions::checked(&decision).map_err(bad_request)?,
            note,
        },
        (false, Some(_)) => {
            return Err(bad_request(
                "a decision is reworded only to approve it: leave it out to reject the request",
            ));
        }
        (true, None) => Answer::Approve(note),
        (false, None) => Answer::Reject(note),
    };
    decide(&s, &id, answer).await.map(Json)
}

/// The owner's answer to a lead's request for approval.
pub(in crate::ui) enum Answer {
    Approve(Option<String>),
    Reject(Option<String>),
    /// They changed the plan the lead asked to run in the plan editor, and ran it from there.
    Edited(String),
    /// They reworded the decision the lead proposed to remember or update, and approved it.
    Reworded {
        decision: String,
        note: Option<String>,
    },
}

/// Answers the lead's request `id`: makes the change if the owner approves, records the
/// answer in its session and starts the lead's next turn with it. Returns the session,
/// what came of it (`outcome`, and `result` for a change made) and, if the next turn
/// couldn't start, why (`next_turn`). A review whose pull request merged or closed meanwhile
/// isn't posted: the session asks the owner instead to file its findings as an issue (see
/// [`holds::offer`]), and the lead's next turn waits for that answer (`offered`).
pub(in crate::ui) async fn decide(
    s: &AppState,
    id: &str,
    answer: Answer,
) -> Result<Value, ApiError> {
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "there is no such request for approval" })),
        )
    };
    if !develop::is_id(id) {
        return Err(missing());
    }
    let _deciding = s
        .develop
        .deciding(id)
        .ok_or_else(|| bad_request("this request is being answered already"))?;
    let store = Sessions::of(&s.info.profile);
    let (session, approval) = store
        .with_approval(id)
        .map_err(internal)?
        .ok_or_else(missing)?;
    if approval.state != Decision::Waiting {
        return Err(bad_request("this request was answered already"));
    }
    let origin = Origin::of(&session);
    let asked = &approval.summary;
    // The issue the owner is offered instead of a review that couldn't be posted.
    let mut offer = None;
    let (state, note, made, result, text) = match answer {
        Answer::Reject(note) => {
            remember::rejected(s, &origin, &approval);
            let released = holds::rejected(s, &origin, &approval).unwrap_or_default();
            (
                Decision::Rejected,
                note,
                None,
                Value::Null,
                format!("I rejected your request to {asked}.{released}"),
            )
        }
        Answer::Approve(note) => {
            let outcome = match Change::asked(&approval.tool, &approval.arguments) {
                Ok(change) => match never::refused(s, &session.id, &change) {
                    Some(why) => {
                        let refused = Err(anyhow!("{why}"));
                        record(s, &origin, &change, &approval.arguments, None, &refused);
                        refused
                    }
                    None => carry_out(s, &origin, &change, &approval.arguments).await,
                },
                Err(e) => Err(e),
            };
            let made = made_call(&approval.tool, &approval.arguments, &outcome);
            match outcome {
                Ok(done) => (
                    Decision::Approved,
                    note,
                    Some(made),
                    done.result,
                    format!("I approved your request to {asked}: {}.", done.text),
                ),
                Err(e) => {
                    let text = match e.downcast_ref::<holds::Closed>() {
                        Some(closed) => {
                            offer = Some(holds::offer(closed));
                            format!(
                                "I approved your request to {asked}, but it wasn't posted: \
                                 {closed}. Its findings are offered as an issue instead."
                            )
                        }
                        None => format!(
                            "I approved your request to {asked}, but it failed: {}",
                            crate::redact::redact(&format!("{e:#}")).0
                        ),
                    };
                    (Decision::Approved, note, Some(made), Value::Null, text)
                }
            }
        }
        Answer::Reworded { decision, note } => {
            let proposal = remember::Proposal::of_request(&approval.tool, &approval.arguments)
                .ok()
                .and_then(|proposal| proposal.reworded(&decision))
                .ok_or_else(|| {
                    bad_request(
                        "only a decision the lead proposes to remember or update can be \
                         reworded: approve or reject this request",
                    )
                })?;
            let arguments = proposal.stored();
            let change = Change::Decisions(proposal);
            let outcome = carry_out(s, &origin, &change, &arguments).await;
            let made = made_call(&approval.tool, &arguments, &outcome);
            let reworded = format!(
                "I reworded the decision as \"{decision}\" and approved your request to {asked}"
            );
            match outcome {
                Ok(done) => (
                    Decision::Approved,
                    note,
                    Some(made),
                    done.result,
                    format!("{reworded}: {}.", done.text),
                ),
                Err(e) => (
                    Decision::Approved,
                    note,
                    Some(made),
                    Value::Null,
                    format!(
                        "{reworded}, but it failed: {}",
                        crate::redact::redact(&format!("{e:#}")).0
                    ),
                ),
            }
        }
        Answer::Edited(plan) => {
            if approval.tool != "run_plan" {
                return Err(bad_request(
                    "this request isn't for a plan: approve or reject it in its lead session",
                ));
            }
            let arguments = json!({ "plan": plan });
            let outcome = carry_out(s, &origin, &Change::RunPlan(plan), &arguments).await;
            let made = made_call("run_plan", &arguments, &outcome);
            let done = outcome.map_err(|e| bad_request(format!("{e:#}")))?;
            (
                Decision::Approved,
                None,
                Some(made),
                done.result,
                format!(
                    "I changed the plan you asked to run in the plan editor, and ran it from \
                     there: {}.",
                    done.text
                ),
            )
        }
    };
    let text = match &note {
        Some(note) => format!("{text}\n\nMy note: {note}"),
        None => text,
    };
    let message = Message::decided(id, &text, made, now());
    let saved = store.update(&session.id, |session| {
        let added = session.decide(id, state, note, message)?;
        // The offer is the lead's request now: the owner answers it before the lead's turn.
        let offered = match offer {
            Some(offer) if added => {
                session.answer(Message::asking(offer, Vec::new(), now()));
                true
            }
            _ => false,
        };
        Ok(offered)
    });
    let (session, offered) = match saved {
        Ok(Some(saved)) => saved,
        Ok(None) => return Err(not_found()),
        Err(e) => return Err(bad_request(format!("{e:#}"))),
    };
    s.send(json!({ "type": "develop", "session": session.id }));
    let mut reply = json!({ "outcome": text, "result": result });
    if offered {
        reply["session"] = view(s, &session);
        reply["offered"] = json!(true);
        return Ok(reply);
    }
    match begin(s, &session.id, None) {
        Ok(session) => reply["session"] = view(s, &session),
        Err((_, Json(error))) => {
            reply["session"] = view(s, &session);
            reply["next_turn"] = error["error"].clone();
            // Refused because the agent restarts in a moment: a notice, not a failure (#1800).
            if error["restarting"] == true {
                reply["restarting"] = json!(true);
            }
            // No turn reviews what the lead held for a review now.
            holds::turn_ended(s, &session);
            follow::after_turn(s, &session.id);
        }
    }
    Ok(reply)
}

/// The change an approved request made, as its session keeps it.
fn made_call(tool: &str, arguments: &Value, outcome: &Result<Done>) -> ToolCall {
    let (text, error) = match outcome {
        Ok(done) => (
            serde_json::to_string_pretty(&done.result).unwrap_or_default(),
            false,
        ),
        Err(e) => (format!("{e:#}"), true),
    };
    ToolCall {
        name: tool.to_owned(),
        arguments: arguments.clone(),
        result: develop::cut(&crate::redact::redact(&text).0, develop::MAX_TOOL_RESULT),
        error,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::ui) struct ModeBody {
    pub(super) mode: Mode,
}

/// `POST /api/develop/sessions/{id}/mode`: whether the session's lead asks the owner before
/// each change (`ask_first`) or acts on its own (`on_its_own`), from its next turn.
pub(in crate::ui) async fn set_mode(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ModeBody>,
) -> Result<Json<Value>, ApiError> {
    find(&s, &id)?;
    let session = Sessions::of(&s.info.profile)
        .update(&id, |session| {
            session.mode = body.mode;
            Ok(())
        })
        .map_err(internal)?
        .ok_or_else(not_found)?
        .0;
    s.send(json!({ "type": "develop", "session": id }));
    Ok(Json(view(&s, &session)))
}

fn settings_view(store: &Sessions, settings: Settings) -> Result<Value, ApiError> {
    Ok(json!({
        "settings": settings,
        "turns_today": store.turns_today(now()).map_err(internal)?,
        "limits": {
            "turns_per_day": Settings::MAX_TURNS_PER_DAY,
            "turn_minutes": Settings::MAX_TURN_MINUTES,
            "tool_calls": develop::MAX_TOOL_CALLS,
        },
    }))
}

/// `GET /api/develop/settings`: the lead's budgets (turns a day for the profile, minutes a
/// turn, tool calls a turn), how many turns it had today (UTC) and the most each may be.
pub(in crate::ui) async fn settings(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let store = Sessions::of(&s.info.profile);
    let settings = store.settings().map_err(internal)?;
    settings_view(&store, settings).map(Json)
}

/// `POST /api/develop/settings`: changes the lead's budgets.
pub(in crate::ui) async fn set_settings(
    State(s): State<AppState>,
    Json(body): Json<Settings>,
) -> Result<Json<Value>, ApiError> {
    let store = Sessions::of(&s.info.profile);
    let settings = store
        .set_settings(body)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.send(json!({ "type": "develop" }));
    settings_view(&store, settings).map(Json)
}

/// `POST /api/develop/sessions/{id}/messages`: the owner's message, and the lead's turn
/// that answers it (one at a time). Images sent with it are kept with it and attached to that
/// turn by the lead's runner, refused unless its model takes them (see
/// [`crate::ui::images`]). The documents, topics and links attached to it are read here first
/// (see [`crate::attachments::gather`]), kept with it, and go in that turn's prompt as external
/// content; later turns read one again with the `read_attachment` lead tool.
pub(in crate::ui) async fn send(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<MessageBody>,
) -> Result<Json<Value>, ApiError> {
    let text = develop::check_message(&body.text).map_err(|e| bad_request(format!("{e:#}")))?;
    if !body.images.is_empty() {
        super::super::images::checked(&body.images)?;
        let session = find(&s, &id)?;
        super::super::images::session_takes(&s, &session)
            .await
            .map_err(|e| super::super::images::refused(format!("{e:#}")))?;
    }
    let attached = if body.attachments.is_empty() {
        Vec::new()
    } else {
        find(&s, &id)?;
        crate::attachments::gather(&s.profile_now(), &body.attachments)
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?
    };
    let session = begin_with(&s, &id, Some(&text), &body.images, attached)?;
    Ok(Json(view(&s, &session)))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        fixture, fixture_serving_nothing, refused_after, request_of, trusted,
    };
    use super::*;

    #[tokio::test]
    async fn a_lead_session_needs_a_shared_git_folder_and_a_provider_that_takes_mcp() {
        let f = fixture(false).await;
        let made = |folder: &str, provider| {
            create(
                State(f.shared()),
                Json(CreateBody {
                    folder: folder.to_owned(),
                    provider,
                    model: None,
                    effort: None,
                    title: Some("Plan the release".to_owned()),
                    mode: Mode::AskFirst,
                    peer: None,
                    project: None,
                }),
            )
        };
        let (_, Json(error)) = made("other", Provider::Copilot).await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("shares no folder"),
            "{error}"
        );
        let (_, Json(error)) = made("app", Provider::Codex).await.unwrap_err();
        assert!(
            error["error"].as_str().unwrap().contains("Codex"),
            "{error}"
        );
        // Neither this agent's executor nor the profile's sign-ins run Claude.
        let (_, Json(error)) = made("app", Provider::Claude).await.unwrap_err();
        let error = error["error"].as_str().unwrap();
        assert!(
            error.contains("a lead can't run here with it: proofkin auth login claude --profile"),
            "{error}"
        );

        let Json(session) = made("app", Provider::Copilot).await.unwrap();
        assert_eq!(session["title"], "Plan the release");
        assert_eq!(session["folder"], "app");
        assert!(session["turn"].is_null());
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(listed["sessions"][0]["id"], session["id"]);
        assert_eq!(listed["sessions"][0]["running"], false);
        assert_eq!(listed["limits"]["sessions"], develop::MAX_SESSIONS);

        let id = session["id"].as_str().unwrap().to_owned();
        let (status, _) = get(State(f.shared()), Path("../x".to_owned()))
            .await
            .unwrap_err();
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, Json(error)) = f.ask(&id, "   ").await.unwrap_err();
        assert!(
            error["error"].as_str().unwrap().contains("empty"),
            "{error}"
        );
        let Json(deleted) = delete(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(deleted["deleted"], id.as_str());
        let (status, _) = get(State(f.shared()), Path(id)).await.unwrap_err();
        assert_eq!(status, StatusCode::NOT_FOUND);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn the_owner_cancels_a_running_turn_and_its_token_is_refused() {
        let f = fixture(true).await;
        let id = f.session().await;
        let started = f.lead.started.notified();
        let Json(asked) = f.ask(&id, "What is running?").await.unwrap();
        assert_eq!(asked["messages"][0]["text"], "What is running?");
        tokio::time::timeout(Duration::from_secs(30), started)
            .await
            .unwrap();
        let Json(running) = get(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(running["turn"]["status"], "Thinking");
        let (_, Json(error)) = f.ask(&id, "And now?").await.unwrap_err();
        assert!(
            error["error"].as_str().unwrap().contains("still answering"),
            "{error}"
        );
        // The bearer works while the turn runs.
        assert_eq!(refused_after(&f.lead).await, 200);

        let Json(cancelled) = cancel(State(f.shared()), Path(id.clone())).await.unwrap();
        assert!(cancelled["turn"].is_null(), "{cancelled}");
        let ended = &cancelled["messages"][1];
        assert_eq!(ended["role"], "lead");
        assert_eq!(ended["ended"], "cancelled");
        assert_eq!(ended["tools"][0]["name"], "state");
        assert_eq!(refused_after(&f.lead).await, 404);
        let (_, Json(error)) = cancel(State(f.shared()), Path(id.clone()))
            .await
            .unwrap_err();
        assert!(
            error["error"].as_str().unwrap().contains("isn't answering"),
            "{error}"
        );
        // Nothing the cancelled turn does later reaches the session.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let session = Sessions::of(&f.server.shared.info.profile)
            .get(&id)
            .unwrap()
            .unwrap();
        assert_eq!(session.messages.len(), 2);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_rejection_with_a_note_goes_back_to_the_lead_as_its_next_turn() {
        let f = fixture(false).await;
        let id = f.session().await;
        f.script(vec![
            vec![("cancel_task", json!({ "task_id": 99 }))],
            vec![],
        ]);
        let _ = f.ask(&id, "Stop the old plan").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        assert_eq!(
            session["messages"][1]["approval"]["summary"],
            "cancel task 99"
        );
        let (status, _) = f.answer(&develop::new_id(), false, None).await.unwrap_err();
        assert_eq!(status, StatusCode::NOT_FOUND);

        let note = "Leave it running: it is nearly done.";
        let reply = f.answer(&request, false, Some(note)).await.unwrap();
        let told = format!("I rejected your request to cancel task 99.\n\nMy note: {note}");
        assert_eq!(reply["outcome"], told.as_str());
        assert!(reply["result"].is_null());
        let session = f.messages(&id, 4).await;
        let asked = &session["messages"][1]["approval"];
        assert_eq!(asked["state"], "rejected");
        assert_eq!(asked["note"], note);
        assert_eq!(session["messages"][2]["text"], told.as_str());
        assert!(
            session["messages"][2]["tools"].is_null(),
            "nothing was made"
        );
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(prompt.ends_with(&told), "{prompt}");
        assert!(
            prompt.contains("### You asked the owner to approve a change"),
            "{prompt}"
        );
        assert!(f.feed().is_empty());
        assert!(f.audit().is_empty());
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn editing_and_running_the_plan_in_the_plan_editor_approves_it() {
        let f = fixture(false).await;
        let id = f.session().await;
        f.script(vec![
            vec![(
                "run_plan",
                json!({ "plan": "ok approve @me Approve the release" }),
            )],
            vec![],
        ]);
        let _ = f.ask(&id, "Run the release").await.unwrap();
        let request = request_of(&f.messages(&id, 2).await);
        let edited = "ok approve @me Approve the release and its notes";
        let run = || {
            super::super::super::create_plan_route(
                State(f.shared()),
                Json(super::super::super::CreatePlanBody {
                    text: edited.to_owned(),
                    develop_approval: Some(request.clone()),
                    images: Default::default(),
                }),
            )
        };
        let Json(started) = run().await.unwrap();
        let plan = started["plan"].as_u64().unwrap();
        assert_eq!(started["develop"], id.as_str());
        assert!(started["steps"]["ok"].is_u64(), "{started}");

        let session = f.messages(&id, 4).await;
        assert_eq!(session["messages"][1]["approval"]["state"], "approved");
        let answered = &session["messages"][2];
        assert_eq!(
            answered["text"],
            format!(
                "I changed the plan you asked to run in the plan editor, and ran it from there: \
                 ran plan {plan}."
            )
        );
        assert_eq!(answered["tools"][0]["arguments"]["plan"], edited);
        let feed = f.feed();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert!(feed[0].starts_with(&format!("Lead: ran plan {plan}")));
        let (_, Json(error)) = run().await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("answered already"),
            "{error}"
        );
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_peer_without_lead_turns_isnt_offered_and_cant_run_one() {
        let f = fixture(false).await;
        let w = f.worker(true).await;
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(listed["peers"], json!([]));
        let (_, Json(error)) = create(
            State(f.shared()),
            Json(CreateBody {
                folder: "app".to_owned(),
                provider: Provider::Copilot,
                model: None,
                effort: None,
                title: None,
                mode: Mode::AskFirst,
                peer: Some("worker".to_owned()),
                project: None,
            }),
        )
        .await
        .unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("worker doesn't run lead turns: update it"),
            "{error}"
        );
        let mut task = LlmTask::new(Provider::Copilot, "Where is issue 7?");
        task.share = Some("app".to_owned());
        task.lead = Some(LeadTurn {
            session: "Plan the release".to_owned(),
        });
        let refused = f
            .agent
            .send_lead_turn(w.agent.id(), task, None)
            .err()
            .expect("an older peer gets no lead turn");
        assert!(
            refused.to_string().contains("doesn't run lead turns"),
            "{refused}"
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_peers_folder_not_linked_to_a_repository_isnt_offered_to_a_lead() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        assert!(
            f.agent.peers()[0]
                .shares
                .iter()
                .any(|share| share.name == "notes" && share.repo.is_none()),
            "the worker shares notes with this agent"
        );
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(
            listed["peers"][0]["folders"],
            json!([{ "name": "app", "repo": "acme/app" }])
        );
        let (_, Json(error)) = create(
            State(f.shared()),
            Json(CreateBody {
                folder: "notes".to_owned(),
                provider: Provider::Copilot,
                model: None,
                effort: None,
                title: None,
                mode: Mode::AskFirst,
                peer: Some("worker".to_owned()),
                project: None,
            }),
        )
        .await
        .unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("worker's folder notes isn't linked to a repository"),
            "{error}"
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_paused_or_offline_peer_is_listed_for_a_lead_with_its_state() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        let peers = async || {
            let Json(listed) = list(State(f.shared())).await.unwrap();
            listed["peers"].clone()
        };
        assert_eq!(peers().await[0]["state"], "ready");
        let _ = f.session_on(Some("worker"), Mode::AskFirst).await;

        // Paused by this agent's owner: it takes no new work, so no lead turn.
        f.agent.allow(crate::trust::TrustedPeer {
            paused: true,
            ..trusted("worker", w.agent.id(), Vec::new())
        });
        let paused = peers().await;
        assert_eq!(paused[0]["state"], "paused", "{paused}");
        assert_eq!(paused[0]["folders"][0]["name"], "app");

        // Gone: listed still, as the peer a session ran on, offline.
        w.agent.shutdown().await;
        tokio::time::timeout(Duration::from_secs(30), async {
            while !f.agent.peers().is_empty() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the worker disconnects");
        assert_eq!(
            peers().await,
            json!([{ "name": "worker", "providers": ["copilot"], "folders": [], "state": "offline" }])
        );
        f.agent.shutdown().await;
    }

    /// The profile's Copilot sign-in, as `proofkin auth login copilot` keeps it.
    fn copilot(profile: &mut Profile) {
        profile.config.copilot = Some(crate::profile::CopilotAuth::Token {
            host: "github.com".to_owned(),
        });
    }

    /// A session with `provider` in this agent's folder app.
    fn here_in_app(provider: Provider) -> Json<CreateBody> {
        Json(CreateBody {
            folder: "app".to_owned(),
            provider,
            model: None,
            effort: None,
            title: None,
            mode: Mode::AskFirst,
            peer: None,
            project: None,
        })
    }

    #[tokio::test]
    async fn a_copilot_sign_in_leads_here_on_a_started_executor_offering_peers_the_same() {
        let f = fixture_serving_nothing().await;
        let w = f.worker(false).await;
        // What the worker knows of this agent: the providers it serves, their models and
        // offers, and whether it runs lead turns for peers.
        let offered = async || {
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    if let Some(me) = w.agent.peers().into_iter().find(|p| p.name == "boss") {
                        let leads = w.agent.lead_turn_peers().contains(&me.id);
                        return (me.capabilities, me.models, me.offers, leads);
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the worker sees this agent")
        };
        let before = offered().await;
        assert!(before.0.is_empty() && !before.3, "{before:?}");

        f.sign_in(copilot);
        let Json(listed) = list(State(f.shared())).await.unwrap();
        let here = &listed["here"];
        assert_eq!(here["available"], true, "{here}");
        assert_eq!(here["providers"], json!(["copilot"]));
        assert_eq!(here["provider"], "copilot");
        assert!(here["sign_in"].is_null(), "{here}");
        assert_eq!(
            listed["peers"],
            json!([{
                "name": "worker",
                "providers": ["copilot"],
                "folders": [{ "name": "app", "repo": "acme/app" }],
                "state": "ready",
            }]),
            "the peers are listed as before"
        );

        let Json(made) = create(State(f.shared()), here_in_app(Provider::Copilot))
            .await
            .unwrap();
        let id = made["id"].as_str().unwrap().to_owned();
        let _ = f.ask(&id, "Where is issue 7?").await.unwrap();
        let session = f.messages(&id, 2).await;
        assert_eq!(
            session["messages"][1]["text"], "Issue 7 is open, with one open sub-issue.",
            "{session}"
        );
        // A read-only checkout (the fake lead refuses other access), counted in the budgets.
        assert!(f.lead.seen.lock().unwrap().checkout);
        assert_eq!(*f.start.started.lock().unwrap(), [Provider::Copilot]);
        assert_eq!(
            f.start.stopped.load(Ordering::SeqCst),
            1,
            "stopped when it ended"
        );
        let Json(budgets) = settings(State(f.shared())).await.unwrap();
        assert_eq!(budgets["turns_today"], 1);

        assert!(f.server.shared.info.providers.is_empty());
        assert_eq!(
            offered().await,
            before,
            "what peers learn of this agent changed"
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_cancelled_lead_turn_stops_the_executor_started_for_it() {
        let f = fixture_serving_nothing().await;
        f.sign_in(copilot);
        let id = f.session().await;
        f.lead.hang.store(true, Ordering::SeqCst);
        let _ = f.ask(&id, "Take your time").await.unwrap();
        f.lead.started.notified().await;
        assert_eq!(f.start.stopped.load(Ordering::SeqCst), 0);

        let _ = cancel(State(f.shared()), Path(id.clone())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while f.start.stopped.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the cancelled turn's executor is stopped");
        assert_eq!(f.start.stopped.load(Ordering::SeqCst), 1);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_profile_not_signed_in_gets_this_agent_unavailable_with_the_sign_in_command() {
        let f = fixture_serving_nothing().await;
        let command = "proofkin auth login copilot --profile boss";
        let Json(listed) = list(State(f.shared())).await.unwrap();
        let here = &listed["here"];
        assert_eq!(here["available"], false, "{here}");
        assert_eq!(here["providers"], json!([]));
        assert!(here["provider"].is_null(), "{here}");
        assert_eq!(here["sign_in"], command);
        assert!(
            here["why"]
                .as_str()
                .unwrap()
                .contains("profile 'boss' isn't signed in to Copilot or Claude"),
            "{here}"
        );
        let (_, Json(error)) = create(State(f.shared()), here_in_app(Provider::Copilot))
            .await
            .unwrap_err();
        assert!(
            error["error"].as_str().unwrap().ends_with(command),
            "{error}"
        );

        // A session started while it was signed in: its next turn is refused the same way.
        f.sign_in(copilot);
        let id = f.session().await;
        f.sign_in(|profile| profile.config.copilot = None);
        let (_, Json(error)) = f.ask(&id, "Where is issue 7?").await.unwrap_err();
        assert!(
            error["error"].as_str().unwrap().ends_with(command),
            "{error}"
        );
        assert!(f.start.started.lock().unwrap().is_empty());
        let Json(budgets) = settings(State(f.shared())).await.unwrap();
        assert_eq!(budgets["turns_today"], 0);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_profile_signed_in_to_codex_alone_isnt_offered_this_agent_for_a_lead() {
        let f = fixture_serving_nothing().await;
        f.sign_in(|profile| profile.config.codex = Some(crate::profile::CodexAuth::Login));
        let Json(listed) = list(State(f.shared())).await.unwrap();
        let here = &listed["here"];
        assert_eq!(here["available"], false, "{here}");
        assert_eq!(here["providers"], json!([]));
        assert_eq!(
            here["sign_in"],
            "proofkin auth login copilot --profile boss"
        );
        let (_, Json(error)) = create(State(f.shared()), here_in_app(Provider::Codex))
            .await
            .unwrap_err();
        assert!(
            error["error"].as_str().unwrap().contains("Codex"),
            "{error}"
        );
        assert!(f.start.started.lock().unwrap().is_empty());
        f.agent.shutdown().await;
    }
}
