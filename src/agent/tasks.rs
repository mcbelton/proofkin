use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use iroh::EndpointId;
use tokio::sync::oneshot;

use super::approvals::{ApprovalAsk, CHANGES_ASKED};
use super::check_run::StepChecks;
use super::delegation::LeftWork;
use super::pull_rounds::{CheckBaseline, checks_to_run, ci_runs_tests};
use super::quota::{QuotaReached, StepKey};
use super::refusals::no_powershell_to_run;
use super::slots::WaitKind;
use super::{
    Agent, Event, HOUR, HandedOn, Inner, Served, TaskRun, TaskStop, lead, moved_rounds, workspace,
};
use crate::audit::{AuditEntry, Outcome, QuestionFailure};
use crate::authorship;
use crate::evidence::{
    CHECK_TIMEOUT, CheckComparisons, CheckProgress, CheckResult, DOCS_ONLY_GUIDANCE, Evidence,
    EvidenceKind, GitCommit, MAX_ATTEMPTS, WORKER_CHECK_GUIDANCE, retry_prompt_with_ci,
    run_built_in_reporting, sha256_hex,
};
use crate::factory::routing::{Fallback, Route, next_fallback};
use crate::llm::{Access, ActivityReporter, Executor, LlmTask, Provider, TaskContext, Usage};
use crate::mcp::McpServer;
use crate::protocol::{Origin, Phase, Progress};
use crate::shares::{DATA_SHARE, Share, effective_access};
use crate::step_activity::EventKind;
use crate::trust::TrustedPeer;
use crate::worktree::{
    Handover, MAX_PATCH_BYTES, UNFINISHED, Worktree, branch_part, conflicts_named,
};

/// What a step's progress says while its last attempt goes on past its model's time limit
/// (#2490).
pub(crate) const PAST_LIMIT: &str = "going on past the 1 h limit (once)";

/// How recently a model stopped at its time limit last did something to count as still at
/// work (#2490).
const STILL_WORKING: Duration = Duration::from_secs(5 * 60);

/// Why a task failed whose model said it couldn't do its work and left files that can't be
/// committed (#4569): the model's own line first, then what it left.
#[derive(Debug)]
pub(super) struct GaveUp {
    said: String,
    left: String,
}

impl GaveUp {
    /// The failure for `left`, after the model's line `said` if it gave up.
    fn or_left(said: Option<String>, left: String) -> anyhow::Error {
        match said {
            Some(said) => Self { said, left }.into(),
            None => anyhow!("{left}"),
        }
    }

    /// Where in `output`, this failure as it is sent, the model's own line is.
    pub(super) fn answer(&self, output: &str) -> Option<std::ops::Range<usize>> {
        output.starts_with(&self.said).then_some(0..self.said.len())
    }
}

impl std::fmt::Display for GaveUp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}\n\n{}", self.said, self.left)
    }
}

impl std::error::Error for GaveUp {}

impl Inner {
    /// Why no task runs in `share` here (#2311), if none does: it holds the clone of a work
    /// repository (by its host, or this agent's owner's work accounts), and this machine isn't
    /// company-managed, as this agent tells its bosses. Says which, why, and what to do.
    fn work_folder_refusal(&self, share: &Share) -> Option<String> {
        let management = self.device.management();
        let machine = crate::work_guard::not_managed(management)?;
        let repos = self.linked_repos();
        let repo = repos
            .iter()
            .find(|r| r.name == share.name && r.path == share.path)?;
        let reason = self
            .key_profile
            .as_ref()
            .map(crate::work_guard::WorkAccounts::or_strict)
            .unwrap_or_default()
            .reason(&repo.host, &repo.slug)?;
        let fix = match management {
            crate::device::Management::Unknown => {
                "; if it is company-managed, run `proofkin agent device managed` there and start \
                 its agent again"
            }
            _ => "",
        };
        Some(format!(
            "folder '{}' on {} holds {}/{}, a work repository ({reason}), and {} is {machine}: \
             {}{fix}",
            share.name,
            self.name,
            repo.host,
            repo.slug,
            self.name,
            crate::work_guard::WORK_REPOS_STAY
        ))
    }

    /// `def`, its folder `share`'s MCP server `server`, as a task from `peer` may use it now: one
    /// given to this digital worker from its owner's folder with no more than that folder offers
    /// at this moment, any other as it is. Fails when that folder offers nothing of it, or
    /// doesn't let `peer` use it (see [`Self::owner_lets_use`]); `ours`: this agent counts `peer`
    /// as its owner's own.
    fn offered_now(
        &self,
        share: &str,
        server: &str,
        def: &McpServer,
        peer: &TrustedPeer,
        ours: bool,
    ) -> Result<McpServer> {
        let Some(from) = &def.given_from else {
            return Ok(def.clone());
        };
        let cant_tell = || {
            format!(
                "{} can't tell whether its owner still offers MCP server '{server}' in '{share}'",
                self.name
            )
        };
        let owner = self
            .offers_profile
            .as_ref()
            .context("this agent has no owner to ask")
            .and_then(crate::profile::Profile::account_profile)
            .with_context(cant_tell)?;
        let offers = owner.shares().with_context(cant_tell)?;
        let offer = offers.get(from).and_then(|folder| folder.mcp.get(server));
        let (offer, left) = offer
            .and_then(|offer| Some((offer, def.within(offer)?)))
            .with_context(|| {
                format!(
                    "MCP server '{server}' in '{share}' on {} isn't offered now by its owner's \
                     folder '{from}'",
                    self.name
                )
            })?;
        if !self
            .owner_lets_use(&owner, offer, peer, ours)
            .with_context(cant_tell)?
        {
            bail!(
                "MCP server '{server}' in '{share}' on {} runs with its owner's accounts, and its \
                 owner's folder '{from}' doesn't name {} now among the peers that may use it: they \
                 can with `proofkin mcp peers {from} {server} {} --add --profile {}`",
                self.name,
                peer.name,
                peer.name,
                owner.name
            );
        }
        Ok(left)
    }

    /// Whether `offer`, which this digital worker's `owner` makes in their folder, lets `peer`
    /// use it now. The owner's agent may. Any other peer goes by the owner's allowlist and
    /// squads, and one that isn't on that allowlist only as the owner's own here (`ours`).
    fn owner_lets_use(
        &self,
        owner: &crate::profile::Profile,
        offer: &McpServer,
        peer: &TrustedPeer,
        ours: bool,
    ) -> Result<bool> {
        if self.owner_id == Some(peer.id) {
            return Ok(true);
        }
        let trust = owner.trust()?;
        let Some(known) = trust.get(&peer.id) else {
            return Ok(ours);
        };
        let squads = crate::plan::SquadStore::load(&owner.squads_path())?;
        let own = crate::trust::Own::now(owner);
        Ok(crate::shares::mcp_usable_by(
            offer, known, &trust, &own, &squads,
        ))
    }

    /// The MCP servers `names` of folder `share` as a task from `id`, with `access` there, may
    /// use them now. Fails, saying why, when it may not use one of them.
    fn servers_now(
        &self,
        id: &EndpointId,
        share: &Share,
        access: Access,
        names: &[String],
    ) -> Result<BTreeMap<String, McpServer>> {
        let mut mcp = BTreeMap::new();
        if names.is_empty() {
            return Ok(mcp);
        }
        let own = self.own();
        let (entry, trust) = {
            let live = self.trust.lock().unwrap();
            let entry = live
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow!("not on the allowlist"))?;
            (entry, self.trust_now(&live))
        };
        let name = &entry.name;
        let ours = trust.owns(&own, &entry.id);
        let squads = self.squads();
        for server in names {
            let Some(def) = share.mcp.get(server) else {
                bail!(
                    "folder '{}' on {} offers no MCP server named '{server}'",
                    share.name,
                    self.name
                );
            };
            let def = self.offered_now(&share.name, server, def, &entry, ours)?;
            // It runs with the owner's credentials: another person's peer must be named.
            if !crate::shares::mcp_usable_by(&def, &entry, &trust, &own, &squads) {
                bail!(
                    "MCP server '{server}' in '{}' on {} runs with its owner's accounts, and its \
                     owner hasn't named {} among the peers that may use it: they can \
                     with `proofkin mcp peers {} {server} {name} --add`",
                    share.name,
                    self.name,
                    trust
                        .other_person_label(&own, &entry.id)
                        .unwrap_or_else(|| name.to_owned()),
                    share.name
                );
            }
            if !def.allows(access) {
                bail!(
                    "MCP server '{server}' in '{}' on {} needs {} access; {name} has {access}",
                    share.name,
                    self.name,
                    def.access
                );
            }
            if def.paused || def.plugin_off {
                bail!(
                    "MCP server '{server}' in '{}' on {} is paused by its owner",
                    share.name,
                    self.name
                );
            }
            if def.workiq {
                // Work IQ through this agent's gateway, with its owner's work data.
                if self.workiq_gateway.is_none() {
                    bail!(
                        "MCP server '{server}' in '{}' is Work IQ, which {} doesn't serve",
                        share.name,
                        self.name
                    );
                }
                // Microsoft 365 content stays on company-managed machines, as this agent
                // tells its bosses its machine is (#2311).
                let management = self.device.management();
                if let Some(machine) = crate::work_guard::not_managed(management) {
                    let fix = match management {
                        crate::device::Management::Unknown => {
                            "; if it is company-managed, run `proofkin agent device managed` \
                             there and start its agent again"
                        }
                        _ => "",
                    };
                    bail!(
                        "MCP server '{server}' in '{}' is Work IQ, and {} is {machine}: {}{fix}",
                        share.name,
                        self.name,
                        crate::work_guard::M365_STAYS
                    );
                }
                self.workiq_audience(id, name)?;
            }
            mcp.insert(server.clone(), def);
        }
        Ok(mcp)
    }

    /// Checks the allowlist permission, the shared folder, the hourly quota and the caps on
    /// its owner's accounts for a task from `id`; returns where and with what access it may
    /// run, watches unusual delegation and counts the task in `run` toward `id`'s usage.
    pub(super) fn admit_task(
        &self,
        id: &EndpointId,
        task: &LlmTask,
        run: &mut TaskRun,
    ) -> Result<(TaskContext, Share)> {
        let (entry_id, name, can_delegate, per_hour, mut grant, mut granted_shares) = {
            let trust = self.trust.lock().unwrap();
            let peer = trust
                .get(id)
                .ok_or_else(|| anyhow!("not on the allowlist"))?;
            (
                // An old key that still works as its successor counts as that key.
                peer.id,
                peer.name.clone(),
                peer.can_delegate,
                peer.tasks_per_hour,
                peer.access,
                peer.shares.clone(),
            )
        };
        if !can_delegate {
            bail!(
                "{} does not accept tasks from {name} (not allowed to delegate)",
                self.name
            );
        }
        if let Some(profile) = &self.key_profile {
            crate::workers::follow::admits(profile)?;
        }
        // A digital worker's folders follow its owner's as saved: this agent loads them only a
        // moment later, and what they no longer let its owner do, not until it starts again.
        let worker = self
            .key_profile
            .as_ref()
            .filter(|p| p.config.owner.is_some());
        let shares = match worker {
            Some(worker) => {
                let shares = worker.shares()?;
                if let Some(saved) = worker.trust()?.get(&entry_id) {
                    granted_shares.retain(|name| saved.shares.contains(name));
                    grant = grant.min(saved.access);
                }
                shares
            }
            None => self.shares.lock().unwrap().clone(),
        };
        let share_name = task.share.as_deref().unwrap_or(DATA_SHARE);
        let share = shares
            .get(share_name)
            .filter(|_| granted_shares.iter().any(|s| s == share_name))
            .cloned()
            .ok_or_else(|| {
                anyhow!(
                    "{} has not shared a folder named '{share_name}' with {name}",
                    self.name
                )
            })?;
        // A work repository's folder works only on a company-managed machine, as this agent
        // tells its bosses its machine is (#2311): one cloned before that rule, or shared by
        // hand, takes no task here, whatever sent it.
        if let Some(why) = self.work_folder_refusal(&share) {
            bail!("{why}");
        }
        let mut access = effective_access(grant, share.max_access);
        let own = self.own();
        // The allowlist the one rule of the owner's own reads, with the marks saved now.
        let trust = self.trust_now(&self.trust.lock().unwrap());
        // Another person's peer: only as far as its GitHub account may read and write the
        // linked repositories the folder holds (checked before work by `check_repo_access`).
        if let Some(repo_access) = &self.repo_access
            && !trust.owns(&own, &entry_id)
        {
            let repos = self.read_linked_repos().map_err(|e| {
                anyhow!("{} couldn't read its linked repositories: {e:#}", self.name)
            })?;
            let checks = repo_access.checks();
            match repo_access.standing(&checks, &trust, &entry_id, &share, &repos) {
                crate::repo_access::Standing::Granted => {}
                crate::repo_access::Standing::ReadOnly if task.pull_request.is_some() => {
                    bail!(
                        "{name}'s GitHub account can only read the repository in folder \
                         '{share_name}', so it gets no pull request steps there"
                    );
                }
                crate::repo_access::Standing::ReadOnly => {
                    access = access.min(Access::ReadOnly);
                }
                crate::repo_access::Standing::Suspended(why) => bail!("{why}"),
                crate::repo_access::Standing::Unchecked => bail!(
                    "{name}'s GitHub access to folder '{share_name}' on {} isn't checked yet",
                    self.name
                ),
            }
        }
        // Unlike the read-only built-ins, deps invokes Cargo and writes to the worktree.
        if task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .any(|c| c == crate::spec::DEPS)
            && let Some(reason) =
                crate::shares::deps_refusal(access, share.worktrees, || share.has_cargo_lock())
        {
            bail!("folder '{}' on {}: {reason}", share.name, self.name);
        }
        // So does changed, which runs the folder's tests.
        if task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .any(|c| c == crate::spec::CHANGED)
            && let Some(reason) = crate::shares::changed_refusal(access)
        {
            bail!("folder '{}' on {}: {reason}", share.name, self.name);
        }
        // And hooks, which runs the repository's own hook code.
        if task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .any(|c| c == crate::spec::HOOKS)
            && let Some(reason) = crate::shares::hooks_refusal(access)
        {
            bail!("folder '{}' on {}: {reason}", share.name, self.name);
        }
        // Checks left to the pull request's CI run here when this worker doesn't leave them.
        let owner_checks: Vec<&String> = task
            .checks
            .iter()
            .chain(&task.left_to_ci)
            .filter(|c| !crate::spec::is_built_in(c))
            .collect();
        for check in &owner_checks {
            if !share.checks.contains_key(*check) {
                bail!(
                    "folder '{}' on {} has no check named '{check}' (it has: {}; built in: {}){}",
                    share.name,
                    self.name,
                    if share.checks.is_empty() {
                        "none".to_owned()
                    } else {
                        share.checks.keys().cloned().collect::<Vec<_>>().join(", ")
                    },
                    crate::spec::BUILT_IN_CHECKS.join(", "),
                    crate::spec::group_hint(&[check.as_str()])
                );
            }
        }
        if !owner_checks.is_empty() && access < Access::Full {
            bail!(
                "checks run the folder's code with {}'s rights, so they need full access; {name} has {access} in '{}'",
                self.name,
                share.name
            );
        }
        if (task.patch.is_some() || task.fan_in.is_some() || task.taken_up.is_some())
            && !(share.worktrees && access >= Access::WorkspaceWrite)
        {
            bail!(
                "applying a patch needs edit access in a folder shared with --worktrees; '{}' on {} isn't",
                share.name,
                self.name
            );
        }
        // A fan-in merges the other steps' work onto the work it starts from (#2309).
        if task.fan_in.is_some() && (task.patch.is_none() || task.kept_work) {
            bail!(
                "a task merges the work of other steps only onto the earlier work it starts from"
            );
        }
        // Only a step a model runs goes on from an earlier attempt's work, which a fan-in's or
        // finished work's isn't (#4837).
        if task.taken_up.is_some()
            && (!task.runs_model() || task.fan_in.is_some() || task.kept_work)
        {
            bail!("a task goes on from an earlier attempt's work only when its model edits files");
        }
        // The work context its signed evidence will record must be in its prompt.
        if let Err(e) = crate::evidence::context_uses(&task.prompt, &task.context) {
            bail!("{} refused the task: {e:#}", self.name);
        }
        if let Err(e) = crate::evidence::marked_use(&task.prompt, &task.m365) {
            bail!("{} refused the task: {e:#}", self.name);
        }
        let mcp = self.servers_now(id, &share, access, &task.mcp)?;
        if !mcp.is_empty() && task.provider == Provider::Codex {
            bail!("Codex tasks can't use MCP servers; ask for copilot or claude");
        }
        // The model it asks for must be one this agent's owner allows, and its effort a
        // reasoning effort it allows (team and PR steps cannot select a model). A context
        // window it doesn't allow isn't refused (the task runs on the largest allowed), but
        // one that isn't a context window is.
        if task.runs_model() {
            let choice = crate::models::choice(&self.models.lock().unwrap(), task.provider);
            if let Err(error) = choice
                .pick(task.model.as_deref())
                .and_then(|_| choice.pick_effort(task.effort.as_deref()))
                .and_then(|_| choice.pick_context(task.context_window.as_deref()))
            {
                let why = format!("{} refused the task: {error:#}", self.name);
                if task.question_only {
                    return Err(QuestionFailure::Selection.with_detail(why));
                }
                bail!("{why}");
            }
        }
        if let Some(message) = self.shell_refusal(task, access) {
            return Err(anyhow::Error::new(crate::audit::Refusal {
                by: "powershell",
                message,
            }));
        }
        let now = Instant::now();
        let mut log = self.task_log.lock().unwrap();
        let window = log.entry(entry_id).or_default();
        // A pull request step's rounds count once, as the step's task (#2205).
        let counts = window.counts(run.step.as_ref(), now);
        if counts && window.report(per_hour, now).reached() {
            return Err(anyhow::Error::new(QuotaReached(format!(
                "{} refused the task: {name} reached its limit of {per_hour} tasks per hour",
                self.name
            ))));
        }
        // The caps its owner set on what `id` may use of its accounts (#1212).
        let counted = match &self.peer_usage {
            None => None,
            Some(book) => match book.admit(id, &name, crate::peer_usage::today()) {
                Ok(Ok(admitted)) => Some(admitted),
                Ok(Err(reached)) => {
                    if reached.tell {
                        let text = format!(
                            "{name} reached the cap of {} you set on its use of your accounts: \
                             its tasks are refused until {}",
                            reached.cap, reached.until
                        );
                        let _ = self.events.send(Event::UsageCapReached {
                            name: name.clone(),
                            text,
                        });
                    }
                    bail!(
                        "{} refused the task: {name} reached its cap of {} on {}'s accounts; \
                         its tasks are taken again {}",
                        self.name,
                        reached.cap,
                        self.name,
                        reached.until
                    );
                }
                Err(e) => {
                    eprintln!("could not read what peers used of this agent's accounts: {e:#}");
                    bail!(
                        "{} refused the task: it couldn't check {name}'s caps",
                        self.name
                    );
                }
            },
        };
        // A deployed agent's own rules: its release must run, it takes work only after its
        // canary (its owner's canary tasks meanwhile), and within its budgets.
        if let Some(deployed) = &self.deployed {
            let owners_evaluation = self.owner_id == Some(*id)
                && task.share.as_deref() == Some(crate::factory::runner::SHARE);
            deployed
                .admit(task, owners_evaluation)
                .map_err(|(by, message)| {
                    anyhow::Error::new(crate::audit::Refusal { by, message })
                        .context(format!("{} refused the task", self.name))
                })?;
        }
        if counts {
            window.admit(run.step.clone(), now);
            run.in_quota = Some((entry_id, now));
        }
        run.counted = counted;
        drop(log);
        if counts {
            // Its requester learns where its quota stands now.
            self.announce_load_to(&self.slots.lock().unwrap(), id);
            self.watch_delegation(entry_id, &name, access, per_hour);
        }
        let mut ctx = TaskContext::new(access, share.path.clone());
        ctx.mcp = mcp;
        Ok((ctx, share))
    }

    /// Runs a peer's task until it finishes or `cancel` fires, then audits it and
    /// reports the outcome. Also says whether it was refused before running, why the machine
    /// stopped it if it did, and what one its requester stopped hands on: a pull request step's
    /// review or CI-fix round in progress (#1600), another's kept work (#4837).
    pub(super) async fn serve_task(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: LlmTask,
        origin: Option<Origin>,
        cancel: oneshot::Receiver<TaskStop>,
    ) -> (Result<Served>, bool, Option<String>, Option<HandedOn>) {
        let clock = std::time::SystemTime::now();
        let mut run = TaskRun {
            granted: None,
            leftovers: workspace::Leftovers::new(),
            counted: None,
            sessions: self.task_sessions(id, task_id),
            step: StepKey::of(&task, origin.as_ref()),
            in_quota: None,
            left: Arc::new(Handover::of_kept_commit()),
        };
        let left = run.left.clone();
        // Asked before its work is dropped, and its worktree with it (#4837).
        let cancel = async {
            let cause = cancel.await;
            if matches!(cause, Ok(TaskStop::Requested | TaskStop::TimedOut)) {
                left.ask();
            }
            cause
        };
        let mut stop = None;
        let mut machine_stop = None;
        let mut stopping = false;
        let mut requested = false;
        let mut timed_out = false;
        // Dropping the work stops the provider run, team run, or pull request wait,
        // and stops checks and leftover processes before removing its worktree.
        let result = tokio::select! {
            biased;
            cause = cancel => {
                timed_out = matches!(cause, Ok(TaskStop::TimedOut));
                requested = timed_out || matches!(cause, Ok(TaskStop::Requested));
                let reason = match cause {
                    Ok(TaskStop::Requested | TaskStop::TimedOut) => format!("cancelled by {from}"),
                    Ok(TaskStop::RequesterGone) => {
                        format!("stopped: {from} was gone for {} s", self.task_grace.as_secs())
                    }
                    Ok(TaskStop::RequesterAbsent) => {
                        let seconds = self.step_retention.as_secs();
                        let hour = HOUR.as_secs();
                        let gone = if seconds >= hour && seconds.is_multiple_of(hour) {
                            format!("{} h", seconds / hour)
                        } else {
                            format!("{seconds} s")
                        };
                        format!("stopped: {from} was gone for {gone}")
                    }
                    Ok(TaskStop::NotReplayed) => {
                        format!("stopped: {from} no longer waits for it")
                    }
                    Ok(TaskStop::Standby) => {
                        let reason = format!("{} went offline before it finished the task", self.name);
                        machine_stop = Some(reason.clone());
                        reason
                    }
                    Ok(TaskStop::Upgrade) => {
                        let reason = format!("{} stopped the task to install an upgrade now", self.name);
                        machine_stop = Some(reason.clone());
                        reason
                    }
                    Ok(TaskStop::Shutdown) => {
                        stopping = true;
                        // A pull request step stopped as this agent restarts onto an upgrade
                        // between its looks: its requester sends it again to the new release,
                        // which follows its pull request on (#2782).
                        let upgrading = task.pull_request.is_some()
                            && *self.upgrades.restarting.borrow();
                        let reason = if upgrading {
                            super::peer_upgrade::UPGRADING.to_owned()
                        } else {
                            format!("{} stopped before it finished the task", self.name)
                        };
                        machine_stop = Some(reason.clone());
                        reason
                    }
                    Err(_) => "stopped: the worker lost its handle on the task".to_owned(),
                };
                let reason = crate::redact::redact(&reason).0;
                let detail = if machine_stop.is_some() { reason.clone() } else { format!("task {reason}") };
                stop = Some(reason);
                Err(if task.question_only {
                    QuestionFailure::Cancelled.with_detail(detail)
                } else {
                    anyhow!("{detail}")
                })
            }
            result = self.run_peer_task(id, from, task_id, &task, origin.as_ref(), &mut run) => {
                result
            }
        };
        // Its requester may send the step here again once this answers: its model's session must
        // have stopped by then (#4360).
        if requested {
            let reporter = self
                .served
                .lock()
                .unwrap()
                .running
                .get(&(*id, task_id))
                .map(|served| served.reporter.clone());
            if let Some(reporter) = reporter {
                reporter.stopped().await;
            }
        }
        // Its work went with the stop: a round in progress its requester asked for hands on
        // what it changed and hadn't committed (#1600). Stopped before it followed its pull
        // request, it hands on the round it came with.
        let moved = stop
            .as_ref()
            .and_then(|_| match self.pull_asks(id, task_id) {
                Some(asks) => asks.moved_round(),
                None => task.pull_request.as_ref()?.carried_round().cloned(),
            });
        if stop.is_some() {
            self.keep_round_left(id, task_id, moved.as_ref());
        }
        // What its attempt logged since it last reported reaches its requester (#2783).
        self.flush_log(id, task_id);
        self.last_progress.lock().unwrap().remove(&(*id, task_id));
        let refused = stopping || (run.granted.is_none() && stop.is_none());
        let unsuccessful = match &result {
            Ok(served) if !served.ok => Some(if let Some(why) = &served.stopped {
                anyhow!("{why}")
            } else if served.evidence.team.is_some() {
                anyhow!("the team run did not pass")
            } else if task.pull_request.is_some() {
                anyhow!("its pull request was closed without being merged")
            } else {
                anyhow!(
                    "checks failed: {}",
                    served
                        .evidence
                        .checks
                        .iter()
                        .filter(|check| !check.passed)
                        .map(|check| check.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }),
            _ => None,
        };
        let audited = result
            .as_ref()
            .map(|_| ())
            .and(unsuccessful.as_ref().map_or(Ok(()), Err));
        let mut entry =
            AuditEntry::from_result(from, id, task_id, &task, run.granted, audited, clock);
        if stop.is_some() {
            entry.outcome = Outcome::Cancelled;
        }
        entry.timed_out = timed_out;
        entry.workspace_processes = run.leftovers.into_report();
        entry.origin = origin
            .as_ref()
            .and_then(Origin::describe)
            .or_else(|| task.lead.as_ref().map(lead::describe));
        entry.model = result.as_ref().ok().and_then(|s| s.model.clone());
        entry.usage = result.as_ref().ok().and_then(|s| s.usage.clone());
        // A task that ran counts toward its requester's usage; one refused after all doesn't.
        if let Some(counted) = run.counted.take()
            && run.granted.is_some()
            && let Err(e) = counted.finish(entry.usage.as_ref(), entry.duration_ms)
        {
            eprintln!("could not record what {from}'s task used of this agent's accounts: {e:#}");
        }
        // A deployed agent's tasks are its release's, whatever they asked to act as.
        if let Some(pinned) = self.deployed.as_ref().and_then(|d| d.current().ok()) {
            entry.agent = Some(pinned.label());
        }
        if let Ok(served) = &result {
            entry.fallback = served.fallback.clone();
            entry.attempts = Some(served.evidence.attempts).filter(|n| *n > 0);
            let checks = &served.evidence.checks;
            if !checks.is_empty() {
                entry.checks = Some(crate::audit::CheckTally {
                    passed: checks.iter().filter(|c| c.passed).count() as u32,
                    total: checks.len() as u32,
                });
            }
        }
        if let Err(e) = &result {
            entry.refused_by = crate::audit::refused_by(e).map(str::to_owned);
        }
        // Another person's peer acting with the owner's MCP servers: audited with its account
        // when the allowlist names one.
        entry.account = self.other_person(id);
        if entry.access.is_some() {
            entry.mcp = task.mcp.clone();
        }
        if let Some(audit) = &self.audit {
            audit.record(&entry);
        }
        // What the task leaves may go now: its housekeeping runs soon (#1614).
        self.housekeeping_due.notify_one();
        let event = match (&audited, entry.outcome) {
            (Err(e), Outcome::Refused) => Event::TaskRefused {
                from: from.to_owned(),
                task_id,
                reason: format!("{e:#}"),
            },
            (_, outcome) => Event::TaskCompleted {
                from: from.to_owned(),
                task_id,
                outcome,
                stop,
            },
        };
        let _ = self.events.send(event);
        let handed = match moved {
            Some(moved) => Some(HandedOn::Round(moved)),
            None if requested => Some(HandedOn::Work(left_work(&left))),
            None => None,
        };
        (result, refused, machine_stop, handed)
    }

    pub(super) fn peer_task_in_progress(&self) -> crate::keep_awake::WorkGuard {
        crate::keep_awake::WorkGuard::start(
            self.keep_awake.as_ref(),
            crate::keep_awake::Kind::PeerTask,
        )
    }

    /// Refuses `task`, pinned to a factory release, on a deployed agent whose release now is
    /// `pinned` (none: it can't run one) unless that is exactly the release it was pinned to
    /// (#3048): it never runs on another release.
    fn check_release(
        &self,
        task: &LlmTask,
        pinned: Option<&crate::factory::deploy::Pinned>,
    ) -> Result<()> {
        let (Some(asked), Some(_)) = (&task.release, &self.deployed) else {
            return Ok(());
        };
        let why = match pinned {
            Some(pinned) => match pinned.refuses(asked) {
                Some(why) => why,
                None => return Ok(()),
            },
            None => format!(
                "can't run its deployed release now, so not agent release {}",
                asked.label()
            ),
        };
        Err(anyhow::Error::new(crate::audit::Refusal {
            by: "agent-release",
            message: format!("{} {why}", self.name),
        }))
    }

    /// Checks and runs a peer's task; sets `granted` once it is admitted.
    async fn run_peer_task(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        self.refuse_without_drive().await?;
        if task.question_only
            && (task.team.is_some()
                || !task.mcp.is_empty()
                || !task.checks.is_empty()
                || !task.left_to_ci.is_empty()
                || task.attempts.is_some()
                || task.patch.is_some()
                || task.fan_in.is_some()
                || task.taken_up.is_some()
                || task.join_retry.is_some()
                || task.pull_request.is_some()
                || !task.context.is_empty()
                || task.share.is_some())
        {
            bail!("Chat questions cannot use workspaces, tools, checks, or attached context.");
        }
        // A quote's labels mark the prompt itself; they don't supply attached context.
        if task.question_only
            && !task.m365.is_empty()
            && crate::work_guard::not_managed(self.device.management()).is_some()
        {
            bail!("{}", crate::work_guard::M365_STAYS);
        }
        // Images come only with a task a model runs, within the limits; the runner checks its
        // model takes them.
        crate::llm::images::check_task(task)?;
        if task.lead.is_some() {
            lead::check(task)?;
        }
        if task.read_only {
            check_reads_only(task)?;
        }
        self.check_repo_access(id, task).await?;
        if super::refusals::gets_shell(task, Access::Full) {
            self.find_shell_tools().await;
        }
        // A step pinned to a factory release runs on it or not at all (#3048).
        if let Some(release) = &task.release {
            if !release.well_formed(task.agent.as_deref()) {
                bail!("the task's agent release doesn't match the agent it acts as");
            }
            // Checked again on the release its prompt is made with, after its wait in line.
            if let Some(pinned) = self.deployed.as_ref().and_then(|d| d.current().ok()) {
                self.check_release(task, Some(&pinned))?;
            }
        }
        if task.check_run.is_some() {
            if !self.serve_checks {
                bail!("{} does not serve checks on demand", self.name);
            }
            return self
                .run_checks_on_demand(id, from, task_id, task, origin, run)
                .await;
        }
        if let Some(request) = &task.team {
            // A deployed agent whose release doesn't delegate hands work to nobody.
            if let Some(pinned) = self.deployed.as_ref().and_then(|d| d.current().ok())
                && !pinned.delegate
            {
                return Err(anyhow::Error::new(crate::audit::Refusal {
                    by: "delegate",
                    message: format!(
                        "{} doesn't hand work to other agents: its release doesn't delegate",
                        pinned.label()
                    ),
                })
                .context(format!("{} refused the team step", self.name)));
            }
            return self
                .lead_team(id, from, task_id, task, request, origin, run)
                .await;
        }
        if let Some(ask) = &task.pull_request {
            return super::pull_rounds::on_heap(|| {
                self.open_pull_request(id, from, task_id, task, ask, origin, run)
            })
            .await;
        }
        let executor = self
            .executor
            .as_ref()
            .ok_or_else(|| anyhow!("{} does not serve tasks", self.name))?;
        if !executor.providers().contains(&task.provider) {
            bail!("{} does not serve {}", self.name, task.provider);
        }
        let (mut ctx, share) = self.admit_task(id, task, run)?;
        // A lead turn, and a task that only reads, read, whatever their requester may do in the
        // folder: read tools only, no shell and no writes.
        if task.lead.is_some() || task.read_only {
            ctx.access = Access::ReadOnly;
        }
        let question_folder = task
            .question_only
            .then(crate::factory::draft::EmptyFolder::new)
            .transpose()?;
        if let Some(folder) = &question_folder {
            ctx = TaskContext::new(Access::ReadOnly, folder.path());
        }
        ctx.sessions = run.sessions.clone();
        ctx.requester = Some(*id);
        // Past a full queue it is refused, before it counts as admitted.
        let editing = ctx.access >= Access::WorkspaceWrite;
        let (place, ready) = self.queue_task(
            id,
            task_id,
            editing.then_some(share.name.as_str()),
            None,
            true,
        )?;
        run.granted = Some(ctx.access);
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: false,
        });
        let work = async {
            let _slot = place;
            ready
                .await
                .expect("a queued task stays until scheduled or cancelled");
            // While it waited, the work drive may have gone.
            if let Err(e) = self.refuse_without_drive().await {
                run.granted = None;
                self.uncount(id, run);
                return Err(e);
            }
            // While it waited, the owner may have taken back what their folder gave this worker.
            let given: Vec<String> = ctx
                .mcp
                .iter()
                .filter(|(_, def)| def.given_from.is_some())
                .map(|(name, _)| name.clone())
                .collect();
            match self.servers_now(id, &share, ctx.access, &given) {
                Ok(now) => ctx.mcp.extend(now),
                Err(e) => {
                    // Refused after all: nothing of it ran.
                    run.granted = None;
                    return Err(e);
                }
            }
            let done = self
                .attempt_task(
                    executor.as_ref(),
                    id,
                    from,
                    task_id,
                    task,
                    origin,
                    ctx,
                    &share,
                    &run.leftovers,
                    &run.left,
                )
                .await;
            if done.as_ref().is_err_and(no_powershell_to_run) {
                // Refused after all: PowerShell 7 went while it waited. Its requester hears that
                // before the answer, and so places it elsewhere (#4895).
                run.granted = None;
                self.find_shell_tools().await;
                self.tools_due.notify_one();
                self.uncount(id, run);
            }
            done
        };
        // A deployed agent's budget: no task runs longer than it allows.
        let limit = self
            .deployed
            .as_ref()
            .and_then(|d| d.current().ok())
            .and_then(|p| p.budgets.timeout_secs.map(|s| (p.label(), s)));
        match limit {
            // In awake time: waking never ends a task for the time its machine slept.
            Some((label, secs)) => crate::awake::timeout(Duration::from_secs(secs), work)
                .await
                .unwrap_or_else(|| {
                    let detail = format!(
                        "stopped after {} minutes: {label}'s budget allows no longer a task",
                        secs.div_ceil(60)
                    );
                    Err(if task.question_only {
                        QuestionFailure::TimedOut.with_detail(detail)
                    } else {
                        anyhow!("{detail}")
                    })
                }),
            None => work.await,
        }
    }

    /// Runs team step `task` from `from`: its folder's team plan, or one this agent's
    /// model writes for it (see [`Inner::write_team_plan`]), on this agent's own peers
    /// (never one the work came down from), reporting each of its steps upward.
    /// The signed evidence holds the team run with every step's own signed evidence,
    /// so the requester (and anyone later) can check the whole tree.
    #[allow(clippy::too_many_arguments)]
    async fn lead_team(
        self: &Arc<Self>,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        request: &crate::team::TeamRequest,
        origin: Option<&Origin>,
        run: &mut TaskRun,
    ) -> Result<Served> {
        let runner = self
            .team
            .clone()
            .ok_or_else(|| anyhow!("{} doesn't run team plans", self.name))?;
        let (ctx, share) = self.admit_task(id, task, run)?;
        let repo = self.repo_now(&share);
        // The folder's own team plan, else one its model writes, with this agent's first
        // provider.
        let writer = if share.team.is_some() {
            None
        } else if share.team_model {
            let provider = self
                .executor
                .as_ref()
                .and_then(|e| e.providers().first().copied());
            let writer = self.executor.clone().zip(provider).ok_or_else(|| {
                anyhow!(
                    "{} runs no models, so it can't write a team plan for '{}'",
                    self.name,
                    share.name
                )
            })?;
            Some(writer)
        } else {
            bail!(
                "folder '{}' on {} has no team plan for team steps",
                share.name,
                self.name
            );
        };
        if ctx.access < Access::WorkspaceWrite {
            bail!(
                "a team step needs edit access in '{}' on {}; {from} has {}",
                share.name,
                self.name,
                ctx.access
            );
        }
        if request
            .chain
            .iter()
            .any(|c| *c == self.endpoint.id().to_string())
        {
            bail!(
                "this work came down through {} already; taking it again would loop",
                self.name
            );
        }
        run.granted = Some(ctx.access);
        let _workspace = writer
            .as_ref()
            .map(|_| self.workspaces.folder(&share.path, &run.leftovers));
        let _awake = self.peer_task_in_progress();
        let _ = self.events.send(Event::TaskReceived {
            from: from.to_owned(),
            task_id,
            provider: task.provider,
            origin: origin.cloned(),
            team: true,
        });
        let agent = Agent {
            inner: self.clone(),
        };
        let observe = |update: crate::team::TeamUpdate<'_>| {
            let event = match update.step {
                None => Event::TeamRun {
                    from: from.to_owned(),
                    task_id,
                    run: update.run.to_owned(),
                    steps: update.plan.steps.clone(),
                },
                Some((step, state)) => Event::TeamStep {
                    from: from.to_owned(),
                    task_id,
                    step: step.to_owned(),
                    state: Box::new(state.clone()),
                    review: update.review.cloned(),
                },
            };
            let _ = self.events.send(event);
            self.send_progress(id, task_id, crate::team::progress(&update));
        };
        let work = async {
            let (template, notes) = match &writer {
                Some((executor, provider)) => {
                    self.write_team_plan(
                        executor.as_ref(),
                        *provider,
                        &runner,
                        id,
                        from,
                        task_id,
                        task,
                        request,
                        &share,
                    )
                    .await?
                }
                None => (share.team.clone().unwrap_or_default(), Vec::new()),
            };
            let mut outcome = {
                let _waiting = self.wait_outside(id, task_id, WaitKind::Team);
                runner
                    .run(&agent, &template, task, request, *id, observe)
                    .await?
            };
            for note in notes {
                outcome.output = format!("{}\n\n{note}", outcome.output.trim_end());
            }
            anyhow::Ok(outcome)
        };
        let outcome = work.await?;
        // What its team's results hold goes back only to a requester who may have it.
        if !outcome.labels.is_empty() && !self.may_have(id, &outcome.labels) {
            let recipients = runner.recipients(&agent);
            let granted = recipients
                .trust
                .get(id)
                .and_then(|p| p.m365.as_ref())
                .map(|g| g.labels.clone())
                .unwrap_or_default();
            bail!(
                "the team's results hold Microsoft 365 content (labels: {}) that {from} may not \
                 receive; they stay with {} (team run {}). Grant it with: {}",
                outcome.labels.join(", "),
                self.name,
                outcome.record.id,
                recipients.grant_command(
                    id,
                    from,
                    &crate::knowledge::union_labels(&granted, &outcome.labels)
                )
            );
        }
        let output = crate::redact::redact_with_note(&outcome.output, &self.name);
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        evidence.share = Some(share.name.clone());
        evidence.repo = repo;
        evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
        // Checked when the team step was admitted.
        evidence.context =
            crate::evidence::context_uses(&task.prompt, &task.context).unwrap_or_default();
        evidence
            .context
            .extend(crate::evidence::marked_use(&task.prompt, &task.m365).unwrap_or_default());
        // What its team's results hold, so the requester marks what it does with them.
        if !outcome.labels.is_empty() {
            evidence.context.push(crate::evidence::ContextUse {
                source: "team".to_owned(),
                sha256: sha256_hex(output.as_bytes()),
                results: outcome.marked,
                labels: outcome.labels.clone(),
            });
        }
        evidence.git = outcome.git;
        evidence.team = Some(Box::new(outcome.record));
        Ok(Served {
            evidence: evidence.sign(&output, self.endpoint.secret_key()),
            output,
            patch: outcome.patch,
            ok: outcome.ok,
            stopped: None,
            model: None,
            fallback: None,
            failed_sign_ins: None,
            usage: None,
            timing: Vec::new(),
            answer: None,
        })
    }

    /// Has `executor`'s model write the team plan for team step `task` from `from` in
    /// folder `share`, whose owner leaves team plans to it: with `provider` and the
    /// owner's default model and reasoning effort for it, read-only in the folder, in one
    /// of this agent's task slots while it writes. A plan that doesn't check out as
    /// [`crate::team::TeamRunner::run`] checks one goes back to it with what is wrong, up
    /// to [`crate::team::PLAN_TRIES`] tries in all; then this agent's own user approves
    /// it first if the owner asked for that or it runs on another person's peer (see
    /// [`crate::plan::Recipients::others_peers`]), and may ask for changes instead, up to
    /// [`crate::team::PLAN_CHANGE_ROUNDS`] times: the model writes it again with their
    /// note (with as many tries), and they are asked again. Returns the plan to run,
    /// which says first (in a comment) who wrote it, and what the lead's answer adds: who
    /// wrote it, and a note if the folder couldn't be brought up to date first.
    #[allow(clippy::too_many_arguments)]
    async fn write_team_plan(
        self: &Arc<Self>,
        executor: &dyn Executor,
        provider: Provider,
        runner: &crate::team::TeamRunner,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        request: &crate::team::TeamRequest,
        share: &Share,
    ) -> Result<(String, Vec<String>)> {
        let agent = Agent {
            inner: self.clone(),
        };
        // A linked repository's clone first gets the repository's latest commit.
        let kept = self.update_folder(id, task_id, share, false).await;
        let prompt = runner.prompt(&agent, task, request, *id);
        let mut ask = LlmTask::new(provider, prompt.clone());
        let choice = crate::models::choice(&self.models.lock().unwrap(), provider);
        ask.model = choice.pick(None)?;
        ask.effort = choice.pick_effort(None)?;
        let mut ctx = TaskContext::new(Access::ReadOnly, &share.path);
        ctx.sessions = self.task_sessions(id, task_id);
        ctx.requester = Some(*id);
        // What the model is asked: the prompt, with the changes its owner last asked for
        // (`asked`, in round `rounds` of changes).
        let mut base = prompt.clone();
        let mut asked = None::<(String, crate::plan::Plan)>;
        let mut rounds = 0;
        let (plan, model, approved) = loop {
            ask.prompt = base.clone();
            let mut tries = 0;
            let (plan, model, filled) = loop {
                tries += 1;
                let mut text = match (tries, &asked) {
                    (1, None) => format!("{}'s model is writing the team plan", self.name),
                    (1, Some(_)) => format!(
                        "{0}'s model is writing the team plan again, with the changes {0} \
                         asked for",
                        self.name
                    ),
                    _ => format!(
                        "{}'s model is writing the team plan again, told what was wrong with it",
                        self.name
                    ),
                };
                for note in executor.notes(&ask, &ctx) {
                    text.push_str(&format!("; it {note}"));
                }
                let ran = {
                    let _slot = if tries == 1 && rounds == 0 {
                        self.take_first_slot(id, task_id).await
                    } else {
                        self.take_slot(id, task_id, None).await
                    };
                    // Only now does it write: until then its card says it waits for a slot.
                    let progress = Progress {
                        drafting: true,
                        ..Progress::new(Phase::Running, text)
                    };
                    self.send_progress(id, task_id, progress);
                    executor.execute(&ask, &ctx).await.with_context(|| {
                        format!("{}'s model couldn't write the team plan", self.name)
                    })?
                };
                let plan = crate::team::written_plan(&ran.output);
                match runner.check(&agent, &plan, task, request) {
                    Ok(filled) => break (plan, ran.model.or_else(|| ask.model.clone()), filled),
                    Err(e) if tries < crate::team::PLAN_TRIES => {
                        let problems = format!("{e:#}");
                        ask.prompt = crate::team::plan_again_prompt(&base, &plan, &problems);
                    }
                    Err(e) => bail!(
                        "{}'s model couldn't write a team plan that checks out: {e:#}",
                        self.name
                    ),
                }
            };
            // A plan its model writes that runs on another person's peer waits for this
            // agent's user even in a folder that leaves team plans to it (#1213); so does
            // one it wrote again with the changes they asked for.
            let others = runner.others_peers(&agent, &filled);
            if !share.team_approval && others.is_empty() && asked.is_none() {
                break (plan, model, None);
            }
            self.send_progress(
                id,
                task_id,
                Progress::new(
                    Phase::Team,
                    format!("waiting for {} to approve the team plan", self.name),
                ),
            );
            let changes = rounds < crate::team::PLAN_CHANGE_ROUNDS;
            let mut text = crate::team::approval_text(
                from,
                &share.name,
                request,
                &plan,
                asked.as_ref().map(|(note, _)| (rounds, note.as_str())),
            );
            if let Some((note, previous)) = &asked {
                for problem in crate::plan_draft::dropped_parts(previous, &filled, note) {
                    text.push_str(&format!("\n\n**Warning:** {}", problem.message));
                }
            }
            if !others.is_empty() {
                let names: Vec<String> = others.iter().map(|name| format!("@{name}")).collect();
                text.push_str(&format!(
                    "\n\nIt runs on another person's peer ({}): a team plan your model writes \
                     for other people's peers waits for you, even in a folder that leaves \
                     team plans to it.",
                    names.join(", ")
                ));
            }
            let answer = {
                let _waiting = self.wait_outside(id, task_id, WaitKind::Owner);
                self.ask_own_user(ApprovalAsk {
                    title: format!("Run this team plan for {from}?"),
                    text,
                    changes,
                    ..ApprovalAsk::default()
                })
                .await?
            };
            if answer.ok {
                break (plan, model, Some(rounds));
            }
            let note = answer
                .output
                .split_once(": ")
                .map(|(_, note)| note.trim().to_owned())
                .unwrap_or_default();
            if changes && answer.output.starts_with(CHANGES_ASKED) {
                rounds += 1;
                base = crate::team::plan_changes_prompt(&prompt, &plan, &self.name, &note);
                asked = Some((note, filled));
                continue;
            }
            bail!(
                "{} didn't approve the team plan{}",
                self.name,
                if note.is_empty() {
                    String::new()
                } else {
                    format!(": {note}")
                }
            );
        };
        let by = crate::team::written_by(&self.name, provider, model.as_deref(), from, approved);
        let notes = std::iter::once(format!("{by}.")).chain(kept).collect();
        Ok((format!("// {by}\n{plan}"), notes))
    }

    /// Brings folder `share`'s clone up to its repository's latest commit before task
    /// `task_id` from `id` starts in it, if it is a linked repository's clone, telling the
    /// requester. Returns a note for the task's result when the task starts from the
    /// folder as it was instead.
    pub(super) async fn update_folder(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        fresh: bool,
    ) -> Option<String> {
        use crate::github::CloneUpdate;
        let pulls = self.pulls.as_ref()?;
        let name = &share.name;
        let max_age = if fresh {
            Duration::ZERO
        } else {
            crate::github::FETCH_AGE
        };
        let (text, note) = match pulls.update(name, max_age).await {
            Ok(CloneUpdate::Current { head }) if fresh => (
                format!("starting from commit {head} of folder '{name}'"),
                None,
            ),
            Ok(CloneUpdate::NotLinked | CloneUpdate::Current { .. }) => return None,
            Ok(CloneUpdate::Moved { head, commits }) => (
                format!(
                    "updated folder '{name}' to its repository's latest commit {head} ({commits} newer commit{})",
                    if commits == 1 { "" } else { "s" }
                ),
                None,
            ),
            Ok(CloneUpdate::Kept { head, why }) => (
                format!("starting from commit {head} of folder '{name}' as it was: {why}"),
                Some(format!(
                    "Note: this task started from commit {head} of folder '{name}' as it was, not brought up to date with its repository: {why}."
                )),
            ),
            Err(e) => (
                format!("starting from folder '{name}' as it was: {e:#}"),
                Some(format!(
                    "Note: this task started from folder '{name}' as it was; it couldn't be brought up to date with its repository: {e:#}."
                )),
            ),
        };
        self.send_progress(id, task_id, Progress::new(Phase::Running, text));
        note
    }

    /// Refreshes the linked repository for the task's worktree. Reports the move (or why the
    /// work stayed put), and returns that note and any merge conflicts.
    async fn update_task_base(
        &self,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        wt: &mut Worktree,
    ) -> Result<Option<(String, Vec<String>)>> {
        use crate::github::{TaskBase, first_line};
        use crate::worktree::BaseMove;
        let Some(pulls) = &self.pulls else {
            return Ok(None);
        };
        let base: String = wt.base.chars().take(12).collect();
        let name = &share.name;
        let kept = |why: &str| {
            (
                format!("keeping the work on commit {base} of folder '{name}' as it was: {why}"),
                Vec::new(),
            )
        };
        let (text, conflicts) = match pulls.task_base(name, &wt.base).await {
            Ok(TaskBase::Unchanged) => return Ok(None),
            Ok(TaskBase::Moved { head, commits }) => match wt
                .move_to(head)
                .await
                .context("merging the task's work onto the repository's latest commit")?
            {
                BaseMove::Moved(conflicts) => {
                    let short: String = wt.base.chars().take(12).collect();
                    (
                        format!(
                            "brought up to date with the repository's latest commit {short} ({commits} newer commit{})",
                            if commits == 1 { "" } else { "s" }
                        ),
                        conflicts,
                    )
                }
                BaseMove::Kept(error) => kept(&format!(
                    "Git couldn't merge it onto the repository's latest commit ({})",
                    first_line(&error)
                )),
            },
            Ok(TaskBase::Kept { why }) => kept(&why),
            Err(error) => kept(&format!("{error:#}")),
        };
        // Conflicts to resolve: the step goes on merging (#1943).
        let progress = Progress {
            merging: !conflicts.is_empty(),
            ..Progress::new(Phase::Running, text.clone())
        };
        self.send_progress(id, task_id, progress);
        Ok(Some((format!("Note: {text}."), conflicts)))
    }

    /// Whether peer `id` may have Microsoft 365 content with `labels`: a digital worker's
    /// owner (by endpoint id) may have all of it, another peer what its grant here names.
    fn may_have(&self, id: &EndpointId, labels: &[String]) -> bool {
        if self.owner_id.as_ref() == Some(id) {
            return true;
        }
        let trust = self.trust.lock().unwrap();
        trust
            .get(id)
            .and_then(|p| p.m365.as_ref())
            .is_some_and(|g| crate::factory::memory::may_have(&g.labels, labels))
    }

    /// What this agent's memory gives a task from peer `id`, ranked against `task` if
    /// the topics the peer may have (see [`Inner::may_have`]) don't fit whole. The note every
    /// model step's task ends with is no part of what it is about.
    fn recall(&self, id: &EndpointId, task: &str) -> crate::factory::memory::Recall {
        let Some(memory) = &self.memory else {
            return crate::factory::memory::Recall::default();
        };
        let about = task
            .strip_suffix(crate::plan::NOT_DONE_NOTE)
            .unwrap_or(task);
        memory.recall(about, |labels| self.may_have(id, labels))
    }

    /// Runs `checks` in `workspace`, `deps` first. `lock` is what `Cargo.lock` was when the task
    /// started or `deps` last passed in it, if known: `deps` says what changed since, including
    /// what the model's own checks changed by running it first.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_task_checks(
        &self,
        id: &EndpointId,
        task_id: u64,
        workspace: &Path,
        checks: &[(&String, Option<&String>)],
        attempt: (u32, u32),
        timeout: Duration,
        lock: Option<&str>,
        baseline: Option<CheckBaseline<'_>>,
    ) -> (Vec<CheckResult>, Vec<String>) {
        let mut perf = Vec::new();
        self.run_task_checks_with(
            id, task_id, workspace, checks, attempt, timeout, lock, baseline, &mut perf, None, None,
        )
        .await
    }

    /// [`Self::run_task_checks`], with what its `perf` checks measured (see [`crate::perf`])
    /// in `perf`, replacing what an earlier attempt's measured. The output of its commands also
    /// goes to `live` as it comes: a check that times out keeps none of it.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_task_checks_with(
        &self,
        id: &EndpointId,
        task_id: u64,
        workspace: &Path,
        checks: &[(&String, Option<&String>)],
        attempt: (u32, u32),
        timeout: Duration,
        lock: Option<&str>,
        mut baseline: Option<CheckBaseline<'_>>,
        perf: &mut Vec<crate::perf::PerfReport>,
        runs: Option<&crate::checks_mcp::TaskRuns>,
        live: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    ) -> (Vec<CheckResult>, Vec<String>) {
        perf.clear();
        let verify = StepChecks {
            runs,
            dir: workspace,
            timeout,
            start: baseline
                .as_ref()
                .and_then(|b| b.start)
                .map(|(commit, _)| commit),
            live,
        };
        let (used, attempts) = attempt;
        let mut results = Vec::<CheckResult>::new();
        let mut notes = Vec::new();
        let defer_to_ci = baseline
            .as_ref()
            .is_some_and(|comparison| comparison.defer_to_ci);
        let checking = |text| {
            self.send_progress(
                id,
                task_id,
                Progress {
                    attempt: Some(used),
                    attempts: Some(attempts),
                    ..Progress::new(Phase::Checking, text)
                },
            );
        };
        // The lock update must finish before any other check uses the dependencies, and a
        // perf check before the analysis of what it measured.
        let is_deps = |name: &str| name == crate::spec::DEPS;
        let is_analysis = |name: &str| name == crate::perf::ANALYSIS;
        let ordered = checks
            .iter()
            .filter(|(name, _)| is_deps(name))
            .chain(
                checks
                    .iter()
                    .filter(|(name, _)| !is_deps(name) && !is_analysis(name)),
            )
            .chain(checks.iter().filter(|(name, _)| is_analysis(name)));
        for (i, (name, command)) in ordered.enumerate() {
            let mut text = match attempts {
                1 => String::new(),
                n => format!("attempt {used} of {n}: "),
            };
            text += &match checks.len() {
                1 => format!("running check {name}"),
                n => format!("running check {name} ({} of {n})", i + 1),
            };
            if !results.is_empty() {
                let earlier: Vec<String> = results
                    .iter()
                    .map(|r| {
                        let status = if r.passed {
                            "passed"
                        } else if r.blocks(defer_to_ci) {
                            "failed"
                        } else {
                            "left to pull request CI"
                        };
                        format!("{} {status}", r.name)
                    })
                    .collect();
                text += &format!("; {}", earlier.join(", "));
            }
            let report = |state| {
                let text = match state {
                    CheckProgress::Waiting(n) => crate::check_slots::waiting_text(n),
                    CheckProgress::Held(why) => why,
                    CheckProgress::Starting => text.clone(),
                    CheckProgress::CargoLock(changes) => changes,
                };
                checking(text);
            };
            let mut result = match command {
                Some(command) if name.as_str() == crate::perf::CHECK => {
                    // Kept with the folder's earlier runs, and compared with its baseline; the
                    // owner's SLOs are the folder's own, not the workspace's.
                    let place = match baseline.as_ref() {
                        Some(b) => {
                            let store = self
                                .worktrees_dir
                                .join(&b.share.name)
                                .join(crate::perf::STORE_DIR);
                            crate::perf::Place::of(store, Some(&b.share.path), workspace, None)
                                .await
                        }
                        None => None,
                    };
                    let slots = crate::check_slots::CheckSlots::for_user();
                    let (result, measured) = crate::perf::run(
                        slots.as_ref(),
                        name,
                        command,
                        workspace,
                        timeout,
                        None,
                        place.as_ref(),
                        report,
                    )
                    .await;
                    perf.push(measured);
                    result
                }
                Some(command) => verify.command(name, command, report).await,
                None if is_deps(name) => {
                    crate::evidence::refresh_cargo_lock(workspace, lock, timeout, report).await
                }
                // The tests the change adds or edits, since the commit it started from.
                None if name.as_str() == crate::spec::CHANGED => {
                    let root = baseline
                        .as_ref()
                        .map(|b| (b.share.path.clone(), self.worktrees_dir.join(&b.share.name)));
                    let start = baseline
                        .as_ref()
                        .and_then(|b| b.start)
                        .zip(root.as_ref())
                        .map(
                            |((commit, prefix), (repo, root))| crate::changed_tests::Start {
                                commit,
                                prefix,
                                repo,
                                root,
                                passed: baseline.as_ref().and_then(|b| b.passed),
                            },
                        );
                    // Where the pull request's CI runs the tests, too many are left to it.
                    let ci = baseline.as_ref().is_some_and(|b| b.pull_request_ci);
                    let mut result = verify.changed(start, ci, report).await;
                    // There, one that times out doesn't fail the step either: that CI decides.
                    if let Some(b) = baseline.as_ref() {
                        changed_timeout(&mut result, b.tests_in_ci, b.timeouts_to_ci);
                    }
                    result
                }
                // The base branch's hooks, on a copy of the change since the commit it started
                // from.
                None if name.as_str() == crate::spec::HOOKS => {
                    let root = baseline
                        .as_ref()
                        .map(|b| self.worktrees_dir.join(&b.share.name));
                    let base = baseline
                        .as_ref()
                        .and_then(|b| b.start)
                        .zip(root.as_ref())
                        .map(|((commit, _), root)| crate::hooks_check::Base { commit, root });
                    let message = baseline.as_ref().and_then(|b| b.message);
                    crate::hooks_check::run(
                        workspace,
                        base,
                        message,
                        &self.name,
                        timeout,
                        &[],
                        report,
                    )
                    .await
                }
                None => {
                    let mut result = run_built_in_reporting(name, workspace, timeout, report).await;
                    if name.as_str() == crate::perf::ANALYSIS {
                        crate::perf::verify_analysis(&mut result, workspace, perf);
                    }
                    result
                }
            };
            if !result.passed
                && name.as_str() != crate::perf::CHECK
                && let (Some(command), Some(baseline)) = (command, baseline.as_mut())
                && baseline.needs_comparison(&mut result)
            {
                if let Some(previous) = results
                    .iter()
                    .find(|r| r.name == result.name && !r.passed && !r.claims_build_timeout())
                {
                    result.fails_without_change = previous.fails_without_change;
                } else {
                    let comparison = baseline
                        .compare(&self.worktrees_dir, name, command, timeout, checking)
                        .await;
                    result.fails_without_change = comparison.fails_without_change;
                    notes.push(comparison.note.clone());
                }
            }
            let stopped = result.blocks(defer_to_ci) && result.stop_reason().is_some();
            let how = if result.passed {
                "passed"
            } else if result.blocks(defer_to_ci) {
                "failed"
            } else {
                "failed, left to pull request CI"
            };
            let how = match result.reuse_note() {
                Some(note) => {
                    let status = format!("{how} ({note})");
                    checking(format!("{name}: {status}"));
                    status
                }
                None => how.to_owned(),
            };
            self.with_log(id, task_id, |log| log.check(&result, &how));
            results.push(result);
            if stopped {
                break;
            }
        }
        (results, notes)
    }

    /// Runs an admitted task: in its own worktree if the folder uses them, applying
    /// the requester's patch, then the model and the requested checks, retrying
    /// with the failures while attempts are left. Returns the signed evidence.
    #[allow(clippy::too_many_arguments)]
    async fn attempt_task(
        self: &Arc<Self>,
        executor: &dyn Executor,
        id: &EndpointId,
        from: &str,
        task_id: u64,
        task: &LlmTask,
        origin: Option<&Origin>,
        mut ctx: TaskContext,
        share: &Share,
        leftovers: &workspace::Leftovers,
        left: &Arc<Handover>,
    ) -> Result<Served> {
        let repo = self.repo_now(share);
        let use_worktree = share.worktrees && ctx.access >= Access::WorkspaceWrite;
        let _folder = (!use_worktree).then(|| self.workspaces.folder(&ctx.workspace, leftovers));
        // Another person's knowledge in the task waits for this agent's owner to keep it.
        self.note_received(id, from, task_id, task);
        // A linked repository's clone first gets the repository's latest commit.
        let kept = if task.question_only {
            None
        } else {
            self.update_folder(id, task_id, share, task.refresh_before_start)
                .await
        };
        // What its memory knows goes in front of the task, for a requester who may have it.
        let recall = if task.question_only {
            crate::factory::memory::Recall::default()
        } else {
            self.recall(id, &task.prompt)
        };
        let mut updates = Vec::new();
        let mut worktree = if use_worktree {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let branch = format!("p2p/{}/{task_id}-{stamp}", branch_part(from));
            let mut wt = Worktree::create_unique(
                &share.path,
                &self.worktrees_dir.join(&share.name),
                &branch,
            )
            .await
            .context("creating the task's worktree")?;
            for warning in wt.cache_warnings() {
                let warning = crate::redact::redact(warning).0;
                self.send_progress(id, task_id, Progress::new(Phase::Running, &warning));
                updates.push(warning);
            }
            // Its commits are by the folder's owner, signed when their git signs (#1208).
            wt.commit_as_owner(self.commit_author.as_deref(), &share.name)
                .await;
            // Its model's work is committed only if the task may change every file of it,
            // however the model changed it: in `.proofkin/`, the files its step names (#2426).
            wt.limit_to_step(&task.changes);
            // If the task stops before its work is committed (it is cancelled, or this agent
            // stops), what the model changed stays on the task's branch.
            let (subject, own) = commit_subject(task);
            let unfinished = format!(
                "{subject}{UNFINISHED}\n\n{}Task {task_id} from {from}: it stopped before it \
                 finished. Kept by {} with Proofkin.",
                own.map(|o| format!("{o}\n\n")).unwrap_or_default(),
                self.name
            );
            wt.keep_unfinished(authorship::with_trailers(
                &unfinished,
                &[authorship::co_author(task.provider)],
            ));
            // And goes to the task's requester when that stops it (#4837), unless it may hold
            // Microsoft 365 content, from Work IQ, the task or this agent's memory: only a signed
            // result says whose that may be.
            let labeled = !recall.labels.is_empty()
                || !task.m365.is_empty()
                || task.context.iter().any(|part| !part.labels.is_empty());
            if !labeled && !ctx.mcp.values().any(|def| def.workiq) {
                wt.hand_on(left.clone());
            }
            ctx.workspace = wt.path.clone();
            Some(wt)
        } else {
            None
        };
        // Drop the cleanup guard before the worktree, including on cancellation.
        let _workspace = worktree
            .as_ref()
            .map(|wt| self.workspaces.worktree(&wt.path, leftovers));
        // In a step checked with deps, the model's checks update Cargo.lock first once a
        // manifest differs from what it is at the start, before any earlier work is applied.
        let (left_to_ci, wanted) = checks_to_run(task, share, use_worktree);
        let deps = wanted.iter().any(|name| *name == crate::spec::DEPS);
        let manifests = if deps && self.task_checks.is_some() {
            Some(crate::checks_mcp::manifests(&ctx.workspace).await)
        } else {
            None
        };
        // Earlier work that no longer applies as it is (the repository moved on since it was
        // made) is merged onto the worktree's commit, its conflicts left for the model. It may
        // change the files in `.proofkin/` the steps that made it name, as the plan allowed
        // them to (#2795); from an older requester, those the task's step names.
        // Handed the work of an attempt cut short before, which holds that earlier work, it
        // goes on from it, or starts as it would without it and says why (#4837). That work is
        // external content, so the skills it changes aren't the task's: those are read first.
        let skills_before = (task.taken_up.is_some() && crate::repository_skills::goes_with(task))
            .then(|| crate::repository_skills::load(&ctx.workspace));
        let took_up = match (&task.taken_up, &mut worktree) {
            (Some(taken), Some(wt)) => {
                // A folder that has some of it still, though it doesn't apply, runs no model.
                let applied =
                    moved_rounds::apply_handed_whole(wt, &taken.patch, &taken.changes).await?;
                let (note, took_up) = match applied {
                    Ok(()) => {
                        left.took_up();
                        let note = format!(
                            "goes on from the work {} kept, handed on here",
                            taken.member
                        );
                        (note, Some(taken.as_ref()))
                    }
                    Err(why) => {
                        let mut served = self.served.lock().unwrap();
                        if let Some(served) = served.running.get_mut(&(*id, task_id)) {
                            served.patch_refused = Some(why.as_str().into());
                        }
                        // Here its branch may still have that work, as its prompt says.
                        let note = if taken.member == self.name {
                            format!("the patch of the work it kept doesn't apply here: {why}")
                        } else {
                            format!(
                                "starts over without {}'s work: its patch doesn't apply here: \
                                 {why}",
                                taken.member
                            )
                        };
                        (note, None)
                    }
                };
                self.send_progress(id, task_id, Progress::new(Phase::Running, &note));
                took_up
            }
            _ => None,
        };
        let applied = match (&task.patch, &worktree) {
            (Some(patch), Some(wt)) if took_up.is_none() => {
                let made_by = task.patch_changes.as_deref().unwrap_or(&task.changes);
                wt.apply_for_step(patch, made_by).await?
            }
            _ => crate::worktree::Applied::default(),
        };
        // A fan-in's other earlier work, merged onto the first's in order (#2309): their
        // conflicts are left for the model too.
        let fan_in = task
            .fan_in
            .as_ref()
            .filter(|fan_in| !fan_in.merges.is_empty() && task.patch.is_some());
        let mut joined: Vec<String> = Vec::new();
        // Files one side deleted and the other changed, with no markers: what its model is told.
        let mut deleted: Vec<String> = Vec::new();
        let mut left: Vec<String> = Vec::new();
        if let (Some(fan_in), Some(wt)) = (fan_in, &worktree) {
            for work in &fan_in.merges {
                let made_by = work.changes.as_deref().unwrap_or(&task.changes);
                let merged = wt
                    .merge_work(&work.patch, work.shared.as_deref(), made_by)
                    .await
                    .with_context(|| format!("merging the work of step {}", work.step))?;
                for path in merged.conflicts {
                    if !joined.contains(&path) {
                        joined.push(path);
                    }
                }
                for file in &merged.deleted {
                    deleted.push(crate::evidence::deleted_note(&work.step, file));
                    left.push(file.left.clone());
                }
            }
            let first = applied.conflicts.iter().filter(|p| !joined.contains(p));
            let conflicts = u32::try_from(joined.len() + first.count()).unwrap_or(u32::MAX);
            if let Some(served) = self.served.lock().unwrap().running.get_mut(&(*id, task_id)) {
                served.conflicts = Some(conflicts);
            }
        }
        // The step's kept work that applies without conflicts is its first attempt's work, as it
        // was: no model runs on it (#2176).
        let kept_as_is = task.kept_work
            && task.patch.is_some()
            && worktree.is_some()
            && applied.conflicts.is_empty()
            && joined.is_empty();
        // What the runtime's deps says changed in Cargo.lock is since the work started, or deps
        // last passed: the model's checks may have updated it already.
        let mut lock = if deps {
            crate::evidence::cargo_lock(&ctx.workspace).await
        } else {
            None
        };
        // (name, owner command); built-in checks have no command.
        let checks: Vec<(&String, Option<&String>)> = wanted
            .iter()
            .copied()
            .filter_map(|name| {
                if crate::spec::is_built_in(name) {
                    Some((name, None))
                } else {
                    share.checks.get(name).map(|command| (name, Some(command)))
                }
            })
            .collect();
        let defer_to_ci = task.for_pull_request && use_worktree && share.pull_requests;
        let pull_request_ci = pull_request_ci(task, defer_to_ci, share, &ctx.workspace);
        // With full access, the model's checks tool also runs check changed (below), from the
        // commit the task started from.
        let full = ctx.access >= Access::Full;
        let direct_base = if worktree.is_none()
            && (full && !checks.is_empty()
                || checks
                    .iter()
                    .any(|(name, cmd)| cmd.is_some() || name.as_str() == crate::spec::CHANGED))
        {
            Worktree::check_base(&share.path).await.ok()
        } else {
            None
        };
        // The model may run those checks itself while it works. Only a verified pass on
        // this tree counts (see crate::checks_mcp). With full access, it may also run
        // check changed on its work as it is, and tests it names: outside its sandbox, as the
        // checks after it run, so the tests that need loopback run too (#1768).
        let commands: Vec<(String, String)> = checks
            .iter()
            .filter_map(|(name, command)| command.map(|c| ((*name).clone(), c.clone())))
            .collect();
        let start = worktree
            .as_ref()
            .map(|wt| (wt.base.as_str(), Path::new("")))
            .or_else(|| {
                direct_base
                    .as_ref()
                    .map(|(head, prefix)| (head.as_str(), prefix.as_path()))
            });
        let mut offers = if full && !checks.is_empty() {
            let mut offers = crate::checks_mcp::Offers::full_access(
                start,
                &share.path,
                &self.worktrees_dir.join(&share.name),
                &share.checks,
            );
            // Its check changed leaves to CI what the runtime's does (#2790).
            if pull_request_ci {
                offers.leave_to_ci();
            }
            offers
        } else {
            crate::checks_mcp::Offers::default()
        };
        offers.step_base = start.map(|(commit, _)| commit.to_owned());
        let mut tool_guidance = None;
        let mut tool_left_out = Vec::new();
        // Kept until the task ends, which removes it: the tool's runs count across the task's
        // model runs, so the budget it states is the task's (#1768).
        let mut task_runs = None;
        // Why its model works without the tool though it has checks, for its progress (#2781).
        let wanted = !commands.is_empty() || offers.named_tests;
        let mut checks_tool = if checks.is_empty() {
            None
        } else if self.task_checks.is_none() {
            Some(crate::checks_mcp::not_offered("no task-checks program"))
        } else if !full {
            Some(crate::checks_mcp::not_offered("the task lacks full access"))
        } else if !wanted {
            Some(crate::checks_mcp::not_offered(
                "the task has no check the tool runs",
            ))
        } else if task.provider == Provider::Codex {
            Some(crate::checks_mcp::not_offered("the provider is Codex"))
        } else {
            None
        };
        if let Some(program) = &self.task_checks
            && wanted
            && task.provider != Provider::Codex
        {
            let program = crate::checks_mcp::own_program(program).await;
            let mut server = crate::checks_mcp::server(
                &program,
                &ctx.workspace,
                &commands,
                manifests.as_deref(),
                &offers,
            )?;
            let runs = task_runs.insert(crate::checks_mcp::TaskRuns::new()?);
            runs.count_in(&mut server)?;
            runs.record_checks();
            // A server that fails to start gives the model no tool: its prompt doesn't promise
            // one, and its progress and result say why.
            if let Some(why) = crate::checks_mcp::probe(&server).await {
                eprintln!("{}: task {task_id}: {why}", self.name);
                drop(task_runs.take());
                updates.push(format!("Its model worked without the checks tool ({why})."));
                checks_tool = Some(why);
            } else {
                ctx.mcp.insert(crate::checks_mcp::SERVER.to_owned(), server);
                // Its model's shell runs in the sandbox (full access), which blocks loopback.
                tool_guidance = crate::checks_mcp::sandbox_guidance(&offers);
                // The checks the server left out, as it can't serve them (#3052).
                tool_left_out = crate::checks_mcp::left_out(&commands);
                for note in &tool_left_out {
                    updates.push(format!("The {note}."));
                }
            }
        }
        if let Some(served) = self.served.lock().unwrap().running.get_mut(&(*id, task_id)) {
            served.checks_tool = checks_tool.as_deref().map(Into::into);
        }
        // A Work IQ server becomes this task's own address on this machine, with a bearer
        // that stops working when the task ends: the model never gets the account's token.
        // What it sees is for the task's requester (a grant revoked since counts). A task for
        // the owner may change Microsoft 365, each change signed off by them, but not a plan
        // step's: plans propose changes, and an apply step makes them.
        let mut workiq_sessions = Vec::new();
        // A chat question's tool calls, counted as they run for its asker's progress (#2757);
        // each question gets its own count.
        let tools = task
            .question_only
            .then(crate::tool_progress::ToolTally::default);
        for (name, def) in ctx.mcp.iter_mut().filter(|(_, def)| def.workiq) {
            let gateway = self
                .workiq_gateway
                .as_ref()
                .context("this agent doesn't serve Work IQ")?;
            let context = self.workiq_audience(id, from)?;
            let owners = matches!(context.audience, crate::workiq::content::Audience::Local);
            let sign_off = (owners && origin.is_none_or(|o| o.step.is_none()))
                .then(|| self.owner_sign_off(id, origin, task));
            let (server, session) = gateway
                .open_counted(def, context, sign_off, tools.as_ref())
                .await
                .with_context(|| format!("MCP server '{name}'"))?;
            if let Some(tools) = &tools {
                tools.counted_elsewhere(name);
            }
            *def = server;
            workiq_sessions.push(session);
        }
        // Chat has no folder MCP servers. The worker's owner can use its Work IQ, read only.
        if task.question_only
            && task.provider != Provider::Codex
            && let Some(gateway) = self.chat_workiq_gateway(id)
        {
            use crate::workiq::audit::{CallContext, Purpose};
            use crate::workiq::gateway::SERVER;

            let (server, session) = gateway
                .open_counted(
                    &McpServer::workiq(Vec::new()),
                    CallContext::local(Purpose::ChatAsk),
                    None,
                    tools.as_ref(),
                )
                .await
                .context("MCP server 'workiq'")?;
            if let Some(tools) = &tools {
                tools.counted_elsewhere(SERVER);
            }
            ctx.mcp.insert(SERVER.to_owned(), server);
            workiq_sessions.push(session);
        }
        // A chat question asked in a conversation reads its earlier turns through its
        // requester, which keeps the conversation: each recall goes back to it, and it answers
        // only with what this agent may see of them.
        let _recall_tool = if task.question_only && task.recall && task.provider != Provider::Codex
        {
            let (server, tool) = lead::open_recall(self, *id, task_id).await?;
            ctx.mcp
                .insert(crate::chats::recall::SERVER.to_owned(), server);
            Some(tool)
        } else {
            None
        };
        // A lead turn's model reaches its lead's tools through this agent: each call goes to
        // the requester, which runs it.
        let _lead_tools = match &task.lead {
            Some(_) => {
                let (server, tools) = lead::open(self, *id, task_id).await?;
                ctx.mcp.insert(lead::SERVER.to_owned(), server);
                Some(tools)
            }
            None => None,
        };
        let attempts = task.attempts.unwrap_or(1).clamp(1, MAX_ATTEMPTS);
        let mut prompt = task.clone();
        // The repository's own skills (.proofkin/skills/) as this task's commit has them: they
        // take the place of the requester's skills of their names, unless the requester's
        // owner says theirs override them, and the others come first among the instructions.
        let repository_skills = if crate::repository_skills::goes_with(task) {
            let loaded = skills_before
                .filter(|_| took_up.is_some())
                .unwrap_or_else(|| crate::repository_skills::load(&ctx.workspace));
            Some(loaded.apply(&task.prompt, &task.skills, &task.skill_sections))
        } else {
            None
        };
        let with_skills = repository_skills
            .as_ref()
            .map_or(task.prompt.as_str(), |applied| applied.prompt.as_str());
        // The skill the folder's owner saved goes first among the task's instructions, unless
        // its step follows skills of its own.
        let folder_skill = crate::repo_skill::for_task(share, task);
        let own_prompt = match folder_skill {
            Some(skill) => skill.prompt(&share.name, with_skills),
            None => with_skills.to_owned(),
        };
        // Conflicts merging the earlier work left come first: the model resolves them, then
        // does the task. Kept work's task is done: its model only resolves them. A fan-in's
        // model is told how the work it joins came together (#2309).
        let merged_steps: Vec<&str> = fan_in
            .map(|fan_in| fan_in.merges.iter().map(|w| w.step.as_str()).collect())
            .unwrap_or_default();
        // A fan-in's join, from a requester that says so or by the work it merges (#2974).
        let joins = task.join_retry.is_some() || fan_in.is_some();
        let task_prompt = if let (Some(taken), Some(wt)) = (took_up, &worktree) {
            let changes = wt.diff_stat().await.unwrap_or_default();
            crate::evidence::taken_up_prompt(&own_prompt, &taken.member, &changes, &taken.patch)
        } else if applied.conflicts.is_empty() && joined.is_empty() {
            own_prompt
        } else if task.kept_work {
            crate::evidence::kept_merge_prompt(
                &own_prompt,
                &crate::worktree::conflicts_named(&applied.conflicts),
            )
        } else if let Some(fan_in) = fan_in {
            let mut conflicts = applied.conflicts.clone();
            conflicts.extend(
                joined
                    .iter()
                    .filter(|p| !applied.conflicts.contains(p) && !left.contains(p))
                    .cloned(),
            );
            crate::evidence::fan_in_prompt(
                &own_prompt,
                &crate::worktree::conflicts_named(&conflicts),
                &fan_in.first,
                &merged_steps,
                &deleted,
            )
        } else {
            crate::evidence::merge_prompt(
                &own_prompt,
                &crate::worktree::conflicts_named(&applied.conflicts),
            )
        };
        let task_prompt = if checks.is_empty() || origin.is_none_or(|origin| origin.step.is_none())
        {
            // A fan-in's report names the checks its model ran, and no more (#2974), also when
            // the worker runs none.
            if joins {
                let own = task_prompt
                    .strip_prefix(crate::boundary::DIRECTIVE)
                    .unwrap_or(&task_prompt);
                crate::boundary::guard(&format!("{}\n\n{own}", crate::evidence::JOIN_REPORT))
            } else {
                task_prompt
            }
        } else {
            let own = task_prompt
                .strip_prefix(crate::boundary::DIRECTIVE)
                .unwrap_or(&task_prompt);
            // Where its shell runs in the sandbox, the tests that need loopback run through the
            // checks tool (#1768).
            let tool = tool_guidance
                .map(|note| format!("\n{note}"))
                .unwrap_or_default();
            // A fan-in's report names the checks its model ran, and no more (#2974).
            let join = if joins {
                format!("\n{}", crate::evidence::JOIN_REPORT)
            } else {
                String::new()
            };
            crate::boundary::guard(&format!(
                "The worker runs these checks after you finish: {}.
{WORKER_CHECK_GUIDANCE}{tool}
{DOCS_ONLY_GUIDANCE}{join}

Your task:
{own}",
                checks
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        };
        let pinned = if task.question_only {
            None
        } else {
            self.deployed.as_ref().and_then(|d| d.current().ok())
        };
        // The release it is pinned to must be the one its prompt is made with, whatever its
        // deployment changed to while it waited in line: before any model call.
        self.check_release(task, pinned.as_deref())?;
        // Every attempt gets what its memory knows.
        let asked = recall.prompt(&task_prompt);
        let asked = match &pinned {
            Some(pinned) => pinned.prompt(&asked),
            None => asked,
        };
        prompt.prompt = asked.clone();
        // The model it asked for (allowed: checked when it was admitted), else the
        // default; the same for its reasoning effort. Settings changed since it was
        // admitted apply: it fails if they no longer allow what it asks for.
        let choice = {
            let models = self.models.lock().unwrap();
            if task.question_only || task.exact_effort {
                crate::models::check_chat_selection(
                    &models,
                    &self.offers.lock().unwrap(),
                    task.provider,
                    task.model.as_deref(),
                    task.effort.as_deref(),
                )
                .map_err(|error| {
                    if task.question_only {
                        QuestionFailure::Selection.with_detail(format!("{error:#}"))
                    } else {
                        error
                    }
                })?;
            }
            crate::models::choice(&models, task.provider)
        };
        prompt.exact_effort |= task.question_only && task.effort.is_some();
        prompt.model = choice.pick(task.model.as_deref())?;
        prompt.effort = choice.pick_effort(task.effort.as_deref())?;
        // The context window too: one this agent's owner doesn't allow runs on the largest
        // allowed, and the result says so. What it is for the model is the provider's.
        let (window, mut refused_window) = choice.pick_context(task.context_window.as_deref())?;
        prompt.context_window = Some(window);
        use crate::retro::{AttemptEnd, Observation};

        let routes: &[Route] = pinned.as_ref().map_or(&[], |p| &p.routes);
        let mut tried = vec![Route {
            provider: prompt.provider,
            model: prompt.model.clone(),
            effort: prompt.effort.clone(),
        }];
        let mut first_error = None;
        let mut fallback: Option<Fallback> = None;
        let report = |attempt, observation: Observation| {
            if origin.is_some_and(|origin| origin.run.is_some()) {
                self.send_progress(id, task_id, observation.progress(attempt, attempts));
            }
        };
        let mut results = Vec::<CheckResult>::new();
        // The checks the last attempt's change didn't affect, which it didn't run (#2884).
        let mut not_affected = Vec::<crate::evidence::NotAffected>::new();
        // The checks an attempt failed, until a later one passes them: development facts for a
        // plan's boss (#1550).
        let mut fixed_checks = crate::repo_lessons::FixedChecks::default();
        let mut perf_reports = Vec::<crate::perf::PerfReport>::new();
        let (mut reports, mut used) = (Vec::<String>::new(), 0);
        // Which of the reports holds its model's latest answer on the task, and where in it the
        // model's own words end (#4569). None once the model's run stopped without one.
        let mut answered = None::<(usize, usize)>;
        // The next attempt only removes the conflict markers a repository update's run left.
        let mut only_markers = false;
        let mut check_comparisons = CheckComparisons::new();
        let mut failed_before = Vec::<String>::new();
        // The last attempt ended because the model's run stopped, not because checks failed.
        let mut stopped_before = false;
        // Why the last attempt ended, when its model stopped answering (#4360).
        let mut silent_before = None::<String>;
        let mut stopped = None;
        // The model that did the work, its effort and its context window: the latest
        // attempt's, as its provider says. What the attempts used, added up.
        let (mut model, mut effort, mut usage) = (None, None, None::<Usage>);
        let mut window_used = None;
        // A fan-in's result says how the work it joins came together (#2309).
        if let Some(fan_in) = fan_in.filter(|_| worktree.is_some()) {
            updates.push(crate::evidence::fan_in_note(
                &fan_in.first,
                &merged_steps,
                &joined,
            ));
        }
        let mut resolving_update = false;
        let mut fallback_progress = None;
        // A last attempt whose run stopped at its provider's time limit while still at work
        // goes on once more (#2490): `going_past` runs it, `went_past` keeps it to once.
        let (mut going_past, mut went_past) = (false, false);
        // Whether an attempt came to nothing but failed sign-ins (#4476): it isn't counted.
        let mut only_signed_out = false;
        // Whose sign-ins failed, on any route, for its requester to warn of each.
        let mut failed_sign_ins = None::<crate::model_refusals::FailedSignIns>;
        // What each attempt's model runs spent their time on, for the run ledger (#2470).
        let mut timings = crate::llm::timing::Attempts::default();
        // A fan-in's checks on the work it joins, by attempt, for its result (#2974).
        let mut join_checks = Vec::<(u32, Vec<(String, bool)>)>::new();
        // What the model's continuations go on from: a fan-in's repair once checks failed on
        // the work it joins (#2974), else the task as it was asked.
        let mut current = asked.clone();
        // A fan-in's attempt moved to the plan's code model: its answer's details are its own.
        let mut new_route = false;
        // The current attempt's reporter: another run of the attempt keeps its time asleep.
        let mut reporter: Option<ActivityReporter> = None;
        while used < attempts || resolving_update || fallback_progress.is_some() || going_past {
            let resolving = std::mem::take(&mut resolving_update);
            let only_resolves = std::mem::take(&mut only_markers) || resolving;
            let switching = fallback_progress.take();
            let past = std::mem::take(&mut going_past);
            let silent = silent_before.take();
            let goes_on = resolving || switching.is_some() || past;
            if !goes_on {
                used += 1;
            }
            // Its first attempt's work is the kept work as it was: no model runs (#2176).
            let kept = kept_as_is && used == 1 && !goes_on;
            let text = match (switching, attempts, used) {
                _ if kept => "committing its kept work as it was, without the model".to_owned(),
                (None, n, k) if let Some(why) = &silent => {
                    format!("{why}; attempt {k} of {n} starts")
                }
                (Some(text), _, _) => text,
                _ if resolving => {
                    "the model is resolving conflicts from the repository update".to_owned()
                }
                (_, 1, _) if past => format!("the model is working, {PAST_LIMIT}"),
                (_, n, k) if past => {
                    format!("attempt {k} of {n}: the model is working, {PAST_LIMIT}")
                }
                (_, 1, _) => "the model is working".to_owned(),
                (_, n, 1) => format!("attempt 1 of {n}: the model is working"),
                (_, n, k) if stopped_before => format!(
                    "attempt {k} of {n}: the model is working, going on from where its last run stopped"
                ),
                (_, n, k) => format!(
                    "attempt {k} of {n}: the model is working, told what failed ({})",
                    failed_before.join(", ")
                ),
            };
            let mut progress = Progress {
                attempt: Some(used),
                attempts: Some(attempts),
                // Its timeout leaves out the time it resolves conflicts (#1943).
                merging: resolving,
                checks_tool: checks_tool.as_deref().map(Into::into),
                ..Progress::new(Phase::Running, text)
            };
            // Each attempt keeps its own activity log, and says first when its model works
            // without the checks tool (#2783).
            let log = self.start_log(id, task_id, None, Some(used));
            if let Some(why) = &checks_tool {
                log.push(EventKind::Tool, Some(false), why);
            }
            for note in &tool_left_out {
                log.push(EventKind::Tool, Some(false), note);
            }
            if !kept {
                for note in executor.notes(&prompt, &ctx) {
                    log.push(EventKind::Tool, Some(false), &note);
                }
            }
            self.send_progress(id, task_id, progress.clone());
            let copilot = prompt.provider == Provider::Copilot;
            let earlier = reporter.take().filter(|_| goes_on);
            reporter = (!task.question_only && !kept).then(|| {
                let next = match &earlier {
                    Some(earlier) => earlier.going_on(log.clone()),
                    None => ActivityReporter::logging(log.clone()),
                };
                if copilot { next } else { next.without_events() }
            });
            self.report_sleeps_to(id, task_id, reporter.clone());
            // Only Copilot reports what its model does.
            let activity = reporter.clone().filter(|_| copilot);
            let ran = if kept {
                Ok(crate::llm::Ran::new(
                    crate::evidence::KEPT_WORK_COMMITTED,
                    None,
                ))
            } else {
                loop {
                    let timing = timings.recorder(used);
                    if let Some(tools) = &tools {
                        timing.count_tools(tools.clone());
                    }
                    ctx.timing = Some(timing.clone());
                    let model_started = std::time::Instant::now();
                    let run = async {
                        if let Some(reporter) = &reporter {
                            reporter
                                .during_limited(
                                    executor.execute_with_activity(&prompt, &ctx, Some(reporter)),
                                    |activity| {
                                        self.send_progress(
                                            id,
                                            task_id,
                                            Progress {
                                                activity: Some(activity),
                                                ..progress.clone()
                                            },
                                        );
                                    },
                                )
                                .await
                        } else if let Some(tools) = &tools {
                            // In words too: an older requester reads only the text.
                            let send = |summary: crate::tool_progress::ToolSummary| {
                                let progress = Progress {
                                    text: summary.describe(),
                                    tools: Some(summary),
                                    ..progress.clone()
                                };
                                self.send_progress(id, task_id, progress);
                            };
                            tools.during(executor.execute(&prompt, &ctx), send).await
                        } else {
                            executor.execute(&prompt, &ctx).await
                        }
                    };
                    // The machine's load while the model runs, sampled as it runs.
                    let machine = self.machine.as_ref();
                    let ran = crate::llm::timing::sampling_load(
                        &timing,
                        || machine.map(crate::check_slots::Machine::load_now),
                        run,
                    )
                    .await;
                    timings.ran(used, model_started, std::time::Instant::now());
                    ctx.timing = None;
                    // A session that didn't answer after a sleep: the attempt starts over on what
                    // it left, without using a try (#4360).
                    let (Err(error), Some(reporter)) = (&ran, &reporter) else {
                        break ran;
                    };
                    if !reporter.starts_over(error) {
                        break ran;
                    }
                    self.workspaces.end_session(&ctx.workspace);
                    let why = format!("{error:#}");
                    prompt.prompt = self
                        .resume_after_stop(
                            task_id,
                            &prompt.prompt,
                            &why,
                            worktree.as_ref(),
                            activity.as_ref(),
                        )
                        .await;
                    progress.text = started_over(&why, (used, attempts));
                    self.send_progress(
                        id,
                        task_id,
                        Progress {
                            activity: Some(reporter.summary()),
                            ..progress.clone()
                        },
                    );
                }
            };
            // A session that stopped answering: what it left running goes before anything else
            // works in its folder.
            let silent = ran
                .as_ref()
                .is_err_and(|error| error.is::<crate::llm::ModelSilent>());
            if silent {
                self.workspaces.end_session(&ctx.workspace);
            }
            // Its provider's sign-in failed on this machine, not the work: another try here fails
            // the same way. It goes back at once with what it did, that call not counted (#4476).
            let signed_out = ran.as_ref().is_err_and(|error| {
                let said = format!("{error:#}");
                crate::model_refusals::sign_in_failed(prompt.provider, &said, None, false)
            });
            // Whether that is all the attempt came to, on every route it ran on.
            only_signed_out = signed_out && (!goes_on || only_signed_out);
            if signed_out {
                failed_sign_ins
                    .get_or_insert_default()
                    .failed(prompt.provider);
            } else if let Some(failed) = &mut failed_sign_ins
                && ran.is_ok()
                && !kept
            {
                failed.answered(prompt.provider);
            }
            let ran = match ran {
                Ok(ran) => ran,
                // Questions never retry or make workspace changes. Keep the error type for audit.
                Err(error) if task.question_only => return Err(error),
                // There is no PowerShell 7 for its shell any more, and no model was asked: no
                // attempt is used, and its requester places the step elsewhere (#4895).
                Err(error)
                    if used == 1
                        && !resolving
                        && !past
                        && tried.len() == 1
                        && no_powershell_to_run(&error) =>
                {
                    return Err(error);
                }
                // A provider failure goes on on the next route its release passed on. With
                // none it can run on, and no switch yet, it is handled as before: retried.
                // A silent model's attempt is a try, so it is always retried.
                Err(error)
                    if routes.len() >= 2
                        && !silent
                        && AttemptEnd::stopped(&error) != AttemptEnd::ModelTimedOut
                        && (tried.len() > 1
                            || next_fallback(
                                routes,
                                &tried,
                                &self.models.lock().unwrap(),
                                !ctx.mcp.is_empty(),
                            )
                            .is_some()) =>
                {
                    let route = tried.last().unwrap();
                    let why = crate::redact::redact(&format!("{error:#}")).0;
                    let first = first_error.get_or_insert_with(|| why.clone());
                    let next = next_fallback(
                        routes,
                        &tried,
                        &self.models.lock().unwrap(),
                        !ctx.mcp.is_empty(),
                    );
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::ModelStopped,
                        },
                    );
                    let Some(next) = next else {
                        if only_signed_out {
                            used -= 1;
                        }
                        stopped = Some(format!("the model's run stopped: {first}"));
                        reports.push(format!("{route}'s run failed: {why}"));
                        answered = None;
                        results.clear();
                        break;
                    };
                    reports.push(format!(
                        "{route}'s run failed: {why}; continuing on {next}."
                    ));
                    let evaluated = "another model its release passed its evaluation on";
                    fallback_progress = Some(format!(
                        "{route}'s run failed: going on on {next}, {evaluated}"
                    ));
                    prompt.provider = next.provider;
                    prompt.model.clone_from(&next.model);
                    prompt.effort.clone_from(&next.effort);
                    // The window it asked for, as the next route's provider allows: the
                    // backend resolves it for the next model.
                    let next_choice =
                        crate::models::choice(&self.models.lock().unwrap(), next.provider);
                    let (window, refused) =
                        next_choice.pick_context(task.context_window.as_deref())?;
                    prompt.context_window = Some(window);
                    refused_window = refused;
                    tried.push(next.clone());
                    prompt.prompt = self
                        .resume_after_stop(
                            task_id,
                            &current,
                            &why,
                            worktree.as_ref(),
                            activity.as_ref(),
                        )
                        .await;
                    continue;
                }
                // Its provider refused the model before the model did any work (#1963): no
                // attempt is used, and its requester places the step where the model runs.
                Err(error)
                    if used == 1
                        && !resolving
                        && !past
                        && tried.len() == 1
                        && error.is::<crate::model_refusals::ModelRefused>() =>
                {
                    let mut refused = error
                        .downcast::<crate::model_refusals::ModelRefused>()
                        .expect("a model refusal");
                    refused.default = task.model.is_none();
                    return Err(refused.into());
                }
                // The run stopped before the model finished (it ran out of time, or its
                // provider failed): the next attempt goes on from what it changed.
                Err(e) if used < attempts && !signed_out => {
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::stopped(&e),
                        },
                    );
                    let why = format!("{e:#}");
                    reports.push(format!("The model's run stopped before it finished: {why}"));
                    reports.push(format!(
                        "Attempt {} of {attempts}, after the model's run stopped",
                        used + 1
                    ));
                    stopped_before = true;
                    silent_before = silent.then(|| why.clone());
                    prompt.prompt = self
                        .resume_after_stop(
                            task_id,
                            &current,
                            &why,
                            worktree.as_ref().filter(|_| activity.is_some()),
                            activity.as_ref(),
                        )
                        .await;
                    continue;
                }
                Err(e) => {
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::stopped(&e),
                        },
                    );
                    // Its last attempt's run stopped at its provider's time limit while still at
                    // work: it goes on once more from where it stopped, and its checks decide it
                    // as usual (#2490).
                    if !went_past
                        && e.is::<crate::llm::ModelTimeout>()
                        && self
                            .still_at_work(task_id, worktree.as_ref(), activity.as_ref())
                            .await
                    {
                        (going_past, went_past, stopped_before) = (true, true, true);
                        let why = format!("{e:#}");
                        reports.push(format!("The model's run stopped before it finished: {why}"));
                        reports.push(format!(
                            "Attempt {used} of {attempts}, {PAST_LIMIT}, after the model's run \
                             stopped at its time limit while still at work"
                        ));
                        prompt.prompt = self
                            .resume_after_stop(
                                task_id,
                                &current,
                                &why,
                                worktree.as_ref().filter(|_| activity.is_some()),
                                activity.as_ref(),
                            )
                            .await;
                        continue;
                    }
                    if only_signed_out {
                        used -= 1;
                    }
                    stopped = Some(if silent {
                        format!("{e:#}")
                    } else {
                        format!("the model's run stopped: {e:#}")
                    });
                    reports.push(format!("{e:#}"));
                    answered = None;
                    results.clear();
                    break;
                }
            };
            if let Some(error) = &first_error
                && tried.len() > 1
                && fallback
                    .as_ref()
                    .is_none_or(|f| tried.last() != Some(&f.to))
            {
                fallback = Some(Fallback {
                    from: tried[0].clone(),
                    to: tried.last().unwrap().clone(),
                    error: error.chars().take(300).collect(),
                });
                // A new route's answer must not inherit another model's details.
                model = None;
                effort = None;
                window_used = None;
            }
            if std::mem::take(&mut new_route) {
                model = None;
                effort = None;
                window_used = None;
            }
            let said = ran.answer().len();
            model = ran.model.or(model);
            effort = ran.effort.or(effort);
            window_used = ran.context.or(window_used);
            usage = Usage::sum(usage.iter().chain(ran.usage.iter()));
            // Its model says that it couldn't do the work: no attempt or check changes that. Only
            // for a requester that asked for that line, as an older one would take the step as
            // done (#4569).
            let gave_up = (!kept && task.prompt.ends_with(crate::plan::NOT_DONE_NOTE))
                .then(|| crate::plan::not_done_line(&ran.output[..said]))
                .flatten();
            // Files it left that can't be committed get another attempt, but not once it gave up
            // on the task itself: giving up on conflicts alone leaves the task's work done.
            let repairs = used < attempts && (gave_up.is_none() || only_resolves);
            let answered_before = answered;
            // A run that only resolved conflicts leaves the answer on the task as it was.
            if gave_up.is_some() || !only_resolves || answered.is_none() {
                answered = (!kept).then_some((reports.len(), said));
            }
            reports.push(ran.output);
            if let Some(wt) = &mut worktree {
                // First of all, so that the checks see all that is committed: what the model
                // committed and switched away from, or git put aside, goes back to the files.
                wt.recover_work()
                    .await
                    .context("taking in the work the model left out of its files")?;
                // What the model changed, by any means (its file tools, a shell command, Codex,
                // its own commits), is checked before anything of it is committed or signed: a
                // file the task may not change fails the attempt, and the next is told to put
                // each back and keep the rest; the last fails the task, and none of its work is
                // kept (#2426).
                let refused = wt
                    .step_refusals()
                    .await
                    .context("checking the files the model changed")?;
                if !refused.is_empty() {
                    if repairs {
                        let said = crate::worktree::refusals_said(&refused);
                        reports.push(format!(
                            "Attempt {} of {attempts}, after the model changed files its task \
                             may not change: {}",
                            used + 1,
                            said.join("; ")
                        ));
                        failed_before = vec!["files it may not change".to_owned()];
                        stopped_before = false;
                        prompt.prompt = crate::evidence::refused_prompt(&current, &said);
                        continue;
                    }
                    let mut why = crate::worktree::refused_work(&refused);
                    let made = changes_made(&workiq_sessions);
                    if !made.is_empty() {
                        why += &format!("\n\n{made}");
                    }
                    return Err(GaveUp::or_left(gave_up, with_task_notes(why, &updates)));
                }
                // Nothing is committed with conflict markers: an attempt that leaves any fails,
                // and the next one is told where they are.
                let found = wt
                    .conflict_markers()
                    .await
                    .context("looking for conflict markers")?;
                if !found.is_empty() {
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::ConflictMarkers,
                        },
                    );
                    let named = crate::worktree::markers_named(&found);
                    failed_before = vec!["conflict markers".to_owned()];
                    stopped_before = false;
                    if repairs {
                        reports.push(format!(
                            "Attempt {} of {attempts}, after conflict markers were left in \
                             {named}",
                            used + 1
                        ));
                        prompt.prompt = crate::evidence::markers_prompt(&current, &named, false);
                        only_markers = only_resolves;
                        if gave_up.is_some() {
                            answered = answered_before;
                        }
                        continue;
                    }
                    let mut why = format!("conflict markers are left in {named}");
                    why += &keep_unfinished_work(
                        wt,
                        task,
                        task_id,
                        from,
                        &self.name,
                        "conflict markers were left in it",
                    )
                    .await;
                    let made = changes_made(&workiq_sessions);
                    if !made.is_empty() {
                        why += &format!("\n\n{made}");
                    }
                    return Err(GaveUp::or_left(gave_up, with_task_notes(why, &updates)));
                }
            }
            if gave_up.is_some() {
                report(
                    used,
                    Observation::AttemptEnded {
                        reason: AttemptEnd::Finished,
                    },
                );
                // What an earlier attempt's checks said isn't of this work.
                results.clear();
                not_affected.clear();
                perf_reports.clear();
                break;
            }
            if let Some(wt) = &mut worktree {
                let base = wt.base.clone();
                if let Some((note, conflicts)) =
                    self.update_task_base(id, task_id, share, wt).await?
                {
                    // The repository's newer commits may have changed Cargo.lock too: deps then
                    // says only what it changes itself. The model's check changed compares with
                    // the new commit from its next run, as the runtime's does.
                    if wt.base != base {
                        lock = None;
                        if let Some(server) = ctx.mcp.get_mut(crate::checks_mcp::SERVER) {
                            crate::checks_mcp::moved_to(server, &wt.base);
                        }
                    }
                    updates.push(note);
                    if !conflicts.is_empty() {
                        let named = conflicts_named(&conflicts);
                        prompt.prompt = crate::evidence::markers_prompt(&current, &named, true);
                        resolving_update = true;
                        continue;
                    }
                }
                if let Some(dependent) = &task.work_required_by
                    && !wt
                        .has_changes()
                        .await
                        .context("looking for worktree changes")?
                {
                    let why = format!(
                        "{}{dependent} builds on this step's work",
                        crate::evidence::NO_CHANGES
                    );
                    report(
                        used,
                        Observation::AttemptEnded {
                            reason: AttemptEnd::NoChanges,
                        },
                    );
                    let reply = reports.last().map_or("", String::as_str);
                    if used == attempts {
                        let reply = reply.trim_end();
                        let failed = if reply.is_empty() {
                            why
                        } else {
                            format!("{reply}\n\n{why}")
                        };
                        bail!("{}", with_task_notes(failed, &updates));
                    }
                    prompt.prompt = crate::evidence::no_changes_prompt(&current, &why, reply);
                    reports.push(format!(
                        "Attempt {} of {attempts}, after the previous attempt failed: {why}",
                        used + 1
                    ));
                    failed_before = vec![why];
                    stopped_before = false;
                    continue;
                }
            }
            let start = worktree
                .as_ref()
                .map(|wt| (wt.base.as_str(), Path::new("")))
                .or_else(|| {
                    direct_base
                        .as_ref()
                        .map(|(head, prefix)| (head.as_str(), prefix.as_path()))
                });
            let message = commit_message(
                task,
                task_id,
                from,
                &self.name,
                prompt.provider,
                model.as_deref(),
            );
            // A check whose files the work so far doesn't touch is signed as not affected,
            // unrun, for a requester that verifies such a record (#2884); a forced one runs.
            let unaffected = match start.filter(|_| task.skips_unaffected) {
                Some((base, _)) => crate::check_scope::changed_files(&ctx.workspace, base)
                    .await
                    .map_err(|e| eprintln!("{}: listing the step's changes: {e:#}", self.name))
                    .ok(),
                None => None,
            };
            let to_run = match &unaffected {
                Some(files) => {
                    let (run, skipped) = crate::check_scope::split(&checks, files, &task.forced);
                    not_affected = skipped;
                    run
                }
                None => {
                    not_affected.clear();
                    checks.clone()
                }
            };
            let baseline = CheckBaseline {
                share,
                start,
                passed: None,
                defer_to_ci,
                pull_request_ci,
                tests_in_ci: pull_request_ci,
                timeouts_to_ci: task.timeouts_to_ci,
                comparisons: &mut check_comparisons,
                caused: None,
                limit_from_history: false,
                message: Some(&message),
            };
            let (mut checked, mut notes) = self
                .run_task_checks_with(
                    id,
                    task_id,
                    &ctx.workspace,
                    &to_run,
                    (used, attempts),
                    CHECK_TIMEOUT,
                    lock.as_deref(),
                    Some(baseline),
                    &mut perf_reports,
                    task_runs.as_ref(),
                    None,
                )
                .await;
            // Check deps may have updated Cargo.lock after the split: a check that touches it
            // now runs too, never signed as not affected by the change it signs.
            if let (Some(files), Some((base, _))) = (&unaffected, start)
                && !not_affected.is_empty()
                && (checked.iter()).any(|r| r.name == crate::spec::DEPS && r.passed)
                && !matches!(checks_end(&checked, defer_to_ci), ChecksEnd::Stopped(_))
                && let Ok(now) = crate::check_scope::changed_files(&ctx.workspace, base)
                    .await
                    .map_err(|e| eprintln!("{}: listing the step's changes: {e:#}", self.name))
                && now != *files
            {
                let skipped: Vec<(&String, Option<&String>)> = (checks.iter().copied())
                    .filter(|(name, _)| not_affected.iter().any(|s| &s.name == *name))
                    .collect();
                let (rerun, still) = crate::check_scope::split(&skipped, &now, &task.forced);
                not_affected = still;
                if !rerun.is_empty() {
                    let baseline = CheckBaseline {
                        share,
                        start,
                        passed: None,
                        defer_to_ci,
                        pull_request_ci,
                        tests_in_ci: pull_request_ci,
                        timeouts_to_ci: task.timeouts_to_ci,
                        comparisons: &mut check_comparisons,
                        caused: None,
                        limit_from_history: false,
                        message: Some(&message),
                    };
                    let (more, more_notes) = self
                        .run_task_checks_with(
                            id,
                            task_id,
                            &ctx.workspace,
                            &rerun,
                            (used, attempts),
                            CHECK_TIMEOUT,
                            lock.as_deref(),
                            Some(baseline),
                            &mut Vec::new(),
                            task_runs.as_ref(),
                            None,
                        )
                        .await;
                    checked.extend(more);
                    notes.extend(more_notes);
                }
            }
            results = checked;
            timings.checked(used, &results);
            if joins {
                join_checks.retain(|(attempt, _)| *attempt != used);
                join_checks.push((used, joined_checks(&results)));
            }
            for note in notes {
                if !updates.contains(&note) {
                    updates.push(note);
                }
            }
            for result in &results {
                // A later attempt may need no lock update, but earlier updates are part of
                // the step's work too. Keep them in the signed output and the run report.
                if result.name == crate::spec::DEPS && result.passed {
                    updates.push(if attempts == 1 {
                        result.output.clone()
                    } else {
                        format!("Attempt {used}, check deps: {}", result.output)
                    });
                }
                report(
                    used,
                    Observation::Check {
                        check: result.into(),
                    },
                );
            }
            if origin.is_some_and(|origin| origin.run.is_some()) {
                for fact in fixed_checks.after(used, &results, worktree.as_ref()).await {
                    self.send_progress(id, task_id, fact.progress());
                }
            }
            // The next attempt's deps says what changed since this one passed. The model's next
            // run updates Cargo.lock first only after a manifest changes from what it is now.
            if results
                .iter()
                .any(|r| r.name == crate::spec::DEPS && r.passed)
            {
                lock = crate::evidence::cargo_lock(&ctx.workspace).await;
                if let Some(server) = ctx.mcp.get_mut(crate::checks_mcp::SERVER) {
                    crate::checks_mcp::deps_passed(server, &ctx.workspace).await;
                }
            }
            let end = checks_end(&results, defer_to_ci);
            let passed = end == ChecksEnd::Passed;
            failed_before = match &end {
                ChecksEnd::Failed(names) => names.clone(),
                _ => Vec::new(),
            };
            // Only a check that found a problem in the work costs a retry. If the machine
            // stopped the checks, send the work back so a squad can finish it elsewhere.
            if let ChecksEnd::Stopped(why) = end {
                report(
                    used,
                    Observation::AttemptEnded {
                        reason: AttemptEnd::Interrupted,
                    },
                );
                used -= 1;
                reports.push(format!("The task stopped: {why}"));
                stopped = Some(why);
                break;
            }
            report(
                used,
                Observation::AttemptEnded {
                    reason: if passed {
                        AttemptEnd::Finished
                    } else {
                        AttemptEnd::ChecksFailed
                    },
                },
            );
            if passed {
                break;
            }
            stopped_before = false;
            // A fan-in's next attempt runs on the plan's code model, not the light one it was
            // written with, and may change what the failures name (#2974). One this agent's
            // owner doesn't allow gives way to its default, and its result says so. A step that
            // fell back to another provider stays on its route there.
            let mut on = String::new();
            if let Some(join) = (task.join_retry.as_ref())
                .filter(|_| used < attempts && prompt.provider == task.provider)
            {
                let choice = crate::models::choice(&self.models.lock().unwrap(), prompt.provider);
                (prompt.model, prompt.effort, on) = join_route(&choice, join)?;
                // A provider failure on it is its own, not the light model's.
                let route = Route {
                    provider: prompt.provider,
                    model: prompt.model.clone(),
                    effort: prompt.effort.clone(),
                };
                if tried.last() != Some(&route) {
                    *tried.last_mut().expect("the route it ran on") = route;
                    new_route = true;
                }
            }
            if used < attempts {
                reports.push(format!(
                    "Attempt {} of {attempts}, after these checks failed: {}{on}",
                    used + 1,
                    failed_before.join(", ")
                ));
            }
            prompt.prompt = if joins {
                current = crate::evidence::join_retry_prompt(&asked, &results, defer_to_ci);
                current.clone()
            } else {
                retry_prompt_with_ci(&asked, &results, defer_to_ci)
            };
        }
        // A fan-in's result names the checks run on the work it joins (#2974).
        if joins {
            updates.push(crate::evidence::join_checks_note(&join_checks));
        }
        // Checks verified it: what it did is a lesson, with the labels of what it was given.
        // Kept work, done in an earlier run, teaches nothing new.
        if !results.is_empty()
            && results.iter().all(|r| r.passed)
            && !task.kept_work
            && self.memory.is_some()
        {
            use crate::knowledge::union_labels;
            let mut labels = union_labels(&recall.labels, &task.m365);
            for part in &task.context {
                labels = union_labels(&labels, &part.labels);
            }
            // What its model read through Work IQ has labels nobody here learned: a lesson
            // made from it is kept from every peer.
            if !workiq_sessions.is_empty() {
                let unknown = [crate::workiq::content::UNKNOWN.to_owned()];
                labels = union_labels(&labels, &unknown);
            }
            let lesson = crate::factory::memory::Lesson {
                title: task
                    .title
                    .clone()
                    .unwrap_or_else(|| crate::llm::title_of(&task.prompt)),
                from: from.to_owned(),
                checks: results.iter().map(|r| r.name.clone()).collect(),
                output: crate::redact::redact(reports.last().map_or("", String::as_str)).0,
                labels,
            };
            let others = self.carries_others_knowledge(id, task);
            if task.prompt.ends_with(crate::plan::NOT_DONE_NOTE) {
                // Its requester judges the answer first, and says if it takes it (#4569).
                self.await_acceptance(*id, task_id, others, lesson);
            } else {
                self.take_lesson(id, task_id, others, lesson);
            }
        }
        // Each later attempt's report follows a line saying why it was made.
        let mut output = String::new();
        // The answer on the task and what comes before it, for its requester to judge (#4569).
        let mut answer = None;
        for (i, part) in reports.iter().enumerate() {
            if i > 0 {
                output += "\n\n";
            }
            if let Some((at, end)) = answered
                && at == i
            {
                answer = Some((output.clone(), part[..end].trim_end().to_owned()));
            }
            output += if i == 0 {
                part.as_str()
            } else {
                part.trim_end()
            };
        }
        let reported = output.trim_end().len();
        if let Some(note) = &kept {
            output = format!("{}\n\n{note}", output.trim_end());
        }
        // A check changed that left its tests to the pull request's CI ran none of them: that
        // CI is the step's gate, as for the checks its plan left to it (#2790). Only for
        // requesters that know it, which verify such a record.
        let mut left_to_ci = left_to_ci;
        let mut left_to_ci_warning = None;
        if task.timeouts_to_ci
            && let Some(left) = changed_left_to_ci(&mut results, &mut left_to_ci)
        {
            updates.push(left.why);
            left_to_ci_warning = left.unmapped.filter(|_| task.left_to_ci_warnings);
        }
        output = with_task_notes(output, &updates);
        for r in &mut results {
            r.output = crate::redact::redact(&r.output).0;
        }
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            &self.name,
            self.endpoint.id(),
            *id,
            task_id,
        );
        evidence.provider = Some(task.provider);
        evidence.share = Some(share.name.clone());
        evidence.repo = repo;
        evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
        // Checked when the task was admitted.
        evidence.context =
            crate::evidence::context_uses(&task.prompt, &task.context).unwrap_or_default();
        evidence
            .context
            .extend(crate::evidence::marked_use(&task.prompt, &task.m365).unwrap_or_default());
        // The knowledge its memory gave it, by hash: with Microsoft 365 labels, in the signed
        // record, so its requester marks what it does with the result; without, only in the
        // output's summary, which requesters from before work context verify as before.
        let (labeled, plain): (Vec<_>, Vec<_>) = recall
            .used
            .iter()
            .cloned()
            .partition(|used| !used.labels.is_empty());
        evidence.context.extend(labeled);
        evidence.attempts = used;
        evidence.record_step_checks(results, left_to_ci);
        evidence.left_to_ci_warning = left_to_ci_warning;
        evidence.perf = perf_reports;
        evidence.not_affected = not_affected;
        evidence.fallback = fallback.clone();
        // The agent it worked as: its own release, else what its requester asked for.
        evidence.agent = pinned
            .as_ref()
            .map(|p| p.label())
            .or_else(|| task.agent.clone().filter(|a| a.len() <= 140));
        // And the release it was pinned to, with where it came from, when it is the one it
        // worked as: on a deployed agent, its own verified release.
        evidence.release = match &pinned {
            Some(pinned) => (task.release.as_ref())
                .filter(|asked| pinned.refuses(asked).is_none())
                .map(|_| pinned.release.clone()),
            None => task
                .release
                .clone()
                .filter(|r| evidence.agent.as_deref() == Some(r.label().as_str())),
        };
        let mut patch = None;
        if let Some(wt) = &worktree {
            self.send_progress(
                id,
                task_id,
                Progress::new(Phase::Committing, "committing the work"),
            );
            let message = if stopped.is_some() {
                unfinished_message(task, task_id, from, &self.name, "the task stopped")
            } else {
                commit_message(
                    task,
                    task_id,
                    from,
                    &self.name,
                    prompt.provider,
                    model.as_deref(),
                )
            };
            match wt.commit(&message).await {
                Ok((mut commit, text)) => {
                    if stopped.is_some() {
                        output += &unfinished_location(&commit);
                    }
                    if let Some(note) = wt.folded_note() {
                        output = format!("{}\n\n{note}", output.trim_end());
                    }
                    if !deps {
                        match wt.missing_cargo_lock_update(&commit).await {
                            Ok(true) => {
                                output += "\n\n";
                                output += crate::cargo_deps::MISSING_UPDATE;
                            }
                            Ok(false) => {}
                            Err(error) => eprintln!(
                                "{}: could not compare Cargo manifests for task {task_id}: {error:#}",
                                self.name
                            ),
                        }
                    }
                    // It says when earlier work was merged onto the repository.
                    commit.merged = applied.merged.then_some(crate::evidence::Merged {
                        conflicts: applied.conflicts,
                    });
                    if let Some(sha) = &commit.commit {
                        let short: String = sha.chars().take(12).collect();
                        let files = commit.files.len();
                        let text = format!(
                            "committed {short} on {} ({files} file{})",
                            commit.branch,
                            if files == 1 { "" } else { "s" }
                        );
                        self.log_event(id, task_id, EventKind::Commit, Some(true), &text);
                    }
                    evidence.git = Some(commit);
                    patch = text;
                }
                Err(e) if stopped.is_some() => {
                    output += &format!("\n\nCouldn't commit the kept work: {e:#}");
                }
                Err(e) => return Err(e),
            }
        }
        // A pull request description in the report ends where its words do (#4643).
        output = crate::pulls::body::set_apart(output, reported);
        // Results leave this machine: secrets the model or a check printed stay here.
        output = crate::redact::redact_with_note(&output, &self.name);
        let answer = answer.and_then(|(before, answer)| answer_range(&output, &before, &answer));
        // The model is named in the signed output, with its reasoning effort and context
        // window, so the record vouches for them too (older requesters verify it as
        // before: it is part of the output's hash).
        let window_used = crate::models::ContextUsed::with_refused(window_used, refused_window);
        let mut summary = model
            .as_deref()
            .map(|m| {
                format!(
                    "**Model** `{m}` ({}){}{}\n",
                    fallback.as_ref().map_or(task.provider, |f| f.to.provider),
                    effort
                        .as_deref()
                        .map(|e| format!(", {e} reasoning"))
                        .unwrap_or_default(),
                    window_used
                        .as_ref()
                        .and_then(crate::models::ContextUsed::describe)
                        .map(|w| format!(", {w}"))
                        .unwrap_or_default()
                )
            })
            .unwrap_or_default();
        summary += &evidence.summary_deferring(defer_to_ci);
        for used in &plain {
            summary += &crate::evidence::context_line(&self.name, used);
        }
        // The skill its owner saved for the folder, by its hash, when the task followed it.
        if let Some(skill) = folder_skill {
            summary += &skill.summary_line(&share.name);
        }
        // The repository's skills, by their hashes, and those left out with why.
        if let Some(applied) = &repository_skills {
            summary += &applied.summary;
        }
        // Last, the Microsoft 365 changes its model made, each signed off by the owner.
        summary += &changes_made(&workiq_sessions);
        if !summary.is_empty() {
            output = format!("{}\n\n---\n{summary}", output.trim_end());
        }
        let evidence = evidence.sign(&output, self.endpoint.secret_key());
        // The signed record stays with the commit, so a pull request from the branch
        // can carry it. Best effort: the requester has the record either way.
        if stopped.is_none()
            && let (Some(wt), Some(commit)) = (
                &worktree,
                evidence.git.as_ref().and_then(|g| g.commit.as_deref()),
            )
            && let Ok(record) = serde_json::to_string(&evidence)
        {
            let _ = wt.note(commit, &record).await;
        }
        if let Some(failed) = &mut failed_sign_ins {
            failed.only = stopped.is_some() && only_signed_out;
        }
        Ok(Served {
            ok: stopped.is_none() && evidence.checks.iter().all(|r| !r.blocks(defer_to_ci)),
            output,
            evidence,
            patch,
            stopped: stopped.map(|why| clean_stop_reason(&why)),
            // Results name the model with its effort and context window: every version
            // shows it as it is.
            model: crate::models::shown_model(model, effort.as_deref(), window_used.as_ref()),
            fallback,
            failed_sign_ins,
            usage,
            timing: timings.finish(),
            answer,
        })
    }

    /// Whether a model run its provider stopped at its time limit was still at work: its
    /// model's last event came within [`STILL_WORKING`] of the stop, or it changed files in
    /// `worktree`.
    async fn still_at_work(
        &self,
        task_id: u64,
        worktree: Option<&Worktree>,
        activity: Option<&ActivityReporter>,
    ) -> bool {
        if activity.is_some_and(|a| a.active_within(STILL_WORKING)) {
            return true;
        }
        let Some(wt) = worktree else {
            return false;
        };
        match wt.has_changes().await {
            Ok(changed) => changed,
            Err(error) => {
                eprintln!(
                    "{}: could not tell whether task {task_id}'s model changed files: {error:#}",
                    self.name
                );
                false
            }
        }
    }

    async fn resume_after_stop(
        &self,
        task_id: u64,
        asked: &str,
        why: &str,
        worktree: Option<&Worktree>,
        activity: Option<&ActivityReporter>,
    ) -> String {
        let changes = if let Some(wt) = worktree {
            match wt.diff_stat().await {
                Ok(stat) => Some(stat),
                Err(error) => {
                    eprintln!(
                        "{}: could not summarize the worktree for task {task_id}: {error:#}",
                        self.name
                    );
                    None
                }
            }
        } else {
            None
        };
        let (checks, notes) = activity.map_or_else(Default::default, ActivityReporter::handoff);
        crate::evidence::resume_prompt(asked, why, changes.as_deref(), &checks, &notes)
    }
}

/// What a stopped task's worktree handed on in `left` as it went.
fn left_work(left: &Handover) -> LeftWork {
    if left.undid() {
        return LeftWork::Undone;
    }
    if left.committed_nothing() {
        return LeftWork::Nothing;
    }
    let too_large = left.size().is_some_and(|size| size > MAX_PATCH_BYTES);
    LeftWork::answered(left.take(), too_large)
}

/// What a step's progress says once attempt `used` of `attempts` started over for `why`: it is
/// no new try.
pub(super) fn started_over(why: &str, (used, attempts): (u32, u32)) -> String {
    match attempts {
        1 => format!("{why}; the model goes on in a new session"),
        n => format!("{why}; attempt {used} of {n} goes on in a new session"),
    }
}

pub(super) fn with_task_notes(mut output: String, notes: &[String]) -> String {
    for note in notes {
        output.truncate(output.trim_end().len());
        output += "\n\n";
        output += note;
    }
    output
}

/// Where in `output`, with its secrets removed, its model's `answer` is, which `before` came
/// before (#4569): None if it can't be told, and the requester then finds it by itself.
fn answer_range(output: &str, before: &str, answer: &str) -> Option<std::ops::Range<usize>> {
    let start = crate::redact::redact(before).0.len().min(output.len());
    let answer = crate::redact::redact(answer).0;
    output
        .get(start..)?
        .starts_with(&answer)
        .then(|| start..start + answer.len())
}

/// Refuses a task that only reads ([`LlmTask::read_only`]) that carries what reading can't
/// have: another kind of step, MCP servers, checks, or earlier work to apply.
fn check_reads_only(task: &LlmTask) -> Result<()> {
    if task.team.is_some()
        || task.pull_request.is_some()
        || task.check_run.is_some()
        || task.lead.is_some()
        || task.question_only
        || !task.mcp.is_empty()
        || !task.checks.is_empty()
        || !task.left_to_ci.is_empty()
        || task.patch.is_some()
        || task.fan_in.is_some()
        || task.taken_up.is_some()
    {
        bail!(
            "a task that only reads has its model read its folder: no MCP server, checks or \
             earlier work"
        );
    }
    Ok(())
}

/// Whether check changed of `task`, whose work goes to a pull request when `defer_to_ci`,
/// leaves a selection too large for this worker to that pull request's CI (#2790), both the
/// runtime's and the checks tool's: where that CI runs the folder's tests in `dir`
/// ([`ci_runs_tests`]) and the requester knows such a record
/// ([`crate::llm::LlmTask::timeouts_to_ci`]). For other requesters it runs its selection as
/// before, so it is never signed as passed without running its tests.
fn pull_request_ci(task: &LlmTask, defer_to_ci: bool, share: &Share, dir: &Path) -> bool {
    defer_to_ci && task.timeouts_to_ci && ci_runs_tests(share, dir, &task.left_to_ci)
}

/// Leaves check changed's `result` to the pull request's CI when it timed out after the model
/// finished (#2790), where that CI runs the folder's tests (`pull_request_ci`) and the step's
/// requester leaves such timeouts to it (`timeouts_to_ci`, see
/// [`crate::llm::LlmTask::timeouts_to_ci`]). Elsewhere a timeout stops the step as before.
fn changed_timeout(result: &mut CheckResult, pull_request_ci: bool, timeouts_to_ci: bool) {
    if pull_request_ci && timeouts_to_ci {
        result.leave_timeout_to_ci();
    }
}

/// A check changed left to the pull request's CI ([`changed_left_to_ci`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ChangedLeftToCi {
    /// Why it left its tests to that CI, with `unmapped` if there is one, for the step's result.
    pub(super) why: String,
    /// Its warning of tests no Cargo target is known to hold
    /// ([`crate::changed_tests::unmapped_note`]).
    unmapped: Option<String>,
}

/// Moves the check changed of `results` that left its selection to the pull request's CI
/// ([`crate::changed_tests::choose`], #2790) to the checks left to that CI, `left`: it ran no
/// test, so it is no pass, and that CI is the step's gate. None if no such check is there.
pub(super) fn changed_left_to_ci(
    results: &mut Vec<CheckResult>,
    left: &mut Vec<String>,
) -> Option<ChangedLeftToCi> {
    let at = results
        .iter()
        .position(|r| changed_ran_no_test(r).is_some())?;
    let result = results.remove(at);
    let mut why = format!("Check changed: {}", changed_ran_no_test(&result)?);
    let unmapped = crate::changed_tests::unmapped_note(&result).map(str::to_owned);
    if let Some(note) = &unmapped {
        why += &format!(" {note}");
    }
    if !left.contains(&result.name) {
        left.push(result.name);
    }
    Some(ChangedLeftToCi { why, unmapped })
}

/// Why check changed `r` passed without running a test: the line saying it left its selection
/// to the pull request's CI ([`crate::changed_tests::LEFT_TO_CI`], #2790). None for any other
/// result.
fn changed_ran_no_test(r: &CheckResult) -> Option<String> {
    if r.name != crate::spec::CHANGED || !r.passed {
        return None;
    }
    (r.output.lines())
        .find(|line| line.starts_with(crate::changed_tests::LEFT_TO_CI))
        .map(str::to_owned)
}

/// The checks of `results` that ran on a fan-in's joined work (#2974), by name, and whether
/// each passed: not a check changed that left its tests to the pull request's CI and ran none
/// ([`changed_ran_no_test`]).
fn joined_checks(results: &[CheckResult]) -> Vec<(String, bool)> {
    (results.iter())
        .filter(|r| changed_ran_no_test(r).is_none())
        .map(|r| (r.name.clone(), r.passed))
        .collect()
}

/// The model and reasoning effort a fan-in's attempt after failed checks runs on (#2974), as
/// this worker's `choice` for its provider allows: the plan's code model and effort `join`
/// names, else the worker's default; and what its result says of the model, which names the
/// worker's default as such, never as the plan's code model.
fn join_route(
    choice: &crate::models::ModelChoice,
    join: &crate::llm::JoinRetry,
) -> Result<(Option<String>, Option<String>, String)> {
    let named = choice.pick(join.model.as_deref());
    let allowed = named.is_ok();
    let model = named.or_else(|_| choice.pick(None))?;
    let effort =
        (choice.pick_effort(join.effort.as_deref())).or_else(|_| choice.pick_effort(None))?;
    let shown = model.as_deref().unwrap_or("its provider's default");
    let on = match join.model.as_deref().filter(|m| !m.trim().is_empty()) {
        Some(_) if allowed => format!(", on the plan's code model ({shown})"),
        Some(code) => format!(
            ", on this worker's default model ({shown}): its owner doesn't allow the plan's code \
             model ({code})"
        ),
        None => format!(", on this worker's default model ({shown}): the plan names no code model"),
    };
    Ok((model, effort, on))
}

/// How an attempt's checks end it.
#[derive(Debug, PartialEq, Eq)]
enum ChecksEnd {
    /// No check blocks the step: it is done, with a warning for each check left to the pull
    /// request's CI.
    Passed,
    /// Checks that found a problem in the work, by name: another attempt may fix them.
    Failed(Vec<String>),
    /// The machine couldn't finish a check that blocks the step, and none found a problem:
    /// why. The work goes back so a squad can finish it elsewhere.
    Stopped(String),
}

/// How checks `results` end their attempt, on a step whose checks that don't block it are left
/// to the pull request's CI (`defer_to_ci`, see [`CheckResult::blocks`]).
fn checks_end(results: &[CheckResult], defer_to_ci: bool) -> ChecksEnd {
    let blocking = || results.iter().filter(|r| r.blocks(defer_to_ci));
    let failed: Vec<String> = blocking()
        .filter(|r| r.stop_reason().is_none())
        .map(|r| r.name.clone())
        .collect();
    if !failed.is_empty() {
        return ChecksEnd::Failed(failed);
    }
    match blocking().find_map(CheckResult::stop_reason) {
        Some(why) => ChecksEnd::Stopped(why),
        None => ChecksEnd::Passed,
    }
}

/// The section a task's result ends with for the Microsoft 365 changes its Work IQ sessions
/// made (see [`crate::workiq::changes::made_section`]); empty when they made none.
fn changes_made(sessions: &[crate::workiq::gateway::SessionGuard]) -> String {
    let made: Vec<String> = sessions.iter().flat_map(|s| s.changes()).collect();
    crate::workiq::changes::made_section(&made)
}

/// Commits what is left of `task`'s work in `wt` when the task fails before it is done (`why`),
/// so it can be looked at or gone on from: where it is, for the task's result (empty if
/// nothing was left). `name` is the agent's.
async fn keep_unfinished_work(
    wt: &Worktree,
    task: &LlmTask,
    task_id: u64,
    from: &str,
    name: &str,
    why: &str,
) -> String {
    let message = unfinished_message(task, task_id, from, name, why);
    match wt.commit(&message).await {
        Ok((record, _)) => match wt.folded_note() {
            Some(note) => format!("{}\n\n{note}", unfinished_location(&record)),
            None => unfinished_location(&record),
        },
        Err(_) => String::new(),
    }
}

/// The message of the commit of `task`'s finished work, done by agent `name` for `from` with
/// `provider`'s `model`. Check `hooks` gives it to the repository's commit-msg hooks.
fn commit_message(
    task: &LlmTask,
    task_id: u64,
    from: &str,
    name: &str,
    provider: Provider,
    model: Option<&str>,
) -> String {
    let (subject, own) = commit_subject(task);
    let mut message = subject;
    if let Some(own) = own {
        message += &format!("\n\n{own}");
    }
    message += &format!("\n\nTask {task_id} from {from}, done by {name} with Proofkin.");
    // The issues it is for (checked: they come from the peer), as trailers a pull request from
    // the branch closes them by; then the AI agent and the model that made the change (#1208).
    let mut trailers: Vec<String> = task
        .issues
        .iter()
        .filter(|r| crate::tracker::valid_ref(r))
        .take(20)
        .map(|r| format!("Refs: {r}"))
        .collect();
    trailers.extend(authorship::ai_trailers(provider, model));
    authorship::with_trailers(&message, &trailers)
}

fn unfinished_message(task: &LlmTask, task_id: u64, from: &str, name: &str, why: &str) -> String {
    let (subject, own) = commit_subject(task);
    let message = format!(
        "{subject}{UNFINISHED}\n\n{}Task {task_id} from {from}: {why}. Kept by {name} with \
         Proofkin.",
        own.map(|o| format!("{o}\n\n")).unwrap_or_default()
    );
    authorship::with_trailers(&message, &[authorship::co_author(task.provider)])
}

fn unfinished_location(record: &GitCommit) -> String {
    if let Some(commit) = &record.commit {
        return format!(
            " (what it changed is on branch {}, commit {})",
            record.branch,
            commit.chars().take(12).collect::<String>()
        );
    }
    String::new()
}

pub(super) fn clean_stop_reason(why: &str) -> String {
    let why = crate::redact::redact(why).0;
    crate::runs::one_line(&why)
        .chars()
        .filter(|c| !c.is_control())
        .take(500)
        .collect()
}

/// The subject of the commit of `task`'s work, and the line under it, if any: the title of
/// the issue it works on with its own title under it, else its own title (else its first
/// line's).
fn commit_subject(task: &LlmTask) -> (String, Option<String>) {
    let first = task.prompt.lines().next().unwrap_or_default();
    let own = task
        .title
        .as_deref()
        .map(crate::llm::title_of)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| crate::llm::title_of(first));
    match task
        .subject
        .as_deref()
        .map(crate::llm::title_of)
        .filter(|s| !s.is_empty() && *s != own)
    {
        Some(subject) => (subject, Some(own).filter(|o| !o.is_empty())),
        None => (own, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_says_where_its_models_answer_is_once_secrets_are_removed() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let before = format!("A first try with {token}\n\nAttempt 2 of 2\n\n");
        let answer = format!("It used {token}.\nNOT DONE: no access");
        let sent = |answer: &str| {
            let output = with_task_notes(format!("{before}{answer}"), &["A note".to_owned()]);
            crate::redact::redact_with_note(&output, "w1")
        };
        let output = sent(&answer);
        let at = answer_range(&output, &before, &answer).unwrap();
        assert_eq!(output[at], crate::redact::redact(&answer).0);
        // An empty answer after an earlier attempt's is still empty, not that attempt's.
        let output = sent("");
        assert!(answer_range(&output, &before, "").unwrap().is_empty());
        assert_eq!(answer_range("Something else", "", &answer), None);
    }
    use crate::Ran;
    use crate::protocol::Message;

    const WHY: &str = "no activity for 25 min: the model session stopped answering";

    /// A model whose first `silent` runs each change a file and then send no more events. It
    /// keeps each run's prompt and what the file held when it started.
    struct FallsSilent {
        silent: usize,
        fell: tokio::sync::Notify,
        seen: std::sync::Mutex<Vec<(String, String)>>,
        /// Held by the session that runs.
        folder: tokio::sync::Mutex<()>,
    }

    #[async_trait::async_trait]
    impl Executor for FallsSilent {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            unreachable!("a step's runs report their activity")
        }

        async fn execute_with_activity(
            &self,
            task: &LlmTask,
            ctx: &TaskContext,
            activity: Option<&ActivityReporter>,
        ) -> Result<Ran> {
            let _alone = self
                .folder
                .try_lock()
                .expect("no other session is in the folder");
            let file = ctx.workspace.join("a.txt");
            let held = std::fs::read_to_string(&file)?;
            let run = {
                let mut seen = self.seen.lock().unwrap();
                seen.push((task.prompt.clone(), held.clone()));
                seen.len()
            };
            std::fs::write(&file, format!("{held}run {run}\n"))?;
            activity.unwrap().record(None, |summary| summary.edits += 1);
            if run <= self.silent {
                self.fell.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(Ran::new("done", None))
        }
    }

    /// A peer that runs `model` for a boss in its folder `app`, which is `repo`: the boss, and
    /// what the peer sends it.
    async fn worker_of(
        model: Arc<dyn Executor>,
        repo: &Path,
        data: &Path,
        worktrees: &Path,
    ) -> (
        Agent,
        EndpointId,
        tokio::sync::mpsc::UnboundedReceiver<Message>,
    ) {
        let boss = iroh::SecretKey::generate().public();
        let mut config = crate::agent::tests::local_peer("worker");
        config.executor = Some(model);
        config.worktrees_dir = worktrees.to_owned();
        config.shares = crate::shares::ShareStore::with_data(data.to_owned());
        config
            .shares
            .add_with("app", repo, Access::Full, BTreeMap::new(), true)
            .unwrap();
        let mut entry = crate::agent::tests::grant("boss", boss, "app");
        entry.access = Access::Full;
        config.trust.allow(entry);
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let sent = crate::agent::connections::tests::connected_peer(&agent, boss, 1);
        (agent, boss, sent)
    }

    fn step(prompt: &str, attempts: u32) -> LlmTask {
        let mut task = LlmTask::new(Provider::Copilot, prompt);
        task.share = Some("app".to_owned());
        task.attempts = Some(attempts);
        task
    }

    /// Serves a step of three attempts whose first `silent` fall silent: how it went, its
    /// progress, and what each of its runs got.
    async fn serve_a_silent_step(silent: usize) -> (Served, Vec<Progress>, Vec<(String, String)>) {
        let repo = crate::worktree::tests::repo().await;
        let (data, worktrees) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let model = Arc::new(FallsSilent {
            silent,
            fell: tokio::sync::Notify::new(),
            seen: std::sync::Mutex::default(),
            folder: tokio::sync::Mutex::new(()),
        });
        let (agent, boss, mut sent) =
            worker_of(model.clone(), repo.path(), data.path(), worktrees.path()).await;
        let task = step("change a.txt", 3);
        let (_cancel, cancelled) = oneshot::channel();
        let serving = agent
            .inner
            .serve_task(&boss, "boss", 7, task, None, cancelled);
        let clock = async {
            for _ in 0..silent {
                model.fell.notified().await;
                crate::llm::tests::pass_the_silence_limit().await;
            }
        };
        let ((served, ..), ()) = tokio::join!(serving, clock);
        let progress = std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| match message {
                Message::TaskProgress { progress, .. } => Some(progress),
                _ => None,
            })
            .collect();
        agent.shutdown().await;
        let seen = model.seen.lock().unwrap().clone();
        (served.unwrap(), progress, seen)
    }

    /// #4360: a step's attempt ends once its model was silent for 25 minutes, its session
    /// gone, and the next starts from its work with the reason on the card. Meanwhile the
    /// step's progress says how long the model has been silent.
    #[tokio::test]
    async fn a_step_whose_model_falls_silent_goes_on_in_its_next_attempt_and_says_why() {
        let (served, progress, seen) = serve_a_silent_step(1).await;
        assert!(served.ok, "{:?}", served.stopped);
        assert_eq!(served.stopped, None);
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert_eq!(
            seen[1].1, "one\nrun 1\n",
            "the first attempt's work was kept"
        );
        assert!(seen[1].0.contains(WHY), "{}", seen[1].0);
        let card = format!("{WHY}; attempt 2 of 3 starts");
        assert!(
            progress.iter().any(|sent| sent.text == card),
            "{progress:?}"
        );
        let longest = progress
            .iter()
            .filter_map(|sent| sent.activity.as_ref()?.silent_secs)
            .max();
        assert!(longest.is_some_and(|secs| secs > 20 * 60), "{longest:?}");
    }

    /// #4360: with no attempt left, a step whose model fell silent fails with the same reason
    /// and promises no other.
    #[tokio::test]
    async fn a_step_whose_model_falls_silent_on_its_last_attempt_fails_with_the_reason() {
        let (served, progress, seen) = serve_a_silent_step(3).await;
        assert!(!served.ok);
        assert_eq!(served.stopped.as_deref(), Some(WHY));
        assert_eq!(seen.len(), 3, "{seen:?}");
        let mut cards: Vec<_> = progress
            .iter()
            .map(|sent| sent.text.as_str())
            .filter(|text| text.contains(WHY))
            .collect();
        cards.dedup();
        assert_eq!(
            cards,
            [2, 3].map(|next| format!("{WHY}; attempt {next} of 3 starts"))
        );
    }

    /// A model that waits on a build in each run. Of a step that "freezes", the first `freezes`
    /// sessions answer no probe and never end. Every other session answers.
    struct Freezes {
        freezes: usize,
        /// A permit for each session that came to rest.
        rests: tokio::sync::Semaphore,
        /// Closed once the sessions that answer may finish.
        build: tokio::sync::Semaphore,
        prompts: std::sync::Mutex<Vec<String>>,
    }

    impl Freezes {
        fn new(freezes: usize) -> Arc<Self> {
            Arc::new(Self {
                freezes,
                rests: tokio::sync::Semaphore::new(0),
                build: tokio::sync::Semaphore::new(0),
                prompts: std::sync::Mutex::default(),
            })
        }

        async fn at_rest(&self, sessions: u32) {
            self.rests.acquire_many(sessions).await.unwrap().forget();
        }

        /// The prompts of the runs of the step that `kind`.
        fn prompts_of(&self, kind: &str) -> Vec<String> {
            let prompts = self.prompts.lock().unwrap();
            let of_kind = prompts.iter().filter(|prompt| prompt.contains(kind));
            of_kind.cloned().collect()
        }
    }

    #[async_trait::async_trait]
    impl Executor for Freezes {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            unreachable!("a step's runs report their activity")
        }

        async fn execute_with_activity(
            &self,
            task: &LlmTask,
            _: &TaskContext,
            activity: Option<&ActivityReporter>,
        ) -> Result<Ran> {
            self.prompts.lock().unwrap().push(task.prompt.clone());
            let run = self.prompts_of("this step freezes").len();
            let frozen = task.prompt.contains("this step freezes") && run <= self.freezes;
            let activity = activity.unwrap();
            let _probed = activity.probed_by(move || async move { !frozen });
            if frozen {
                self.rests.add_permits(1);
                std::future::pending::<()>().await;
            }
            activity.call_started("build", crate::llm::CallTimeout::Unlimited);
            self.rests.add_permits(1);
            let _closed = self.build.acquire().await;
            Ok(Ran::new("done", None))
        }
    }

    /// #4360: of two steps running as the machine sleeps, the one whose session answers goes
    /// on, and the other starts its attempt over without using a try, its card saying why. A
    /// second freeze in that attempt uses one, found by a probe or by the silence limit.
    #[tokio::test]
    async fn after_a_sleep_only_the_step_whose_session_froze_starts_over_and_once_without_a_try() {
        const HOUR: Duration = Duration::from_secs(60 * 60);
        const ASLEEP: &str = "the machine slept and the model session didn't answer";
        for sleeps_again in [true, false] {
            let repo = crate::worktree::tests::repo().await;
            let (data, worktrees) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let model = Freezes::new(2);
            let (agent, boss, mut sent) =
                worker_of(model.clone(), repo.path(), data.path(), worktrees.path()).await;
            let (_cancel, cancelled) = oneshot::channel();
            let task = step("this step answers", 3);
            let answers = agent
                .inner
                .serve_task(&boss, "boss", 7, task, None, cancelled);
            let (_cancel, cancelled) = oneshot::channel();
            let task = step("this step freezes", 3);
            let freezes = agent
                .inner
                .serve_task(&boss, "boss", 8, task, None, cancelled);
            let clock = async {
                model.at_rest(2).await;
                crate::llm::tests::sleep_through(7 * HOUR).await;
                model.at_rest(1).await;
                if sleeps_again {
                    crate::llm::tests::sleep_through(2 * HOUR).await;
                } else {
                    crate::llm::tests::pass_the_silence_limit().await;
                }
                model.at_rest(1).await;
                model.build.close();
            };
            let ((answers, ..), (freezes, ..), ()) = tokio::join!(answers, freezes, clock);
            let mut progress: BTreeMap<u64, Vec<Progress>> = BTreeMap::new();
            while let Ok(message) = sent.try_recv() {
                if let Message::TaskProgress {
                    task_id,
                    progress: sent,
                } = message
                {
                    progress.entry(task_id).or_default().push(sent);
                }
            }
            agent.shutdown().await;

            let (answers, freezes) = (answers.unwrap(), freezes.unwrap());
            assert!(answers.ok && freezes.ok, "{:?}", freezes.stopped);
            assert_eq!(answers.evidence.attempts, 1);
            assert_eq!(freezes.evidence.attempts, 2);
            assert_eq!(model.prompts_of("this step answers").len(), 1);
            let prompts = model.prompts_of("this step freezes");
            assert_eq!(prompts.len(), 3);
            assert!(prompts[1].contains(ASLEEP), "{}", prompts[1]);

            let cards = |id: u64| {
                let mut cards: Vec<_> = progress[&id]
                    .iter()
                    .map(|sent| sent.text.as_str())
                    .filter(|text| text.contains("new session") || text.contains("starts"))
                    .collect();
                cards.dedup();
                cards
            };
            let second = if sleeps_again { ASLEEP } else { WHY };
            assert_eq!(cards(7), Vec::<&str>::new());
            assert_eq!(
                cards(8),
                [
                    format!("{ASLEEP}; attempt 1 of 3 goes on in a new session"),
                    format!("{second}; attempt 2 of 3 starts"),
                ]
            );
            let over = progress[&8]
                .iter()
                .find(|sent| sent.text.contains("new session"))
                .unwrap();
            assert_eq!(over.attempt, Some(1));
            let slept = over.activity.as_ref().unwrap().slept_secs.unwrap();
            let off = Duration::from_secs(slept).abs_diff(7 * HOUR);
            assert!(off <= 2 * crate::awake::TICK, "{slept}");
        }
    }

    /// #4360: a freeze in a sleep doesn't fail a step that has a single attempt.
    #[tokio::test]
    async fn a_step_with_one_attempt_goes_on_after_its_session_froze_in_a_sleep() {
        let repo = crate::worktree::tests::repo().await;
        let (data, worktrees) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let model = Freezes::new(1);
        let (agent, boss, _sent) =
            worker_of(model.clone(), repo.path(), data.path(), worktrees.path()).await;
        let (_cancel, cancelled) = oneshot::channel();
        let task = step("this step freezes", 1);
        let serving = agent
            .inner
            .serve_task(&boss, "boss", 7, task, None, cancelled);
        let clock = async {
            model.at_rest(1).await;
            crate::llm::tests::sleep_through(Duration::from_secs(60 * 60)).await;
            model.at_rest(1).await;
            model.build.close();
        };
        let ((served, ..), ()) = tokio::join!(serving, clock);
        agent.shutdown().await;
        let served = served.unwrap();
        assert!(served.ok, "{:?}", served.stopped);
        assert_eq!(served.evidence.attempts, 1);
    }

    /// A model whose session needs a while to stop once its run is dropped.
    struct StopsLate {
        started: tokio::sync::Notify,
        stopped: Arc<std::sync::atomic::AtomicBool>,
    }

    struct StopLate(ActivityReporter, Arc<std::sync::atomic::AtomicBool>);

    impl Drop for StopLate {
        fn drop(&mut self) {
            let stopped = self.1.clone();
            self.0.stopping(tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                stopped.store(true, std::sync::atomic::Ordering::SeqCst);
            }));
        }
    }

    #[async_trait::async_trait]
    impl Executor for StopsLate {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            unreachable!("a step's runs report their activity")
        }

        async fn execute_with_activity(
            &self,
            _: &LlmTask,
            _: &TaskContext,
            activity: Option<&ActivityReporter>,
        ) -> Result<Ran> {
            let _session = StopLate(activity.unwrap().clone(), self.stopped.clone());
            self.started.notify_one();
            std::future::pending().await
        }
    }

    /// #4360: a step its requester cancels answers only once its model's session stopped, as
    /// its requester may then send it here again.
    #[tokio::test]
    async fn a_cancelled_step_answers_only_once_its_models_session_stopped() {
        let repo = crate::worktree::tests::repo().await;
        let (data, worktrees) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let model = Arc::new(StopsLate {
            started: tokio::sync::Notify::new(),
            stopped: Arc::default(),
        });
        let (agent, boss, _sent) =
            worker_of(model.clone(), repo.path(), data.path(), worktrees.path()).await;
        let slot = agent.try_work_in_progress().unwrap();
        let served = crate::agent::ServedTask {
            cancel: None,
            plan_step: true,
            repair: false,
            label: None,
            awaiting_replay: None,
            named: None,
            branch: None,
            sessions: Default::default(),
            work: crate::agent::peer_upgrade::WorkSlot::new(slot),
            checks_tool: None,
            opening_warning: None,
            conflicts: None,
            patch_refused: None,
            withdrawn: false,
            log: None,
            reporter: Default::default(),
            time_left: None,
        };
        let inner = &agent.inner;
        inner
            .served
            .lock()
            .unwrap()
            .running
            .insert((boss, 7), served);
        let (cancel, cancelled) = oneshot::channel();
        let serving = async {
            let task = step("change a.txt", 1);
            let served = inner
                .serve_task(&boss, "boss", 7, task, None, cancelled)
                .await;
            let stopped = model.stopped.load(std::sync::atomic::Ordering::SeqCst);
            (served.0, stopped)
        };
        let asked = async {
            model.started.notified().await;
            assert!(cancel.send(TaskStop::Requested).is_ok());
        };
        let ((served, stopped), ()) = tokio::join!(serving, asked);
        assert!(stopped, "it answered while its session was still stopping");
        let error = served.err().unwrap().to_string();
        assert!(error.contains("cancelled by boss"), "{error}");
        inner.served.lock().unwrap().running.clear();
        agent.shutdown().await;
    }

    /// #4360: a sleep while the runtime runs a step's checks counts too, and is reported at
    /// once on the step's card.
    #[tokio::test]
    async fn a_sleep_during_a_steps_checks_adds_to_its_time_asleep() {
        let (agent, _events) = Agent::bind(crate::agent::tests::local_peer("worker"))
            .await
            .unwrap();
        let boss = iroh::SecretKey::generate().public();
        let mut sent = crate::agent::connections::tests::connected_peer(&agent, boss, 1);
        let reporter = ActivityReporter::default();
        reporter.add_sleep(Duration::from_secs(100));
        let slot = agent.try_work_in_progress().unwrap();
        let served = crate::agent::ServedTask {
            cancel: None,
            plan_step: true,
            repair: false,
            label: None,
            awaiting_replay: None,
            named: None,
            branch: None,
            sessions: Default::default(),
            work: crate::agent::peer_upgrade::WorkSlot::new(slot),
            checks_tool: None,
            opening_warning: None,
            conflicts: None,
            patch_refused: None,
            withdrawn: false,
            log: None,
            reporter: Default::default(),
            time_left: None,
        };
        let inner = &agent.inner;
        inner
            .served
            .lock()
            .unwrap()
            .running
            .insert((boss, 7), served);
        inner.report_sleeps_to(&boss, 7, Some(reporter));
        let checking = Progress::new(Phase::Checking, "running check test");
        inner.send_progress(&boss, 7, checking);
        tokio::select! {
            never = inner.count_sleeps(&boss, 7) => match never {},
            () = async {
                tokio::task::yield_now().await;
                crate::llm::tests::sleep_through(Duration::from_secs(1000)).await;
            } => {}
        }
        let last = std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| match message {
                Message::TaskProgress { progress, .. } => Some(progress),
                _ => None,
            })
            .last()
            .unwrap();
        assert_eq!(last.text, "running check test");
        let slept = last.activity.unwrap().slept_secs.unwrap();
        assert!((1085..=1100).contains(&slept), "{slept}");
        inner.served.lock().unwrap().running.clear();
        agent.shutdown().await;
    }

    /// #4360: a pull request step runs no model and no check while it waits between its
    /// rounds, and says a sleep then too, in a total of its own: not again what its last
    /// round's attempt slept.
    #[tokio::test]
    async fn a_sleep_between_a_pull_request_steps_rounds_is_reported_too() {
        let (agent, _events) = Agent::bind(crate::agent::tests::local_peer("worker"))
            .await
            .unwrap();
        let boss = iroh::SecretKey::generate().public();
        let mut sent = crate::agent::connections::tests::connected_peer(&agent, boss, 1);
        let round = ActivityReporter::default();
        round.add_sleep(Duration::from_secs(5000));
        let slot = agent.try_work_in_progress().unwrap();
        let served = crate::agent::ServedTask {
            cancel: None,
            plan_step: true,
            repair: false,
            label: None,
            awaiting_replay: None,
            named: None,
            branch: None,
            sessions: Default::default(),
            work: crate::agent::peer_upgrade::WorkSlot::new(slot),
            checks_tool: None,
            opening_warning: None,
            conflicts: None,
            patch_refused: None,
            withdrawn: false,
            log: None,
            reporter: round,
            time_left: None,
        };
        let inner = &agent.inner;
        inner
            .served
            .lock()
            .unwrap()
            .running
            .insert((boss, 7), served);
        inner.report_sleeps_to(&boss, 7, None);
        let waiting = "waiting for the pull request's checks";
        inner.send_progress(&boss, 7, Progress::new(Phase::Running, waiting));
        tokio::select! {
            never = inner.count_sleeps(&boss, 7) => match never {},
            () = async {
                tokio::task::yield_now().await;
                crate::llm::tests::sleep_through(Duration::from_secs(1000)).await;
            } => {}
        }
        let slept: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| match message {
                Message::TaskProgress { progress, .. } => Some(progress),
                _ => None,
            })
            .filter_map(|said| Some((said.text, said.activity?.slept_secs?)))
            .collect();
        let [(text, secs)] = &slept[..] else {
            panic!("{slept:?}");
        };
        assert_eq!(text, waiting);
        assert!((985..=1000).contains(secs), "{secs}");
        inner.served.lock().unwrap().running.clear();
        agent.shutdown().await;
    }

    /// A running digital worker reads its folders and its allowlist a while after they changed.
    #[tokio::test]
    async fn a_digital_workers_task_gets_only_what_its_saved_folders_and_allowlist_give() {
        use crate::agent::tests::{grant, local_peer};

        let root = tempfile::tempdir().unwrap();
        let desk = root.path().join("desk");
        std::fs::create_dir(&desk).unwrap();
        let owner = crate::profile::Profile::open_in(root.path(), "boss").unwrap();
        owner.save().unwrap();
        let worker = owner.create_digital_worker("worker", None).unwrap();
        worker
            .update_shares(|shares| shares.add("desk", &desk, Access::WorkspaceWrite).map(drop))
            .unwrap();
        let boss = iroh::SecretKey::generate().public();
        worker
            .update_trust(|trust| {
                let mut entry = grant("boss", boss, "desk");
                entry.access = Access::WorkspaceWrite;
                trust.allow(entry);
                Ok(())
            })
            .unwrap();
        let mut config = local_peer("worker");
        config.shares = worker.shares().unwrap();
        config.trust = worker.trust().unwrap();
        config.key_profile = Some(worker.clone());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        let admitted = || {
            let mut run = TaskRun {
                granted: None,
                leftovers: crate::agent::workspace::Leftovers::new(),
                counted: None,
                sessions: None,
                step: None,
                in_quota: None,
                left: Arc::default(),
            };
            let task = LlmTask::new(crate::llm::Provider::Copilot, "edit").in_share("desk");
            let (context, _) = agent.inner.admit_task(&boss, &task, &mut run)?;
            Ok::<_, anyhow::Error>(context.access)
        };
        let set_access = |access| {
            worker
                .update_shares(|shares| {
                    let desk = shares.shares.iter_mut().find(|s| s.name == "desk");
                    desk.unwrap().max_access = access;
                    Ok(())
                })
                .unwrap();
        };
        assert_eq!(admitted().unwrap(), Access::WorkspaceWrite);
        set_access(Access::ReadOnly);
        assert_eq!(admitted().unwrap(), Access::ReadOnly);
        set_access(Access::WorkspaceWrite);
        worker
            .update_trust(|trust| {
                trust.peers[0].shares.clear();
                Ok(())
            })
            .unwrap();
        let refused = admitted().unwrap_err().to_string();
        assert!(refused.contains("has not shared a folder"), "{refused}");
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_step_reuses_fmt_and_clippy_only_on_the_tree_the_tool_checked() {
        use crate::checks_mcp::tests::{call, step_tool};

        // The ignored log counts actual executions without itself changing that tree.
        let repo = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let dir = repo.path();
        std::fs::write(dir.join(".gitignore"), "/calls\n").unwrap();
        std::fs::write(dir.join("tracked"), "work").unwrap();
        let commands = BTreeMap::from([
            ("fmt".to_owned(), "echo fmt >> calls".to_owned()),
            ("clippy".to_owned(), "echo clippy >> calls".to_owned()),
        ]);
        let mut offered = commands.clone();
        let writes = "echo edited >> tracked";
        offered.insert("writes".to_owned(), writes.to_owned());
        let (runs, mut tool) = step_tool(dir, home.path(), offered);
        std::fs::write(dir.join("new file"), "new").unwrap();
        for name in commands.keys() {
            assert_eq!(call(&mut tool, name).await["isError"], false);
        }
        let (agent, _events) = Agent::bind(crate::agent::tests::local_peer("worker"))
            .await
            .unwrap();
        let checks: Vec<_> = commands.iter().map(|(n, c)| (n, Some(c))).collect();
        let id = agent.id();
        let (results, _) = agent
            .inner
            .run_task_checks_with(
                &id,
                1,
                dir,
                &checks,
                (1, 1),
                CHECK_TIMEOUT,
                None,
                None,
                &mut Vec::new(),
                Some(&runs),
                None,
            )
            .await;
        agent.shutdown().await;
        assert_eq!(results.len(), 2);
        let calls = || {
            std::fs::read_to_string(dir.join("calls"))
                .unwrap()
                .lines()
                .count()
        };
        assert_eq!(calls(), 2);
        let key = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(EvidenceKind::Task, "worker", key.public(), id, 1);
        evidence.checks = results;
        let summary = evidence.summary();
        let record = evidence.sign(&summary, &key);
        record.verify_self(&summary).unwrap();
        for check in &record.checks {
            assert!(
                summary.contains(&format!(
                    "`{}`: passed (reused the checks tool's run at ",
                    check.name
                )),
                "{summary}"
            );
            assert!(check.line(false).contains(" UTC on this tree"));
        }
        let verify = StepChecks {
            runs: Some(&runs),
            dir,
            timeout: CHECK_TIMEOUT,
            start: None,
            live: None,
        };
        for (file, name) in [("tracked", "fmt"), ("new file", "clippy")] {
            let path = dir.join(file);
            let old = std::fs::read(&path).unwrap();
            std::fs::write(&path, vec![b'x'; old.len()]).unwrap();
            let fresh = verify.command(name, &commands[name], |_| {}).await;
            assert!(fresh.passed && fresh.reuse_note().is_none());
            std::fs::write(&path, old).unwrap();
        }
        assert_eq!(calls(), 4);
        // Neither endpoint is enough by itself: try first with the post-check
        // contents, then restore the pre-check contents and verify again.
        assert_eq!(call(&mut tool, "writes").await["isError"], false);
        let fresh = verify.command("writes", writes, |_| {}).await;
        assert!(fresh.passed && fresh.reuse_note().is_none());
        let tracked = std::fs::read_to_string(dir.join("tracked")).unwrap();
        assert_eq!(tracked.matches("edited").count(), 2);
        std::fs::write(dir.join("tracked"), "work").unwrap();
        let fresh = verify.command("writes", writes, |_| {}).await;
        assert!(fresh.passed && fresh.reuse_note().is_none());
        assert!(
            std::fs::read_to_string(dir.join("tracked"))
                .unwrap()
                .contains("edited")
        );
    }

    /// Issue #2974: a fan-in's result names only the checks that ran on its joined work. A
    /// `changed` that passed by leaving its whole selection to the pull request's CI ran no
    /// test, so it isn't named as passed; one that ran its tests is.
    #[test]
    fn a_joins_checks_leave_out_a_changed_that_ran_no_test() {
        let why = "left to CI: changed selects 4 of 6 tests; the pull request's CI runs the \
                   tests, so none ran on this worker.";
        let results = [
            check("clippy", Some(0), ""),
            check(crate::spec::CHANGED, Some(0), why),
        ];
        assert_eq!(joined_checks(&results), [("clippy".to_owned(), true)]);
        let ran = [
            check("clippy", Some(1), "error"),
            check(crate::spec::CHANGED, Some(0), "Ran 3 tests."),
        ];
        assert_eq!(
            joined_checks(&ran),
            [("clippy".to_owned(), false), ("changed".to_owned(), true)]
        );
    }

    /// Issue #2974: a fan-in's attempt after failed checks runs on the plan's code model and
    /// effort where this worker's owner allows them, and its result says so. Where the owner
    /// doesn't allow that model, or the plan names none, it runs on the worker's default, and
    /// its result says that it is the worker's default, not the plan's code model.
    #[test]
    fn a_joins_retry_says_when_it_runs_on_the_workers_default_model() {
        let join = |model: Option<&str>| crate::llm::JoinRetry {
            model: model.map(Into::into),
            effort: Some("high".into()),
        };
        let any = crate::models::ModelChoice::default();
        assert_eq!(
            join_route(&any, &join(Some("code-model"))).unwrap(),
            (
                Some("code-model".to_owned()),
                Some("high".to_owned()),
                ", on the plan's code model (code-model)".to_owned()
            )
        );
        let only = crate::models::ModelChoice {
            default: Some("light-model".into()),
            allowed: vec!["light-model".into()],
            efforts: vec!["low".into()],
            ..Default::default()
        };
        assert_eq!(
            join_route(&only, &join(Some("code-model"))).unwrap(),
            (
                Some("light-model".to_owned()),
                Some("low".to_owned()),
                ", on this worker's default model (light-model): its owner doesn't allow the \
                 plan's code model (code-model)"
                    .to_owned()
            )
        );
        assert_eq!(
            join_route(&only, &join(None)).unwrap().2,
            ", on this worker's default model (light-model): the plan names no code model"
        );
    }

    fn check(name: &str, exit_code: Option<i32>, output: &str) -> CheckResult {
        CheckResult {
            name: name.into(),
            command: format!("run {name}"),
            exit_code,
            passed: exit_code == Some(0),
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1_800_000,
            output: output.into(),
            cost: None,
        }
    }

    /// Issue #2790: a `changed` check that times out after the model finished, on a step whose
    /// pull request's CI runs the folder's tests, ends the step done with a signed warning that
    /// leaves the tests to that CI, which the pull request step then signs.
    #[test]
    fn a_changed_check_that_times_out_where_the_pull_requests_ci_runs_the_tests_is_a_warning() {
        let mut changed = check(crate::spec::CHANGED, None, "timed out after 1800s");
        changed_timeout(&mut changed, true, true);
        let results = vec![check("fmt", Some(0), ""), changed];
        assert_eq!(checks_end(&results, true), ChecksEnd::Passed);

        let key = iroh::SecretKey::generate();
        let mut e = Evidence::new(EvidenceKind::Task, "w1", key.public(), key.public(), 1);
        e.attempts = 1;
        e.checks = results;
        let summary = e.summary_deferring(true);
        assert!(
            summary.contains(
                "- ⚠️ `changed`: timed out (no exit code, 1800.0s); it timed out on this worker \
                 after the model finished, and the pull request's CI runs the folder's tests, so \
                 that CI decides\n"
            ),
            "{summary}"
        );
        assert!(crate::pulls::signs_merged_checks(&e, false));
        let signed = e.sign("done", &key);
        signed.verify(&key.public(), "done").unwrap();
        let mut forged = signed.clone();
        forged.checks[1].timed_out_to_ci = false;
        assert!(
            forged.verify(&key.public(), "done").is_err(),
            "it is signed"
        );
    }

    /// Issue #2790: a `changed` that left its selection to the pull request's CI ran no test,
    /// so the step's record lists it as left to that CI, not as a pass, and the pull request
    /// step signs its merged head's CI, which is then the step's gate. A `changed` that ran its
    /// tests stays a pass.
    #[test]
    fn a_changed_check_left_to_ci_is_recorded_as_left_to_the_pull_requests_ci() {
        let why = "left to CI: changed selects 4 of 6 tests (an estimated 12 min on this worker \
                   from its recorded times for the tests, 12 min of it in `src/lib.rs`, over 10 \
                   min); the pull request's CI runs the tests, so none ran on this worker.";
        let mut results = vec![
            check("fmt", Some(0), ""),
            check(crate::spec::CHANGED, Some(0), why),
        ];
        let mut left = Vec::new();
        assert_eq!(
            changed_left_to_ci(&mut results, &mut left),
            Some(ChangedLeftToCi {
                why: format!("Check changed: {why}"),
                unmapped: None,
            })
        );
        assert_eq!(left, ["changed"]);
        assert_eq!(results.len(), 1);

        let key = iroh::SecretKey::generate();
        let mut e = Evidence::new(EvidenceKind::Task, "w1", key.public(), key.public(), 1);
        e.checks = results;
        e.left_to_ci = left;
        let summary = e.summary_deferring(true);
        assert!(
            summary.contains("- ⏭️ `changed`: left to the pull request's CI\n"),
            "{summary}"
        );
        assert!(!summary.contains("✅ `changed`"), "{summary}");
        assert!(crate::pulls::signs_merged_checks(&e, false));

        let ran = "Ran 3 tests: `a::t0`, `a::t1`, `a::t2`.";
        let mut results = vec![check(crate::spec::CHANGED, Some(0), ran)];
        let mut left = Vec::new();
        assert_eq!(changed_left_to_ci(&mut results, &mut left), None);
        assert_eq!((results.len(), left.len()), (1, 0));
    }

    /// A `changed` left to the pull request's CI gives up its result, not its warning of tests
    /// no Cargo target holds: the step's output and its signed record keep it.
    #[test]
    fn a_changed_check_left_to_ci_keeps_its_unmapped_warning_in_the_signed_record() {
        let why = "left to CI: changed selects 1 of 4 tests (an estimated 30 min).";
        let note = "Not run: the tests in `tests/x/y.rs`, which no Cargo target is known to hold.";
        let output = format!("{why}\n{note}");
        let mut results = vec![check(crate::spec::CHANGED, Some(0), &output)];
        let mut names = Vec::new();
        let left = changed_left_to_ci(&mut results, &mut names).unwrap();
        assert_eq!(left.why, format!("Check changed: {why} {note}"));
        assert_eq!(left.unmapped.as_deref(), Some(note));
        assert!(results.is_empty());

        let key = iroh::SecretKey::generate();
        let mut e = Evidence::new(EvidenceKind::Task, "w1", key.public(), key.public(), 1);
        e.record_step_checks(results, names);
        let without = serde_json::to_value(&e).unwrap();
        assert!(without.get("left_to_ci_warning").is_none());
        e.left_to_ci_warning = left.unmapped;
        let mut signed = e.sign("ok", &key);
        signed.verify_record().unwrap();
        signed.left_to_ci_warning = None;
        assert!(signed.verify_record().is_err());
    }

    /// Issue #2790: the same timeout still fails the step where the pull request's CI doesn't
    /// run the folder's tests, or its requester doesn't leave timeouts to it; and so do other
    /// checks' timeouts, and a `changed` that found a problem.
    #[test]
    fn a_changed_check_that_times_out_without_ci_tests_still_fails_its_step() {
        let stopped = ChecksEnd::Stopped("check changed timed out after 1800s".into());
        for (pull_request_ci, timeouts_to_ci) in [(false, true), (true, false), (false, false)] {
            let mut changed = check(crate::spec::CHANGED, None, "timed out after 1800s");
            changed_timeout(&mut changed, pull_request_ci, timeouts_to_ci);
            assert!(!changed.timed_out_to_ci);
            let results = vec![check("fmt", Some(0), ""), changed];
            assert_eq!(checks_end(&results, true), stopped);
        }

        let mut test = check("test", None, "timed out after 1800s");
        changed_timeout(&mut test, true, true);
        assert_eq!(
            checks_end(&[test], true),
            ChecksEnd::Stopped("check test timed out after 1800s".into())
        );
        let mut failed = check(crate::spec::CHANGED, Some(1), "Failed: a::b.");
        changed_timeout(&mut failed, true, true);
        assert_eq!(
            checks_end(&[failed], true),
            ChecksEnd::Failed(vec!["changed".into()])
        );
    }

    /// Issue #2790: a requester that doesn't set `timeouts_to_ci` (one from before it) gets a
    /// `changed` that runs its whole selection, however wide, in a folder whose pull request CI
    /// runs the tests, so it is never signed as passed with none of its tests run; and a
    /// `changed` that times out still stops its step. One that sets it leaves both to that CI.
    #[test]
    fn without_the_requesters_timeouts_to_ci_a_wide_changed_selection_runs_on_the_worker() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "").unwrap();
        let lib = "pub fn x() {}\n#[cfg(test)]\nmod tests {\n#[test]\nfn t0() {}\n#[test]\nfn t1() {}\n}\n";
        std::fs::write(dir.path().join("src/lib.rs"), lib).unwrap();
        let change = [crate::changed_tests::FileChange {
            path: "src/lib.rs".into(),
            before: Some(lib.replace("pub fn x() {}", "pub fn x() { }")),
            after: Some(lib.into()),
        }];
        let share = Share {
            name: "app".into(),
            path: dir.path().to_path_buf(),
            max_access: Access::Full,
            checks: BTreeMap::from([("test".to_owned(), "cargo test --locked".to_owned())]),
            worktrees: true,
            task_limit: None,
            mcp: BTreeMap::new(),
            team: None,
            team_model: false,
            team_approval: false,
            pull_requests: true,
            pull_request_approval: false,
            pull_request_checks: Vec::new(),
            ci_checks: vec!["test".into()],
            review_from: Vec::new(),
            merge_without_ci: false,
            skill: None,
        };
        let mut task = LlmTask::new(Provider::Copilot, "work");
        task.for_pull_request = true;
        let timed_out = || check(crate::spec::CHANGED, None, "timed out after 1800s");
        let slow = || crate::changed_tests::PullRequestCi {
            times: crate::check_history::testing::test_times(&[
                ("src/lib.rs", "tests::t0", 40 * 60_000),
                ("src/lib.rs", "tests::t1", 40 * 60_000),
            ]),
            threads: 2,
        };

        let ci = pull_request_ci(&task, true, &share, dir.path());
        assert!(!ci);
        let ci = ci.then(slow);
        let runs = crate::changed_tests::choose(dir.path(), &change, ci.as_ref());
        assert_eq!((runs.selection.tests.len(), runs.left_to_ci), (2, None));
        let mut changed = timed_out();
        changed_timeout(&mut changed, false, task.timeouts_to_ci);
        assert_eq!(
            checks_end(&[changed], true),
            ChecksEnd::Stopped("check changed timed out after 1800s".into())
        );

        task.timeouts_to_ci = true;
        let ci = pull_request_ci(&task, true, &share, dir.path());
        assert!(ci);
        let ci = ci.then(slow);
        let left = crate::changed_tests::choose(dir.path(), &change, ci.as_ref());
        assert!(left.left_to_ci.is_some(), "{left:?}");
        let mut changed = timed_out();
        changed_timeout(&mut changed, true, task.timeouts_to_ci);
        assert_eq!(checks_end(&[changed], true), ChecksEnd::Passed);
    }
}
