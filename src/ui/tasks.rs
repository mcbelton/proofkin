use super::*;

/// Lets the oldest finished tasks go until at most `limit` are left (running ones always
/// stay): first done and cancelled work, oldest first, then, only while that isn't enough,
/// failed work (see [`failed_work`]), oldest first. A plan's steps go together, once every
/// one of them has finished. Returns the keys of the images that go with them (see
/// [`gone_images`]).
pub(super) fn prune_tasks(tasks: &mut Vec<TaskView>, limit: usize) -> Vec<String> {
    if tasks.len() <= limit {
        return Vec::new();
    }
    let running: HashSet<u64> = tasks
        .iter()
        .filter(|t| !t.finished())
        .filter_map(|t| t.plan)
        .collect();
    let failed = failed_work(tasks);
    let mut gone = HashSet::new();
    let mut left = tasks.len();
    for failed_too in [false, true] {
        for t in tasks.iter() {
            if left <= limit {
                break;
            }
            let held = !failed_too && failed.contains(&t.id);
            if held || !t.finished() || gone.contains(&t.id) {
                continue;
            }
            match t.plan {
                None => {
                    gone.insert(t.id);
                    left -= 1;
                }
                Some(plan) if running.contains(&plan) => {}
                Some(plan) => {
                    for step in tasks.iter().filter(|s| s.plan == Some(plan)) {
                        if gone.insert(step.id) {
                            left -= 1;
                        }
                    }
                }
            }
        }
    }
    let images = gone_images(tasks, &gone);
    tasks.retain(|t| !gone.contains(&t.id));
    images
}

/// The keys of the images that go with the tasks of `tasks` that `gone` names (see
/// [`Profile::task_images`]): their ids, and their plans' once no step of the plan is left.
pub(super) fn gone_images(tasks: &[TaskView], gone: &HashSet<u64>) -> Vec<String> {
    let staying: HashSet<u64> = tasks
        .iter()
        .filter(|t| !gone.contains(&t.id))
        .filter_map(|t| t.plan)
        .collect();
    let mut plans = HashSet::new();
    let mut keys = Vec::new();
    for task in tasks.iter().filter(|t| gone.contains(&t.id)) {
        keys.push(task.id.to_string());
        if let Some(plan) = task.plan
            && !staying.contains(&plan)
            && plans.insert(plan)
        {
            keys.push(plan.to_string());
        }
    }
    keys
}

/// Removes the images of the tasks and plans `keys` names from `store` (a profile's
/// [`Profile::task_images`], see [`gone_images`]), now that they are let go: none outlives
/// its task.
pub(super) fn forget_images(store: &crate::images::ImageStore, keys: &[String]) {
    for key in keys {
        if let Err(e) = store.remove(key) {
            eprintln!("could not remove the images of task {key}: {e:#}");
        }
    }
}

/// Removes from `store` (a profile's [`Profile::task_images`]) the images of the tasks and
/// plans that aren't among `tasks` (the tasks kept from before a restart): their tasks went
/// with it.
pub(super) fn forget_images_of_others(store: &crate::images::ImageStore, tasks: &[TaskView]) {
    let kept: HashSet<String> = tasks
        .iter()
        .flat_map(|t| [Some(t.id), t.plan])
        .flatten()
        .map(|id| id.to_string())
        .collect();
    if let Err(e) = store.retain(|key| kept.contains(key)) {
        eprintln!("could not remove the images of the tasks let go: {e:#}");
    }
}

/// Each plan in `tasks` with the first run of its family: a plan and the runs that resume
/// it, directly or through other resumes, as Tasks shows them (`planFamilies` in
/// ui/plan-family.js).
fn plan_families(tasks: &[TaskView]) -> HashMap<u64, u64> {
    let plan_of_run: HashMap<&str, u64> = tasks
        .iter()
        .filter_map(|t| Some((t.run.as_deref()?, t.plan?)))
        .collect();
    let parent: HashMap<u64, u64> = tasks
        .iter()
        .filter_map(|t| Some((t.plan?, *plan_of_run.get(t.resumes.as_deref()?)?)))
        .filter(|(plan, parent)| plan != parent)
        .collect();
    let mut roots = HashMap::new();
    for plan in tasks.iter().filter_map(|t| t.plan) {
        if roots.contains_key(&plan) {
            continue;
        }
        let mut seen = HashSet::from([plan]);
        let mut root = plan;
        while let Some(&up) = parent.get(&root) {
            // Runs can't resume each other in a ring; should the links say so, this one starts.
            if !seen.insert(up) {
                root = plan;
                break;
            }
            root = up;
        }
        roots.insert(plan, root);
    }
    roots
}

/// The IDs of the failed work in `tasks`: each task on its own that Clear finished keeps (see
/// [`TaskView::clear_keeps`]: it ended Failed, Timed out or Lost contact), and the steps of
/// each plan family (see [`plan_families`]) whose newest run has such a step. A family whose
/// newest run has none isn't, its earlier failed runs included.
fn failed_work(tasks: &[TaskView]) -> HashSet<u64> {
    let roots = plan_families(tasks);
    let mut newest: HashMap<u64, u64> = HashMap::new();
    for (&plan, &root) in &roots {
        let run = newest.entry(root).or_insert(plan);
        *run = (*run).max(plan);
    }
    let failed_plans: HashSet<u64> = tasks
        .iter()
        .filter(|t| t.clear_keeps())
        .filter_map(|t| t.plan)
        .collect();
    tasks
        .iter()
        .filter(|t| match t.plan {
            None => t.clear_keeps(),
            Some(plan) => failed_plans.contains(&newest[&roots[&plan]]),
        })
        .map(|t| t.id)
        .collect()
}

#[derive(Deserialize)]
pub(super) struct TaskBody {
    pub(super) provider: Provider,
    pub(super) prompt: String,
    /// "local", "auto" (first peer serving the provider), a peer endpoint id, or
    /// "#squad" (the squad's least busy member that can run it; "#any": any peer on the
    /// allowlist).
    pub(super) target: String,
    /// For peers: the shared folder to run in (default: their `data` folder).
    pub(super) share: Option<String>,
    /// For peers: MCP servers of that folder the model may use.
    #[serde(default)]
    pub(super) mcp: Vec<String>,
    /// For peers: the folder's checks their runtime runs after the model, as evidence.
    #[serde(default)]
    pub(super) checks: Vec<String>,
    /// Model attempts while the checks fail (default 1).
    #[serde(default)]
    pub(super) attempts: Option<u32>,
    /// The model it runs on (default: the agent's or the peer's default).
    #[serde(default)]
    pub(super) model: Option<String>,
    /// The reasoning effort it works at (default: the agent's or the peer's default).
    #[serde(default)]
    pub(super) effort: Option<String>,
    /// The images sent with it: kept with the task, and given only to the runner that runs it
    /// (see [`super::images`]).
    #[serde(default)]
    pub(super) images: Vec<crate::images::NewImage>,
    /// The documents, topics and links attached to it (#1840): read here by the web UI's route
    /// before the task starts (see [`crate::attachments::gather`]), kept with the task, and
    /// given in its prompt only to the runner that runs it.
    #[serde(default)]
    pub(super) attachments: crate::attachments::Attachments,
}

pub(super) async fn create_task(
    State(s): State<AppState>,
    Json(mut body): Json<TaskBody>,
) -> Result<Json<Value>, ApiError> {
    if !body.images.is_empty() && body.target == "local" {
        super::images::learn_models(&s, body.provider).await;
    }
    let attached = gather(&s, std::mem::take(&mut body.attachments)).await?;
    start_task_with(&s, body, None, None, attached, None, None).map(|view| Json(json!(view)))
}

/// The text of `attachments`, read on this agent for the profile as it is now (see
/// [`crate::attachments::gather`]): refused, saying why, before anything is sent.
pub(super) async fn gather(
    s: &Shared,
    attachments: crate::attachments::Attachments,
) -> Result<Vec<crate::attachments::AttachedText>, ApiError> {
    if attachments.is_empty() {
        return Ok(Vec::new());
    }
    crate::attachments::gather(&s.profile_now(), &attachments)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))
}

/// Why `attached` may not go to `runners`, the peers a task may run on (by endpoint id and
/// name), if it may not (see [`crate::attachments::refusal`]): the peer it names, or each
/// connected member of its squad, any of which it may move to while one turns it down.
pub(super) fn attachments_refusal(
    s: &Shared,
    attached: &[crate::attachments::AttachedText],
    runners: &[(iroh::EndpointId, String)],
) -> Option<String> {
    if attached.is_empty() || runners.is_empty() {
        return None;
    }
    let profile = s.profile_now();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let squads = s.squads.lock().unwrap().clone();
    let kb = profile.knowledge();
    runners.iter().find_map(|(id, name)| {
        let runner = crate::attachments::Runner {
            name,
            id,
            recipients: &recipients,
            squads: &squads,
        };
        crate::attachments::refusal(attached, &kb, &runner)
    })
}

/// Starts a task on this agent or a peer; it shows up as a task, updated live.
/// `via`: another agent started it (over MCP or A2A).
pub(super) fn start_task(
    s: &AppState,
    body: TaskBody,
    via: Option<&'static str>,
) -> Result<TaskView, ApiError> {
    start_task_with(s, body, via, None, Vec::new(), None, None)
}

/// Starts a task as [`start_task`] does; `asked`, for a question sent through Chat, is what
/// it asked: it runs as a question (no tools, in an empty folder) and its task keeps it.
/// `attached`, the text of the documents, topics and links attached to it (see [`gather`]),
/// goes in its prompt as external content, to its runner only: a peer only what it may have
/// (see [`crate::attachments::refusal`]), else the task is refused before anything is sent.
/// `earlier`, for a question asked in a conversation, is what the context engine gives its
/// responder of it (see [`crate::chats::context`]): this agent's model or a peer's agent gets
/// it as its prompt, the question last. `recall`, for such a question, is its recall tool (see
/// [`crate::chats::recall`]), the one tool it gets beside Work IQ's: this agent's model as an
/// MCP server here, a peer's agent through the peer, which passes its calls back here. An
/// evidence run kept of it records the prompt as it was asked (see [`as_asked`]).
pub(super) fn start_task_with(
    s: &AppState,
    body: TaskBody,
    via: Option<&'static str>,
    asked: Option<super::chat::ChatAsk>,
    attached: Vec<crate::attachments::AttachedText>,
    earlier: Option<&crate::chats::context::Pack>,
    recall: Option<crate::chats::recall::Recall>,
) -> Result<TaskView, ApiError> {
    if !body.attachments.is_empty() {
        return Err(bad_request(
            "a task's attachments are read before it starts: send them with the web UI's request",
        ));
    }
    let chat = asked.is_some();
    let prompt = body.prompt.trim().to_owned();
    if prompt.is_empty() {
        return Err(bad_request("prompt is empty"));
    }
    let mut task = LlmTask::new(body.provider, prompt.clone());
    task.title = Some(crate::llm::title_of(&prompt));
    if let Some(model) = body
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        crate::models::check_name(model).map_err(|e| bad_request(format!("{e:#}")))?;
        task.model = Some(model.to_owned());
    }
    if let Some(effort) = body
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        crate::models::check_effort(effort).map_err(|e| bad_request(format!("{e:#}")))?;
        task.effort = Some(effort.to_ascii_lowercase());
    }
    task.exact_effort = chat && task.effort.is_some();
    task.question_only = chat;
    if body.target != "local" {
        task.mcp = body.mcp;
    }
    if !body.checks.is_empty() || body.attempts.is_some() {
        if body.target == "local" {
            return Err(bad_request(
                "checks run on a peer's runtime: pick a peer to run the task on",
            ));
        }
        if body
            .attempts
            .is_some_and(|n| !(1..=crate::evidence::MAX_ATTEMPTS).contains(&n))
        {
            return Err(bad_request(format!(
                "attempts must be 1 to {}",
                crate::evidence::MAX_ATTEMPTS
            )));
        }
        task = task.with_checks(body.checks, body.attempts);
    }
    if let Some(share) = body
        .share
        .filter(|s| !s.is_empty() && body.target != "local")
    {
        task = task.in_share(share);
    }
    // Its images go only to the runner that runs it, under the names they are told by.
    let told = super::images::checked(&body.images)?;
    task.images = crate::images::as_told(&body.images, &told);
    let images = !task.images.is_empty();
    // The Microsoft 365 labels of what its attachments hold go with a task (see
    // [`LlmTask::m365`]) from the start, so a squad's placement skips the members whose machines
    // aren't company-managed, as it does a plan step's (#2311), and moves it to none of them.
    let labels = crate::attachments::labels(&attached);
    match &asked {
        Some(ask) => task.m365 = ask.labels(),
        None => task.m365.clone_from(&labels),
    }
    enum Route {
        Local(Arc<dyn Executor>),
        Peer(iroh::EndpointId, String),
        /// A squad (by name) and where it goes first, including its reason.
        Squad(String, Box<crate::plan::Choice>),
    }
    let route = match body.target.as_str() {
        "local" => match &s.executor {
            Some(e) if e.providers().contains(&body.provider) => {
                if chat {
                    crate::models::check_chat_selection(
                        &s.agent.models(),
                        &s.agent.listed(),
                        task.provider,
                        task.model.as_deref(),
                        task.effort.as_deref(),
                    )
                    .map_err(|error| bad_request(error.to_string()))?;
                }
                if images {
                    super::images::here(s, task.provider, task.model.as_deref())
                        .map_err(|e| super::images::refused(format!("{e:#}")))?;
                }
                Route::Local(e.clone())
            }
            _ => {
                return Err(bad_request(format!(
                    "{} is not enabled on this agent",
                    body.provider
                )));
            }
        },
        "auto" if !chat => {
            // A peer that allows the model and reasoning effort it asks for, if one does
            // (their hello says), takes its images if it has some, and has the PowerShell 7 its
            // model's shell needs (#4895); else the first, which says why it refuses.
            let admits = |p: &PeerInfo| {
                crate::models::choice(&p.models, body.provider)
                    .admits(task.model.as_deref(), task.effort.as_deref())
            };
            let takes = |p: &PeerInfo| {
                !images
                    || s.agent
                        .takes_images(p.id, task.provider, task.model.as_deref())
                        .is_ok()
            };
            let serving: Vec<PeerInfo> = s
                .agent
                .peers()
                .into_iter()
                .filter(|p| p.capabilities.contains(&body.provider))
                .collect();
            // A work repository's folder goes only to a member on a company-managed machine
            // (#2311): the others are left out, and why is said when none is left.
            let refused =
                |p: &PeerInfo| crate::plan::hand_refusal(&s.agent, task.share.as_deref(), p);
            // Nor to one whose sign-in to the provider failed (#4476): only a task sent to it by
            // name tries that again.
            let signed_out = |p: &PeerInfo| {
                let failed =
                    |refusal: &&crate::model_refusals::Refusal| refusal.stops(body.provider);
                let warning = p.refusals.iter().find(failed)?.warning(&p.name);
                Some(format!(
                    "{warning}. Then send it a task by name: Auto skips it until one succeeds."
                ))
            };
            let peer =
                serving
                    .iter()
                    .filter(|p| refused(p).is_none() && signed_out(p).is_none())
                    .min_by_key(|p| {
                        let lacks_shell = p.lacks_shell_for(&task);
                        (p.pause().is_some(), lacks_shell, !takes(p), !admits(p))
                    })
                    .cloned()
                    .ok_or_else(|| {
                        let allowed = serving.iter().filter(|p| refused(p).is_none());
                        let why = allowed.filter_map(signed_out).next();
                        let why = why.or_else(|| serving.first().and_then(refused));
                        bad_request(why.unwrap_or_else(|| {
                            format!("no connected peer serves {}", body.provider)
                        }))
                    })?;
            if let Some(pause) = peer.pause() {
                return Err(bad_request(pause.to_string()));
            }
            Route::Peer(peer.id, peer.name)
        }
        squad if !chat && squad.starts_with('#') => {
            let squad = &squad[1..];
            let squads = s.agent.squads(&s.info.profile);
            let none = std::collections::HashSet::new();
            let choice = crate::plan::squad_choice(&s.agent, &squads, squad, &task, &none)
                .map_err(|e| {
                    // Refused for its images only: it can go without them.
                    let without = crate::plan::squad_choice_with(
                        &s.agent, &squads, squad, &task, &none, false,
                    );
                    if images && without.is_ok() {
                        super::images::refused(format!("{e:#}"))
                    } else {
                        bad_request(format!("{e:#}"))
                    }
                })?;
            Route::Squad(squad.to_owned(), Box::new(choice))
        }
        id => {
            let Some(peer) = s.agent.peers().into_iter().find(|p| p.id.to_string() == id) else {
                if !chat && let Some(pause) = s.agent.local_peer_pause(id) {
                    return Err(bad_request(pause.to_string()));
                }
                return Err(bad_request(if chat {
                    "That responder is unavailable. Context is unavailable."
                } else {
                    "that peer is not connected"
                }));
            };
            if let Some(pause) = peer.pause() {
                return Err(bad_request(pause.to_string()));
            }
            // A work repository's folder goes only to a member on a company-managed machine
            // (#2311), also when sent to it by hand.
            if let Some(why) = crate::plan::hand_refusal(&s.agent, task.share.as_deref(), &peer) {
                return Err(bad_request(why));
            }
            if chat {
                if !s.agent.chat_context_peers().contains(&peer.id) {
                    return Err(bad_request(
                        "This responder can't answer chat questions safely. Context is unavailable.",
                    ));
                }
                if !peer.capabilities.contains(&task.provider) {
                    return Err(bad_request(format!(
                        "{} does not serve {}",
                        peer.name, task.provider
                    )));
                }
                if task.exact_effort && !s.agent.exact_effort_peers().contains(&peer.id) {
                    return Err(bad_request(
                        "This responder can't take an exact reasoning effort. Use its default or update it.",
                    ));
                }
                crate::models::check_chat_selection(
                    &peer.models,
                    &peer.offers,
                    task.provider,
                    task.model.as_deref(),
                    task.effort.as_deref(),
                )
                .map_err(|error| bad_request(error.to_string()))?;
            }
            Route::Peer(peer.id, peer.name)
        }
    };
    // The peer it goes to must take its images (a squad's member was chosen so).
    if images && let Route::Peer(peer, _) = &route {
        s.agent
            .takes_images(*peer, task.provider, task.model.as_deref())
            .map_err(|e| super::images::refused(format!("{e:#}")))?;
    }
    // A question asked in a conversation carries what the context engine gives its responder
    // of it (#2064): to this agent's model, or to the peer it goes to, only.
    let mut asked_prompt = None;
    if let (Some(earlier), Route::Peer(..) | Route::Local(_)) = (earlier, &route)
        && earlier.prompt != task.prompt
    {
        asked_prompt = Some(std::mem::replace(&mut task.prompt, earlier.prompt.clone()));
    }
    // Such a question reads its earlier turns with its recall tool, unless its runner can't use
    // MCP servers (Codex): a peer's agent is asked to offer it.
    let recall = recall.filter(|_| {
        chat && task.provider != Provider::Codex
            && matches!(route, Route::Peer(..) | Route::Local(_))
    });
    task.recall = recall.is_some() && matches!(route, Route::Peer(..));
    // Its attachments go in its prompt, to its runner only: a peer, or any member of a squad it
    // may move to, only what that peer may have (#1840).
    if !attached.is_empty() {
        let runners: Vec<(iroh::EndpointId, String)> = match &route {
            Route::Local(_) => Vec::new(),
            Route::Peer(id, name) => vec![(*id, name.clone())],
            Route::Squad(squad, choice) => {
                let connected = s.agent.peers();
                let squads = s.squads.lock().unwrap().clone();
                // Placement moves Microsoft 365 content to no member whose machine isn't
                // company-managed (#2311): none of those may run it.
                let trust = s.agent.trusted();
                let may_run = |peer: &PeerInfo| {
                    task.m365.is_empty()
                        || crate::work_guard::not_managed(trust.management_by_id(&peer.id))
                            .is_none()
                };
                let mut runners: Vec<(iroh::EndpointId, String)> = squads
                    .online(squad, &connected)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|peer| may_run(peer))
                    .map(|peer| (peer.id, peer.name.clone()))
                    .collect();
                if !runners.iter().any(|(id, _)| *id == choice.peer.id) {
                    runners.push((choice.peer.id, choice.peer.name.clone()));
                }
                runners
            }
        };
        if let Some(why) = attachments_refusal(s, &attached, &runners) {
            return Err(bad_request(why));
        }
        if chat && !runners.is_empty() && !labels.is_empty() {
            // A protected quote isn't permission to send Microsoft 365 attachments.
            return Err(bad_request(
                "a peer answers a question without Microsoft 365 content, and an attachment \
                 holds some: ask this agent with it, or send it to the peer as a task",
            ));
        }
        if asked_prompt.is_none() {
            asked_prompt = Some(task.prompt.clone());
        }
        task.prompt = crate::attachments::with_prompt(&task.prompt, &attached);
    }
    let kind = if chat {
        crate::agent::WorkKind::ChatQuestion
    } else {
        crate::agent::WorkKind::Task
    };
    let active = super::new_work(&s.agent, kind)?;
    let id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let target = match &route {
        Route::Local(_) => "this agent".to_owned(),
        Route::Peer(_, name) => name.clone(),
        Route::Squad(_, choice) => choice.peer.name.clone(),
    };
    let mut view = standalone_task(id, body.provider, prompt, target, via, s.clock.ms());
    if !chat && !matches!(route, Route::Local(_)) {
        view.folder = Some(
            task.share
                .as_deref()
                .unwrap_or(crate::shares::DATA_SHARE)
                .into(),
        );
    }
    view.chat = asked;
    if images || !attached.is_empty() {
        let kept = s
            .info
            .profile
            .task_images()
            .save_with(&id.to_string(), &task.images, &attached)
            .map_err(internal)?;
        view.images = crate::images::shown(&kept, &format!("/api/tasks/{id}/images"));
        view.attachments = crate::attachments::told(&attached);
    }
    if let Route::Squad(squad, choice) = &route {
        view.squad = Some(squad.clone());
        // Why the squad picked this member (machine load), until the member reports.
        view.progress = choice
            .why
            .clone()
            .map(|text| crate::protocol::Progress::new(crate::protocol::Phase::Running, text));
    }
    s.add_task(&view);

    let shared = s.clone();
    let handle = tokio::spawn(async move {
        let _work = active;
        let started = crate::runs::unix_now();
        let settled = match route {
            Route::Local(executor) => {
                let label = if task.question_only { "chat" } else { "task" };
                let _label = shared
                    .agent
                    .name_active_work(format!("{label} #{id} ({})", task.provider));
                let run = async {
                    let folder = task
                        .question_only
                        .then(crate::factory::draft::EmptyFolder::new)
                        .transpose()?;
                    let mut ctx = match &folder {
                        Some(folder) => TaskContext::new(Access::ReadOnly, folder.path()),
                        None => TaskContext::new(shared.info.access, shared.info.workspace.clone()),
                    };
                    // Its recall tool, closed when it ends.
                    let _recall = match &recall {
                        Some(recall) => {
                            let (server, guard) =
                                super::chat_recall::open(&shared, recall.clone()).await?;
                            ctx.mcp
                                .insert(crate::chats::recall::SERVER.to_owned(), server);
                            Some(guard)
                        }
                        None => None,
                    };
                    if task.question_only {
                        crate::models::check_chat_selection(
                            &shared.agent.models(),
                            &shared.agent.listed(),
                            task.provider,
                            task.model.as_deref(),
                            task.effort.as_deref(),
                        )?;
                        // Its MCP tool calls, as Copilot runs them (#2757).
                        let tools = crate::tool_progress::ToolTally::default();
                        let timing = crate::llm::timing::TimingRecorder::default();
                        timing.count_tools(tools.clone());
                        ctx.timing = Some(timing);
                        let show = |summary| super::chat::show_tools(&shared, id, summary);
                        return tools.during(executor.execute(&task, &ctx), show).await;
                    }
                    executor.execute(&task, &ctx).await
                };
                match shared.agent.while_online(run).await {
                    Ok(ran) => Settled {
                        model: ran.shown_model(),
                        usage: ran.usage.clone(),
                        ..Settled::of(Ok(ran.output))
                    },
                    Err(e) => Settled::of(Err(e)),
                }
            }
            Route::Peer(peer, name) => {
                let delivered = match &recall {
                    Some(recall) => {
                        super::chat_recall::deliver(&shared, id, peer, &task, recall).await
                    }
                    None => deliver(&shared, id, peer, &task).await,
                };
                let task = as_asked(task, asked_prompt);
                settle(&shared, &name, &task, delivered, started)
            }
            Route::Squad(squad, choice) => {
                let (name, delivered) =
                    deliver_to_squad(&shared, id, &squad, choice.peer, &task, &attached).await;
                let task = as_asked(task, asked_prompt);
                settle(&shared, &name, &task, delivered, started)
            }
        };
        finish_task(&shared, id, settled);
    });
    {
        // The task removes itself when done; insert only if it's still running.
        let mut running = s.running.lock().unwrap();
        if !handle.is_finished() {
            running.insert(id, TaskControl::Standalone(handle.abort_handle()));
        }
    }
    Ok(view)
}

pub(super) fn standalone_task(
    id: u64,
    provider: Provider,
    prompt: String,
    target: String,
    via: Option<&'static str>,
    started_ms: u128,
) -> TaskView {
    TaskView {
        id,
        provider,
        model: None,
        usage: None,
        prompt,
        target,
        folder: None,
        status: "running",
        output: None,
        started_ms,
        finished_ms: None,
        stopped_ms: None,
        plan: None,
        step: None,
        after: Vec::new(),
        approval: false,
        owner_approval: false,
        team_step: false,
        availability: None,
        pull_request: false,
        pull: None,
        workiq: false,
        workiq_ask: None,
        evidence: None,
        preview: None,
        preview_label: None,
        via,
        run: None,
        progress: None,
        waiting_since_ms: None,
        last_round: None,
        rerun: None,
        redo: None,
        approval_wait: None,
        team: None,
        for_peer: None,
        issue: None,
        plan_issue: None,
        squad: None,
        note: None,
        resumes: None,
        carried_from: None,
        shape: StepShape::default(),
        paused: StepPauses::default(),
        card: StepCard::default(),
        plan_run: PlanRunView::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        chat: None,
        asked_again: None,
        restart: None,
        retry: None,
        outcome: None,
        cancelling: false,
    }
}

/// Page task `id` ended as `settled`: its card says how.
pub(super) fn finish_task(shared: &Shared, id: u64, settled: Settled) {
    shared.running.lock().unwrap().remove(&id);
    shared.update_task(id, |t| {
        t.finished_ms = Some(shared.clock.ms());
        t.evidence = settled.evidence;
        t.run = settled.run;
        t.progress = None;
        t.model = settled.model;
        t.usage = settled.usage;
        match settled.result {
            Ok(out) => {
                t.status = "done";
                t.output = Some(out);
            }
            Err(e) => {
                t.status = "failed";
                t.outcome = Some(Status::of_error(&e));
                t.output = Some(format!("{e:#}"));
            }
        }
    });
}

/// How a task ended, for its card: its output (or why it failed), the model that did
/// it and what it used, whether its peer signed it, and the evidence run kept of it.
pub(super) struct Settled {
    pub(super) result: anyhow::Result<String>,
    model: Option<String>,
    usage: Option<Usage>,
    evidence: Option<&'static str>,
    pub(super) run: Option<String>,
}

impl Settled {
    fn of(result: anyhow::Result<String>) -> Self {
        Self {
            result,
            model: None,
            usage: None,
            evidence: None,
            run: None,
        }
    }
}

/// Sends `task` to `peer` as this page's task `id`; what the peer says it is doing
/// shows on the task's card.
async fn deliver(
    shared: &AppState,
    id: u64,
    peer: iroh::EndpointId,
    task: &LlmTask,
) -> anyhow::Result<crate::agent::Delivered> {
    let origin = crate::protocol::Origin {
        task: Some(id),
        ..Default::default()
    };
    deliver_with(shared, id, peer, task, origin).await
}

/// [`deliver`], saying the task is part of `origin`.
pub(super) async fn deliver_with(
    shared: &AppState,
    id: u64,
    peer: iroh::EndpointId,
    task: &LlmTask,
    origin: crate::protocol::Origin,
) -> anyhow::Result<crate::agent::Delivered> {
    let delegation = shared.agent.send_task(peer, task.clone(), Some(origin))?;
    let progress = shared.clone();
    // Never once it ended or was stopped: its count of tool calls goes with it (#2757).
    delegation
        .finish(|p| {
            progress.update_task(id, |t| {
                if t.status == "running" {
                    plan_view::task_reported(t, p);
                }
            })
        })
        .await
}

/// Sends `task` to `peer`, the member of squad `squad` it went to, and on to another
/// member while one turns it down or goes away before running it, as a plan step on
/// the squad moves; its card follows, saying why it moved. It moves to no member that may not
/// have `attached`, the text of its attachments (see [`attachments_refusal`]), one connected
/// since the task started too. Returns who ran it.
async fn deliver_to_squad(
    shared: &AppState,
    id: u64,
    squad: &str,
    mut peer: PeerInfo,
    task: &LlmTask,
    attached: &[crate::attachments::AttachedText],
) -> (String, anyhow::Result<crate::agent::Delivered>) {
    let squads = shared.agent.squads(&shared.info.profile);
    let mut tried = std::collections::HashSet::new();
    loop {
        let delivered = deliver(shared, id, peer.id, task).await;
        if let Some(why) = crate::plan::movable(&delivered) {
            tried.insert(peer.name.clone());
            if let Some(next) = next_member(shared, &squads, squad, task, &mut tried, attached) {
                let mut moved = format!("moved here: {}: {why}", peer.name);
                if let Some(why) = next.why {
                    moved.push_str("; ");
                    moved.push_str(&why);
                }
                shared.update_task(id, |t| {
                    t.target = next.peer.name.clone();
                    t.progress = Some(crate::protocol::Progress::new(
                        crate::protocol::Phase::Running,
                        moved,
                    ));
                });
                peer = next.peer;
                continue;
            }
        }
        return (peer.name, delivered);
    }
}

/// The member of squad `squad` that `task` moves to next, among those not `tried` (see
/// [`crate::plan::squad_choice`]); none when no other may take it. A member that may not have
/// `attached` is passed over as tried.
fn next_member(
    shared: &AppState,
    squads: &SquadStore,
    squad: &str,
    task: &LlmTask,
    tried: &mut std::collections::HashSet<String>,
    attached: &[crate::attachments::AttachedText],
) -> Option<crate::plan::Choice> {
    loop {
        let next = crate::plan::squad_choice(&shared.agent, squads, squad, task, tried).ok()?;
        let runner = [(next.peer.id, next.peer.name.clone())];
        if attachments_refusal(shared, attached, &runner).is_none() {
            return Some(next);
        }
        tried.insert(next.peer.name);
    }
}

/// `task` as the evidence run kept of it records it: with `asked`, the prompt the owner asked
/// it with, when the prompt it was sent with also carried the text of its attachments (#1840).
/// That text stays with the task, as its images do, never in the run, which anyone may be given
/// to verify.
fn as_asked(mut task: LlmTask, asked: Option<String>) -> LlmTask {
    if let Some(prompt) = asked {
        task.prompt = prompt;
    }
    task
}

/// What a peer's answer means for its task's card (see [`Settled`]); a task that asked
/// for checks, or whose peer committed work, is kept as an evidence run.
pub(super) fn settle(
    shared: &Shared,
    peer: &str,
    task: &LlmTask,
    delivered: anyhow::Result<crate::agent::Delivered>,
    started: u64,
) -> Settled {
    let d = match delivered {
        Ok(d) => d,
        Err(e) => return Settled::of(Err(e)),
    };
    let evidence =
        d.evidence
            .is_some()
            .then_some(if d.verified { "verified" } else { "unverified" });
    let run = if RunRecord::worth_keeping(task, &d) {
        save_task_run(shared, peer, task, d.clone(), started)
    } else {
        None
    };
    Settled {
        model: d.model.clone(),
        usage: d.usage.clone(),
        evidence,
        run,
        result: if d.ok {
            Ok(d.output)
        } else {
            Err(anyhow::anyhow!("{}", d.output))
        },
    }
}

/// Saves a task delegated on its own as a one-step evidence run (see
/// [`RunRecord::for_task`]); the run's id, if it was saved.
fn save_task_run(
    shared: &Shared,
    peer: &str,
    task: &LlmTask,
    delivered: crate::agent::Delivered,
    started: u64,
) -> Option<String> {
    let mut run = RunRecord::for_task(
        shared.agent.name(),
        &shared.agent.id().to_string(),
        peer,
        task,
        delivered,
        started,
    );
    run.peer_ids = crate::runs::peer_ids(&shared.agent);
    match run.save(&shared.info.profile.runs_dir()) {
        Ok(_) => {
            let (level, text) = if run.claims.is_empty() {
                ("info", format!("{peer}'s signed commit is saved"))
            } else if run.passed() {
                ("info", run.verdict_line())
            } else {
                ("warn", run.verdict_line())
            };
            shared.system(level, format!("Evidence run {}: {text}", run.id));
            shared.runs_changed();
            shared.send(json!({ "type": "ops" }));
            Some(run.id)
        }
        Err(e) => {
            shared.system(
                "warn",
                format!("Could not save the task's evidence run: {e:#}"),
            );
            None
        }
    }
}

/// `GET /api/tasks/{id}`: one task's prompt and result, including its attachments
/// and step activity, from the same live or restored task as the state summary.
pub(super) async fn detail(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<TaskView>, ApiError> {
    s.tasks
        .lock()
        .unwrap()
        .iter()
        .find(|task| task.id == id)
        .cloned()
        .map(Json)
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": format!("There is no task #{id} in Tasks.") })),
            )
        })
}

/// Cancels a running task, or the whole plan a step belongs to. Dropping a
/// delegation tells the peer to stop it; a local task's provider run is aborted.
pub(super) async fn cancel_task(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Cancel {
        why: Option<String>,
    }
    let why = if body.trim_ascii().is_empty() {
        None
    } else {
        let cancel: Cancel = serde_json::from_slice(&body)
            .map_err(|e| bad_request(format!("the reason to cancel: {e}")))?;
        crate::plan::control_reason(cancel.why.as_deref()).map_err(bad_request)?
    };
    if !cancel_running(&s, id, s.agent.name(), why.as_deref())
        .await
        .map_err(internal)?
    {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": "that task is not running" })),
        ));
    }
    let run = s
        .tasks
        .lock()
        .unwrap()
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.run.clone());
    let mut result = json!({ "cancelled": id });
    if let Some(run) = run {
        result["run"] = json!(run);
    }
    Ok(Json(result))
}

/// Stops a task or plan. A peer's answer can win the race with a cancellation request.
pub(super) async fn cancel_running(
    shared: &Shared,
    id: u64,
    by: &str,
    why: Option<&str>,
) -> Result<bool, String> {
    let saved = {
        let mut running = shared.running.lock().unwrap();
        match running.get(&id) {
            Some(TaskControl::Plan {
                cancellation,
                saved,
            }) if cancellation.request_with_reason(by, why) => Some(saved.clone()),
            Some(TaskControl::Standalone(handle)) => {
                handle.abort();
                running.remove(&id);
                None
            }
            _ => return Ok(false),
        }
    };
    if let Some(mut saved) = saved {
        mark_cancelling(shared, id);
        // Wait for the runner to save the evidence and link the tasks before acknowledging.
        let end = saved
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "the plan stopped before its run was saved".to_owned())?;
        return end
            .as_ref()
            .expect("the run has stopped")
            .as_ref()
            .map(|&end| end == PlanEnd::Cancelled)
            .map_err(Clone::clone);
    }
    shared.update_task(id, |t| {
        t.finished_ms = Some(shared.clock.ms());
        t.status = "cancelled";
        t.output = Some(if t.workiq && why.is_none() {
            chat::workiq_stopped(shared, by)
        } else {
            cancelled_by(shared, by, why)
        });
        t.progress = None;
        t.clear_review();
    });
    Ok(true)
}

pub(super) fn cancelled_by(shared: &Shared, by: &str, why: Option<&str>) -> String {
    let who = if by == shared.agent.name() { "you" } else { by };
    crate::plan::cancellation_text(who, why)
}

/// A cancel of the plan task `id` belongs to (or is) was asked for: its unfinished tasks say
/// Cancelling until its runner has told their peers to stop and they end (#2620).
fn mark_cancelling(shared: &Shared, id: u64) {
    let ids: Vec<u64> = {
        let tasks = shared.tasks.lock().unwrap();
        let plan = tasks
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.plan)
            .unwrap_or(id);
        tasks
            .iter()
            .filter(|t| !t.finished() && (t.id == id || t.plan == Some(plan)))
            .map(|t| t.id)
            .collect()
    };
    for id in ids {
        shared.update_task(id, |t| t.cancelling = true);
    }
}

/// The finished plans and tasks `DELETE /api/tasks` clears, by ID: a plan with all its
/// steps, and tasks on their own.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClearTasksBody {
    #[serde(default)]
    plans: Vec<u64>,
    #[serde(default)]
    tasks: Vec<u64>,
}

/// Lets finished tasks go: without a body, every done, cancelled or skipped task (a plan's
/// steps once the whole plan has ended) but failed work, timed-out and lost-contact work alike
/// (see [`finished_tasks`]), while running ones stay; with a list of plans and tasks, only
/// those, failed ones included (see [`chosen_tasks`]). Other agents can no longer look up work
/// of theirs that is let go. Evidence runs stay. For [`super::cleared_tasks::UNDO_MS`] they can
/// be brought back with their images (`undo`: the `cleared` id `POST /api/tasks/restore` takes,
/// and `undo_ms`), after which they are gone (#2672).
pub(super) async fn clear_tasks(
    State(s): State<AppState>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let chosen = if body.trim_ascii().is_empty() {
        None
    } else {
        Some(
            serde_json::from_slice::<ClearTasksBody>(&body)
                .map_err(|e| bad_request(format!("the plans and tasks to clear: {e}")))?,
        )
    };
    let (cleared, tasks, images) = {
        let mut tasks = s.tasks.lock().unwrap();
        let gone = match &chosen {
            None => finished_tasks(&tasks),
            Some(chosen) => chosen_tasks(&tasks, chosen)?,
        };
        let images = gone_images(&tasks, &gone);
        let (left, cleared): (Vec<TaskView>, Vec<TaskView>) = std::mem::take(&mut *tasks)
            .into_iter()
            .partition(|t| !gone.contains(&t.id));
        *tasks = left;
        s.send(json!({ "type": "tasks", "tasks": tasks.as_slice() }));
        (cleared, tasks.clone(), images)
    };
    let count = cleared.len();
    let undo = if count == 0 {
        Value::Null
    } else {
        let (id, expired) =
            s.cleared
                .lock()
                .unwrap()
                .keep(cleared, images, super::cleared_tasks::now());
        forget_images(&s.info.profile.task_images(), &expired);
        super::cleared_tasks::expire_later(&s);
        json!({ "cleared": id, "undo_ms": super::cleared_tasks::UNDO_MS })
    };
    s.unsaved.notify_one();
    Ok(Json(
        json!({ "cleared": count, "tasks": tasks, "undo": undo }),
    ))
}

/// The IDs of every finished task but failed work (see [`failed_work`]: a task on its own that
/// ended Failed, Timed out or Lost contact, and a plan family whose newest run did, which stay
/// until the owner clears them by name) and the steps of a plan that goes on, or that a plan
/// going on resumes, directly or through other resumes: a plan and its resumes go together. A
/// plan going on that builds on a run's work (`base=RUN:STEP`) keeps that run's family too, its
/// later resumes included (#2534). A family whose newest run is done or cancelled goes whole,
/// its earlier failed runs with it.
fn finished_tasks(tasks: &[TaskView]) -> HashSet<u64> {
    let failed = failed_work(tasks);
    let mut going: HashSet<u64> = tasks
        .iter()
        .filter(|t| !t.finished())
        .filter_map(|t| t.plan)
        .collect();
    let plan_of_run: HashMap<&str, u64> = tasks
        .iter()
        .filter_map(|t| Some((t.run.as_deref()?, t.plan?)))
        .collect();
    let built_on: Vec<u64> = tasks
        .iter()
        .filter(|t| t.plan.is_some_and(|p| going.contains(&p)))
        .filter_map(|t| t.shape.base.as_deref()?.split_once(':'))
        .filter_map(|(run, _)| plan_of_run.get(run).copied())
        .collect();
    going.extend(built_on);
    loop {
        // A kept plan keeps the run it resumes, and a run that resumes it.
        let linked: Vec<u64> = tasks
            .iter()
            .filter_map(|t| {
                let (plan, resumed) = (t.plan?, *plan_of_run.get(t.resumes.as_deref()?)?);
                match (going.contains(&plan), going.contains(&resumed)) {
                    (true, false) => Some(resumed),
                    (false, true) => Some(plan),
                    _ => None,
                }
            })
            .collect();
        if linked.is_empty() {
            break;
        }
        going.extend(linked);
    }
    tasks
        .iter()
        .filter(|t| t.finished() && !failed.contains(&t.id))
        .filter(|t| !t.plan.is_some_and(|p| going.contains(&p)))
        .map(|t| t.id)
        .collect()
}

/// The IDs of the tasks `chosen` names: each plan's steps and each task on its own. It
/// refuses the whole list, clearing nothing, when it names nothing, a plan or task the
/// list doesn't have, a plan's step (it goes with its plan), or a plan or task that
/// hasn't finished.
fn chosen_tasks(tasks: &[TaskView], chosen: &ClearTasksBody) -> Result<HashSet<u64>, ApiError> {
    if chosen.plans.is_empty() && chosen.tasks.is_empty() {
        return Err(bad_request("name the plans and tasks to clear"));
    }
    let missing = |what: String| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no {what} in the task list") })),
        )
    };
    let mut gone = HashSet::new();
    let mut going = Vec::new();
    for &plan in &chosen.plans {
        let steps: Vec<&TaskView> = tasks.iter().filter(|t| t.plan == Some(plan)).collect();
        if steps.is_empty() {
            return Err(missing(format!("plan {plan}")));
        }
        if steps.iter().any(|t| !t.finished()) {
            going.push(format!("plan {plan}"));
        }
        gone.extend(steps.iter().map(|t| t.id));
    }
    for &id in &chosen.tasks {
        let Some(t) = tasks.iter().find(|t| t.id == id) else {
            return Err(missing(format!("task #{id}")));
        };
        if let Some(plan) = t.plan {
            return Err(bad_request(format!(
                "task #{id} is a step of plan {plan}: clear the plan"
            )));
        }
        if !t.finished() {
            going.push(format!("task #{id}"));
        }
        gone.insert(id);
    }
    if !going.is_empty() {
        let verb = if going.len() == 1 {
            "hasn't"
        } else {
            "haven't"
        };
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!(
                    "{} {verb} finished: only finished plans and tasks can be cleared",
                    going.join(", ")
                )
            })),
        ));
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::super::tests::task;
    use super::*;

    /// Auto passes over a peer that says it has no PowerShell 7 for the shell the task's model
    /// would get there (#4895), which would refuse it, but not for a task Claude runs.
    #[tokio::test]
    async fn auto_prefers_a_peer_whose_model_gets_its_shell() {
        use super::super::images::tests::{Recorder, boss, model};
        let boss = boss().await;
        let peer = |name| {
            let offered = vec![model("sees", true)];
            boss.peer_with(name, Arc::new(Recorder::default()), offered, Access::Full)
        };
        let lacking = peer("a-lacking").await;
        let _has_it = peer("b-has-it").await;
        lacking.agent.note_brought(crate::protocol::ToolReport {
            name: "PowerShell 7".into(),
            bringing: true,
            ..Default::default()
        });
        let edits = LlmTask::new(Provider::Copilot, "Fix it");
        let lacks = || {
            let peers = boss.agent.peers();
            let peer = peers.iter().find(|peer| peer.name == "a-lacking").unwrap();
            let claudes = LlmTask::new(Provider::Claude, "Fix it");
            (peer.lacks_shell_for(&edits), peer.lacks_shell_for(&claudes))
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !lacks().0 {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the boss learns it");
        assert!(!lacks().1, "Claude brings its own shell");

        let sent = serde_json::json!({
            "provider": "copilot", "prompt": "Fix it", "target": "auto",
        });
        let (status, view) = boss.post("/api/tasks", sent).await;
        assert_eq!((status, &view["target"]), (200, &"b-has-it".into()));
    }

    #[test]
    fn the_oldest_finished_tasks_go_first_and_a_plans_steps_together() {
        let mut tasks = vec![
            task(1, "running", None),
            task(2, "done", Some(10)),
            task(3, "failed", Some(10)),
            task(4, "done", None),
            task(5, "done", Some(20)),
            task(6, "running", Some(20)),
            task(7, "cancelled", None),
            task(8, "done", Some(30)),
            task(9, "skipped", Some(30)),
        ];
        prune_tasks(&mut tasks, 5);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        // Task 4, task 7 and plan 30 (both its steps) go; failed plan 10 waits, though older,
        // and plan 20 still runs.
        assert_eq!(ids, [1, 2, 3, 5, 6]);
        prune_tasks(&mut tasks, 1);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [1, 5, 6], "running tasks and running plans stay");
    }

    /// The images sent with tasks, plans and plan steps go when their task is let go (a
    /// plan's once its steps are), whether pruned, cleared or not kept across a restart;
    /// those of the tasks that stay are kept.
    #[test]
    fn tasks_let_go_take_their_images_with_them() {
        use crate::images::{ImageStore, NewImage, tests::png};
        let dir = tempfile::tempdir().unwrap();
        let store = ImageStore::new(dir.path().join("task-images"));
        let mut tasks = vec![
            task(1, "running", None),
            task(4, "done", None),
            task(7, "cancelled", None),
            task(8, "done", Some(30)),
            task(9, "skipped", Some(30)),
            task(11, "done", None),
        ];
        for key in ["1", "4", "7", "8", "30", "11"] {
            store
                .save(key, &[NewImage::new("shot.png", png(16))])
                .unwrap();
        }
        let gone = prune_tasks(&mut tasks, 3);
        assert_eq!(gone, ["4", "7", "8", "30", "9"]);
        forget_images(&store, &gone);
        assert_eq!(store.messages().unwrap(), ["1", "11"]);

        // Cleared by the owner.
        let gone = gone_images(&tasks, &HashSet::from([11]));
        assert_eq!(gone, ["11"]);
        forget_images(&store, &gone);
        assert_eq!(store.messages().unwrap(), ["1"]);

        // Not kept across a restart.
        store
            .save("12", &[NewImage::new("a.png", png(16))])
            .unwrap();
        forget_images_of_others(&store, &[task(12, "done", None)]);
        assert_eq!(store.messages().unwrap(), ["12"]);
    }

    /// Issue #2620: the page gets each task's `state` in the closed set of statuses: a step
    /// that waits while its plan is paused is Paused, one whose owner gives its approval needs
    /// them, one whose plan's cancel was asked for is Cancelling until it ends, and a failed
    /// task whose peer went away lost contact.
    #[test]
    fn a_tasks_state_tells_paused_needs_you_cancelling_and_lost_contact_apart() {
        let state = |t: &TaskView| serde_json::to_value(t).unwrap()["state"].clone();
        let pause = PauseView {
            by: "boss".into(),
            at_ms: 1,
            from: None,
        };
        let paused = TaskView {
            paused: StepPauses {
                plan: Some(pause.clone()),
                ..Default::default()
            },
            ..task(1, "waiting", Some(10))
        };
        assert_eq!(state(&paused), "paused");
        assert_eq!(serde_json::to_value(&paused).unwrap()["status"], "waiting");
        let running = TaskView {
            paused: paused.paused.clone(),
            ..task(2, "running", Some(10))
        };
        assert_eq!(state(&running), "running", "a running step runs on");
        assert_eq!(state(&task(3, "skipped", Some(10))), "skipped");

        let approval = |owner| TaskView {
            approval: true,
            approval_wait: Some(ApprovalWait::Answer { owner }),
            ..task(4, "waiting", Some(10))
        };
        assert_eq!(state(&approval(true)), "needs_you");
        assert_eq!(state(&approval(false)), "waiting");

        let mut cancelling = TaskView {
            cancelling: true,
            ..task(5, "running", Some(10))
        };
        assert_eq!(state(&cancelling), "cancelling");
        cancelling.status = "cancelled";
        assert_eq!(state(&cancelling), "cancelled");

        let mut gone = task(6, "running", None);
        gone.status = "failed";
        gone.outcome = Some(Status::of_error(&anyhow::Error::new(
            crate::agent::PeerGone("w1 is not connected".into()),
        )));
        assert_eq!(state(&gone), "lost_contact");
        assert_eq!(state(&task(7, "failed", None)), "failed");
    }

    fn resume_step(
        id: u64,
        status: &'static str,
        plan: u64,
        run: Option<&str>,
        resumes: Option<&str>,
    ) -> TaskView {
        TaskView {
            run: run.map(str::to_owned),
            resumes: resumes.map(str::to_owned),
            ..task(id, status, Some(plan))
        }
    }

    /// Issue #3118: Clear finished keeps a task Failed, one Timed out and one Lost contact alike,
    /// and a plan whose step timed out, by the closed set's state; and each task tells the page
    /// that rule (`clear_keeps`) with its state, so the page needn't work it out again.
    #[test]
    fn clear_finished_keeps_failed_timed_out_and_lost_contact_work_alike() {
        let ended = |id, outcome, plan| TaskView {
            outcome: Some(outcome),
            ..task(id, "failed", plan)
        };
        let tasks = vec![
            ended(1, Status::Failed, None),
            ended(2, Status::TimedOut, None),
            ended(3, Status::LostContact, None),
            task(4, "done", Some(10)),
            ended(5, Status::TimedOut, Some(10)),
            task(6, "done", None),
            task(7, "cancelled", None),
        ];
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(
            gone,
            [6, 7],
            "failed, timed-out and lost-contact work stays"
        );

        let sent: Vec<(Value, Value)> = tasks
            .iter()
            .map(|t| {
                let t = serde_json::to_value(t).unwrap();
                (t["state"].clone(), t["clear_keeps"].clone())
            })
            .collect();
        assert_eq!(
            sent,
            [
                (json!("failed"), json!(true)),
                (json!("timed_out"), json!(true)),
                (json!("lost_contact"), json!(true)),
                (json!("done"), Value::Null),
                (json!("timed_out"), json!(true)),
                (json!("done"), Value::Null),
                (json!("cancelled"), Value::Null),
            ],
        );
        let lost = TaskView {
            progress: Some(crate::protocol::Progress {
                phase: crate::protocol::Phase::Reconnecting,
                ..Default::default()
            }),
            ..task(8, "running", None)
        };
        assert_eq!(lost.state(), Status::LostContact);
        assert!(!lost.clear_keeps(), "work that goes on isn't kept as ended");
    }

    #[test]
    fn prune_tasks_lets_done_and_cancelled_work_go_before_older_failed_work() {
        let mut tasks = vec![
            // Plan 10, the oldest, failed.
            task(1, "done", Some(10)),
            task(2, "failed", Some(10)),
            task(3, "failed", None),
            // Plan 40 failed, but plan 50 resumed it and is done: the family ended done.
            resume_step(4, "failed", 40, Some("r4"), None),
            task(5, "done", None),
            resume_step(6, "done", 50, Some("r5"), Some("r4")),
            task(7, "cancelled", None),
            task(8, "running", None),
        ];
        prune_tasks(&mut tasks, 4);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [1, 2, 3, 8], "done and cancelled work goes first");
        prune_tasks(&mut tasks, 3);
        let ids: Vec<u64> = tasks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [3, 8], "then the oldest failed plan");
    }

    #[test]
    fn clear_finished_keeps_failed_work_and_lets_done_and_cancelled_work_go() {
        let tasks = vec![
            // Failed plan 10 and failed task 3 stay.
            task(1, "done", Some(10)),
            task(2, "failed", Some(10)),
            task(3, "failed", None),
            // Plan 30 resumed plan 20 and failed too: the family stays whole.
            resume_step(4, "failed", 20, Some("r2"), None),
            resume_step(5, "done", 30, Some("r3"), Some("r2")),
            resume_step(6, "failed", 30, Some("r3"), Some("r2")),
            // A done plan with a skipped step, a cancelled task and a cancelled plan go.
            task(7, "done", Some(40)),
            task(8, "skipped", Some(40)),
            task(9, "cancelled", None),
            task(10, "cancelled", Some(70)),
            // Plan 60 resumed failed plan 50 and is done: the family goes whole.
            resume_step(11, "failed", 50, Some("r5"), None),
            resume_step(12, "done", 60, Some("r6"), Some("r5")),
            task(13, "done", None),
            task(14, "running", None),
        ];
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [7, 8, 9, 10, 11, 12, 13]);

        // Chosen by name, failed ones go.
        let chosen = ClearTasksBody {
            plans: vec![10, 20, 30],
            tasks: vec![3],
        };
        let mut gone: Vec<u64> = chosen_tasks(&tasks, &chosen).unwrap().into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn clear_finished_keeps_a_plan_while_a_resume_of_it_goes_on() {
        let step = resume_step;
        let tasks = vec![
            // Plan 10 stopped; plan 20 resumed it and stopped; plan 30 resumes that and goes on.
            step(1, "done", 10, Some("r1"), None),
            step(2, "failed", 10, Some("r1"), None),
            step(3, "done", 20, Some("r2"), Some("r1")),
            step(4, "failed", 20, Some("r2"), Some("r1")),
            step(5, "done", 30, None, Some("r2")),
            step(6, "running", 30, None, Some("r2")),
            // Plan 40 stopped and plan 50, which resumed it, has ended: they go.
            step(7, "failed", 40, Some("r4"), None),
            step(8, "done", 50, Some("r5"), Some("r4")),
            task(9, "done", None),
        ];
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [7, 8, 9]);
    }

    /// Issue #2534: while a plan that builds on a run's work (`base=RUN:STEP`) goes on, Clear
    /// finished keeps that run's whole family, its earlier runs and the cancelled run that
    /// resumed it, though the family's newest run was cancelled. Once the plan ends, it goes.
    #[test]
    fn clear_finished_keeps_a_family_while_a_plan_that_builds_on_its_run_goes_on() {
        let step = resume_step;
        let building = |id, status, base: &str| TaskView {
            shape: crate::ui::StepShape {
                base: Some(base.to_owned()),
                ..Default::default()
            },
            ..step(id, status, 91, None, None)
        };
        let family = [
            // Plan 10 failed, plan 20 resumed it and failed, and plan 30 resumed that and was
            // cancelled.
            step(1, "failed", 10, Some("r1"), None),
            step(2, "failed", 20, Some("r2"), Some("r1")),
            step(3, "cancelled", 30, Some("r3"), Some("r2")),
            // Plan 40 is done, and nothing builds on it.
            step(4, "done", 40, Some("r4"), None),
        ];
        let mut tasks = family.to_vec();
        tasks.push(building(5, "running", "r2:docs"));
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [4]);

        let mut tasks = family.to_vec();
        tasks.push(TaskView {
            run: Some("r91".into()),
            ..building(5, "done", "r2:docs")
        });
        let mut gone: Vec<u64> = finished_tasks(&tasks).into_iter().collect();
        gone.sort_unstable();
        assert_eq!(gone, [1, 2, 3, 4, 5]);
    }
}
