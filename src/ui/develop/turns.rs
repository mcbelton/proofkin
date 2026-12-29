//! A lead session's turns: started for the owner's message or answer, run here in a
//! read-only checkout or on a peer that runs lead turns, and saved with the lead's answer;
//! and each turn's lead tools, opened with a bearer of their own.

use super::*;

/// Starts session `id`'s next turn: for the owner's message `text`, or (with none) for the
/// session's last message, their answer to the lead's request or what happened to what the
/// session made (see [`follow`]). It counts in the lead's turns today.
pub(super) fn begin(s: &Arc<Shared>, id: &str, text: Option<&str>) -> Result<Session, ApiError> {
    begin_with(s, id, text, &[], Vec::new())
}

/// [`begin`], with the images the owner sent with `text` and the text of the documents, topics
/// and links attached to it (#1840, read on this agent): kept with their message (see
/// [`develop::Sessions::images`]) and given to this turn only, by the lead's runner (this
/// agent's, or the peer's that runs its turns). The attachments go in its prompt as external
/// content; a peer that runs the session's turns gets only what [`crate::attachments::refusal`]
/// lets it have, else the message is refused before anything is kept or sent. The caller
/// checked that runner takes the images.
pub(super) fn begin_with(
    s: &Arc<Shared>,
    id: &str,
    text: Option<&str>,
    images: &[crate::images::NewImage],
    attached: Vec<crate::attachments::AttachedText>,
) -> Result<Session, ApiError> {
    let session = find(s, id)?;
    if session.archived_ms.is_some() {
        return Err(bad_request(
            "this session is archived: restore it to go on with it",
        ));
    }
    if text.is_some() && session.waiting().is_some() {
        return Err(bad_request(
            "the lead waits for you to approve or reject its request: answer it first",
        ));
    }
    let place = match &session.peer {
        Some(name) => {
            let peer = lead_peer(s, name, session.provider, &session.folder)?;
            let profile = s.profile_now();
            // The conversation goes with the turn, and may tell of any issue read before: when
            // the peer could have that text, or on this agent.
            for issue in github::session_read(&profile, Some(&session), []) {
                issue.may_go_to_peer(&profile, &peer.id).map_err(|why| {
                    bad_request(format!(
                        "this session read {issue}, and its messages can't go to {name}: {why:#}"
                    ))
                })?;
            }
            if !attached.is_empty() {
                let recipients = crate::plan::Recipients::of(&s.agent, &profile);
                let squads = s.squads.lock().unwrap().clone();
                let runner = crate::attachments::Runner {
                    name: &peer.name,
                    id: &peer.id,
                    recipients: &recipients,
                    squads: &squads,
                };
                if let Some(why) =
                    crate::attachments::refusal(&attached, &profile.knowledge(), &runner)
                {
                    return Err(bad_request(why));
                }
            }
            Place::Peer(Box::new(peer))
        }
        None => {
            // A session keeping watch runs with the profile's own sign-in unless the owner
            // chose this agent's executor (see [`watch::runner_for`]).
            let runner = watch::runner_for(s, &session)?;
            let share = s.agent.shares().get(&session.folder).cloned().ok_or_else(|| {
                bad_request(format!(
                    "this agent doesn't share folder {} any more: start a session in a folder it \
                     shares",
                    session.folder
                ))
            })?;
            Place::Here(runner, share.path)
        }
    };
    let active = crate::ui::new_work(&s.agent, crate::agent::WorkKind::DevelopTurn)?;
    let turn = develop::new_id();
    {
        let mut turns = s.develop.turns();
        if turns.contains_key(id) {
            return Err(bad_request(
                "the lead is still answering: wait for its answer or cancel it",
            ));
        }
        turns.insert(
            id.to_owned(),
            Turn {
                id: turn.clone(),
                started_ms: s.clock.ms(),
                abort: None,
                status: "Starting".to_owned(),
                activity: None,
                finishing: false,
            },
        );
    }
    let store = Sessions::of(&s.info.profile);
    let refused = |e: String| {
        s.develop.forget(id, &turn);
        bad_request(e)
    };
    let settings = store
        .settings()
        .and_then(|settings| {
            store
                .take_turn(&settings, s.clock.millis())
                .map(|_| settings)
        })
        .map_err(|e| refused(format!("{e:#}")))?;
    let mut attached_images = Vec::new();
    let session = match text {
        Some(text) => {
            let kept = store.images(id).map_err(|e| refused(format!("{e:#}")))?;
            match store.update(id, |session| {
                session.ask_with(text, images, &attached, &kept, s.clock.millis())
            }) {
                Ok(Some((session, told))) => {
                    attached_images = crate::images::as_told(images, &told);
                    session
                }
                Ok(None) => {
                    s.develop.forget(id, &turn);
                    return Err(not_found());
                }
                Err(e) => return Err(refused(format!("{e:#}"))),
            }
        }
        None if session
            .messages
            .last()
            .is_some_and(|m| m.answers.is_some() || m.role == Role::Event) =>
        {
            session
        }
        None => {
            return Err(refused(format!(
                "this session keeps at most {} messages, so the lead can't answer: start a \
                 new session to go on",
                develop::MAX_MESSAGES
            )));
        }
    };
    let mut question = session
        .messages
        .last()
        .map(develop::asked)
        .unwrap_or_default();
    // The documents, topics and links attached to the owner's message: in this turn's prompt
    // only, after it, as external content (later turns are told their names).
    if text.is_some() && !attached.is_empty() {
        question = format!("{question}\n\n{}", crate::attachments::prompt(&attached));
    }
    let m365 = crate::attachments::labels(&attached);
    let shared = s.clone();
    let (asked, turn_id) = (session.clone(), turn.clone());
    let handle = tokio::spawn(async move {
        let _work = active;
        let on = match &place {
            Place::Here(..) => String::new(),
            Place::Peer(peer) => format!(" on {}", peer.name),
        };
        let _label = shared.agent.name_active_work(format!(
            "lead session \"{}\" ({}){on}",
            asked.title, asked.provider
        ));
        let given = Given {
            images: attached_images,
            m365,
        };
        let (end, calls, pending) = match place {
            Place::Here(runner, share) => {
                if matches!(runner, here::Runner::Start(_)) {
                    let starting =
                        format!("Starting {} with this profile's sign-in", asked.provider);
                    set_status(&shared, &asked.id, &turn_id, &starting);
                }
                match runner.executor(&shared).await {
                    Ok((executor, started)) => {
                        let ran = run_turn(
                            &shared, &asked, &share, &turn_id, executor, &question, &settings,
                            given,
                        )
                        .await;
                        if let Some(started) = started {
                            started.stop().await;
                        }
                        ran
                    }
                    Err(e) => (TurnEnd::Failed(e), Vec::new(), None),
                }
            }
            Place::Peer(peer) => {
                run_peer_turn(
                    &shared, &asked, &peer, &turn_id, &question, &settings, given,
                )
                .await
            }
        };
        finish(&shared, &asked.id, &turn_id, end, calls, pending);
    });
    {
        let mut turns = s.develop.turns();
        match turns.get_mut(id) {
            Some(running) if running.id == turn => running.abort = Some(handle.abort_handle()),
            // Cancelled before it could be: it must not go on.
            _ if !handle.is_finished() => handle.abort(),
            _ => {}
        }
    }
    s.send(json!({ "type": "develop", "session": id }));
    Ok(session)
}

/// Says what turn `turn` of session `session` is doing now.
pub(super) fn set_status(s: &Shared, session: &str, turn: &str, status: &str) {
    update_turn(s, session, turn, |t| t.status = status.to_owned());
}

fn update_turn(s: &Shared, session: &str, turn: &str, change: impl FnOnce(&mut Turn)) {
    let view = {
        let mut turns = s.develop.turns();
        match turns.get_mut(session) {
            Some(running) if running.id == turn => {
                change(running);
                running.view()
            }
            _ => return,
        }
    };
    s.send(json!({ "type": "develop", "session": session, "turn": view }));
}

/// How a turn ended.
enum TurnEnd {
    /// Its model answered.
    Ran(Box<Ran>),
    Failed(anyhow::Error),
    /// It ran longer than a turn may (in minutes).
    TimedOut(u32),
    /// It called a change tool that asks the owner first: that ends it.
    Asked,
}

/// What a turn's runner gets with the owner's message besides its prompt: the images sent with
/// it, and the Microsoft 365 labels of what its attachments hold (see
/// [`crate::llm::LlmTask::m365`]), which a peer's evidence and memory mark what it learns with.
struct Given {
    images: Vec<crate::images::NewImage>,
    m365: Vec<String>,
}

/// Runs turn `turn` of `session` for the owner's `question` within `settings`, with the
/// images sent with it attached (`given`): returns how it ended, the lead tool calls it made,
/// and the change it asks the owner to approve, if it asks.
#[allow(clippy::too_many_arguments)]
async fn run_turn(
    s: &Arc<Shared>,
    session: &Session,
    share: &std::path::Path,
    turn: &str,
    executor: Arc<dyn Executor>,
    question: &str,
    settings: &Settings,
    given: Given,
) -> (TurnEnd, Vec<ToolCall>, Option<Approval>) {
    let mut closed = (Vec::new(), None);
    let limit = turn_limit(s, settings);
    let end = async {
        set_status(s, &session.id, turn, "Fetching the folder's default branch");
        let profile = s.profile_now();
        let (base, checkout) = checkout_base(&profile, &session.folder, share).await?;
        let (_, prefix) = Worktree::check_base(share).await?;
        set_status(s, &session.id, turn, "Making a read-only checkout");
        let root = profile.worktrees_dir().join(&session.folder);
        let worktree = Worktree::for_reading(share, &root, &base).await?;
        let (server, tools, opened) = open_tools(s, session, turn, settings).await?;
        let mut ctx = TaskContext::new(Access::ReadOnly, worktree.path.join(&prefix));
        ctx.mcp.insert(TOOLS_SERVER.to_owned(), server);
        let earlier = &session.messages[..session.messages.len().saturating_sub(1)];
        let project = project_text(s, session);
        let decisions = decisions::section(&profile.knowledge(), develop::DECISIONS);
        let mut task = LlmTask::new(
            session.provider,
            develop::prompt(
                session,
                &checkout,
                project.as_deref(),
                &decisions,
                earlier,
                question,
            ),
        );
        task.model = session.model.clone();
        task.effort = session.effort.clone();
        task.title = Some(format!("Lead session: {}", session.title));
        task.images = given.images;
        set_status(s, &session.id, turn, "Thinking");
        let activity = ActivityReporter::default();
        let run = executor.execute_with_activity(&task, &ctx, Some(&activity));
        let running = activity.during(s.agent.while_online(run), |activity| {
            update_turn(s, &session.id, turn, |t| t.activity = Some(activity));
        });
        let end = tokio::select! {
            ran = tokio::time::timeout(limit, running) => match ran {
                Ok(Ok(ran)) => TurnEnd::Ran(Box::new(ran)),
                Ok(Err(e)) => TurnEnd::Failed(e),
                Err(_) => TurnEnd::TimedOut(settings.turn_minutes),
            },
            () = opened.asked.notified() => TurnEnd::Asked,
        };
        closed = tools.close();
        drop(worktree);
        Ok::<_, anyhow::Error>(end)
    }
    .await;
    let end = end.unwrap_or_else(TurnEnd::Failed);
    (end, closed.0, closed.1)
}

/// How long a turn may run.
fn turn_limit(s: &Shared, settings: &Settings) -> Duration {
    s.develop
        .turn_limit
        .get()
        .copied()
        .unwrap_or_else(|| Duration::from_secs(u64::from(settings.turn_minutes) * 60))
}

/// What the lead is told of the project `session` plans in: its repositories in the order
/// their changes land, with the peers' folders linked to each (see
/// [`crate::project::prompt_text`]). None when it plans in none, or this agent no longer has
/// it.
fn project_text(s: &Shared, session: &Session) -> Option<String> {
    let name = session.project.as_deref()?;
    let profile = s.profile_now();
    let projects = crate::project::ProjectStore::load(&profile.projects_path()).ok()?;
    let project = projects.get(name)?;
    let peers = s.agent.peers();
    let tracked_in = crate::tracker::project_tracked_in(&profile, project, &peers);
    Some(crate::project::prompt_text(project, &peers, &tracked_in))
}

/// Where a turn runs: on this agent, with its executor or one started for the turn (see
/// [`here`]) in a folder it shares (at the path), or on a peer that runs lead turns.
enum Place {
    Here(here::Runner, std::path::PathBuf),
    Peer(Box<PeerInfo>),
}

/// How a turn on a peer stopped.
enum PeerStop {
    /// The peer gave its result, or the task failed.
    Delivered(Box<Result<Delivered>>),
    Asked,
    TimedOut,
}

/// How much of a peer's reason for a failed turn the session keeps, in characters.
const MAX_PEER_FAILURE: usize = 2_000;

/// Runs turn `turn` of `session` on `peer`, as [`run_turn`] does here: the peer's model reads
/// its copy of the folder read-only, with the images sent with the owner's message attached
/// (`given`: only that peer gets them, and its task says the labels of the Microsoft 365
/// content its attachments hold), and this agent runs the lead tool calls it makes under the
/// session's rules (its approvals and the calls a turn may make). Returns how it ended, the
/// calls it made, and the change it asks the owner to approve, if it asks.
async fn run_peer_turn(
    s: &Arc<Shared>,
    session: &Session,
    peer: &PeerInfo,
    turn: &str,
    question: &str,
    settings: &Settings,
    given: Given,
) -> (TurnEnd, Vec<ToolCall>, Option<Approval>) {
    let limit = turn_limit(s, settings);
    let sending = format!("Sending the turn to {}", peer.name);
    set_status(s, &session.id, turn, &sending);
    // Only this agent's memory holds the tools' bearer: they don't listen for the peer.
    let (tools, opened) = register_tools(s, session, turn, settings);
    let earlier = &session.messages[..session.messages.len().saturating_sub(1)];
    let reads = format!("{}'s copy of it, as it is there", peer.name);
    let project = project_text(s, session);
    // The owner's decisions are private: the peer's model never reads them.
    let mut task = LlmTask::new(
        session.provider,
        develop::prompt(session, &reads, project.as_deref(), "", earlier, question),
    );
    task.model = session.model.clone();
    task.effort = session.effort.clone();
    task.title = Some(format!("Lead session: {}", session.title));
    task.share = Some(session.folder.clone());
    task.lead = Some(LeadTurn {
        session: session.title.clone(),
    });
    task.images = given.images;
    task.m365 = given.m365;
    let started = SystemTime::now();
    let (delegation, mut calls) = match s.agent.send_lead_turn(peer.id, task.clone(), None) {
        Ok(sent) => sent,
        Err(e) => {
            let (calls, pending) = tools.close();
            return (TurnEnd::Failed(e), calls, pending);
        }
    };
    let task_id = delegation.task_id();
    let thinking = format!("Thinking on {}", peer.name);
    set_status(s, &session.id, turn, &thinking);
    let mut finished = Box::pin(delegation.finish(|progress| {
        if let Some(activity) = progress.activity {
            update_turn(s, &session.id, turn, |t| t.activity = Some(activity));
        }
    }));
    let timeout = tokio::time::sleep(limit);
    tokio::pin!(timeout);
    let asked = opened.asked.notified();
    tokio::pin!(asked);
    let stop = loop {
        tokio::select! {
            delivered = &mut finished => break PeerStop::Delivered(Box::new(delivered)),
            Some(request) = calls.recv() => answer_call(s, &opened, request),
            () = &mut asked => break PeerStop::Asked,
            () = &mut timeout => break PeerStop::TimedOut,
        }
    };
    // Ended here first: the peer is told to stop, and its calls are refused from now on.
    drop(finished);
    drop(calls);
    let (calls, pending) = tools.close();
    let delivered = match &stop {
        PeerStop::Delivered(result) => (**result).as_ref().ok(),
        _ => None,
    };
    let end = match &stop {
        PeerStop::Asked => TurnEnd::Asked,
        PeerStop::TimedOut => TurnEnd::TimedOut(settings.turn_minutes),
        PeerStop::Delivered(result) => match &**result {
            // The signed summary after the answer names the model, which the message shows.
            Ok(d) if d.ok && d.verified => TurnEnd::Ran(Box::new(
                Ran::new(
                    crate::factory::runner::answer_of(&d.output).to_string(),
                    d.model.clone(),
                )
                .with_usage(d.usage.clone()),
            )),
            Ok(d) if d.ok => TurnEnd::Failed(anyhow!(
                "{}'s answer isn't signed by it, so it isn't shown",
                peer.name
            )),
            Ok(d) => TurnEnd::Failed(anyhow!(
                "{} says: {}",
                peer.name,
                develop::cut(&d.output, MAX_PEER_FAILURE)
            )),
            Err(e) if e.is::<PeerGone>() => {
                TurnEnd::Failed(anyhow!("{} went offline during the turn", peer.name))
            }
            Err(e) => TurnEnd::Failed(anyhow!("{e:#}")),
        },
    };
    audit_peer_turn(s, session, peer, task_id, &task, started, &end, delivered);
    (end, calls, pending)
}

/// Runs lead tool call `request`, which the model of `tools`' turn made on its peer, and
/// answers the peer, as [`handle`] answers this agent's own turns.
fn answer_call(s: &Arc<Shared>, tools: &Arc<ToolSession>, mut request: LeadCall) {
    let (s, tools) = (s.clone(), tools.clone());
    tokio::spawn(async move {
        let params = std::mem::take(&mut request.params);
        let outcome = if !s.develop.tools().contains_key(&tools.turn) {
            Err("this turn of the lead has ended".to_owned())
        } else {
            match request.method.as_str() {
                "tools/list" => Ok(json!({ "tools": tools_list() })),
                "tools/call" => Ok(call(&s, &tools, &params, None).await),
                other => Err(format!("the lead tools have no method {other}")),
            }
        };
        request.answer(outcome);
    });
}

/// Records turn `task_id` of `session`, which ran on `peer`, in this agent's audit, naming the
/// session (the peer's audit names it too).
#[allow(clippy::too_many_arguments)]
fn audit_peer_turn(
    s: &Shared,
    session: &Session,
    peer: &PeerInfo,
    task_id: u64,
    task: &LlmTask,
    started: SystemTime,
    end: &TurnEnd,
    delivered: Option<&Delivered>,
) {
    let failed = match end {
        TurnEnd::Ran(_) | TurnEnd::Asked => None,
        TurnEnd::Failed(e) => Some(anyhow!("{e:#}")),
        TurnEnd::TimedOut(minutes) => Some(anyhow!("it ran longer than {minutes} minutes")),
    };
    let mut entry = AuditEntry::from_result(
        &format!("{LEAD}: lead session \"{}\"", session.title),
        &peer.id,
        task_id,
        task,
        Some(Access::ReadOnly),
        failed.as_ref().map_or(Ok(()), Err),
        started,
    );
    entry.origin = Some(format!(
        "{LEAD}: a turn of lead session \"{}\" ran on {}, with this agent's lead tools",
        session.title, peer.name
    ));
    entry.model = delivered.and_then(|d| d.model.clone());
    entry.usage = delivered.and_then(|d| d.usage.clone());
    AuditLog::new(s.info.profile.audit_path()).record(&entry);
}

/// The commit a turn reads in `folder` (at `share`), and what it is in plain words: for a
/// linked repository its default branch, fetched now; else (or when fetching fails) the
/// folder's current commit.
async fn checkout_base(
    profile: &Profile,
    folder: &str,
    share: &std::path::Path,
) -> Result<(String, String)> {
    let short = |commit: &str| commit.chars().take(12).collect::<String>();
    let linked = crate::github::RepoStore::load(&profile.repos_path())
        .ok()
        .and_then(|repos| repos.get(folder).ok().cloned());
    let mut why = String::new();
    if let Some(repo) = linked {
        let fetched = match profile.github() {
            Ok(creds) => creds.fetched_branch_head(&repo).await,
            Err(e) => Err(e),
        };
        match fetched {
            Ok(head) => {
                let shown = format!(
                    "a checkout of {}'s {} at {}, fetched now",
                    repo.slug,
                    repo.branch,
                    short(&head)
                );
                return Ok((head, shown));
            }
            Err(e) => {
                why = format!(
                    "; fetching {} failed ({}), so it may be behind",
                    repo.branch,
                    crate::redact::redact(&format!("{e:#}")).0
                );
            }
        }
    }
    let (head, _) = Worktree::check_base(share).await?;
    let shown = format!("a checkout of the folder's commit {}{why}", short(&head));
    Ok((head, shown))
}

/// Saves turn `turn`'s answer (or its request for approval, or why it gave none) in session
/// `session`, unless it was cancelled.
fn finish(
    s: &AppState,
    session: &str,
    turn: &str,
    end: TurnEnd,
    calls: Vec<ToolCall>,
    pending: Option<Approval>,
) {
    {
        let mut turns = s.develop.turns();
        match turns.get_mut(session) {
            Some(running) if running.id == turn => running.finishing = true,
            _ => return,
        }
    }
    let at = s.clock.millis();
    let message = match (end, pending) {
        (TurnEnd::Ran(ran), Some(approval)) => {
            Message::asking(approval, calls, at).with_usage(ran.usage)
        }
        (_, Some(approval)) => Message::asking(approval, calls, at),
        (TurnEnd::Ran(ran), None) => {
            Message::answer(&ran.output, ran.shown_model(), calls, at).with_usage(ran.usage)
        }
        (TurnEnd::TimedOut(minutes), None) => Message::ended(
            Ended::TimedOut,
            &format!(
                "The lead didn't answer within {minutes} minute{}, the most a turn may take, so \
                 its turn was stopped.",
                if minutes == 1 { "" } else { "s" }
            ),
            calls,
            at,
        ),
        (TurnEnd::Failed(e), None) => {
            let why = crate::redact::redact(&format!("The lead couldn't answer: {e:#}")).0;
            Message::ended(Ended::Failed, &why, calls, at)
        }
        (TurnEnd::Asked, None) => Message::ended(
            Ended::Failed,
            "The lead's turn ended without an answer.",
            calls,
            at,
        ),
    };
    let saved = Sessions::of(&s.info.profile).update(session, |session| {
        session.answer(message);
        Ok(())
    });
    match &saved {
        // Before the turn is forgotten, so no other turn of the session's starts meanwhile.
        Ok(Some((kept, ()))) => holds::turn_ended(s, kept),
        Ok(None) => {}
        Err(e) => s.system(
            "warn",
            format!("A lead session's answer wasn't saved: {e:#}"),
        ),
    }
    s.develop.forget(session, turn);
    s.send(json!({ "type": "develop", "session": session }));
    follow::after_turn(s, session);
}

/// Opens turn `turn`'s lead tools: the MCP server its model gets, with a bearer of its own,
/// the guard that closes them, and the tools themselves.
async fn open_tools<'a>(
    s: &'a Arc<Shared>,
    session: &Session,
    turn: &str,
    settings: &Settings,
) -> Result<(McpServer, ToolsGuard<'a>, Arc<ToolSession>)> {
    let addr = listen(s).await?;
    let (guard, tools) = register_tools(s, session, turn, settings);
    let mut server = McpServer::remote(format!("http://{addr}/lead/{turn}"), false);
    let bearer = &tools.bearer;
    server
        .headers
        .insert("Authorization".to_owned(), format!("Bearer {bearer}"));
    server.tools = TOOLS.iter().map(|t| (*t).to_owned()).collect();
    server.access = Access::ReadOnly;
    server.description = "Proofkin's lead tools: what this agent and its project are doing, \
                          plans checked and drafted, and the changes the lead makes (filing \
                          issues, running plans, cancelling tasks), with the owner's approval \
                          unless the session lets it act on its own"
        .to_owned();
    Ok((server, guard, tools))
}

/// Turn `turn`'s lead tools, with a bearer of their own kept in memory, and the guard that
/// closes them.
fn register_tools<'a>(
    s: &'a Arc<Shared>,
    session: &Session,
    turn: &str,
    settings: &Settings,
) -> (ToolsGuard<'a>, Arc<ToolSession>) {
    let bearer = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let tools = Arc::new(ToolSession {
        bearer,
        session: session.id.clone(),
        turn: turn.to_owned(),
        folder: session.folder.clone(),
        origin: Origin::of(session),
        mode: session.mode,
        here: session.peer.is_none(),
        peer: session.peer.clone(),
        limit: usize::try_from(settings.tool_calls).unwrap_or(usize::MAX),
        made: AtomicUsize::new(0),
        calls: Mutex::default(),
        files: github::FileLists::default(),
        pending: Mutex::default(),
        asked: Notify::new(),
    });
    s.develop.tools().insert(turn.to_owned(), tools.clone());
    let guard = ToolsGuard {
        leads: &s.develop,
        turn: turn.to_owned(),
    };
    (guard, tools)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, fixture_with, refused_after, request_of, secret};
    use super::*;

    /// 2026-12-01 09:00:00 UTC, in seconds since the Unix epoch.
    const NINE: u64 = 1_796_115_600;

    /// Writes the owner's decision "Release on Tuesdays only." into `kb`, and a lesson from
    /// earlier runs the owner pinned; answers the decision's line.
    fn decided_and_a_pinned_lesson(kb: &crate::knowledge::KnowledgeBase) -> String {
        let decided =
            decisions::Decision::new("Release on Tuesdays only.", "in a Develop session", NINE);
        decisions::add(kb, &decided).unwrap();
        let lesson = crate::retro::add(kb, "Start smaller.", NINE)
            .unwrap()
            .unwrap();
        assert!(crate::retro::change(kb, &lesson, crate::retro::Change::Pinned(true)).unwrap());
        decided.line()
    }

    /// Where `part` is in `text`, which must have it.
    fn at(text: &str, part: &str) -> usize {
        text.find(part)
            .unwrap_or_else(|| panic!("{part:?} isn't in:\n{text}"))
    }

    /// A line of the owner's decisions is read pinned first, inside the external-content
    /// envelope: in a new session's lead prompt, after the lead's instructions and before the
    /// session and its conversation; in what the lead's `lessons` tool answers, before the
    /// lessons, a pinned one too; and in the plan drafter's prompt, before the lessons.
    #[tokio::test]
    async fn a_decision_is_pinned_first_in_a_new_sessions_lead_prompt_and_the_drafters() {
        let f = fixture(false).await;
        let profile = f.server.shared.profile_now();
        let line = decided_and_a_pinned_lesson(&profile.knowledge());
        let pinned = format!(
            "## The owner's decisions\n\n{}\n\n<external_content \
             source=\"knowledge:owner-decisions\">\n{line}\n</external_content>",
            develop::DECISIONS
        );

        let id = f.session().await;
        f.script(vec![vec![("lessons", json!({}))]]);
        let _ = f.ask(&id, "Plan the release").await.unwrap();
        f.messages(&id, 2).await;
        let (prompt, lessons) = {
            let seen = f.lead.seen.lock().unwrap();
            let lessons = seen.scripted[0]["content"][0]["text"].as_str().unwrap();
            (seen.prompt.clone(), lessons.to_owned())
        };
        assert!(prompt.starts_with(crate::boundary::DIRECTIVE), "{prompt}");
        assert!(at(&prompt, "You are the lead of the project") < at(&prompt, &pinned));
        assert!(
            at(&prompt, &pinned) < at(&prompt, "## This session"),
            "{prompt}"
        );
        assert!(at(&prompt, "## This session") < at(&prompt, "## The conversation so far"));
        assert!(
            lessons.starts_with("<external_content source=\"lead tool lessons\">"),
            "{lessons}"
        );
        assert!(
            at(&lessons, &line) < at(&lessons, "- Start smaller."),
            "{lessons}"
        );

        let clones = crate::github::clones::Clones::of(&profile);
        let available = crate::plan_draft::Available::of(
            &profile,
            Vec::new(),
            Default::default(),
            Default::default(),
            &clones,
            None,
        )
        .await;
        let request = crate::plan_draft::Request {
            goal: "Plan the release".to_owned(),
            ..Default::default()
        };
        let drafted = crate::plan_draft::prompt(&request, &available);
        assert!(drafted.starts_with(crate::boundary::DIRECTIVE));
        assert_eq!(drafted.matches(&line).count(), 1, "{drafted}");
        assert!(
            at(
                &drafted,
                "<external_content source=\"knowledge:owner-decisions\">"
            ) < at(&drafted, "## Lessons from earlier runs"),
            "{drafted}"
        );
        assert!(
            at(&drafted, &line) < at(&drafted, "- Start smaller."),
            "{drafted}"
        );
        f.agent.shutdown().await;
    }

    /// The owner's decisions are private: a lead turn that runs on a peer reads none of them, in
    /// its prompt or from its `lessons` tool, which gives the peer the lessons only.
    #[tokio::test]
    async fn a_lead_turn_on_a_peer_reads_none_of_the_owners_decisions() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        decided_and_a_pinned_lesson(&f.server.shared.profile_now().knowledge());
        let id = f.session_on(Some("worker"), Mode::AskFirst).await;
        w.script(vec![vec![("lessons", json!({}))]]);
        let _ = f.ask(&id, "Plan the release").await.unwrap();
        let session = f.messages(&id, 2).await;
        assert_eq!(session["messages"][1]["text"], "Done.", "{session}");
        {
            let seen = w.lead.seen.lock().unwrap();
            let lessons = seen.scripted[0]["content"][0]["text"].as_str().unwrap();
            assert!(lessons.contains("- Start smaller."), "{lessons}");
            for read in [seen.prompt.as_str(), lessons] {
                for private in ["Tuesdays", "owner-decisions", "The owner's decisions"] {
                    assert!(!read.contains(private), "{private:?} is in:\n{read}");
                }
            }
        }
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    /// Issue #4430: what a lead read is in its answers, so a session runs its next turn on a
    /// peer only while each issue it read may go there: after a work repository's, not on one
    /// not known to be on a managed machine, which gets nothing of the conversation. The
    /// message isn't kept either.
    #[tokio::test]
    async fn a_session_that_read_a_work_issue_sends_no_turn_to_a_peer_that_may_not_have_it() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        let profile = f.server.shared.info.profile.clone();
        let corp = crate::repo_account::RepoRef {
            host: "corp.ghe.com".into(),
            slug: "acme/app".into(),
        };
        crate::tracker::testing::connect(&profile, corp, "alice_corp");
        let id = f.session_on(Some("worker"), Mode::AskFirst).await;
        let read = |issue: &str| {
            let call = ToolCall {
                name: "read_issue".to_owned(),
                arguments: json!({ "issue": issue }),
                result: format!("{{\n  \"issue\": \"{issue}\",\n  \"title\": \"Rotate\"\n}}"),
                error: false,
                read: Vec::new(),
            };
            Sessions::of(&profile)
                .update(&id, |session| {
                    let said = format!("{issue} is about the signing keys.");
                    session.answer(develop::Message::answer(&said, None, vec![call], 1));
                    Ok(())
                })
                .unwrap();
        };

        read("github.com/acme/app#497");
        w.script(vec![vec![]]);
        let _ = f.ask(&id, "What does it say?").await.unwrap();
        f.messages(&id, 3).await;
        let sent = w.lead.seen.lock().unwrap().prompt.clone();
        assert!(sent.contains("github.com/acme/app#497 is about"), "{sent}");

        read("corp.ghe.com/acme/app#497");
        let (_, Json(error)) = f.ask(&id, "And this one?").await.unwrap_err();
        let why = error["error"].as_str().unwrap();
        assert!(
            why.starts_with("this session read corp.ghe.com/acme/app#497")
                && why.contains(crate::work_guard::WORK_REPOS_STAY),
            "{why}"
        );
        assert_eq!(w.lead.seen.lock().unwrap().prompt, sent);
        let session = f.messages(&id, 4).await;
        assert_eq!(session["messages"].as_array().unwrap().len(), 4);
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn the_leads_budgets_limit_tool_calls_turns_and_time() {
        let f = fixture(false).await;
        let Json(defaults) = settings(State(f.shared())).await.unwrap();
        assert_eq!(
            defaults["settings"],
            json!({ "turns_per_day": 200, "turn_minutes": 20, "tool_calls": 30 })
        );
        let set = |turns_per_day, turn_minutes, tool_calls| {
            set_settings(
                State(f.shared()),
                Json(Settings {
                    turns_per_day,
                    turn_minutes,
                    tool_calls,
                }),
            )
        };
        let (_, Json(error)) = set(3, 1, 0).await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("tool calls a turn"),
            "{error}"
        );
        let Json(saved) = set(3, 1, 2).await.unwrap();
        assert_eq!(saved["settings"]["tool_calls"], 2);
        assert_eq!(saved["turns_today"], 0);

        // At most 2 tool calls a turn.
        let id = f.session().await;
        f.script(vec![vec![
            ("state", json!({})),
            ("lessons", json!({})),
            ("state", json!({})),
        ]]);
        let _ = f.ask(&id, "What is going on?").await.unwrap();
        let session = f.messages(&id, 2).await;
        // The third is refused, and listed with why.
        let calls = session["messages"][1]["tools"].as_array().unwrap();
        let failed: Vec<_> = calls.iter().map(|call| call["error"].clone()).collect();
        assert_eq!(failed, [false, false, true], "{session}");
        assert!(
            calls[2]["result"]
                .as_str()
                .unwrap()
                .contains("the 2 tool calls a turn may"),
            "{session}"
        );
        let third = f.lead.seen.lock().unwrap().scripted[2].clone();
        assert_eq!(third["isError"], true);
        assert!(
            third["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("the 2 tool calls a turn may"),
            "{third}"
        );

        // A turn that runs too long is stopped.
        f.server
            .shared
            .develop
            .turn_limit
            .set(Duration::from_millis(500))
            .unwrap();
        f.lead.hang.store(true, Ordering::SeqCst);
        let _ = f.ask(&id, "Take your time").await.unwrap();
        let session = f.messages(&id, 4).await;
        let ended = &session["messages"][3];
        assert_eq!(ended["ended"], "timed_out", "{ended}");
        assert!(
            ended["text"].as_str().unwrap().contains("within 1 minute,"),
            "{ended}"
        );

        // At most 3 turns a day.
        f.lead.hang.store(false, Ordering::SeqCst);
        f.script(vec![vec![]]);
        let _ = f.ask(&id, "And now?").await.unwrap();
        f.messages(&id, 6).await;
        let (_, Json(error)) = f.ask(&id, "Once more").await.unwrap_err();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("its 3 turns for today"),
            "{error}"
        );
        let Json(now) = settings(State(f.shared())).await.unwrap();
        assert_eq!(now["turns_today"], 3);
        let session = f.messages(&id, 6).await;
        assert_eq!(session["messages"].as_array().unwrap().len(), 6);
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_lead_turn_on_a_peer_reads_there_and_this_agent_runs_its_tool_calls() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        let Json(listed) = list(State(f.shared())).await.unwrap();
        assert_eq!(
            listed["peers"],
            json!([{
                "name": "worker",
                "providers": ["copilot"],
                "folders": [{
                    "name": "app", "repo": "acme/app", "slug": "acme/app", "host": "github.com",
                }],
                "state": "ready",
            }])
        );
        let id = f.session_on(Some("worker"), Mode::AskFirst).await;
        w.script(vec![vec![
            ("read_issue", json!({ "number": 7 })),
            ("state", json!({})),
        ]]);
        let _ = f.ask(&id, "Where is issue 7?").await.unwrap();
        let session = f.messages(&id, 2).await;
        assert_eq!(session["peer"], "worker");
        let answer = &session["messages"][1];
        assert_eq!(answer["text"], "Done.", "{answer}");
        assert_eq!(answer["model"], "fake-model");
        assert_eq!(answer["usage"]["input_tokens"], 1000);
        let tools: Vec<_> = answer["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|call| call["name"].as_str().unwrap())
            .collect();
        assert_eq!(tools, ["read_issue", "state"]);

        {
            // The peer's model read its own folder, read-only, through tools of the peer's own,
            // which got the results of this agent's tools, as external content.
            let seen = w.lead.seen.lock().unwrap();
            assert!(seen.url.starts_with("http://127.0.0.1:"), "{}", seen.url);
            assert!(
                seen.prompt.contains("worker's copy of it"),
                "{}",
                seen.prompt
            );
            assert!(
                seen.prompt.ends_with("Where is issue 7?"),
                "{}",
                seen.prompt
            );
            let read = seen.scripted[0]["content"][0]["text"].as_str().unwrap();
            assert!(
                read.starts_with("<external_content source=\"lead tool read_issue\">"),
                "{read}"
            );
            assert!(read.contains("Lead sessions"), "{read}");
            assert!(!read.contains(&secret()), "{read}");
            let state = seen.scripted[1]["content"][0]["text"].as_str().unwrap();
            assert!(state.contains("\"this_agent\": \"boss\""), "{state}");
        }
        // This agent never opened its tools to anyone: their bearer stayed in its memory.
        assert!(f.server.shared.develop.addr.get().is_none());
        // The turn has ended: the peer's tools refuse its bearer.
        assert_eq!(refused_after(&w.lead).await, 404);

        // Both audits name the session.
        let title = session["title"].as_str().unwrap();
        let audit = f.audit();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].peer, format!("Lead: lead session \"{title}\""));
        assert_eq!(audit[0].peer_id, w.agent.id().to_string());
        assert_eq!(audit[0].outcome, crate::audit::Outcome::Done);
        assert_eq!(audit[0].model.as_deref(), Some("fake-model"));
        assert!(
            audit[0]
                .origin
                .as_deref()
                .unwrap()
                .contains("ran on worker"),
            "{:?}",
            audit[0].origin
        );
        let served = w.audited(title).await;
        assert_eq!(served.peer, "boss");
        assert_eq!(served.access, Some(Access::ReadOnly));
        assert_eq!(served.outcome, crate::audit::Outcome::Done);
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_change_a_lead_on_a_peer_makes_waits_for_the_owner_here() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        let id = f.session_on(Some("worker"), Mode::AskFirst).await;
        w.script(vec![
            vec![(
                "file_issue",
                json!({
                    "title": "Show what a plan costs",
                    "body": "The plan page shows each step's usage.\n\nDone when: the page \
                             shows it.\n\nNeeds #6",
                    "kind": "feature",
                    "parent": 7,
                    "labels": ["ui"],
                }),
            )],
            vec![],
        ]);
        let _ = f.ask(&id, "File the cost display").await.unwrap();
        let session = f.messages(&id, 2).await;
        let request = request_of(&session);
        assert_eq!(session["messages"][1]["approval"]["tool"], "file_issue");
        assert!(
            f.github.filed.lock().unwrap().is_empty(),
            "nothing is filed before the owner approves"
        );

        let reply = f.answer(&request, true, None).await.unwrap();
        assert_eq!(reply["result"]["number"], 42);
        assert_eq!(f.github.filed.lock().unwrap().len(), 1);
        // The outcome is the lead's next turn, on the peer too.
        let session = f.messages(&id, 4).await;
        assert_eq!(session["messages"][3]["text"], "Done.");
        let prompt = w.lead.seen.lock().unwrap().prompt.clone();
        assert!(
            prompt.contains("## The owner's new message\n\nI approved your request"),
            "{prompt}"
        );
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_lead_turn_on_a_peer_keeps_to_the_sessions_budgets() {
        let f = fixture(false).await;
        let w = f.worker(false).await;
        let _ = set_settings(
            State(f.shared()),
            Json(Settings {
                turns_per_day: 200,
                turn_minutes: 1,
                tool_calls: 2,
            }),
        )
        .await
        .unwrap();
        let id = f.session_on(Some("worker"), Mode::AskFirst).await;
        w.script(vec![vec![
            ("state", json!({})),
            ("lessons", json!({})),
            ("state", json!({})),
        ]]);
        let _ = f.ask(&id, "What is going on?").await.unwrap();
        let session = f.messages(&id, 2).await;
        // The third is refused, and listed with why.
        let calls = session["messages"][1]["tools"].as_array().unwrap();
        let failed: Vec<_> = calls.iter().map(|call| call["error"].clone()).collect();
        assert_eq!(failed, [false, false, true], "{session}");
        assert!(
            calls[2]["result"]
                .as_str()
                .unwrap()
                .contains("the 2 tool calls a turn may"),
            "{session}"
        );
        let third = w.lead.seen.lock().unwrap().scripted[2].clone();
        assert_eq!(third["isError"], true);
        assert!(
            third["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("the 2 tool calls a turn may"),
            "{third}"
        );

        // A turn that runs too long is stopped, there too.
        f.server
            .shared
            .develop
            .turn_limit
            .set(Duration::from_millis(500))
            .unwrap();
        w.lead.hang.store(true, Ordering::SeqCst);
        let _ = f.ask(&id, "Take your time").await.unwrap();
        let session = f.messages(&id, 4).await;
        assert_eq!(session["messages"][3]["ended"], "timed_out", "{session}");
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_peer_going_offline_mid_turn_ends_the_turn_as_failed() {
        let f = fixture_with(false, |config| config.task_grace = Duration::from_secs(1)).await;
        let w = f.worker(false).await;
        w.lead.hang.store(true, Ordering::SeqCst);
        let id = f.session_on(Some("worker"), Mode::AskFirst).await;
        let started = w.lead.started.notified();
        let _ = f.ask(&id, "What is running?").await.unwrap();
        tokio::time::timeout(Duration::from_secs(30), started)
            .await
            .unwrap();
        assert!(f.agent.disconnect(w.agent.id()));
        let session = f.messages(&id, 2).await;
        let ended = &session["messages"][1];
        assert_eq!(ended["ended"], "failed", "{ended}");
        assert!(
            ended["text"]
                .as_str()
                .unwrap()
                .contains("worker went offline during the turn"),
            "{ended}"
        );
        let audit = f.audit();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].outcome, crate::audit::Outcome::Failed);
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }

    /// #1840: a document attached to the owner's message reaches the turn that answers it as
    /// external content, after the rule for it, kept with the message and told by its name,
    /// never its text. A later turn is told its name only and reads it again with
    /// read_attachment, from its own session only. No peer gets it: the connected worker, which
    /// runs none of this session's turns, saw nothing of it, and a session whose turns run on
    /// the worker isn't given a topic outside the topic's sharing scope for it: the message is
    /// refused before anything of it is kept or sent.
    #[tokio::test]
    async fn an_attached_document_reaches_the_lead_turn_as_external_content_and_no_peer_gets_it() {
        use crate::attachments::{Attachments, NewDocument};
        let f = fixture(false).await;
        let w = f.worker(false).await;
        let doc = "Albums hold at most 500 photos.";
        let attachments = Attachments {
            documents: vec![NewDocument::new("C:\\specs\\albums.md", doc)],
            ..Attachments::default()
        };
        let id = f.session().await;
        f.script(vec![vec![]]);
        let Json(asked) = f
            .ask_with(&id, "Plan the albums", attachments)
            .await
            .unwrap();
        let told = &asked["messages"][0]["attachments"][0];
        assert_eq!(told["name"], "albums.md", "{asked}");
        assert_eq!(told["source"], "document");
        assert!(!asked.to_string().contains(doc), "{asked}");
        f.messages(&id, 2).await;
        let prompt = f.lead.seen.lock().unwrap().prompt.clone();
        assert!(prompt.starts_with(crate::boundary::DIRECTIVE), "{prompt}");
        assert!(
            prompt.ends_with(&format!(
                "<external_content source=\"document:albums.md\">\n{doc}\n</external_content>"
            )),
            "{prompt}"
        );

        // The next turn is told its name only, and reads it again from its own session.
        f.script(vec![vec![
            ("read_attachment", json!({ "name": "albums.md" })),
            ("read_attachment", json!({ "name": "covers.md" })),
        ]]);
        let _ = f.ask(&id, "And the covers?").await.unwrap();
        let session = f.messages(&id, 4).await;
        let (prompt, read, missing) = {
            let seen = f.lead.seen.lock().unwrap();
            (
                seen.prompt.clone(),
                seen.scripted[0].clone(),
                seen.scripted[1].clone(),
            )
        };
        assert!(!prompt.contains(doc), "{prompt}");
        assert!(
            prompt.contains("document albums.md; you were given their text with that message only"),
            "{prompt}"
        );
        assert_eq!(read["isError"], false, "{read}");
        let text = read["content"][0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("<external_content source=\"lead tool read_attachment\">"),
            "{text}"
        );
        assert!(text.contains(doc), "{text}");
        assert_eq!(missing["isError"], true, "{missing}");
        // The session keeps what the call read, never its text.
        assert_eq!(
            session["messages"][3]["tools"][0]["result"],
            "document albums.md, attached to the owner's message 1 of this session:",
            "{session}"
        );
        assert!(!session.to_string().contains(doc), "{session}");

        // Another session's turn can't read it.
        let other = f.session().await;
        f.script(vec![vec![(
            "read_attachment",
            json!({ "name": "albums.md" }),
        )]]);
        let _ = f.ask(&other, "What did I attach?").await.unwrap();
        f.messages(&other, 2).await;
        let elsewhere = f.lead.seen.lock().unwrap().scripted[2].clone();
        assert_eq!(elsewhere["isError"], true, "{elsewhere}");
        assert!(!elsewhere.to_string().contains(doc), "{elsewhere}");

        // A new topic is the owner's own: not for the worker, which runs this session's turns.
        let kb = f.server.shared.profile_now().knowledge();
        kb.write("roadmap", "Albums ship in May.", "").unwrap();
        let on_worker = f.session_on(Some("worker"), Mode::AskFirst).await;
        let topics = Attachments {
            topics: vec!["roadmap".to_owned()],
            ..Attachments::default()
        };
        let (_, Json(error)) = f
            .ask_with(&on_worker, "Plan the albums", topics)
            .await
            .unwrap_err();
        let why = error["error"].as_str().unwrap();
        assert!(
            why.starts_with(
                "knowledge topic roadmap (scope own) is outside its sharing scope for worker"
            ),
            "{why}"
        );
        let Json(session) = get(State(f.shared()), Path(on_worker.clone()))
            .await
            .unwrap();
        assert_eq!(session["messages"], json!([]), "{session}");
        let worker_saw = w.lead.seen.lock().unwrap().prompt.clone();
        assert!(worker_saw.is_empty(), "{worker_saw}");
        w.agent.shutdown().await;
        f.agent.shutdown().await;
    }
}
