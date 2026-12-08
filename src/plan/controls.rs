//! A run's controls: cancelling it, pausing it or its steps, holding merges, and moving steps
//! (#1035, #1050, #1125, #1309).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::checking::unable;
use super::pull_requests::pr_branch_sources;
use super::routing::Work;
use super::{
    Overlap, Plan, SquadStore, Step, StepState, Target, WORKIQ_TARGET, Wait, WaitOn, merge_queue,
    waits,
};
use crate::agent::{Agent, Delivered, PeerInfo};
use crate::profile::validate_name;

/// Stops a plan without dropping its runner, so the caller still gets its final states.
#[derive(Debug, Clone)]
pub struct RunCancellation(pub(super) tokio::sync::watch::Sender<Option<String>>);

impl Default for RunCancellation {
    fn default() -> Self {
        Self(tokio::sync::watch::Sender::new(None))
    }
}

impl RunCancellation {
    /// Requests cancellation by `by`. The first request wins.
    pub fn request(&self, by: &str) -> bool {
        self.0.send_if_modified(|asked| {
            if asked.is_some() {
                return false;
            }
            *asked = Some(by.to_owned());
            true
        })
    }

    pub(super) fn requested(&self) -> bool {
        self.0.borrow().is_some()
    }

    pub(crate) async fn cancelled(&self) {
        let _ = self.0.subscribe().wait_for(Option::is_some).await;
    }
}

/// Who paused a plan or one of its steps, and when (unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub by: String,
    pub at: u64,
}

impl Pause {
    pub(crate) fn now(by: &str) -> Self {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            by: by.to_owned(),
            at,
        }
    }
}

/// What of a plan run is paused (#1035): the whole plan (no step that hasn't started starts,
/// and its pull request steps make no round and don't merge), and single steps (a waiting
/// one is held, a running one stopped, a pull request step makes no round). Kept with the
/// run, so it stays paused across restarts; nothing resumes it but its owner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Pause>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub steps: BTreeMap<String, Pause>,
    /// Pull request steps whose merge its owner held (#1125). Not a pause: the step keeps
    /// its pull request up to date and ready, and the boss doesn't merge it until released.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge_holds: BTreeMap<String, Pause>,
    /// Steps `merge=hold` held once when the run started: released, they stay released.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub planned_holds: BTreeSet<String>,
    /// What each step's pull request was last told of its hold (one comment per change).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merge_told: BTreeMap<String, HoldTold>,
    /// What its `wait:` lines hold the whole plan for, until each is met (#1094), as its card
    /// says it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<WaitOn>,
    /// The waits that were met, in the order they were: they hold nothing, and the plan view
    /// says so (#1399).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub met: Vec<Wait>,
    /// The running plans and open pull requests that touch the files its steps name (#1094):
    /// a warning on its card, which holds nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<Overlap>,
    /// Pull request steps whose owner asked the boss to try again a merge it left to them
    /// (#1132), until the boss takes the request up.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub merge_retries: BTreeSet<String>,
}

/// That pull request `pull` (its URL) was told its merge is held, or released.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldTold {
    pub pull: String,
    pub held: bool,
}

impl Paused {
    /// Whether nothing is paused (merge holds aren't pauses: see [`Paused::merge_holds`]).
    pub fn is_empty(&self) -> bool {
        self.plan.is_none()
            && self.steps.is_empty()
            && self.waits.is_empty()
            && self.overlaps.is_empty()
    }

    /// Whether no step that hasn't started may start: the plan is paused, or waits.
    pub fn holds_plan(&self) -> bool {
        self.plan.is_some() || !self.waits.is_empty()
    }

    fn holds(&self, id: &str) -> bool {
        self.holds_plan() || self.steps.contains_key(id)
    }

    /// Whether there is nothing to keep: no pause, and no merge hold or what goes with one,
    /// and no wait that was met.
    pub fn is_unset(&self) -> bool {
        self.is_empty()
            && self.merge_holds.is_empty()
            && self.planned_holds.is_empty()
            && self.merge_told.is_empty()
            && self.merge_retries.is_empty()
            && self.met.is_empty()
    }

    /// Only the pauses, without merge holds.
    pub fn pauses_only(&self) -> Self {
        Self {
            plan: self.plan.clone(),
            steps: self.steps.clone(),
            ..Self::default()
        }
    }
}

type KeepPauses = Arc<dyn Fn(&Paused) + Send + Sync>;

/// A plan run's pauses (see [`Paused`]): its owner changes them, its runner waits on them.
/// Each change is handed to the function [`RunPauses::set_keep`] gave, which saves it.
#[derive(Clone)]
pub struct RunPauses {
    tx: Arc<tokio::sync::watch::Sender<Paused>>,
    changing: Arc<Mutex<()>>,
    keep: Arc<Mutex<Option<KeepPauses>>>,
}

impl std::fmt::Debug for RunPauses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunPauses").field(&self.now()).finish()
    }
}

impl Default for RunPauses {
    fn default() -> Self {
        Self::new(Paused::default())
    }
}

impl RunPauses {
    pub fn new(paused: Paused) -> Self {
        Self {
            tx: Arc::new(tokio::sync::watch::Sender::new(paused)),
            changing: Arc::default(),
            keep: Arc::default(),
        }
    }

    /// What is paused now.
    pub fn now(&self) -> Paused {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Paused> {
        self.tx.subscribe()
    }

    /// Has `keep` save what is paused now, then each change (never two at once).
    pub fn set_keep(&self, keep: impl Fn(&Paused) + Send + Sync + 'static) {
        let _changing = self.changing.lock().unwrap();
        keep(&self.now());
        *self.keep.lock().unwrap() = Some(Arc::new(keep));
    }

    fn change(&self, f: impl FnOnce(&mut Paused) -> bool) -> bool {
        let _changing = self.changing.lock().unwrap();
        if !self.tx.send_if_modified(f) {
            return false;
        }
        let now = self.now();
        let keep = self.keep.lock().unwrap().clone();
        if let Some(keep) = keep {
            keep(&now);
        }
        true
    }

    /// Pauses the plan; false if it already was.
    pub fn pause_plan(&self, by: &str) -> bool {
        self.change(|p| {
            if p.plan.is_some() {
                return false;
            }
            p.plan = Some(Pause::now(by));
            true
        })
    }

    /// Resumes the plan; false if it wasn't paused.
    pub fn resume_plan(&self) -> bool {
        self.change(|p| p.plan.take().is_some())
    }

    /// Pauses step `id`; false if it already was.
    pub fn pause_step(&self, id: &str, by: &str) -> bool {
        self.change(|p| {
            if p.steps.contains_key(id) {
                return false;
            }
            p.steps.insert(id.to_owned(), Pause::now(by));
            true
        })
    }

    /// Resumes step `id`; false if it wasn't paused.
    pub fn resume_step(&self, id: &str) -> bool {
        self.change(|p| p.steps.remove(id).is_some())
    }

    /// Holds step `id`'s merge (#1125); false if it already was.
    pub fn hold_merge(&self, id: &str, by: &str) -> bool {
        self.change(|p| {
            if p.merge_holds.contains_key(id) {
                return false;
            }
            p.merge_holds.insert(id.to_owned(), Pause::now(by));
            true
        })
    }

    /// Releases step `id`'s merge hold; false if it wasn't held.
    pub fn release_merge(&self, id: &str) -> bool {
        self.change(|p| p.merge_holds.remove(id).is_some())
    }

    /// Asks the boss to try again the merge of step `id` it left to its owner (#1132); false
    /// if that was asked already.
    pub fn retry_merge(&self, id: &str) -> bool {
        self.change(|p| p.merge_retries.insert(id.to_owned()))
    }

    /// Takes up the request to try step `id`'s merge again: whether there was one.
    pub(crate) fn take_merge_retry(&self, id: &str) -> bool {
        if !self.tx.borrow().merge_retries.contains(id) {
            return false;
        }
        self.change(|p| p.merge_retries.remove(id))
    }

    /// Holds step `id`'s merge for its plan's `merge=hold`, once per run: false if it was
    /// held so before (and maybe released since), or is held already.
    pub fn hold_planned(&self, id: &str, by: &str) -> bool {
        self.change(|p| {
            if !p.planned_holds.insert(id.to_owned()) {
                return false;
            }
            p.merge_holds
                .entry(id.to_owned())
                .or_insert_with(|| Pause::now(by));
            true
        })
    }

    /// Who held step `id`'s merge, and when.
    pub fn merge_hold(&self, id: &str) -> Option<Pause> {
        self.tx.borrow().merge_holds.get(id).cloned()
    }

    /// What step `id`'s pull request was last told of its hold.
    pub fn merge_told(&self, id: &str) -> Option<HoldTold> {
        self.tx.borrow().merge_told.get(id).cloned()
    }

    /// Notes what step `id`'s pull request was told.
    pub fn set_merge_told(&self, id: &str, told: HoldTold) {
        self.change(|p| p.merge_told.insert(id.to_owned(), told.clone()) != Some(told));
    }

    pub fn plan_paused(&self) -> bool {
        self.tx.borrow().plan.is_some()
    }

    pub fn step_paused(&self, id: &str) -> bool {
        self.tx.borrow().steps.contains_key(id)
    }

    /// Whether step `id` may do nothing now: the plan or the step is paused, or the plan
    /// waits.
    pub fn holds(&self, id: &str) -> bool {
        self.tx.borrow().holds(id)
    }

    pub(super) fn any(&self) -> bool {
        let paused = self.tx.borrow();
        paused.holds_plan() || !paused.steps.is_empty()
    }

    /// What the plan waits for now (see [`Paused::waits`]).
    pub fn waits(&self) -> Vec<WaitOn> {
        self.tx.borrow().waits.clone()
    }

    /// Holds the plan until `wait` is met as well, and drops the overlaps it settles; false
    /// if the plan waits for it already.
    pub fn wait_for(&self, wait: Wait) -> bool {
        self.change(|p| {
            if p.waits.iter().any(|w| w.wait == wait) {
                return false;
            }
            p.overlaps.retain(|o| !o.waited_by(&wait));
            p.met.retain(|met| *met != wait);
            p.waits.push(WaitOn::new(wait));
            true
        })
    }

    /// Lets the plan start without waiting any more; false if it didn't wait.
    pub fn stop_waiting(&self) -> bool {
        self.change(|p| !std::mem::take(&mut p.waits).is_empty())
    }

    /// Takes in what each wait's dependency is now: a met wait no longer holds the plan, the
    /// others say why it still waits. Gives the waits met now and the texts of those that
    /// newly wait for the owner.
    pub fn saw(&self, seen: Vec<(Wait, waits::Status)>) -> (Vec<Wait>, Vec<String>) {
        let mut met = Vec::new();
        let mut blocked = Vec::new();
        self.change(|p| {
            let mut changed = false;
            for (wait, status) in seen {
                let Some(at) = p.waits.iter().position(|w| w.wait == wait) else {
                    continue;
                };
                let (text, is_blocked) = match status {
                    waits::Status::Met => {
                        p.waits.remove(at);
                        if !p.met.contains(&wait) {
                            p.met.push(wait.clone());
                        }
                        met.push(wait);
                        changed = true;
                        continue;
                    }
                    waits::Status::Waiting(text) => (text, false),
                    waits::Status::Blocked(text) => (text, true),
                };
                let on = &mut p.waits[at];
                if is_blocked && !on.blocked {
                    blocked.push(text.clone());
                }
                if on.text != text || on.blocked != is_blocked {
                    on.text = text;
                    on.blocked = is_blocked;
                    changed = true;
                }
            }
            changed
        });
        (met, blocked)
    }

    /// Shows `overlaps` on the plan's card in place of those it showed, but those its waits
    /// settle.
    pub fn set_overlaps(&self, mut overlaps: Vec<Overlap>) {
        self.change(|p| {
            overlaps.retain(|o| !p.waits.iter().any(|w| o.waited_by(&w.wait)));
            if p.overlaps == overlaps {
                return false;
            }
            p.overlaps = overlaps;
            true
        });
    }

    /// A flag that is true while step `id` [`holds`](Self::holds), and the future that keeps
    /// it so (it never ends: run it beside what reads the flag).
    pub(super) fn hold_flag(
        &self,
        id: &str,
    ) -> (
        tokio::sync::watch::Receiver<bool>,
        impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let (tx, rx) = tokio::sync::watch::channel(self.holds(id));
        let mut changes = self.subscribe();
        let id = id.to_owned();
        let forward = async move {
            loop {
                let held = changes.borrow_and_update().holds(&id);
                tx.send_if_modified(|was| std::mem::replace(was, held) != held);
                if changes.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        (rx, forward)
    }
}

/// Holds every merge of `profile`'s plan runs for `by`, or with `frozen` false releases them
/// (#1125; merges held one by one stay held): the record to audit, or none if it already was
/// so. The caller sets where it came from (`from`, #1198).
pub fn freeze_merges(
    profile: &crate::profile::Profile,
    frozen: bool,
    by: &str,
) -> Result<Option<crate::audit::MergeHoldRecord>> {
    if !profile.set_plan_merge_freeze(frozen.then_some(by))? {
        return Ok(None);
    }
    Ok(Some(crate::audit::MergeHoldRecord {
        ts_ms: merge_queue::now_ms(),
        merge_hold: if frozen {
            crate::audit::MergeHoldEvent::Freeze
        } else {
            crate::audit::MergeHoldEvent::Thaw
        },
        by: by.to_owned(),
        from: None,
        run: None,
        step: None,
        pull: None,
    }))
}

/// Where a plan run's steps that hadn't started were moved, by step (#1050): by their
/// owner (Move to…, `proofkin plan move`), or by their fallback (`@peer or #squad`). Kept
/// with the run, so a move holds across restarts.
pub type Moves = BTreeMap<String, Target>;

type KeepMoves = Arc<dyn Fn(&Moves) + Send + Sync>;

/// Who moved a step, and why if they said (#1309): the step's card and its run record say
/// so, with the peer it was moved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveAsk {
    pub by: String,
    pub why: Option<String>,
}

impl MoveAsk {
    /// "by you from w1: w1 is overloaded": who moved the step from `peer`, and why.
    pub(super) fn said_for(&self, peer: &str) -> String {
        match &self.why {
            Some(why) => format!("by {} from {peer}: {why}", self.by),
            None => format!("by {} from {peer}", self.by),
        }
    }
}

/// A plan run's moves (see [`Moves`]): its owner or its runner changes them, its runner
/// follows them. Each change is handed to the function [`RunMoves::set_keep`] gave.
#[derive(Clone)]
pub struct RunMoves {
    tx: Arc<tokio::sync::watch::Sender<Moves>>,
    changing: Arc<Mutex<()>>,
    keep: Arc<Mutex<Option<KeepMoves>>>,
    /// Who asked for the moves not applied yet, by step (#1309).
    asks: Arc<Mutex<HashMap<String, MoveAsk>>>,
    /// Why each running pull request step can't move with the open pull request it follows,
    /// by step, as its runner says (#1519): Move to… refuses it up front.
    pull_refusals: Arc<Mutex<HashMap<String, String>>>,
}

impl std::fmt::Debug for RunMoves {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunMoves").field(&self.now()).finish()
    }
}

impl Default for RunMoves {
    fn default() -> Self {
        Self::new(Moves::new())
    }
}

impl RunMoves {
    pub fn new(moves: Moves) -> Self {
        Self {
            tx: Arc::new(tokio::sync::watch::Sender::new(moves)),
            changing: Arc::default(),
            keep: Arc::default(),
            asks: Arc::default(),
            pull_refusals: Arc::default(),
        }
    }

    /// Moves step `id` to `to` for `ask` (#1309): a running step stops on its peer and runs
    /// there, and its card and run record say who moved it, from where and why. False if it
    /// already goes there.
    pub fn move_step_for(&self, id: &str, to: Target, ask: MoveAsk) -> bool {
        let before = self.asks.lock().unwrap().insert(id.to_owned(), ask);
        let moved = self.move_step(id, to);
        if !moved {
            let mut asks = self.asks.lock().unwrap();
            match before {
                Some(before) => asks.insert(id.to_owned(), before),
                None => asks.remove(id),
            };
        }
        moved
    }

    /// Who asked for step `id`'s latest move, once: the runner takes it as it applies it.
    pub(super) fn take_ask(&self, id: &str) -> Option<MoveAsk> {
        self.asks.lock().unwrap().remove(id)
    }

    /// Why running pull request step `id` can't move with the open pull request it follows,
    /// if its runner says so (#1519): the pull request can't be taken over elsewhere, so the
    /// step keeps running where it is.
    pub fn pull_refusal(&self, id: &str) -> Option<String> {
        self.pull_refusals.lock().unwrap().get(id).cloned()
    }

    /// Says why running pull request step `id` can't move with the open pull request it
    /// follows (#1519), or, with none, that nothing keeps it from moving with it.
    pub(crate) fn set_pull_refusal(&self, id: &str, why: Option<String>) {
        let mut refusals = self.pull_refusals.lock().unwrap();
        match why {
            Some(why) => refusals.insert(id.to_owned(), why),
            None => refusals.remove(id),
        };
    }

    /// Where each moved step goes now.
    pub fn now(&self) -> Moves {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Moves> {
        self.tx.subscribe()
    }

    /// Has `keep` save the moves now, then each change (never two at once).
    pub fn set_keep(&self, keep: impl Fn(&Moves) + Send + Sync + 'static) {
        let _changing = self.changing.lock().unwrap();
        keep(&self.now());
        *self.keep.lock().unwrap() = Some(Arc::new(keep));
    }

    /// Moves step `id` to `to`; false if it already goes there.
    pub fn move_step(&self, id: &str, to: Target) -> bool {
        let _changing = self.changing.lock().unwrap();
        let changed = self.tx.send_if_modified(|moves| {
            if moves.get(id) == Some(&to) {
                return false;
            }
            moves.insert(id.to_owned(), to);
            true
        });
        if changed {
            let now = self.now();
            let keep = self.keep.lock().unwrap().clone();
            if let Some(keep) = keep {
                keep(&now);
            }
        }
        changed
    }
}

/// Why step `step` of `plan` can't move to `to` (Move to…, #1050), with `peers` connected:
/// it must be a step a model runs on a peer (not a sign-off, team, availability or
/// `@workiq` step), and `to` must be able to run it (provider, folder, checks and access),
/// and the pull request steps that open its branch with it. A pull request step moves once
/// its pull request (`pull`) is open, to a place that can take it over (#1309).
pub fn move_refusal(
    plan: &Plan,
    step: &Step,
    to: &Target,
    peers: &[PeerInfo],
    squads: &SquadStore,
    pull: Option<&crate::pulls::retry::PullRef>,
) -> Option<String> {
    let kind = if step.approve {
        Some("a sign-off waits for its person")
    } else if step.pr && pull.is_none() {
        Some(
            "a pull request step moves once its pull request is open, to take it over; until \
             then it stays with the peer that holds its branch",
        )
    } else if step.team.is_some() {
        Some("a team step needs its lead")
    } else if step.availability.is_some() {
        Some("an availability step changes its own peer")
    } else if step.is_workiq() {
        Some("a @workiq step is asked of Work IQ")
    } else {
        None
    };
    if let Some(why) = kind {
        return Some(format!("step {} can't move: {why}", step.id));
    }
    if let (true, Some(pull)) = (step.pr, pull) {
        let refusal = |peer: &PeerInfo| takeover_refusal(step, pull, peer);
        return place_refusal(to, peers, squads, &refusal);
    }
    // The pull request steps that open its branch go with it to the peer that makes it.
    let follow: Vec<&Step> = plan
        .steps
        .iter()
        .filter(|pr| pr.pr && pr_branch_sources(plan, pr).iter().any(|s| s.id == step.id))
        .collect();
    let refusal = |peer: &PeerInfo| {
        unable(step, peer).or_else(|| {
            follow.iter().find_map(|pr| {
                unable(pr, peer).map(|why| format!("for pull request step {} ({why})", pr.id))
            })
        })
    };
    place_refusal(to, peers, squads, &refusal)
}

/// Why `to` can't take a moved step, where `refusal` says why a peer can't.
fn place_refusal(
    to: &Target,
    peers: &[PeerInfo],
    squads: &SquadStore,
    refusal: &dyn Fn(&PeerInfo) -> Option<String>,
) -> Option<String> {
    match to {
        Target::Workiq => Some("a step moves to a peer or a squad, not @workiq".to_owned()),
        Target::Peer(name) if name == "me" => {
            Some("@me can only approve; a step moves to a peer or a squad".to_owned())
        }
        Target::Peer(name) => match peers.iter().find(|p| &p.name == name) {
            None => Some(format!("{name} is not connected")),
            Some(peer) => refusal(peer),
        },
        Target::Squad(name) => match squads.online(name, peers) {
            None => Some(format!("there is no squad #{name}")),
            Some(online) if online.is_empty() => Some(format!("no member of #{name} is online")),
            Some(online) => {
                let reasons: Vec<String> = online.iter().filter_map(|p| refusal(p)).collect();
                (reasons.len() == online.len()).then(|| {
                    format!(
                        "no online member of #{name} can run it: {}",
                        reasons.join("; ")
                    )
                })
            }
        },
    }
}

/// Why `peer` can't take over pull request `pull` of moved pull request step `step`
/// (#1309): the step's folder there must take over pull requests (pull requests, worktrees
/// and edit access) and be linked to the pull request's repository, as a resumed run's
/// takeover needs.
fn takeover_refusal(
    step: &Step,
    pull: &crate::pulls::retry::PullRef,
    peer: &PeerInfo,
) -> Option<String> {
    use crate::llm::Access;
    let folder = step.share.as_deref().unwrap_or_default();
    let Some(share) = peer.shares.iter().find(|s| s.name == folder) else {
        return Some(format!(
            "{} shares no folder '{folder}' with you, so it can't take over pull request #{}",
            peer.name, pull.number
        ));
    };
    let takes = share.pull_request_takeover
        && share.pull_requests
        && share.worktrees
        && share.access >= Access::WorkspaceWrite;
    if !takes {
        return Some(format!(
            "folder '{folder}' on {} doesn't take over pull requests (it needs pull requests, \
             worktrees and edit access)",
            peer.name
        ));
    }
    let linked = share
        .repo_parts()
        .is_some_and(|(host, slug)| pull.in_repo(host, slug));
    (!linked).then(|| {
        format!(
            "folder '{folder}' on {} isn't linked to the repository of pull request #{}",
            peer.name, pull.number
        )
    })
}

/// Where Move to… sends a step: `@peer` or `#squad`, without a folder (it keeps its own).
pub fn parse_move_target(text: &str) -> Result<Target> {
    let text = text.trim();
    let Some(name) = text.strip_prefix('@').or_else(|| text.strip_prefix('#')) else {
        bail!("say where it goes: @peer or #squad, got {text:?}");
    };
    if name.contains(':') {
        bail!("a moved step keeps its folder: give @peer or #squad without one, got {text:?}");
    }
    validate_name(name).map_err(|_| anyhow!("invalid peer or squad {text:?}"))?;
    Ok(if text.starts_with('@') {
        if name == WORKIQ_TARGET {
            Target::Workiq
        } else {
            Target::Peer(name.to_owned())
        }
    } else {
        Target::Squad(name.to_owned())
    })
}

/// A running step its owner stopped by pausing it (#1035): it waits until resumed.
#[derive(Debug)]
pub struct StepStopped;

impl std::fmt::Display for StepStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped by its owner until it is resumed")
    }
}

impl std::error::Error for StepStopped {}

/// A running step its owner moved (#1309): its peer was told to stop it (its model and
/// checks; a pull request round's uncommitted work is dropped), and it runs where it moved,
/// with who moved it, from where and why.
#[derive(Debug)]
pub struct StepMoved(pub String);

impl std::fmt::Display for StepMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "moved {}", self.0)
    }
}

impl std::error::Error for StepMoved {}

/// Whether a running step stops on its peer to move (#1309): a step a model runs, but not
/// one making Microsoft 365 changes (none is made again), and a pull request step, which
/// takes its pull request over where it moves.
pub(super) fn stops_to_move(step: &Step) -> bool {
    (step.runs_model() && step.applies_changes().is_none()) || step.pr
}

/// `work`, unless its owner moves the step first (#1309): then [`StepMoved`], and dropping
/// `work` tells its peer to stop.
pub(super) async fn unless_stopped(
    work: Work,
    stop: tokio::sync::oneshot::Receiver<String>,
) -> Result<Delivered> {
    tokio::select! {
        result = work => result,
        Ok(why) = stop => Err(StepMoved(why).into()),
    }
}

/// What moving running pull request step `step` from `from` hands on (#1309): the open pull
/// request it follows there (`pull`, as `from` last said, else the one its task takes over),
/// to take over where it goes as a resumed run's takeover does, with the signed work that
/// task carries (`asked`, #1519) and the repository `from` links the step's folder to.
/// `before` is a takeover of it known already, if any: the pull request it had taken over,
/// or this one as worked out while `from` was connected (see [`keep_handover`]), whose
/// repository holds when `from` no longer says. `why` says who moved it, from where and why.
/// Why it can't, if it can't (#1519): `from` hasn't said yet which pull request it follows,
/// the boss can't hand that on, or `to`, when given, can't take it over (see
/// [`move_refusal`]); then the step keeps running on `from`.
#[allow(clippy::too_many_arguments)]
pub(super) fn moved_takeover(
    agent: &Agent,
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    squads: &SquadStore,
    from: &str,
    to: Option<&Target>,
    pull: Option<&crate::pulls::retry::PullRef>,
    asked: Option<&crate::pulls::PullRequestAsk>,
    before: Option<&crate::resume::ContinuedPull>,
    why: &str,
) -> std::result::Result<crate::resume::ContinuedPull, String> {
    let Some(asked) = asked else {
        return Err("the boss doesn't know which work its pull request carries".to_owned());
    };
    let taken_over = asked.takeover.as_ref().map(|takeover| &takeover.pull);
    let Some(pull) = pull.or(taken_over) else {
        return Err(format!(
            "{from} hasn't said yet which pull request it follows"
        ));
    };
    let peers = agent.peers();
    let repo = peers
        .iter()
        .find(|peer| peer.name == from)
        .and_then(|peer| {
            peer.shares
                .iter()
                .find(|share| Some(&share.name) == step.share.as_ref())
        })
        .and_then(|share| {
            share
                .repo_parts()
                .map(|(host, slug)| (host.to_owned(), slug.to_owned()))
        });
    // "took over the pull request from w1: moved by you: …", naming w1 once.
    let why = why.replacen(&format!(" from {from}"), "", 1);
    let takeover = crate::resume::ContinuedPull::moved(
        plan,
        step,
        states,
        from,
        pull.clone(),
        repo,
        asked,
        before,
        format!("moved {why}"),
    )?;
    to.and_then(|to| move_refusal(plan, step, to, &peers, squads, Some(pull)))
        .map_or(Ok(takeover), Err)
}

/// Keeps what moving running pull request step `id` hands on, as [`moved_takeover`] just
/// worked it out (#1519): the takeover in `handovers`, for a move once the step's peer has
/// dropped and no longer says which repository its folder is linked to, or why there is
/// none, which Move to… refuses with (see [`RunMoves::pull_refusal`]).
pub(super) fn keep_handover(
    moves: &RunMoves,
    handovers: &mut HashMap<String, crate::resume::ContinuedPull>,
    id: &str,
    handover: std::result::Result<crate::resume::ContinuedPull, String>,
) {
    let refused = match handover {
        Ok(takeover) => {
            handovers.insert(id.to_owned(), takeover);
            None
        }
        Err(why) => {
            handovers.remove(id);
            Some(why)
        }
    };
    moves.set_pull_refusal(id, refused);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::testing::checked_peers;

    #[test]
    fn a_planned_merge_hold_holds_once_and_merge_holds_are_kept_apart_from_pauses() {
        let kept = Arc::new(Mutex::new(Vec::<Paused>::new()));
        let pauses = RunPauses::default();
        let keep = kept.clone();
        pauses.set_keep(move |paused| keep.lock().unwrap().push(paused.clone()));
        assert!(pauses.hold_planned("ship", "you (merge=hold)"));
        assert_eq!(pauses.merge_hold("ship").unwrap().by, "you (merge=hold)");
        assert!(!pauses.hold_merge("ship", "you"), "already held");
        assert!(!pauses.holds("ship"), "a merge hold doesn't pause the step");
        assert!(pauses.now().is_empty() && !pauses.now().is_unset());
        assert!(pauses.release_merge("ship"));
        assert!(!pauses.release_merge("ship"));
        assert!(
            !pauses.hold_planned("ship", "you (merge=hold)"),
            "merge=hold holds only once per run"
        );
        assert!(pauses.merge_hold("ship").is_none());
        assert!(pauses.hold_merge("ship", "you"));
        let last = kept.lock().unwrap().last().cloned().unwrap();
        let again: Paused = serde_json::from_value(serde_json::to_value(&last).unwrap()).unwrap();
        assert_eq!(again, last);
        let restarted = RunPauses::new(again);
        assert_eq!(restarted.merge_hold("ship").unwrap().by, "you");
        assert!(!restarted.hold_planned("ship", "you (merge=hold)"));
        assert!(last.pauses_only().is_unset());
    }

    /// Move to… takes `@peer` or `#squad` with no folder, and refuses a step that isn't a model
    /// step on a peer (a pull request step stays with its branch), a peer that isn't connected
    /// or can't run it, and a peer that can't take the pull request step that follows it.
    #[test]
    fn move_to_refuses_a_pull_request_step_and_a_peer_that_cant_run_the_step() {
        assert_eq!(parse_move_target("@w2").unwrap(), Target::Peer("w2".into()));
        assert_eq!(
            parse_move_target(" #any ").unwrap(),
            Target::Squad("any".into())
        );
        for bad in ["w2", "@w2:app", "#", ""] {
            assert!(parse_move_target(bad).is_err(), "{bad}");
        }
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
        }
        peers[2].shares.retain(|s| s.name != "app");
        let squads = SquadStore::default();
        let plan = Plan::parse(
            "build @w1:app verify=test Build it\nship after build pr @w1:app\n\
             ok after build approve @me Check it",
        )
        .unwrap();
        let refusal = |id: &str, to: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            move_refusal(
                &plan,
                step,
                &parse_move_target(to).unwrap(),
                &peers,
                &squads,
                None,
            )
        };
        assert_eq!(refusal("build", "@w2"), None);
        assert_eq!(refusal("build", "#any"), None);
        assert_eq!(
            refusal("ship", "@w2").as_deref(),
            Some(
                "step ship can't move: a pull request step moves once its pull request is open, \
                 to take it over; until then it stays with the peer that holds its branch"
            )
        );
        assert!(refusal("ok", "@w2").unwrap().contains("a sign-off"));
        assert_eq!(
            refusal("build", "@w9").as_deref(),
            Some("w9 is not connected")
        );
        assert!(refusal("build", "@w3").unwrap().contains("app"));
        assert!(refusal("build", "@me").is_some());
        // A pull request step that needs more than the step does: the peer must take it too.
        peers[1].shares[0].pull_requests = false;
        let build = &plan.steps[0];
        let follow = move_refusal(
            &plan,
            build,
            &Target::Peer("w2".into()),
            &peers,
            &squads,
            None,
        )
        .unwrap_or_default();
        assert!(follow.contains("for pull request step ship"), "{follow}");
    }

    /// Issue #1309: a pull request step moves once its pull request is open, to take it over:
    /// to a peer, or a squad with a member, whose folder of the step takes over pull requests
    /// (pull requests, worktrees and edit access) and is linked to the pull request's
    /// repository.
    #[test]
    fn a_pull_request_step_moves_once_open_to_a_folder_that_can_take_it_over() {
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
            share.worktrees = true;
            share.pull_request_takeover = true;
            share.repo = Some("acme/app".into());
        }
        peers[2].shares[0].repo = Some("acme/other".into());
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["w2".into(), "w3".into()])
            .unwrap();
        squads.set("others", vec!["w3".into()]).unwrap();
        let plan = Plan::parse("build @w1:app Build it\nship after build pr @w1:app").unwrap();
        let ship = &plan.steps[1];
        let pull = crate::pulls::retry::PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let refusal = |peers: &[PeerInfo], to: &str, pull| {
            move_refusal(
                &plan,
                ship,
                &parse_move_target(to).unwrap(),
                peers,
                &squads,
                pull,
            )
        };
        let unopened = refusal(&peers, "@w2", None).unwrap();
        assert!(
            unopened.contains("moves once its pull request is open"),
            "{unopened}"
        );
        assert_eq!(refusal(&peers, "@w2", Some(&pull)), None);
        assert_eq!(refusal(&peers, "#devboxes", Some(&pull)), None);
        assert_eq!(
            refusal(&peers, "@w3", Some(&pull)).as_deref(),
            Some("folder 'app' on w3 isn't linked to the repository of pull request #7")
        );
        let others = refusal(&peers, "#others", Some(&pull)).unwrap();
        assert!(
            others.starts_with("no online member of #others can run it"),
            "{others}"
        );
        peers[1].shares[0].pull_request_takeover = false;
        let refused = refusal(&peers, "@w2", Some(&pull)).unwrap();
        assert!(
            refused.contains("folder 'app' on w2 doesn't take over pull requests"),
            "{refused}"
        );
        peers[1].shares.retain(|s| s.name != "app");
        let refused = refusal(&peers, "@w2", Some(&pull)).unwrap();
        assert!(refused.contains("w2 shares no folder 'app'"), "{refused}");
    }
}
