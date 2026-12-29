//! The owner's routes for lead sessions (`/api/develop/...`): listing, starting and
//! deleting sessions, sending a message, cancelling a turn, answering the lead's requests
//! for approval, and the session's mode and the lead's budgets; and the peers a session
//! may run its turns on.

use super::*;
use tokio::sync::oneshot;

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
/// those providers and those folders (each with its repository, and that one's `slug` and `host`
/// apart, as this agent's own linked repositories have them). Then the trusted peers that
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
                    let mut folder = json!({ "name": share.name, "repo": repo });
                    if let Some((host, slug)) = share.repo_parts() {
                        folder["slug"] = json!(slug);
                        folder["host"] = json!(host.to_ascii_lowercase());
                    }
                    Some(folder)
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

/// Session `id` for a change of the owner's to it, once its waiting request is checked. Reads
/// serve the session as saved (see [`find`]): pages repeat them on every event.
pub(super) async fn current(s: &AppState, id: &str) -> Result<Session, ApiError> {
    let mut session = find(s, id)?;
    holds::check_all(s, std::slice::from_mut(&mut session)).await;
    Ok(session)
}

/// The plan waiting plan `id` started as, as its own start event says.
fn started_from(session: &Session, id: &str) -> Option<u64> {
    session
        .messages
        .iter()
        .flat_map(|message| &message.events)
        .chain(&session.follow.pending)
        .filter(|event| event.waiting.as_deref() == Some(id))
        .find_map(|event| event.started_plan())
        .map(|(plan, _)| plan)
}

/// The end of the start event `after::start` sends for a kept plan, to match one an older
/// version saved without its waiting id.
fn start_item(result: &Value, unresolved: &[&Value]) -> Option<String> {
    let trigger: after::Trigger = serde_json::from_value(result.get("after")?.clone()).ok()?;
    let repo = trigger.repo.filter(|r| !r.is_empty())?.to_ascii_lowercase();
    let number = trigger.number;
    let item = match trigger.kind {
        after::ItemKind::Issue => format!("issue {repo}#{number} closed as completed."),
        after::ItemKind::PullRequest => format!("pull request {repo}#{number} merged."),
    };
    // At the message limit, Session::decide can save approval without its answer.
    // A long `about:` can cut the result of a lead's own wait before its trigger, and one its
    // model stopped waiting for can be kept all the same. Any of their starts would be
    // indistinguishable from this one, even after a cancellation.
    if unresolved.iter().any(|args| match trigger.kind {
        after::ItemKind::Issue => github::may_be_issue(args, &repo, number),
        after::ItemKind::PullRequest => {
            changes::number_value(&args["pull_request"]) == Some(number)
                && changes::repo_arg(args)
                    .ok()
                    .flatten()
                    .is_none_or(|r| r.eq_ignore_ascii_case(&repo))
        }
    }) {
        return None;
    }
    Some(item)
}

/// Of the starts saved without a waiting id, only a single subsequent one identifies a plan.
/// A wake delivered after the answer can include an event gathered before it.
fn started_after(session: &Session, answer: usize, item: &str) -> Option<u64> {
    let events = session.messages[answer + 1..]
        .iter()
        .flat_map(|message| &message.events)
        .chain(&session.follow.pending);
    let mut plans = events.filter_map(|event| {
        if event.kind != develop::EventKind::PlanStarted
            || event.waiting.is_some()
            || event.at_ms < session.messages[answer].at_ms
        {
            return None;
        }
        let text = event
            .text
            .strip_prefix("The plan you kept with run_plan_after started as plan ")?;
        let (plan, rest) = text.split_once(" (run ")?;
        let (run, started) = rest.split_once("): ")?;
        if run.is_empty() || !started.eq_ignore_ascii_case(item) {
            return None;
        }
        plan.parse::<u64>().ok()
    });
    let plan = plans.next()?;
    plans.next().is_none().then_some(plan)
}

/// Resolve Show in Tasks before a page or a single-message read drops the other messages.
/// A null target is authoritative too: a partial conversation can't resolve an ambiguity.
fn approval_tasks(s: &Shared, session: &Session, messages: &mut [Value]) {
    let mut requests = HashMap::new();
    let mut answered = HashSet::new();
    let mut unresolved = Vec::new();
    for (at, message) in session.messages.iter().enumerate().rev() {
        if message.role == Role::Owner
            && let Some(id) = message.answers.as_deref()
        {
            answered.insert(id);
        }
        if let Some(approval) = &message.approval
            && approval.tool == "run_plan_after"
            && approval.state == Decision::Approved
        {
            messages[at]["approval"]["tasks"] = Value::Null;
            requests.insert(approval.id.as_str(), (at, Vec::new()));
            if !answered.contains(approval.id.as_str()) {
                unresolved.push(&approval.arguments);
            }
        }
        // A request for approval answers in words, not JSON: it keeps no plan by itself.
        unresolved.extend(
            message
                .tools
                .iter()
                .filter(|call| {
                    call.name == "run_plan_after"
                        && if call.error {
                            tools::outcome_unknown(call)
                        } else {
                            call.result.starts_with('{') && call.change_result().is_none()
                        }
                })
                .map(|call| &call.arguments),
        );
    }
    if requests.is_empty() {
        return;
    }

    let mut kept = HashMap::new();
    for (at, message) in session.messages.iter().enumerate() {
        for call in &message.tools {
            if call.name != "run_plan_after" || call.error {
                continue;
            }
            let Some(result) = call.change_result() else {
                continue;
            };
            // A lead acting on its own can keep another plan for the same item.
            let result = match message.role {
                Role::Lead => &result["result"],
                Role::Owner => &result,
                Role::Event => continue,
            };
            let waiting = result["waiting"].as_str().filter(|id| !id.is_empty());
            let item = waiting.and_then(|_| start_item(result, &unresolved));
            if let Some(item) = &item {
                *kept.entry(item.clone()).or_insert(0) += 1;
            }
            if message.role == Role::Owner
                && let Some(id) = message.answers.as_deref()
                && let Some((_, answers)) = requests.get_mut(id)
            {
                answers.push((
                    at,
                    result["plan"].as_u64(),
                    waiting.map(str::to_owned),
                    item,
                ));
            }
        }
    }

    let mut listed = None;
    for (request, results) in requests.into_values() {
        let target = &mut messages[request]["approval"]["tasks"];
        match results.as_slice() {
            [(_, Some(plan), None, _)] => *target = json!({ "plan": plan }),
            [(answer, None, Some(id), item)] => {
                let Ok(waiting) = listed.get_or_insert_with(|| after::waiting_ids(s, &session.id))
                else {
                    continue;
                };
                if waiting.contains(id) {
                    *target = json!({ "waiting": id });
                } else if let Some(plan) = started_from(session, id) {
                    *target = json!({ "plan": plan });
                } else if let Some(item) = item
                    && kept.get(item) == Some(&1)
                    && let Some(plan) = started_after(session, *answer, item)
                {
                    *target = json!({ "plan": plan });
                }
            }
            _ => {}
        }
    }
    if let Some(Err(e)) = listed {
        s.system(
            "warn",
            format!("{LEAD}: couldn't read the waiting plans: {e:#}"),
        );
    }
}

/// A session as the page shows it, with its running turn's live status, the plans its lead is
/// drafting (`drafting`, see [`drafts`]), what its turns used (and each turn's cost: see
/// [`cost::costs`]), the change its lead waits for the owner to approve (`approving` while the
/// owner's approval of it is being carried out, see [`approve_in_background`]), its watch
/// (see [`watch::view`]), and the pull requests its messages mention (see [`mentions::name`]).
pub(super) fn view(s: &Shared, session: &Session) -> Value {
    let mut view = serde_json::to_value(session).unwrap_or_else(|_| json!({}));
    view["turn"] = s.develop.turn_view(&session.id).unwrap_or(Value::Null);
    view["drafting"] = json!(session.follow.drafts);
    view["usage"] = json!(session.usage());
    view["waiting"] = json!(session.waiting());
    let approving = session
        .waiting()
        .map(|waiting| waiting.id.as_str())
        .filter(|id| s.develop.is_deciding(id));
    if approving.is_some() {
        view["waiting"]["approving"] = json!(true);
    }
    // Shelf actions such as restoring a session can return it before its first GET.
    let recovered;
    let made = if let Some(made) = &session.made {
        made
    } else {
        recovered = session.made_from_history();
        view["made"] = json!(recovered);
        &recovered
    };
    view["follow"] = follow::view(session, made);
    view["watch"] = watch::view(s, session);
    let costs = cost::costs(session, &cost::offered(s, session));
    if let Some(messages) = view["messages"].as_array_mut() {
        approval_tasks(s, session, messages);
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
            if let (Some(id), Some(asked)) = (approving, &kept.approval)
                && asked.id == id
            {
                message["approval"]["approving"] = json!(true);
            }
        }
    }
    mentions::name(s, session, &mut view);
    view
}

/// `GET /api/develop/sessions`: the sessions at hand, the latest changed first, each with
/// whether it is answering or waiting for the owner's approval (`state`), and how sessions
/// are kept (`kept`: those past the most at hand are archived, and how many are); whether a
/// lead runs on this agent (`here`: see [`here::view`]), the peers it may run on, and the
/// session keeping watch (`watching`, see [`watch`]).
pub(in crate::ui) async fn list(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let store = Sessions::of(&s.info.profile);
    let kept = store.kept(s.clock.millis()).map_err(internal)?;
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
            s.clock.millis(),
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

/// `POST /api/develop/approvals/{id}`: the owner approves the change the lead asked for or
/// rejects it, with a note if they like. A decision the lead proposed to remember or update may
/// be approved as the owner rewords it (`decision`). An approval is recorded and its change made
/// in a task of this agent's own, not the request's (see [`approve_in_background`]). A pull
/// request that already ended answers with the reason instead of `approving`. A rejection
/// answers with what came of it, as [`decide`] does.
pub(in crate::ui) async fn approve(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<DecideBody>,
) -> Result<Json<Value>, ApiError> {
    let answer = answer_of(body)?;
    if matches!(answer, Answer::Reject(_)) {
        return decide(&s, &id, answer).await.map(Json);
    }
    let (reply, _) = approve_in_background(&s, &id, answer).await?;
    Ok(Json(reply))
}

/// The owner's answer as `POST /api/develop/approvals/{id}`'s `body` gives it.
pub(super) fn answer_of(body: DecideBody) -> Result<Answer, ApiError> {
    let note = trimmed(body.note)
        .map(|note| develop::check_message(&note))
        .transpose()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(match (body.approve, body.decision) {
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
    })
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

/// A request for approval and its session, claimed while processing the owner's answer.
struct Claimed {
    _deciding: Deciding,
    session: Session,
    approval: Approval,
}

fn no_request() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "there is no such request for approval" })),
    )
}

/// Claims request `id` before checking its saved state. Only one answer can proceed at a time.
fn claim(s: &Shared, id: &str) -> Result<Claimed, ApiError> {
    if !develop::is_id(id) {
        return Err(no_request());
    }
    let deciding = s
        .develop
        .deciding(id)
        .ok_or_else(|| bad_request("this request is being answered already"))?;
    let (session, approval) = Sessions::of(&s.info.profile)
        .with_approval(id)
        .map_err(internal)?
        .ok_or_else(no_request)?;
    Ok(Claimed {
        _deciding: deciding,
        session,
        approval,
    })
}

/// The decision the lead proposed in `approval`, as the owner reworded it (`decision`).
fn reworded(approval: &Approval, decision: &str) -> Result<remember::Proposal, ApiError> {
    remember::Proposal::of_request(&approval.tool, &approval.arguments)
        .ok()
        .and_then(|proposal| proposal.reworded(decision))
        .ok_or_else(|| {
            bad_request(
                "only a decision the lead proposes to remember or update can be reworded: \
                 approve or reject this request",
            )
        })
}

/// The task making the change of an approval (see [`approve_in_background`]); it ends with
/// what [`decide`] answers.
pub(in crate::ui) type Approving = tokio::task::JoinHandle<Result<Value, ApiError>>;

/// Claims request `id` (see [`claim`]) and carries out the owner's approval of it (`answer`) in
/// a task of this agent's own, which neither a browser that stops waiting nor one that goes
/// cancels: what came of it is saved in the session, which the event stream says changed, and
/// is the lead's next turn, as [`decide`] has it. A change that failed leaves the request
/// waiting with its error, to be approved again or rejected. The task holds this agent busy
/// until it ends, so that a restart waits for it, and while a restart waits none starts (see
/// [`approval_work`]). Waits only for the pull request check: either the request ended,
/// or the change proceeds in the background and the page gets `approving` and the session.
pub(in crate::ui) async fn approve_in_background(
    s: &AppState,
    id: &str,
    answer: Answer,
) -> Result<(Value, Option<Approving>), ApiError> {
    let claimed = claim(s, id)?;
    // The periodic check may have ended the request before the click arrived.
    // Return the settled card too, so a page that missed the event can stop asking.
    if matches!(answer, Answer::Approve(_)) && claimed.approval.state == Decision::Ended {
        let reply = json!({
            "ended": true,
            "outcome": claimed.approval.outcome,
            "session": view(s, &claimed.session),
        });
        return Ok((reply, None));
    }
    claimed.approval.check_waiting().map_err(bad_request)?;
    if let Answer::Reworded { decision, .. } = &answer {
        reworded(&claimed.approval, decision)?;
    }
    let work = approval_work(s)?;
    let (started, reply) = oneshot::channel();
    let session = claimed.session.id.clone();
    let title = claimed.session.title.clone();
    s.send(json!({ "type": "develop", "session": session }));
    let shared = s.clone();
    let approving = tokio::spawn(async move {
        let _work = work;
        let decided = settle(&shared, claimed, answer, Some(started)).await;
        match &decided {
            Err((_, Json(error))) => shared.system(
                "warn",
                format!(
                    "{LEAD}: your approval in lead session \"{title}\" wasn't saved: {}",
                    error["error"].as_str().unwrap_or("it failed")
                ),
            ),
            // No one waits for this answer: why the lead didn't answer is told in its session.
            Ok(reply) => {
                if let Some(why) = reply["next_turn"].as_str()
                    && !shared.develop.turns().contains_key(&session)
                {
                    let why = format!("The lead couldn't answer: {why}");
                    let ended = Message::ended(Ended::Failed, &why, Vec::new(), now());
                    let saved = Sessions::of(&shared.info.profile).update(&session, |session| {
                        session.answer(ended);
                        Ok(())
                    });
                    if let Err(e) = saved {
                        shared.system(
                            "warn",
                            format!("Lead session \"{title}\": couldn't save why: {e:#}"),
                        );
                    }
                    shared.system("warn", format!("Lead session \"{title}\": {why}"));
                }
            }
        }
        // Its request is no longer being approved.
        shared.send(json!({ "type": "develop", "session": session }));
        decided
    });
    match reply.await {
        Ok(reply) => Ok((reply, Some(approving))),
        // The task finished before starting a change. Return its saved outcome directly.
        Err(_) => Ok((approving.await.map_err(internal)??, None)),
    }
}

/// Holds this agent busy while the change of an approval is made in the background (see
/// [`approve_in_background`]): neither a restart its owner asked for nor an upgrade's install
/// cuts it short, which could leave a change made but not saved in its session, to be made
/// again when the owner approves it again. While a restart waits, the approval is refused at
/// once, as new work is (#1800): its request still waits, to be approved once the agent is back.
fn approval_work(s: &Shared) -> Result<crate::agent::Work, ApiError> {
    let restarting = || crate::ui::restarting(&crate::agent::Restarting.into());
    if s.agent.restart_waits() {
        return Err(restarting());
    }
    s.agent
        .try_work(crate::agent::WorkKind::DevelopApproval)
        .map_err(|error| {
            // The restart may have just taken this agent idle.
            if s.agent.restart_waits() {
                restarting()
            } else {
                bad_request(error)
            }
        })
}

/// Answers the lead's request `id`: makes the change if the owner approves, records the
/// answer in its session and starts the lead's next turn with it. Returns the session,
/// what came of it (`outcome`, and `result` for a change made) and, if the next turn
/// couldn't start, why (`next_turn`). An approval for a pull request already merged or
/// closed ends with its reason instead (`ended`, see [`holds::end_request`]). If it closes
/// after approval but before posting a review, the session asks the owner to file its findings
/// as an issue (see [`holds::offer`]), and the lead's next turn waits for that answer
/// (`offered`). A change that failed leaves the request waiting, with its error (`failed`, see
/// [`kept_open`]).
pub(in crate::ui) async fn decide(
    s: &AppState,
    id: &str,
    answer: Answer,
) -> Result<Value, ApiError> {
    let claimed = claim(s, id)?;
    claimed.approval.check_waiting().map_err(bad_request)?;
    settle(s, claimed, answer, None).await
}

/// [`decide`], for request `claimed`.
async fn settle(
    s: &AppState,
    claimed: Claimed,
    answer: Answer,
    started: Option<oneshot::Sender<Value>>,
) -> Result<Value, ApiError> {
    let Claimed {
        _deciding,
        session,
        approval,
    } = claimed;
    let id = approval.id.as_str();
    // Check under the claim, even if the page just read the pull as open. A rejection
    // doesn't depend on GitHub. Holds and reviews also check again at execution.
    let checked = if matches!(answer, Answer::Approve(_)) {
        holds::ended_request(s, &session.folder, &approval).await
    } else {
        Ok(None)
    };
    if let Ok(Some(pull)) = &checked {
        return ended(s, &session.id, &approval, pull);
    }
    if let Some(started) = started {
        let _ = started.send(json!({ "approving": true, "session": view(s, &session) }));
    }
    if let Err(e) = checked {
        return kept_open(s, &session.id, id, &e);
    }
    let store = Sessions::of(&s.info.profile);
    let origin = Origin::of(&session);
    let asked = &approval.summary;
    // The issue the owner is offered instead of a review that couldn't be posted.
    let mut offer = None;
    let (state, note, made, result, text) = match answer {
        Answer::Reject(note) => {
            remember::rejected(s, &origin, &approval);
            let released = holds::rejected(s, &origin, &approval).unwrap_or_default();
            let failed = approval
                .error
                .as_deref()
                .map(|error| format!(" Approving it had failed: {error}"))
                .unwrap_or_default();
            (
                Decision::Rejected,
                note,
                None,
                Value::Null,
                format!("I rejected your request to {asked}.{failed}{released}"),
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
                    None => match carry_out(s, &origin, &change, &approval.arguments).await {
                        Err(e) if !e.is::<holds::Closed>() => {
                            if let Some(holds::NoMerge(pull)) = e.downcast_ref() {
                                return ended(s, &session.id, &approval, pull);
                            }
                            return kept_open(s, &session.id, id, &e);
                        }
                        outcome => outcome,
                    },
                },
                Err(e) => Err(e),
            };
            let made = made_call(&approval.tool, &approval.arguments, outcome.as_ref());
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
            let proposal = reworded(&approval, &decision)?;
            let arguments = proposal.stored();
            let change = Change::Decisions(proposal);
            let done = match carry_out(s, &origin, &change, &arguments).await {
                Ok(done) => done,
                Err(e) => return kept_open(s, &session.id, id, &e),
            };
            let made = made_call(&approval.tool, &arguments, Ok(&done));
            (
                Decision::Approved,
                note,
                Some(made),
                done.result,
                format!(
                    "I reworded the decision as \"{decision}\" and approved your request to \
                     {asked}: {}.",
                    done.text
                ),
            )
        }
        Answer::Edited(plan) => {
            if approval.tool != "run_plan" {
                return Err(bad_request(
                    "this request isn't for a plan: approve or reject it in its lead session",
                ));
            }
            let arguments = json!({ "plan": plan });
            let outcome = carry_out(s, &origin, &Change::RunPlan(plan), &arguments).await;
            let made = made_call("run_plan", &arguments, outcome.as_ref());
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

/// The owner pressed Approve before the page learned the pull request had ended.
fn ended(
    s: &AppState,
    session: &str,
    approval: &Approval,
    pull: &github::PullState,
) -> Result<Value, ApiError> {
    let (saved, reason) = holds::end_request(s, session, approval, pull)
        .map_err(internal)?
        .ok_or_else(not_found)?;
    Ok(json!({ "ended": true, "outcome": reason, "session": view(s, &saved) }))
}

/// The change the owner approved for request `id` of session `session` failed with `error`:
/// the request still waits, with the error, to be approved again or rejected, and the lead
/// isn't told yet. Answers with the error (`failed`) and the session.
fn kept_open(
    s: &Shared,
    session: &str,
    id: &str,
    error: &anyhow::Error,
) -> Result<Value, ApiError> {
    let error = crate::redact::redact(&format!("{error:#}")).0;
    let saved =
        Sessions::of(&s.info.profile).update(session, |session| session.failed(id, &error, now()));
    let session = match saved {
        Ok(Some((session, ()))) => session,
        Ok(None) => return Err(not_found()),
        Err(e) => return Err(bad_request(format!("{e:#}"))),
    };
    s.send(json!({ "type": "develop", "session": session.id }));
    Ok(json!({ "failed": error, "session": view(s, &session) }))
}

/// The change an approved request made, as its session keeps it.
fn made_call(tool: &str, arguments: &Value, outcome: Result<&Done, &anyhow::Error>) -> ToolCall {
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
        read: Vec::new(),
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

fn settings_view(store: &Sessions, settings: Settings, now: u64) -> Result<Value, ApiError> {
    Ok(json!({
        "settings": settings,
        "turns_today": store.turns_today(now).map_err(internal)?,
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
    settings_view(&store, settings, s.clock.millis()).map(Json)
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
    settings_view(&store, settings, s.clock.millis()).map(Json)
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
    let session = current(&s, &id).await?;
    if !body.images.is_empty() {
        super::super::images::checked(&body.images)?;
        super::super::images::session_takes(&s, &session)
            .await
            .map_err(|e| super::super::images::refused(format!("{e:#}")))?;
    }
    let attached = if body.attachments.is_empty() {
        Vec::new()
    } else {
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
        Fixture, fixture, fixture_in, fixture_serving_nothing, refused_after, request_of, trusted,
    };
    use super::*;

    /// A session whose lead asks the owner to approve filing an issue, and the request's id; the
    /// lead's next turn answers "Done.".
    async fn asking_to_file(f: &Fixture) -> (String, String) {
        asking_to_file_then(f, vec![vec![]]).await
    }

    /// [`asking_to_file`], the lead's later turns making the tool calls of `then`.
    async fn asking_to_file_then(
        f: &Fixture,
        then: Vec<Vec<(&'static str, Value)>>,
    ) -> (String, String) {
        let id = f.session().await;
        let mut script = vec![vec![(
            "file_issue",
            json!({
                "title": "Show what a plan costs",
                "body": "The plan page shows each step's usage.\n\nDone when: it does.",
                "kind": "feature",
            }),
        )]];
        script.extend(then);
        f.script(script);
        let _ = f.ask(&id, "File the cost display").await.unwrap();
        let session = f.messages(&id, 2).await;
        (id, request_of(&session))
    }

    /// The owner presses Approve on request `request`'s card.
    async fn press_approve(f: &Fixture, request: &str) -> Result<Json<Value>, ApiError> {
        let body = DecideBody {
            approve: true,
            note: None,
            decision: None,
        };
        approve(State(f.shared()), Path(request.to_owned()), Json(body)).await
    }

    /// Waits until the fake GitHub is filing an issue, held there.
    async fn filing(f: &Fixture) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while f.github.filing_held.receiver_count() == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the approved change is being made");
    }

    const FILED: &str = ": filed #42 \"Show what a plan costs\".";

    /// Issue #2349: approving answers at once with `approving`, however long its change takes,
    /// even past what the page waits: the change runs in the agent's own task, never twice at
    /// once, and is still made after the page has its answer. What came of it is the lead's
    /// next turn, and the event stream tells the page, whose card then shows it.
    #[tokio::test]
    async fn an_approval_answers_at_once_and_its_change_outlasting_the_page_is_still_made() {
        let f = fixture(false).await;
        let (id, request) = asking_to_file(&f).await;
        let mut events = f.server.shared.tx.subscribe();
        f.github.filing_held.send_replace(true);
        let Json(reply) = tokio::time::timeout(Duration::from_secs(5), press_approve(&f, &request))
            .await
            .expect("it answers before the change is made")
            .unwrap();
        assert_eq!(reply["approving"], true, "{reply}");
        assert_eq!(reply["session"]["waiting"]["id"], request.as_str());
        assert_eq!(reply["session"]["waiting"]["approving"], true);
        assert_eq!(
            reply["session"]["messages"][1]["approval"]["approving"],
            true
        );
        filing(&f).await;
        let (_, Json(error)) = press_approve(&f, &request).await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("being answered already"),
            "{error}"
        );
        let Json(session) = get(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(session["waiting"]["approving"], true, "{session}");
        assert!(f.github.filed.lock().unwrap().is_empty());
        while events.try_recv().is_ok() {}

        f.github.filing_held.send_replace(false);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(e) => panic!("the event stream ended: {e}"),
                };
                let event: Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "develop" && event["session"] == id.as_str() {
                    break;
                }
            }
        })
        .await
        .expect("the event stream tells the page");
        let session = f.messages(&id, 4).await;
        let asked = &session["messages"][1]["approval"];
        assert_eq!(asked["state"], "approved", "{session}");
        assert!(asked.get("approving").is_none(), "{asked}");
        let outcome = asked["outcome"].as_str().unwrap();
        assert!(
            outcome.starts_with("I approved your request to file a feature issue")
                && outcome.ends_with(FILED),
            "{outcome}"
        );
        assert!(session["waiting"].is_null(), "{session}");
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);
        assert_eq!(session["messages"][2]["text"], outcome);
        assert_eq!(session["messages"][3]["text"], "Done.");
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(
            prompt.contains("## The owner's new message\n\nI approved your request to file"),
            "{prompt}"
        );
        f.agent.shutdown().await;
    }

    /// Issue #2349: a browser that sends the approval and goes while its change is being made,
    /// as the page's request does when it stops waiting, doesn't stop the change: it is made,
    /// and the lead is told.
    #[tokio::test]
    async fn a_browser_that_goes_mid_approval_doesnt_stop_its_change() {
        use tokio::io::AsyncWriteExt;

        let f = fixture(false).await;
        let (id, request) = asking_to_file(&f).await;
        f.github.filing_held.send_replace(true);
        let port = f
            .server
            .url
            .trim_start_matches("http://127.0.0.1:")
            .split('/')
            .next()
            .unwrap()
            .to_owned();
        let body = json!({ "approve": true }).to_string();
        let sent = format!(
            "POST /api/develop/approvals/{request} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Authorization: Bearer {}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            f.server.shared.token,
            body.len()
        );
        let mut browser = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
            .await
            .unwrap();
        browser.write_all(sent.as_bytes()).await.unwrap();
        filing(&f).await;
        drop(browser);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(f.github.filed.lock().unwrap().is_empty());

        f.github.filing_held.send_replace(false);
        let session = f.messages(&id, 4).await;
        let asked = &session["messages"][1]["approval"];
        assert_eq!(asked["state"], "approved", "{session}");
        assert!(
            asked["outcome"].as_str().unwrap().ends_with(FILED),
            "{asked}"
        );
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);
        assert_eq!(session["messages"][3]["text"], "Done.");
        f.agent.shutdown().await;
    }

    /// Issue #2349: a restart its owner asked for (`proofkin --upgrade`) waits for the change of
    /// an approval being made in the background, as its status says, so that it never cuts the
    /// change short, made but not saved, to be made again on the next approval. While it waits,
    /// another approval is refused at once as a restart's notice, its request still waiting;
    /// once the change is made and saved, the agent restarts.
    #[tokio::test]
    async fn a_restart_waits_for_an_approved_change_and_refuses_new_approvals_meanwhile() {
        let root = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let service = json!({ "args": [], "working_dir": root.path() });
        std::fs::write(profile.dir.join("service.json"), service.to_string()).unwrap();
        let f = fixture_in(root, false, Vec::new(), |config| {
            config.upgrade_profile = Some(profile.clone());
            config.service = true;
        })
        .await;
        // No turn follows either answer: the restart refuses them.
        let (id, request) = asking_to_file_then(&f, Vec::new()).await;
        let (other, later) = asking_to_file_then(&f, Vec::new()).await;
        f.github.filing_held.send_replace(true);
        let Json(reply) = press_approve(&f, &request).await.unwrap();
        assert_eq!(reply["approving"], true, "{reply}");
        filing(&f).await;

        crate::store::write_atomic(&profile.dir.join("service-restart"), b"999.0.0").unwrap();
        let waits_for = || f.agent.restart_wait().map(|wait| wait.waits_for);
        tokio::time::timeout(Duration::from_secs(10), async {
            while waits_for() != Some(vec!["1 approved Develop change".to_owned()]) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the restart waits for the change: {:?}", waits_for()));
        let (status, Json(refused)) = press_approve(&f, &later).await.unwrap_err();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
        assert_eq!(refused["restarting"], true, "{refused}");
        let Json(session) = get(State(f.shared()), Path(other.clone())).await.unwrap();
        assert_eq!(session["waiting"]["id"], later.as_str(), "{session}");
        assert!(session["waiting"].get("approving").is_none(), "{session}");
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(!f.agent.restarting(), "it waits for the change");

        f.github.filing_held.send_replace(false);
        tokio::time::timeout(Duration::from_secs(20), f.agent.wait_restarting())
            .await
            .expect("the agent restarts once the change is made");
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);
        let Json(session) = get(State(f.shared()), Path(id)).await.unwrap();
        let asked = &session["messages"][1]["approval"];
        assert_eq!(asked["state"], "approved", "{session}");
        assert!(
            asked["outcome"].as_str().unwrap().ends_with(FILED),
            "{asked}"
        );
        f.agent.shutdown().await;
    }

    /// Issue #2349: a change that fails after the owner approved it keeps its request waiting,
    /// with the agent's error on its card, and the lead isn't told yet; approving it again makes
    /// the change, and that is the lead's next turn. Rejecting one that failed tells the lead the
    /// error.
    #[tokio::test]
    async fn a_change_that_failed_keeps_its_error_and_approving_again_makes_it() {
        let f = fixture(false).await;
        let (id, request) = asking_to_file(&f).await;
        let slow = "GitHub didn't answer within 60s";
        *f.github.filing_fails.lock().unwrap() = Some(slow.to_owned());
        let reply = f.answer(&request, true, None).await.unwrap();
        assert_eq!(reply["failed"], slow, "{reply}");
        let Json(session) = get(State(f.shared()), Path(id.clone())).await.unwrap();
        assert_eq!(session["waiting"]["id"], request.as_str(), "{session}");
        assert_eq!(session["waiting"]["error"], slow);
        let asked = &session["messages"][1]["approval"];
        assert_eq!(asked["state"], "waiting", "{asked}");
        assert_eq!(asked["error"], slow);
        assert!(asked.get("approving").is_none(), "{asked}");
        assert_eq!(
            session["messages"].as_array().unwrap().len(),
            2,
            "the lead isn't told yet"
        );
        assert!(f.github.filed.lock().unwrap().is_empty());
        let feed = f.feed();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert!(
            feed[0].starts_with("Lead: couldn't file a feature issue") && feed[0].ends_with(slow),
            "{feed:?}"
        );

        let reply = f.answer(&request, true, None).await.unwrap();
        assert!(
            reply["outcome"].as_str().unwrap().ends_with(FILED),
            "{reply}"
        );
        let session = f.messages(&id, 4).await;
        let asked = &session["messages"][1]["approval"];
        assert_eq!(asked["state"], "approved", "{asked}");
        assert!(asked.get("error").is_none(), "{asked}");
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);

        let (other, request) = asking_to_file(&f).await;
        *f.github.filing_fails.lock().unwrap() = Some(slow.to_owned());
        let reply = f.answer(&request, true, None).await.unwrap();
        assert_eq!(reply["failed"], slow, "{reply}");
        let reply = f.answer(&request, false, None).await.unwrap();
        assert_eq!(
            reply["outcome"],
            format!(
                "I rejected your request to file a feature issue \"Show what a plan costs\". \
                 Approving it had failed: {slow}"
            )
        );
        let session = f.messages(&other, 4).await;
        assert_eq!(session["messages"][1]["approval"]["state"], "rejected");
        f.agent.shutdown().await;
    }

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
            json!([{
                "name": "app", "repo": "acme/app", "slug": "acme/app", "host": "github.com",
            }])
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
                "folders": [{
                    "name": "app", "repo": "acme/app", "slug": "acme/app", "host": "github.com",
                }],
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
