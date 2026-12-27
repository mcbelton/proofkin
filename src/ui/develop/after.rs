//! Plans a lead keeps until an issue closes as completed or a pull request merges
//! (`run_plan_after`), and a release's live checks, kept until the peers it upgrades run the
//! release (`upgrade_peers`). They are saved in the profile, so they outlive a restart; Tasks
//! lists them with **Cancel**. Every [`INTERVAL`] (sooner when the tracker sees issues close
//! or a peer connects) the agent asks GitHub how each one's issue or pull request is: one
//! closed as completed or merged starts its plan, one closed otherwise drops it, and its
//! session hears either. Live checks start once every peer they wait for announces the
//! release, and are dropped when one doesn't by their deadline.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{Change, Done, LEAD, Origin, VIA, follow, now, plan_summary, record};
use crate::develop::{self, EventKind};
use crate::store::{FileLock, write_atomic_private};
use crate::ui::{ApiError, AppState, Shared, internal};

/// How often the waiting plans' issues and pull requests are looked at.
const INTERVAL: Duration = Duration::from_secs(2 * 60);

/// How the waiting plans are checked.
#[derive(Default)]
pub(in crate::ui) struct After {
    /// How often, instead of [`INTERVAL`] (tests set a long one, and check by hand).
    pub(super) interval: OnceLock<Duration>,
    /// Told when issues close, peers connect or a read of sessions stops waiting for GitHub,
    /// to check sooner.
    soon: Arc<Notify>,
    /// Held by the check running.
    checking: tokio::sync::Mutex<()>,
}

/// An issue or a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::ui) enum ItemKind {
    Issue,
    PullRequest,
}

/// Whether an issue or pull request is open, or how it closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum ItemState {
    Open,
    /// An issue closed as completed.
    Completed,
    /// An issue closed as not planned (or as a duplicate).
    NotPlanned,
    Merged,
    /// A pull request closed without merging.
    ClosedUnmerged,
}

impl ItemState {
    /// None while it is open; else whether a plan waiting for it starts.
    fn starts(self) -> Option<bool> {
        match self {
            Self::Open => None,
            Self::Completed | Self::Merged => Some(true),
            Self::NotPlanned | Self::ClosedUnmerged => Some(false),
        }
    }

    fn how(self) -> &'static str {
        match self {
            Self::Open => "is open",
            Self::Completed => "closed as completed",
            Self::NotPlanned => "closed as not planned",
            Self::Merged => "merged",
            Self::ClosedUnmerged => "closed without merging",
        }
    }
}

/// What a plan waits for: issue or pull request `number` of `repo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::ui) struct Trigger {
    pub(super) kind: ItemKind,
    /// None until GitHub was asked: the tracker's or the session's folder's.
    pub(super) repo: Option<String>,
    pub(super) number: u64,
}

impl Trigger {
    /// "issue acme/app#5", "pull request #12".
    fn item(&self) -> String {
        let kind = match self.kind {
            ItemKind::Issue => "issue",
            ItemKind::PullRequest => "pull request",
        };
        format!(
            "{kind} {}#{}",
            self.repo.as_deref().unwrap_or(""),
            self.number
        )
    }

    /// When the plan starts, after "once".
    pub(super) fn describe(&self) -> String {
        match self.kind {
            ItemKind::Issue => format!("{} closes as completed", self.item()),
            ItemKind::PullRequest => format!("{} merges", self.item()),
        }
    }

    /// The `run_plan_after` arguments that keep `plan` for it.
    fn arguments(&self, plan: &str) -> Value {
        let key = match self.kind {
            ItemKind::Issue => "issue",
            ItemKind::PullRequest => "pull_request",
        };
        json!({ "plan": plan, key: self.number, "repo": self.repo })
    }
}

/// What a kept plan waits for: an issue or pull request, or peers to run a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(in crate::ui) enum Waits {
    Item(Trigger),
    Upgrade(Upgrade),
}

/// Peers asked to upgrade to a release: the batch's live checks wait for them to run it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::ui) struct Upgrade {
    pub(super) peers: Vec<String>,
    /// The release, as `X.Y.Z`.
    pub(super) version: String,
    /// When the checks stop waiting, in milliseconds since the epoch.
    pub(super) until_ms: u64,
}

impl Upgrade {
    /// "worker runs v1.3.0", "worker and tester run v1.3.0".
    pub(super) fn describe(&self) -> String {
        let run = if self.peers.len() == 1 { "runs" } else { "run" };
        format!("{} {run} v{}", names(&self.peers), self.version)
    }

    /// The peers that don't announce the release (or a later one) now.
    fn behind(&self, peers: &[crate::agent::PeerInfo]) -> Vec<String> {
        let wanted = self.version.parse::<crate::upgrade::Version>().ok();
        self.peers
            .iter()
            .filter(|name| {
                let running = peers
                    .iter()
                    .find(|p| &p.name == *name)
                    .and_then(|p| p.version.as_deref())
                    .and_then(|v| v.parse::<crate::upgrade::Version>().ok());
                !matches!((running, wanted), (Some(running), Some(wanted)) if running >= wanted)
            })
            .cloned()
            .collect()
    }
}

/// "a", "a and b", "a, b and c".
pub(super) fn names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Waits {
    /// When the plan starts, after "once".
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Item(trigger) => trigger.describe(),
            Self::Upgrade(upgrade) => upgrade.describe(),
        }
    }

    /// What it waits for, after "the plan waiting for".
    fn what(&self) -> String {
        match self {
            Self::Item(trigger) => trigger.item(),
            Self::Upgrade(upgrade) => {
                format!("{} to run v{}", names(&upgrade.peers), upgrade.version)
            }
        }
    }
}

/// A plan waiting to start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WaitingPlan {
    id: String,
    /// The session that kept it: it follows the run, and hears what became of it.
    origin: Origin,
    plan: String,
    after: Waits,
    created_ms: u64,
    /// Why GitHub couldn't be asked the last time, if it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

impl WaitingPlan {
    /// As `GET /api/develop/waiting` lists it.
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "session": self.origin.session,
            "session_title": self.origin.title,
            "folder": self.origin.folder,
            "summary": plan_summary(&self.plan),
            "plan": self.plan,
            "after": self.after,
            "waits_for": self.after.describe(),
            "live_checks": matches!(self.after, Waits::Upgrade(_)),
            "created_ms": self.created_ms,
            "problem": self.problem,
        })
    }

    /// The change that kept it, and its tool's arguments, as the activity and audit say.
    fn change(&self) -> (Change, Value) {
        match &self.after {
            Waits::Item(trigger) => (
                Change::RunPlanAfter(self.plan.clone(), trigger.clone()),
                trigger.arguments(&self.plan),
            ),
            Waits::Upgrade(upgrade) => {
                let arguments = json!({
                    "version": upgrade.version,
                    "peers": upgrade.peers,
                    "checks": self.plan,
                });
                let change = Change::Release(super::release::Release::Upgrade {
                    version: upgrade.version.clone(),
                    peers: upgrade.peers.clone(),
                    checks: self.plan.clone(),
                });
                (change, arguments)
            }
        }
    }
}

fn path(s: &Shared) -> PathBuf {
    s.info.profile.dir.join("develop").join("waiting.json")
}

fn read(path: &std::path::Path) -> Result<Vec<WaitingPlan>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The waiting plans, oldest first.
fn load(s: &Shared) -> Result<Vec<WaitingPlan>> {
    read(&path(s))
}

/// The session's entries still listed under Waiting to start in Tasks.
pub(super) fn waiting_ids(s: &Shared, session: &str) -> Result<std::collections::HashSet<String>> {
    Ok(load(s)?
        .into_iter()
        .filter(|plan| plan.origin.session == session)
        .map(|plan| plan.id)
        .collect())
}

/// Changes the waiting plans under their lock.
fn update<T>(s: &Shared, change: impl FnOnce(&mut Vec<WaitingPlan>) -> T) -> Result<T> {
    let path = path(s);
    let _lock = FileLock::acquire(&path.with_file_name("waiting"))?;
    let mut plans = read(&path)?;
    let out = change(&mut plans);
    write_atomic_private(&path, &serde_json::to_vec_pretty(&plans)?)?;
    Ok(out)
}

/// Takes waiting plan `id` off the list (None: it is gone already).
fn take(s: &Shared, id: &str) -> Result<Option<WaitingPlan>> {
    update(s, |plans| {
        let at = plans.iter().position(|p| p.id == id)?;
        Some(plans.remove(at))
    })
}

/// Tells the pages the waiting plans changed.
fn changed(s: &Shared) {
    s.send(json!({ "type": "develop", "waiting": true }));
}

/// The waiting plans as the lead's `state` tool lists them, among the plans waiting: a line
/// each, the latest kept first (see [`WaitingPlan::line`]).
pub(super) fn lines(s: &Shared) -> Vec<String> {
    match load(s) {
        Ok(plans) => plans.iter().rev().map(WaitingPlan::line).collect(),
        Err(e) => vec![format!(
            "The plans kept to start later can't be read: {e:#}"
        )],
    }
}

impl WaitingPlan {
    /// What it is about and what it waits for, the session that kept it and when (live
    /// checks: until when they wait), and what the last look at what it waits for found
    /// wrong, if it did.
    fn line(&self) -> String {
        let title = match crate::plan::Plan::parse(&self.plan) {
            Ok(plan) => crate::plan::waits::plan_title(&plan),
            Err(_) => crate::llm::title_of(&self.plan),
        };
        let kept = format!(
            "kept by session \"{}\" at {} UTC",
            self.origin.title,
            crate::runs::utc(self.created_ms / 1000)
        );
        // Live checks note whom they still wait for; a plan, why GitHub couldn't be asked.
        let (mut line, before) = match &self.after {
            Waits::Item(trigger) => (
                format!(
                    "Kept plan \"{title}\": waiting until {}, {kept}",
                    trigger.describe()
                ),
                "GitHub couldn't be asked: ",
            ),
            Waits::Upgrade(upgrade) => (
                format!(
                    "Live checks \"{title}\": waiting until {} (at the latest {} UTC), {kept}",
                    upgrade.describe(),
                    crate::runs::utc(upgrade.until_ms / 1000)
                ),
                "",
            ),
        };
        if let Some(problem) = &self.problem {
            line += &format!("; {before}{problem}");
        }
        line
    }
}

/// The `run_plan_after` change, for session `origin`: keeps plan `text` until `trigger`'s
/// issue closes as completed or its pull request merges; one that has, starts it now, and one
/// that closed otherwise is refused. Answers the plan started, if it was.
pub(super) async fn keep(
    s: &AppState,
    origin: &Origin,
    text: &str,
    trigger: &Trigger,
) -> Result<(Option<u64>, Done)> {
    let profile = s.profile_now();
    let (repo, state) = s
        .develop
        .github()
        .item_state(
            &profile,
            &origin.folder,
            trigger.kind,
            trigger.repo.as_deref(),
            trigger.number,
        )
        .await?;
    let trigger = Trigger {
        repo: Some(repo),
        ..trigger.clone()
    };
    match state.starts() {
        None => {
            let waiting = WaitingPlan {
                id: develop::new_id(),
                origin: origin.clone(),
                plan: text.to_owned(),
                after: Waits::Item(trigger.clone()),
                created_ms: now(),
                problem: None,
            };
            update(s, |plans| plans.push(waiting.clone()))?;
            changed(s);
            Ok((
                None,
                Done {
                    text: format!("will {} once {}", plan_summary(text), trigger.describe()),
                    result: json!({ "waiting": waiting.id, "after": trigger }),
                },
            ))
        }
        Some(true) => {
            s.agent.settle_peers().await;
            let started =
                crate::ui::start_plan_for(s, text.to_owned(), Some(VIA), Some(&origin.session))
                    .await
                    .map_err(|e| anyhow!(e))?;
            Ok((
                Some(started.plan),
                Done {
                    text: format!(
                        "ran plan {}, as {} {} already",
                        started.plan,
                        trigger.item(),
                        state.how()
                    ),
                    result: json!({
                        "plan": started.plan,
                        "run": started.run,
                        "steps": started.steps,
                    }),
                },
            ))
        }
        Some(false) => Err(anyhow!(
            "{} {} already: the plan wouldn't start",
            trigger.item(),
            state.how()
        )),
    }
}

/// Keeps the live checks `text` for session `origin` until the peers of `upgrade` run its
/// release (see [`super::release`]); checks at once, as they may run it already. Answers the
/// kept plan's id.
pub(super) fn keep_live_checks(
    s: &AppState,
    origin: &Origin,
    text: &str,
    upgrade: Upgrade,
) -> Result<String> {
    let waiting = WaitingPlan {
        id: develop::new_id(),
        origin: origin.clone(),
        plan: text.to_owned(),
        after: Waits::Upgrade(upgrade),
        created_ms: now(),
        problem: None,
    };
    update(s, |plans| plans.push(waiting.clone()))?;
    changed(s);
    soon(s);
    Ok(waiting.id)
}

/// Looks at each waiting plan's issue or pull request, and starts or drops the plans whose
/// one closed; and at the peers live checks wait for. Check unanswered pull request approvals
/// too, so an open page gets the change even when nobody reads the session again.
pub(super) async fn check(s: &AppState) {
    let _one = s.develop.after.checking.lock().await;
    match develop::Sessions::of(&s.info.profile).list() {
        Ok(mut sessions) => super::holds::check_all(s, &mut sessions).await,
        Err(e) => s.system("warn", format!("{LEAD}: couldn't read the sessions: {e:#}")),
    }
    let plans = match load(s) {
        Ok(plans) => plans,
        Err(e) => {
            s.system(
                "warn",
                format!("{LEAD}: couldn't read the waiting plans: {e:#}"),
            );
            return;
        }
    };
    let profile = s.profile_now();
    for plan in plans {
        let trigger = match &plan.after {
            Waits::Item(trigger) => trigger,
            Waits::Upgrade(upgrade) => {
                check_upgrade(s, &plan, upgrade).await;
                continue;
            }
        };
        let asked = s
            .develop
            .github()
            .item_state(
                &profile,
                &plan.origin.folder,
                trigger.kind,
                trigger.repo.as_deref(),
                trigger.number,
            )
            .await;
        let state = match asked {
            Ok((_, state)) => state,
            Err(e) => {
                let problem = Some(crate::redact::redact(&format!("{e:#}")).0);
                set_problem(s, &plan.id, problem);
                continue;
            }
        };
        let Some(starts) = state.starts() else {
            if plan.problem.is_some() {
                set_problem(s, &plan.id, None);
            }
            continue;
        };
        // Another check, or the owner's Cancel, may have taken it meanwhile.
        let plan = match take(s, &plan.id) {
            Ok(Some(plan)) => plan,
            Ok(None) => continue,
            Err(e) => {
                s.system(
                    "warn",
                    format!("{LEAD}: couldn't take a waiting plan: {e:#}"),
                );
                continue;
            }
        };
        if starts {
            start(s, &plan, state).await;
        } else {
            let why = format!("{} {}", trigger.item(), state.how());
            not_started(s, &plan, &why, true);
        }
        changed(s);
    }
}

/// Starts live checks `plan` once every peer it waits for runs the release, or drops it
/// past its deadline.
async fn check_upgrade(s: &AppState, plan: &WaitingPlan, upgrade: &Upgrade) {
    let behind = upgrade.behind(&s.agent.peers());
    let late = now() >= upgrade.until_ms;
    if !behind.is_empty() && !late {
        let problem = Some(format!(
            "waiting for {} to run v{}",
            names(&behind),
            upgrade.version
        ));
        if plan.problem != problem {
            set_problem(s, &plan.id, problem);
        }
        return;
    }
    let plan = match take(s, &plan.id) {
        Ok(Some(plan)) => plan,
        Ok(None) => return,
        Err(e) => {
            s.system(
                "warn",
                format!("{LEAD}: couldn't take a waiting plan: {e:#}"),
            );
            return;
        }
    };
    if behind.is_empty() {
        start_live_checks(s, &plan, upgrade).await;
    } else {
        let hours = upgrade.until_ms.saturating_sub(plan.created_ms) / 3_600_000;
        let why = format!(
            "{} didn't run v{} within {hours} hours",
            names(&behind),
            upgrade.version
        );
        not_started(s, &plan, &why, true);
    }
    changed(s);
}

/// Starts the live checks `plan`: its peers run `upgrade`'s release. Its run's evidence is
/// the release's proof.
async fn start_live_checks(s: &AppState, plan: &WaitingPlan, upgrade: &Upgrade) {
    s.agent.settle_peers().await;
    let (change, arguments) = plan.change();
    let session = Some(plan.origin.session.as_str());
    match crate::ui::start_plan_for(s, plan.plan.clone(), Some(VIA), session).await {
        Ok(started) => {
            let done = Done {
                text: format!(
                    "ran the live checks of v{} as plan {}, as {}",
                    upgrade.version,
                    started.plan,
                    upgrade.describe()
                ),
                result: json!({ "plan": started.plan, "run": started.run }),
            };
            record(
                s,
                &plan.origin,
                &change,
                &arguments,
                Some(started.plan),
                &Ok(done),
            );
            let text = format!(
                "The live checks of v{} started as plan {} (run {}): {}. Their run's evidence \
                 is the release's proof.",
                upgrade.version,
                started.plan,
                started.run,
                upgrade.describe()
            );
            tell(s, plan, EventKind::PlanStarted, &text);
        }
        Err(e) => {
            let why = format!("{}, but they couldn't start: {e}", upgrade.describe());
            not_started(s, plan, &why, true);
        }
    }
}

fn set_problem(s: &Shared, id: &str, problem: Option<String>) {
    let changed_now = update(s, |plans| {
        plans
            .iter_mut()
            .find(|p| p.id == id && p.problem != problem)
            .map(|p| p.problem = problem)
            .is_some()
    });
    if matches!(changed_now, Ok(true)) {
        changed(s);
    }
}

/// Starts waiting plan `plan`, its issue or pull request being in `state`; not when its session
/// keeps watch and the plan has become one it never runs (see [`super::never`]), as on a squad
/// that has another person's peer now.
async fn start(s: &AppState, plan: &WaitingPlan, state: ItemState) {
    s.agent.settle_peers().await;
    let (change, arguments) = plan.change();
    let item = plan.after.what();
    if let Some(why) = super::never::refused(s, &plan.origin.session, &change) {
        not_started(s, plan, &format!("{item} {}, but {why}", state.how()), true);
        return;
    }
    let session = Some(plan.origin.session.as_str());
    match crate::ui::start_plan_for(s, plan.plan.clone(), Some(VIA), session).await {
        Ok(started) => {
            let done = Done {
                text: format!(
                    "ran plan {}, as {item} {} (kept with run_plan_after)",
                    started.plan,
                    state.how()
                ),
                result: json!({ "plan": started.plan, "run": started.run }),
            };
            record(
                s,
                &plan.origin,
                &change,
                &arguments,
                Some(started.plan),
                &Ok(done),
            );
            let text = format!(
                "The plan you kept with run_plan_after started as plan {} (run {}): {item} {}.",
                started.plan,
                started.run,
                state.how()
            );
            tell(s, plan, EventKind::PlanStarted, &text);
        }
        Err(e) => {
            let why = format!("{item} {}, but it couldn't start: {e}", state.how());
            not_started(s, plan, &why, true);
        }
    }
}

/// Tells `plan`'s session it won't start, because of `why`; `recorded` says so in the
/// activity and the audit too.
fn not_started(s: &AppState, plan: &WaitingPlan, why: &str, recorded: bool) {
    if recorded {
        let (change, arguments) = plan.change();
        record(
            s,
            &plan.origin,
            &change,
            &arguments,
            None,
            &Err(anyhow!("{why}")),
        );
    }
    let text = format!(
        "The plan you kept to run once {} won't start: {why}.",
        plan.after.describe()
    );
    tell(s, plan, EventKind::PlanNotStarted, &text);
}

fn tell(s: &AppState, plan: &WaitingPlan, kind: EventKind, text: &str) {
    let event = develop::Event {
        waiting: Some(plan.id.clone()),
        ..develop::Event::new(kind, text, now())
    };
    let key = format!("after:{}", plan.id);
    let session = std::slice::from_ref(&plan.origin.session);
    follow::tell_event(s, session, &event, Some(&key));
}

/// Checks the waiting plans and requests sooner (see [`After::soon`]).
pub(in crate::ui) fn soon(s: &Shared) {
    s.develop.after.soon.notify_one();
}

/// Checks the waiting plans every [`INTERVAL`] (or sooner, see [`soon`]) until the agent
/// stops.
pub(in crate::ui) fn watch(s: &AppState) {
    let shared = Arc::downgrade(s);
    let interval = *s.develop.after.interval.get().unwrap_or(&INTERVAL);
    let (soon, agent) = (s.develop.after.soon.clone(), s.agent.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(interval) => {}
                () = soon.notified() => {}
            }
            let Some(s) = shared.upgrade() else { return };
            check(&s).await;
        }
    });
}

/// `GET /api/develop/waiting`: the plans waiting for an issue or pull request, oldest first.
pub(in crate::ui) async fn list(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let plans = load(&s).map_err(internal)?;
    let waiting: Vec<Value> = plans.iter().map(WaitingPlan::view).collect();
    Ok(Json(json!({ "waiting": waiting })))
}

/// `DELETE /api/develop/waiting/{id}`: the owner cancels a waiting plan; its session hears so.
pub(in crate::ui) async fn cancel(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let plan = take(&s, &id).map_err(internal)?.ok_or_else(|| {
        (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({ "error": "there is no such waiting plan" })),
        )
    })?;
    s.system(
        "task",
        format!(
            "Cancelled the plan waiting for {} (lead session \"{}\")",
            plan.after.what(),
            plan.origin.title
        ),
    );
    not_started(&s, &plan, "the owner cancelled it", false);
    changed(&s);
    Ok(Json(json!({ "cancelled": id })))
}
