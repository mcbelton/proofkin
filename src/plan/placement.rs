//! Where a step goes: the peer, or the member of its squad, that can run it now (see
//! [`choose_peer`]).

use std::collections::HashMap;

use anyhow::{Result, anyhow, bail};

use super::checking::{
    allowing, checks_held_back, pull_request_routing_note, pull_request_version_warning,
    same_peer_note, unable,
};
use super::forecast::{
    HeavyWork, by_forecast, clearly_roomier, held_back, lighter_machine, roomier, roomier_machine,
};
use super::{SquadStore, Step, Target};
use crate::agent::{PeerGone, PeerInfo, PeerPaused, UpgradeDrain};
use crate::check_history::{CheckHistory, sooner_text, timed_out_text};
use crate::llm::policy::tools::{NO_POWERSHELL, NoPowershell, POWERSHELL};
use crate::protocol::{Origin, Phase, Progress, Waiting};

/// The peer [`choose_peer`] picked, and what the step's card and result say about it.
#[derive(Debug, Clone)]
pub struct Choice {
    pub peer: PeerInfo,
    /// The card and result's warning about an older peer or a check that had to run
    /// on the peer that made the work.
    pub note: Option<String>,
    /// Why a squad step went to this member rather than the one with the fewest tasks
    /// first by name: machine load, the boss's evidence about checks, the forecast of
    /// where it finishes soonest (see [`choose_peer`]) or, on the boss's own machine, no
    /// member elsewhere with a free slot (#1714).
    pub why: Option<String>,
}

/// Picks the peer for `step`: the named peer, or an online squad member (any connected peer
/// for the built-in `#any`) that serves the provider (and the folder, if one is named).
/// Pass the maker of work `step` checks as `checked_work_by`, not the maker of work it
/// builds on. A squad step goes to another member if one can run it; otherwise it runs on
/// the maker, and the choice says so. A member whose machine runs as many tasks as its budget
/// allows, and every other member of that machine, is left out while a member on another
/// machine can run it (#2266). Of the members left, one whose last run of one of the step's
/// checks (`verify=`) in its folder timed out, as `history` says, is left out while another
/// one didn't; then the least busy machine goes first, then the least busy
/// member, then the one whose checks typically take the least time (one with no history
/// comes after those with one), then by name. The choice says why when that isn't the
/// fewest tasks first by name. With telemetry for each of them (issue #1113), the forecast
/// orders the members the gates leave instead: the step goes where it is expected to finish
/// soonest, without taking a machine past its floors or ceiling, and a heavy step not beside
/// another (see `by_forecast`), saying why when that isn't the fewest tasks first by name.
pub fn choose_peer(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    busy: &HashMap<String, usize>,
    checked_work_by: Option<&str>,
    history: &CheckHistory,
) -> Result<Choice> {
    choose_peer_with(
        step,
        peers,
        squads,
        busy,
        &HashMap::new(),
        &[],
        checked_work_by,
        history,
        None,
        false,
        &HashMap::new(),
        None,
        None,
        |_| None,
    )
}

/// A squad step waits at the boss, saying why: its members are paused, draining, full or kept
/// off this machine, have no PowerShell 7 for its model's shell, or none is on a managed machine
/// (see [`super::managed`]).
#[derive(Debug)]
pub(super) struct PausedSquad(pub(super) String);

impl std::fmt::Display for PausedSquad {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for PausedSquad {}

pub(crate) fn pause_wait(error: &anyhow::Error) -> Option<String> {
    if let Some(pause) = error.downcast_ref::<PeerPaused>() {
        Some(pause.waiting())
    } else if let Some(wait) = error.downcast_ref::<ModelWait>() {
        Some(wait.text.clone())
    } else if let Some(wait) = error.downcast_ref::<UpgradeHold>() {
        Some(wait.0.clone())
    } else {
        error.downcast_ref::<PausedSquad>().map(ToString::to_string)
    }
}

/// A step waits at the boss for a peer that can run its model (#1963): its pinned peer's
/// provider refused the model a short while ago, or no member of its squad can run it now
/// (its provider refused it, its sign-in failed there (#4476), or its model list lacks it or is
/// empty). A pinned step with a fallback squad goes there at once instead. One pinned to a peer
/// whose provider's sign-in failed still goes there, and waits so once it failed there itself.
/// A step pinned to a Windows peer without a PowerShell 7 for its model's shell waits so too
/// (#4895).
#[derive(Debug)]
pub(crate) struct ModelWait {
    /// What its card says while it waits.
    pub(super) text: String,
    /// Why, in short, for its result when it moves: "w1: Copilot refused claude-opus-5.5 at
    /// 09:05".
    pub(super) why: String,
}

impl std::fmt::Display for ModelWait {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl std::error::Error for ModelWait {}

/// A model step pinned to a peer that drains waits at the boss for the peer's upgrade, saying
/// so (#4163).
#[derive(Debug)]
pub(super) struct UpgradeHold(String);

impl std::fmt::Display for UpgradeHold {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for UpgradeHold {}

/// The model `peer` would run `step` with: the one it names, else the one the peer runs tasks
/// that name none on (its default, or the first it allows: see
/// [`crate::models::ModelChoice::pick`]). None: neither says.
fn needed_model(step: &Step, peer: &PeerInfo) -> Option<String> {
    step.model.clone().or_else(|| {
        crate::models::choice(&peer.models, step.provider)
            .pick(None)
            .ok()
            .flatten()
    })
}

/// The refusal of `step`'s model by `peer`'s provider that placement still goes by at `now`
/// (#1963), for a step a model runs. A sign-in that failed there isn't one (see
/// [`signed_out`]).
fn recent_refusal<'a>(
    step: &Step,
    peer: &'a PeerInfo,
    now: u64,
) -> Option<&'a crate::model_refusals::Refusal> {
    if !step.runs_model() {
        return None;
    }
    let model = needed_model(step, peer);
    peer.refusals.iter().find(|refusal| {
        !refusal.sign_in && refusal.recent(now) && refusal.covers(step.provider, model.as_deref())
    })
}

/// The failed sign-in of `step`'s provider on `peer` (#4476), for a step a model runs, whatever
/// the model.
pub(super) fn signed_out<'a>(
    step: &Step,
    peer: &'a PeerInfo,
) -> Option<&'a crate::model_refusals::Refusal> {
    peer.refusals
        .iter()
        .find(|refusal| refusal.stops(step.provider))
        .filter(|_| step.runs_model())
}

/// The wait of a step that failed on `peer`, which it is pinned to, because its provider's
/// sign-in did (#4476): it goes there again once a task of the provider's succeeds there, so it
/// asks for one. None once one did.
pub(super) fn signed_out_wait(step: &Step, peer: &PeerInfo) -> Option<ModelWait> {
    let failure = signed_out(step, peer)?;
    Some(ModelWait {
        text: format!(
            "waiting: {}, then send it a {} task by name, or move it (Move to…)",
            failure.warning(&peer.name),
            crate::model_refusals::provider_name(step.provider)
        ),
        why: format!("{}: {}", peer.name, failure.summary()),
    })
}

/// Why a squad's placement skips `peer` for `step` at `now` (#1963): its provider's sign-in
/// failed there (#4476), its provider refused the model the step needs a short while ago
/// ("Copilot refused claude-opus-5.5 at 09:05"), or its model list lacks it or is empty. A peer
/// whose list the boss never read isn't skipped.
pub(crate) fn model_refusal(step: &Step, peer: &PeerInfo, now: u64) -> Option<String> {
    if !step.runs_model() {
        return None;
    }
    if let Some(refusal) = signed_out(step, peer).or_else(|| recent_refusal(step, peer, now)) {
        return Some(refusal.summary());
    }
    unlisted_model(step, peer)
}

/// Why `peer`'s model list keeps model step `step` off it in a squad: it is empty, or lacks the
/// model the step would run on there, its own or the peer's default. None when the boss never
/// read the list.
fn unlisted_model(step: &Step, peer: &PeerInfo) -> Option<String> {
    let list = peer.offers.get(&step.provider)?;
    let provider = crate::model_refusals::provider_name(step.provider);
    if list.is_empty() {
        return Some(format!("its {provider} model list is empty"));
    }
    let model = needed_model(step, peer)?;
    (!list
        .iter()
        .any(|offered| offered.id.eq_ignore_ascii_case(&model)))
    .then(|| format!("its {provider} model list doesn't offer {model}"))
}

/// Why `peer` would refuse `step` for its model's shell (#4895), after "it" or its name
/// [`NO_POWERSHELL`]: it is a Windows worker that reports no PowerShell 7, and Copilot would get a
/// shell there, for the step itself or, for a pull request step, for its rounds
/// ([`super::pull_requests::with_round_provider`] gives it their provider). A step that only
/// reads, or goes to a folder without full access, has none. None as well for a peer that reports
/// nothing, such as an older one.
pub(super) fn no_shell(step: &Step, peer: &PeerInfo) -> Option<NoPowershell> {
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    let gets_shell = if step.pr {
        !(step.update_off && step.comments_off && step.ci_off)
    } else {
        step.runs_model() && !step.read_only
    };
    let provider = if step.pr {
        crate::pulls::rounds_run_on(Some(step.provider), &peer.capabilities)
    } else {
        Some(step.provider)
    };
    let gets_shell = gets_shell
        && provider == Some(crate::llm::Provider::Copilot)
        && peer
            .shares
            .iter()
            .any(|share| share.name == folder && share.access == crate::llm::Access::Full);
    peer.load?.no_powershell.filter(|_| gets_shell)
}

/// Whether `peer` has the model and the shell a squad's placement asks of a member for `step`.
/// What passes by itself, such as a recent refusal, a pause or a full queue, doesn't count.
pub(super) fn equipped(step: &Step, peer: &PeerInfo) -> bool {
    (!step.runs_model() || unlisted_model(step, peer).is_none()) && no_shell(step, peer).is_none()
}

/// Which of a squad's `members` have no PowerShell 7 for a step's shell, each with why, and what
/// helps: nothing to do while Proofkin brings one of them its own.
fn no_shell_anywhere(members: &[(String, NoPowershell)]) -> String {
    let names: Vec<&str> = members.iter().map(|(name, _)| name.as_str()).collect();
    let first = |why| members.iter().find(|(_, reason)| *reason == why);
    let help = if let Some((name, _)) = first(NoPowershell::Bringing) {
        format!("Proofkin is bringing it to {name}")
    } else if first(NoPowershell::Missing).is_some() {
        format!("on one of them, run `{}`", POWERSHELL.help)
    } else {
        "their tools on the Peers page say what helps".to_owned()
    };
    let have = if names.len() == 1 { "has" } else { "have" };
    format!("{} {have} none; {help}", names.join(", "))
}

/// What a step pinned to `peer` says while it waits for the peer's provider to run its model
/// again (#1963): the refusal, when the step goes to it again, and that its owner may move it.
/// None while the peer can run it.
pub fn model_wait(step: &Step, peer: &PeerInfo) -> Option<String> {
    pinned_model_wait(step, peer).map(|wait| wait.text)
}

fn pinned_model_wait(step: &Step, peer: &PeerInfo) -> Option<ModelWait> {
    let refusal = recent_refusal(step, peer, crate::runs::unix_now())?;
    let text = format!(
        "waiting: {} on {}: \"{}\"; it goes to {} again at {}, or move it (Move to…)",
        refusal.summary(),
        peer.name,
        refusal.said,
        peer.name,
        refusal.again()
    );
    let why = format!("{}: {}", peer.name, refusal.summary());
    Some(ModelWait { text, why })
}

/// A squad step waits at the boss: every member that could run it has its folder at its
/// task limit (#1286). It goes to the first member whose folder frees up.
#[derive(Debug)]
pub(crate) struct FolderWait(pub(super) String);

impl std::fmt::Display for FolderWait {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for FolderWait {}

/// A squad step that checks another step's work waits at the boss for a member other than the
/// one that did that work (#1671): work is kept off the boss's machine, and the only others
/// that can run it are there. It goes to the first that can take it, as a step waiting for a
/// free folder does (#1286).
#[derive(Debug)]
pub(crate) struct IndependentWait(pub(super) String);

impl std::fmt::Display for IndependentWait {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for IndependentWait {}

/// Whether `error` says a squad step waits at the boss for a member to take it: a free folder
/// ([`FolderWait`]) or a member other than the one that did the work it checks
/// ([`IndependentWait`]). It goes to the first that can.
pub(crate) fn waits_for_member(error: &anyhow::Error) -> bool {
    error.is::<FolderWait>() || error.is::<IndependentWait>()
}

/// How busy a member's folder is for a step that edits there (#1286): the editing tasks
/// in it, running or waiting for it, and how many it runs at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderUse {
    pub folder: String,
    pub used: u32,
    pub limit: u32,
    /// The boss's own tasks there, by name, e.g. "plan 402's build"; the rest are others'.
    pub by: Vec<String>,
}

impl FolderUse {
    /// Whether the folder runs as many tasks as it may: a step sent there would wait.
    pub fn full(&self) -> bool {
        self.used >= self.limit
    }

    /// Who uses it, e.g. "plan 402's build is using it".
    pub fn users(&self) -> String {
        folder_users(&self.by, self.used)
    }
}

/// Who uses a folder, e.g. "plan 402's build is using it" or "plan 402's build and another
/// agent's task are using it": the boss's own tasks there by name, `used` in all.
fn folder_users(own: &[String], used: u32) -> String {
    let mut parts = own.to_vec();
    let others = used.saturating_sub(own.len() as u32);
    match others {
        0 if parts.is_empty() => parts.push("another task".to_owned()),
        0 => {}
        1 => parts.push("another agent's task".to_owned()),
        n => parts.push(format!("{n} other agents' tasks")),
    }
    let verb = if own.len() as u32 + others > 1 {
        "are"
    } else {
        "is"
    };
    let named = match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => parts.concat(),
    };
    format!("{named} {verb} using it")
}

/// How the boss names a task of its own it sent: "plan 402's build", "step build" or
/// "task #4".
pub(super) fn origin_name(origin: &Origin) -> String {
    match (origin.plan, origin.step.as_deref(), origin.task) {
        (Some(plan), Some(step), _) => format!("plan {plan}'s {step}"),
        (None, Some(step), _) => format!("step {step}"),
        (_, None, Some(task)) => format!("task #{task}"),
        _ => "one of your tasks".to_owned(),
    }
}

/// How busy `peer`'s folder is for `step` (#1286), with `own` the boss's tasks there by
/// name: none unless the step edits a folder that has a task limit. An older peer reports
/// neither its folders' limits nor their tasks: each of its folders counts as running one
/// task at a time, the boss's own.
pub(crate) fn folder_use(step: &Step, peer: &PeerInfo, own: &[String]) -> Option<FolderUse> {
    if step.pr || step.team.is_some() || step.approve || step.availability.is_some() {
        return None;
    }
    editing_use(step, peer, own)
}

/// How busy `peer`'s folder is for a round of pull request step `step` (#1670): a review,
/// CI-fix or conflict round edits there as a step does (see [`folder_use`]), though the step
/// itself mostly waits for GitHub.
pub(crate) fn round_folder_use(step: &Step, peer: &PeerInfo, own: &[String]) -> Option<FolderUse> {
    step.pr.then(|| editing_use(step, peer, own)).flatten()
}

fn editing_use(step: &Step, peer: &PeerInfo, own: &[String]) -> Option<FolderUse> {
    let folder = step.share.as_deref()?;
    let share = peer.shares.iter().find(|share| share.name == folder)?;
    if share.access < crate::llm::Access::WorkspaceWrite {
        return None;
    }
    let limit = share.folder_limit()?;
    let yours = share.tasks.map_or(0, |tasks| tasks.yours);
    Some(FolderUse {
        folder: folder.to_owned(),
        used: share.others_tasks() + yours.max(own.len() as u32),
        limit,
        by: own.to_vec(),
    })
}

/// The folder a step queued on its peer waits for (#1286), as the peer says it: "waiting for
/// folder proofkin: another task works there (next in line)", after the round that waits when
/// the peer names it (a pull request step's, #1670). None for any other progress.
pub(super) fn queued_folder(progress: &Progress) -> Option<&str> {
    folder_wait(progress).map(|(_, folder, _)| folder)
}

/// What a step queued for its folder waits for, as its peer says (see [`queued_folder`]):
/// what of it waits ("CI fix 1 of 3: ", or nothing), the folder, and its place in line.
fn folder_wait(progress: &Progress) -> Option<(&str, &str, &str)> {
    if progress.phase != Phase::Queued {
        return None;
    }
    let (what, rest) = progress.text.split_once("waiting for folder ")?;
    let (folder, place) = rest.split_once(": another task works there")?;
    Some((what, folder, place))
}

/// What a step queued on `peer` for its folder says it waits for (#1286), in place of the
/// member's "waiting for folder proofkin: another task works there (next in line)": e.g.
/// "waiting for worker3's proofkin folder: plan 402's build is using it (next in line)",
/// with `own` the boss's other tasks there by name, after the round that waits when its peer
/// names it (#1670). None for any other progress.
pub(super) fn folder_queue_card(
    progress: &Progress,
    peer: &str,
    own: &[String],
) -> Option<Progress> {
    let (what, folder, place) = folder_wait(progress)?;
    let users = folder_users(own, own.len() as u32);
    Some(Progress {
        text: format!("{what}waiting for {peer}'s {folder} folder: {users}{place}"),
        waiting: Some(Waiting::Folder),
        ..progress.clone()
    })
}

/// Why a member can't start a step now for want of a task slot (#1714), as its agent would
/// queue the step (#1670): its slots are all in use or taken by the tasks waiting for one, or
/// its machine runs as many tasks as its budget allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NoFreeSlot {
    /// `running` of its `slots` in use, and `queued` tasks waiting for one.
    Member {
        running: u32,
        slots: u32,
        queued: u32,
    },
    /// Its machine runs `running` tasks, as many as its `budget` allows.
    Machine { running: u32, budget: u32 },
}

impl NoFreeSlot {
    /// What keeps `peer` from starting a step now, of its slots and its machine's task budget:
    /// none while it has a free slot and its machine is under its budget. A machine without a
    /// budget is under it, and a peer that doesn't say how busy it is (an older one) has a free
    /// slot.
    pub(super) fn of(peer: &PeerInfo) -> Option<Self> {
        if let Some(load) = peer.load
            && load.slots <= load.running.saturating_add(load.queued)
        {
            return Some(Self::Member {
                running: load.running,
                slots: load.slots,
                queued: load.queued,
            });
        }
        Self::machine(peer)
    }

    /// What keeps `peer` from starting a step now of its machine's task budget alone, as its
    /// last report says: its machine runs as many tasks as its budget allows (#2266).
    pub(super) fn machine(peer: &PeerInfo) -> Option<Self> {
        let machine = peer.machine.as_ref()?;
        let budget = machine
            .task_budget
            .filter(|budget| machine.tasks_running >= *budget)?;
        Some(Self::Machine {
            running: machine.tasks_running,
            budget,
        })
    }

    /// How the card of a step that went to the boss's machine names it for member `name`:
    /// "devbox 2 of 2", "devbox 1 of 2 and 1 queued" or "devbox2's machine 4 of 4".
    pub(super) fn named(self, name: &str) -> String {
        match self {
            Self::Member {
                running,
                slots,
                queued: 0,
            } => format!("{name} {running} of {slots}"),
            Self::Member {
                running,
                slots,
                queued,
            } => format!("{name} {running} of {slots} and {queued} queued"),
            Self::Machine { running, budget } => format!("{name}'s machine {running} of {budget}"),
        }
    }
}

/// How many tasks `peer`'s machine runs, and its task budget, when it runs as many as that budget
/// allows, as the last report of `peer`, or of another of `members` on that machine, says
/// (#2266): one agent's report of their machine can lag behind another's.
pub(super) fn budget_full<'a>(
    peer: &'a PeerInfo,
    members: impl IntoIterator<Item = &'a PeerInfo>,
) -> Option<(u32, u32)> {
    let id = &peer.machine.as_ref()?.id;
    std::iter::once(peer)
        .chain(members)
        .filter(|member| member.machine.as_ref().is_some_and(|m| &m.id == id))
        .find_map(|member| match NoFreeSlot::machine(member)? {
            NoFreeSlot::Machine { running, budget } => Some((running, budget)),
            NoFreeSlot::Member { .. } => None,
        })
}

/// The machine of the member a step, or a pull request step's round, is queued on, when that
/// member says the work waits there for a free slot in its machine's task budget (#2266): no
/// other member of that machine can start it now either, whatever the machine's last reports
/// say. Its ID, that member, and how many of its slots are in use as it says ("1 of 1 in use").
/// For a WSL agent counted with its Windows host (#2268), the ID of its own Proofkin home, whose
/// budget counts only the tasks of that home's agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FullMachine {
    id: String,
    holder: String,
    used: Option<String>,
}

impl FullMachine {
    /// `holder`'s machine, when what it says of the work it queued (`said`: "CI fix 2 of 3:
    /// waiting for a free slot on this machine: 1 of 1 in use (next in line)") is that the work
    /// waits for its machine's task budget. None for any other wait, and for a holder that
    /// doesn't say which machine it runs on.
    pub(super) fn of(holder: &PeerInfo, said: &str) -> Option<Self> {
        let machine = holder.machine.as_ref()?;
        let (_, rest) = said.split_once(crate::check_slots::MACHINE_FULL)?;
        let used = rest
            .strip_prefix(": ")
            .and_then(|rest| rest.split([';', '(']).next())
            .map(str::trim)
            .filter(|used| !used.is_empty())
            .map(str::to_owned);
        Some(Self {
            id: machine.joined_from.as_ref().unwrap_or(&machine.id).clone(),
            holder: holder.name.clone(),
            used,
        })
    }

    /// Why `member`, another member of that machine, can't start the work now: "office2 is on
    /// office's machine, which has no free slot (1 of 1 in use)". None for a member elsewhere.
    pub(super) fn holds(&self, member: &PeerInfo) -> Option<String> {
        let here = member.machine.as_ref().is_some_and(|m| {
            m.id == self.id || m.joined_from.as_ref().is_some_and(|home| *home == self.id)
        });
        (here && member.name != self.holder).then(|| {
            let used = self.used.as_ref().map(|used| format!(" ({used})"));
            format!(
                "{} is on {}'s machine, which has no free slot{}",
                member.name,
                self.holder,
                used.unwrap_or_default()
            )
        })
    }
}

/// Whether `peer` runs off the boss's own machine (`own_machine`): on another one, or on one
/// it doesn't name.
pub(crate) fn off_machine(peer: &PeerInfo, own_machine: Option<&str>) -> bool {
    own_machine.is_none_or(|own| peer.machine.as_ref().is_none_or(|m| m.id != own))
}

/// What a squad step says while it waits for the hourly limit of the members of #`squad` that
/// could run it (#2205), `held` naming each: "waiting for w1's hourly limit (20 tasks): it frees
/// one at 23:41", or, for several, "waiting for an hourly limit on #devs: w1's hourly limit (20
/// tasks): it frees one at 23:41; w2's hourly limit (5 tasks): it frees one at 23:50".
fn quota_wait(squad: &str, held: &[(String, crate::agent::QuotaStand)]) -> String {
    match held {
        [(name, quota)] => quota.waiting(name),
        _ => format!(
            "waiting for an hourly limit on #{squad}: {}",
            held.iter()
                .map(|(name, quota)| quota.of(name))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    }
}

/// Why a squad step goes to `peer`, an agent on the boss's own machine, rather than to a member
/// elsewhere (#1714): no member elsewhere can start it now, `full` naming each of them without a
/// free slot (see [`NoFreeSlot::named`]). What else its card says (`more`) follows, each as
/// placement says it ("on office: ...").
pub(super) fn own_machine_why(peer: &str, full: &[String], more: &[String]) -> String {
    let head = if full.is_empty() {
        format!("on {peer} (the boss's machine): no member elsewhere can start it now")
    } else {
        format!(
            "on {peer} (the boss's machine): no member elsewhere has a free slot ({})",
            full.join(", ")
        )
    };
    let on = format!("on {peer}: ");
    let more = more
        .iter()
        .map(|more| more.strip_prefix(&on).unwrap_or(more));
    std::iter::once(head.as_str())
        .chain(more)
        .collect::<Vec<_>>()
        .join("; ")
}

/// How the card of a squad step that checks the work of another says it left out `by`, the
/// member that did that work (#402, #1671): "devbox skipped: it did docs, which this step
/// checks".
pub(super) fn maker_skipped_text(step: &Step, by: &str) -> String {
    let did = checked_work(step);
    format!("{by} skipped: it did {did}, which this step checks")
}

/// What a step that checks another's work names it: the step it applies.
fn checked_work(step: &Step) -> &str {
    match step.apply.as_slice() {
        [one] => one.as_str(),
        _ => "the work it checks",
    }
}

/// What the card of a pull request step says when it goes to the peer that holds its branch on
/// the boss's own machine, though work is kept off that machine (#3938).
pub(super) const BRANCH_HERE: &str =
    "runs here though work is kept off this machine: its branch is here";

/// `note`, which takes the place of a step's note `before`, still saying [`BRANCH_HERE`] first
/// if that did.
pub(super) fn still_branch_here(before: Option<&str>, note: String) -> String {
    match before {
        Some(before) if before.starts_with(BRANCH_HERE) => format!("{BRANCH_HERE}; {note}"),
        _ => note,
    }
}

/// Adds a step's `note` to what its card says (`text`), without what `text` says already.
pub(super) fn add_note(text: &mut String, note: &str) {
    let (here, rest) = match note
        .strip_prefix(BRANCH_HERE)
        .and_then(|rest| rest.strip_prefix("; "))
    {
        Some(rest) => (Some(BRANCH_HERE), rest),
        None => (None, note),
    };
    for part in here.into_iter().chain([rest]) {
        if !text.contains(part) {
            text.push_str("; ");
            text.push_str(part);
        }
    }
}

/// [`choose_peer`], knowing more, among it the boss's own machine (`own_machine`): a squad
/// step goes to an agent there only while no member elsewhere can run it, or no member
/// elsewhere can start it now and one there can (see [`NoFreeSlot`], #1714), and never with
/// work kept off it (`work_off`). A check's independence (#402) comes first (#1671): it goes
/// there rather than to the member that did the work it checks, and with work kept off it
/// waits for a member elsewhere instead ([`IndependentWait`]). Only a pull request step whose
/// branch a peer there holds (`holder`) still goes to that peer, while no member elsewhere can
/// run it, its note saying so ([`BRANCH_HERE`], #3938). While a peer drains to upgrade
/// (`draining`), a model or team step pinned to it waits for the upgrade ([`UpgradeHold`],
/// #4163).
#[allow(clippy::too_many_arguments)]
pub(super) fn choose_peer_with(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    busy: &HashMap<String, usize>,
    pending_by_machine: &HashMap<String, u64>,
    heavy: &[HeavyWork],
    checked_work_by: Option<&str>,
    history: &CheckHistory,
    own_machine: Option<&str>,
    work_off: bool,
    draining: &HashMap<String, UpgradeDrain>,
    holder: Option<&str>,
    folders: Option<&HashMap<String, FolderUse>>,
    route_refusal: impl Fn(&PeerInfo) -> Option<String>,
) -> Result<Choice> {
    let other_refusal = |peer: &PeerInfo| unable(step, peer).or_else(|| route_refusal(peer));
    let refusal = |peer: &PeerInfo| {
        peer.pause()
            .map(|pause| pause.summary())
            .or_else(|| other_refusal(peer))
    };
    match &step.target {
        Target::Workiq => bail!("@workiq steps are asked of Work IQ, never sent to a peer"),
        Target::Peer(name) => {
            let peer = peers
                .iter()
                .find(|p| &p.name == name)
                .ok_or_else(|| PeerGone(format!("{name} is not connected")))?;
            if let Some(pause) = peer.pause() {
                return Err(pause.into());
            }
            // Its provider refused the step's model a short while ago (#1963): it waits for
            // the peer to run it again, saying why, rather than fail there.
            if let Some(wait) = pinned_model_wait(step, peer) {
                return Err(wait.into());
            }
            if let Some(why) = other_refusal(peer) {
                bail!("{why}");
            }
            // Its model's shell would have no PowerShell 7 there (#4895).
            if let Some(why) = no_shell(step, peer) {
                return Err(ModelWait {
                    text: format!(
                        "waiting: {name} {NO_POWERSHELL}: {}, or move the step (Move to…)",
                        why.help()
                    ),
                    why: format!("{name} {NO_POWERSHELL}"),
                }
                .into());
            }
            // It drains to upgrade: started now, the step would hold the upgrade off (#4163).
            // A pull request step for a branch it holds still goes there (#1249).
            if (step.runs_model() || step.team.is_some())
                && let Some(text) = draining.get(name).and_then(|drain| drain.pinned_wait(name))
            {
                return Err(UpgradeHold(text).into());
            }
            // Its queue is full: the step waits here until it has room, as it would refuse it.
            if let Some(full) = peer.load.and_then(|load| load.queue_full_text(name)) {
                return Err(PausedSquad(format!("waiting: {full}")).into());
            }
            // It reached its hourly limit for this agent (#2205): the step waits here until a
            // task leaves its hour, as it would refuse it.
            if let Some(quota) = peer.load.and_then(|load| load.quota_hold()) {
                return Err(PausedSquad(quota.waiting(name)).into());
            }
            Ok(Choice {
                peer: peer.clone(),
                note: pull_request_version_warning(step, peer),
                why: None,
            })
        }
        Target::Squad(name) => {
            let online = squads
                .online(name, peers)
                .ok_or_else(|| anyhow!("there is no squad named {name}"))?;
            if online.is_empty() {
                return Err(crate::agent::PeerGone(format!(
                    "no online member of squad #{name} can run it"
                ))
                .into());
            }
            let able: Vec<&PeerInfo> = online
                .iter()
                .copied()
                .filter(|p| refusal(p).is_none())
                .collect();
            let mut pool = allowing(step, able);
            let mut skipped: Vec<String> = Vec::new();
            // Not to a member that can't run its model now (#1963): its provider refused it a
            // short while ago, or its model list lacks it. With none that can, it waits.
            let now = crate::runs::unix_now();
            let mut model_skipped: Vec<String> = Vec::new();
            let mut all_signed_out = true;
            pool.retain(|p| match model_refusal(step, p, now) {
                Some(why) => {
                    all_signed_out &= signed_out(step, p).is_some();
                    model_skipped.push(format!("{} skipped: {why}", p.name));
                    false
                }
                None => true,
            });
            skipped.extend(model_skipped.iter().cloned());
            // Never to a Windows member without a PowerShell 7 for its model's shell: it would
            // refuse the step (#4895). With none that has one, the step waits.
            let mut shell_less: Vec<(String, NoPowershell)> = Vec::new();
            pool.retain(|p| match no_shell(step, p) {
                Some(why) => {
                    skipped.push(format!("{} skipped: it {NO_POWERSHELL}", p.name));
                    shell_less.push((p.name.clone(), why));
                    false
                }
                None => true,
            });
            // Not to a peer draining so it can upgrade: the work it has goes on until it is idle.
            // A pull request step for the branch it holds (`holder`) follows that work: it still
            // takes it when no other member can (#1249), as one that work is kept off can't.
            // One whose upgrade failed drains no more.
            let draining: HashMap<&str, String> = draining
                .iter()
                .filter(|(_, drain)| !drain.failed)
                .map(|(peer, drain)| (peer.as_str(), drain.why()))
                .collect();
            let follows = step.pr
                && holder.is_some_and(|holder| {
                    draining.contains_key(holder)
                        && pool.iter().any(|p| p.name == holder)
                        && pool.iter().all(|p| {
                            p.name == holder
                                || draining.contains_key(p.name.as_str())
                                || (work_off && !off_machine(p, own_machine))
                        })
                });
            let mut drained: Vec<String> = Vec::new();
            pool.retain(|p| match draining.get(p.name.as_str()) {
                Some(why) if follows && holder == Some(p.name.as_str()) => {
                    skipped.push(format!(
                        "{} is {why}, but takes this step: only it holds its branch",
                        p.name
                    ));
                    true
                }
                Some(why) => {
                    skipped.push(format!("{} skipped: {why}", p.name));
                    drained.push(p.name.clone());
                    false
                }
                None => true,
            });
            // Never a member at its hourly limit for this agent: it would refuse the task
            // (#2205). With none that has room, the step waits for one.
            let mut quota_held: Vec<(String, crate::agent::QuotaStand)> = Vec::new();
            pool.retain(|p| match p.load.and_then(|load| load.quota_hold()) {
                Some(quota) => {
                    skipped.push(quota.skipped(&p.name));
                    quota_held.push((p.name.clone(), quota));
                    false
                }
                None => true,
            });
            // Never on the boss's own machine, with work kept off it, but for a pull request step
            // whose branch a peer there holds: it goes to that peer while no member elsewhere
            // can run it (#3938).
            let elsewhere = |p: &&PeerInfo| off_machine(p, own_machine);
            let holds = |p: &&PeerInfo| holder == Some(p.name.as_str());
            let branch_here =
                work_off && step.pr && !pool.iter().any(elsewhere) && pool.iter().any(holds);
            let mut kept_off: Vec<String> = Vec::new();
            if branch_here {
                pool.retain(holds);
            } else if work_off {
                kept_off = pool
                    .iter()
                    .filter(|p| !elsewhere(p))
                    .map(|p| p.name.clone())
                    .collect();
                pool.retain(elsewhere);
            }
            // Its check is independent: another member does it, if one can (#402), though only
            // one on the boss's own machine can (#1671). With work kept off that machine, it
            // waits for one elsewhere rather than go to the member that did the work.
            let mut maker_skipped = None;
            if let Some(by) = checked_work_by {
                let did = checked_work(step);
                let other = |p: &&PeerInfo| p.name != by;
                if pool.iter().any(other) {
                    // Should it go to the boss's machine instead, its card says why (below).
                    if pool.iter().any(|p| !other(p) && elsewhere(p)) {
                        maker_skipped = Some(maker_skipped_text(step, by));
                    }
                    pool.retain(other);
                } else if !kept_off.is_empty() && !pool.is_empty() {
                    return Err(IndependentWait(format!(
                        "waiting for a member other than {by}, which did {did}: work is kept off \
                         this machine ({} {} on it) and no other member of #{name} elsewhere can \
                         run it; proofkin machine work on lets it run here",
                        kept_off.join(", "),
                        if kept_off.len() == 1 { "is" } else { "are" }
                    ))
                    .into());
                }
            }
            // Not on the boss's own machine, if a member elsewhere can run it, unless none
            // elsewhere can start it now and one there can (#1714): then to one there that can,
            // its card naming those elsewhere. With none that can start it now, elsewhere.
            let at_limit = |name: &str| folders?.get(name).filter(|used| used.full());
            let mut full_elsewhere = None;
            if pool.iter().any(elsewhere) {
                let starts = |p: &&PeerInfo| NoFreeSlot::of(p).is_none();
                // One there must also pass the rules below that skip a member while another can
                // run the step: its machine above its floors, its folder free and its tools able
                // to pass the step's checks.
                let starts_there = |p: &&PeerInfo| {
                    !elsewhere(p)
                        && starts(p)
                        && held_back(p).is_none()
                        && at_limit(&p.name).is_none()
                        && checks_held_back(step, p).is_empty()
                };
                if !pool.iter().any(|p| elsewhere(p) && starts(p)) && pool.iter().any(&starts_there)
                {
                    let full: Vec<String> = pool
                        .iter()
                        .filter(|p| elsewhere(p))
                        .filter_map(|p| Some(NoFreeSlot::of(p)?.named(&p.name)))
                        .collect();
                    full_elsewhere = Some(full);
                    pool.retain(starts_there);
                } else {
                    pool.retain(elsewhere);
                }
            }
            if !pool.iter().any(elsewhere) {
                // On the boss's machine: its card says why not on the member that did the work.
                skipped.extend(maker_skipped);
            }
            // Not on a machine its agent holds tasks back on, if another member can run it.
            let short: Vec<(String, String)> = pool
                .iter()
                .filter_map(|p| Some((p.name.clone(), held_back(p)?)))
                .collect();
            if !short.is_empty() && short.len() < pool.len() {
                pool.retain(|p| !short.iter().any(|(name, _)| name == &p.name));
                skipped.extend(
                    short
                        .into_iter()
                        .map(|(name, why)| format!("{name} skipped: {why}")),
                );
            }
            // Not on a machine that runs as many tasks as its budget allows, nor on any other
            // member of that machine, if a member on another machine can run it (#2266): it
            // would wait there for a free slot.
            let budgets: Vec<(String, String)> = pool
                .iter()
                .filter_map(|p| {
                    let (running, budget) = budget_full(p, online.iter().copied())?;
                    let why =
                        format!("its machine has no free slot ({running} of {budget} in use)");
                    Some((p.name.clone(), why))
                })
                .collect();
            if !budgets.is_empty() && budgets.len() < pool.len() {
                pool.retain(|p| !budgets.iter().any(|(name, _)| name == &p.name));
                skipped.extend(
                    budgets
                        .into_iter()
                        .map(|(name, why)| format!("{name} skipped: {why}")),
                );
            }
            // Not where the folder's Rust or another tool fails the step's checks, if another
            // member's can pass them.
            let behind: Vec<(String, String)> = pool
                .iter()
                .filter_map(|p| {
                    let why = checks_held_back(step, p);
                    (!why.is_empty()).then(|| (p.name.clone(), why.join("; ")))
                })
                .collect();
            if !behind.is_empty() && behind.len() < pool.len() {
                let share = step.share.as_deref().unwrap_or_default();
                pool.retain(|p| !behind.iter().any(|(name, _)| name == &p.name));
                skipped.extend(
                    behind
                        .into_iter()
                        .map(|(name, why)| format!("{name} skipped in '{share}': {why}")),
                );
            }
            // Never a member whose queue is full: it would refuse the task.
            let full: Vec<String> = pool
                .iter()
                .filter_map(|p| p.load?.queue_full_text(&p.name))
                .collect();
            if !full.is_empty() {
                skipped.extend(pool.iter().filter_map(|p| {
                    let load = p.load.filter(crate::agent::PeerLoad::queue_full)?;
                    Some(format!(
                        "{} skipped: its queue is full, {} of {}",
                        p.name, load.queued, load.queue_limit?
                    ))
                }));
                pool.retain(|p| !p.load.is_some_and(|load| load.queue_full()));
            }
            // Only where its folder can start it now (#1286): a member whose folder runs as
            // many tasks as it may would queue it there.
            let busy_folders: Vec<&FolderUse> =
                pool.iter().filter_map(|p| at_limit(&p.name)).collect();
            skipped.extend(pool.iter().filter_map(|p| {
                let used = at_limit(&p.name)?;
                Some(format!(
                    "{} skipped: {} its {} folder",
                    p.name,
                    used.users().trim_end_matches(" it"),
                    used.folder
                ))
            }));
            pool.retain(|p| at_limit(&p.name).is_none());
            let best = pick_member(step, &pool, busy, pending_by_machine, heavy, history);
            if best.is_none()
                && let Some(used) = busy_folders.first()
            {
                return Err(FolderWait(format!(
                    "waiting for a free {} folder on #{name} ({} busy)",
                    used.folder,
                    busy_folders.len()
                ))
                .into());
            }
            let blocked: Vec<_> = online.iter().filter_map(|peer| peer.pause()).collect();
            let paused: Vec<_> = blocked.iter().map(PeerPaused::summary).collect();
            if best.is_none()
                && (paused.len() == online.len()
                    || online
                        .iter()
                        .any(|peer| peer.pause().is_some() && other_refusal(peer).is_none()))
            {
                let action = if blocked.iter().all(|pause| pause.standby) {
                    "come back online"
                } else if blocked.iter().any(|pause| pause.standby) {
                    "be available"
                } else {
                    "resume"
                };
                return Err(PausedSquad(format!(
                    "waiting for a member of #{name} to {action}: {}",
                    paused.join("; ")
                ))
                .into());
            }
            if best.is_none() && !drained.is_empty() {
                return Err(PausedSquad(format!(
                    "waiting: {} {} draining to upgrade and no other member of #{name} can run it",
                    drained.join(", "),
                    if drained.len() == 1 { "is" } else { "are" }
                ))
                .into());
            }
            if best.is_none() && !kept_off.is_empty() {
                return Err(PausedSquad(format!(
                    "waiting: work is kept off this machine ({} {} on it) and no member of #{name} elsewhere can run it; proofkin machine work on lets it run here",
                    kept_off.join(", "),
                    if kept_off.len() == 1 { "is" } else { "are" }
                ))
                .into());
            }
            if best.is_none() && !full.is_empty() {
                return Err(PausedSquad(format!(
                    "waiting: every member of #{name} that can run it has a full queue: {}",
                    full.join("; ")
                ))
                .into());
            }
            if best.is_none() && !quota_held.is_empty() {
                return Err(PausedSquad(quota_wait(name, &quota_held)).into());
            }
            if best.is_none() && !shell_less.is_empty() {
                let mut text = format!(
                    "waiting for a member of #{name} with a PowerShell 7 that starts in the \
                     sandbox: {}",
                    no_shell_anywhere(&shell_less)
                );
                if !model_skipped.is_empty() {
                    text = format!("{text}; {}", model_skipped.join("; "));
                }
                return Err(PausedSquad(text).into());
            }
            // Every member that could run it can't run its model now (#1963): it waits here for
            // one that can, rather than fail or go back and forth between them.
            if best.is_none() && !model_skipped.is_empty() {
                let model = step.model.as_deref().unwrap_or("its model");
                let why = model_skipped.join("; ");
                let provider = crate::model_refusals::provider_name(step.provider);
                // Signing in alone doesn't end the wait: a task that succeeds there does.
                let (needs, then) = if all_signed_out {
                    let then = format!("; sign in on one, then send it a {provider} task by name");
                    (format!("signed in to {provider}"), then)
                } else {
                    (format!("that can run {model}"), String::new())
                };
                return Err(ModelWait {
                    text: format!("waiting for a member of #{name} {needs}: {why}{then}"),
                    why,
                }
                .into());
            }
            let (peer, why) = best.ok_or_else(|| {
                let reasons: Vec<String> = online.iter().filter_map(|p| refusal(p)).collect();
                anyhow!(
                    "no online member of squad #{name} can run it{}",
                    if reasons.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", reasons.join("; "))
                    }
                )
            })?;
            let peer = peer.clone();
            let note = pull_request_routing_note(step, &online).or_else(|| {
                checked_work_by
                    .filter(|by| *by == peer.name)
                    .map(same_peer_note)
            });
            let note = if branch_here {
                Some(note.map_or_else(
                    || BRANCH_HERE.to_owned(),
                    |note| format!("{BRANCH_HERE}; {note}"),
                ))
            } else {
                note
            };
            let why = if paused.is_empty() {
                why
            } else {
                Some(why.map_or_else(
                    || paused.join("; "),
                    |why| format!("{why}; {}", paused.join("; ")),
                ))
            };
            let why = if skipped.is_empty() {
                why
            } else {
                Some(why.map_or_else(
                    || format!("on {}: {}", peer.name, skipped.join("; ")),
                    |why| format!("{why}; {}", skipped.join("; ")),
                ))
            };
            // On the boss's machine for want of a free slot elsewhere (#1714): that comes first.
            let why = match full_elsewhere {
                Some(full) => Some(own_machine_why(&peer.name, &full, why.as_slice())),
                None => why,
            };
            Ok(Choice { peer, note, why })
        }
    }
}

/// Rank the eligible members, explaining departures from the peer task count order.
fn pick_member<'a>(
    step: &Step,
    pool: &[&'a PeerInfo],
    busy: &HashMap<String, usize>,
    pending_by_machine: &HashMap<String, u64>,
    heavy: &[HeavyWork],
    history: &CheckHistory,
) -> Option<(&'a PeerInfo, Option<String>)> {
    let load = |peer: &PeerInfo| busy.get(&peer.name).copied().unwrap_or(0);
    let pending = |machine: &crate::protocol::MachineInfo| {
        pending_by_machine
            .get(machine.id.as_str())
            .copied()
            .unwrap_or(0)
    };
    let machine_load = |peer: &PeerInfo| {
        peer.machine
            .as_ref()
            .map_or_else(|| load(peer) as u64, |m| m.load() + pending(m))
    };
    let by_tasks = |members: &[&'a PeerInfo]| {
        members
            .iter()
            .copied()
            .min_by_key(|&p| (load(p), p.name.as_str()))
    };
    let by_load = |members: &[&'a PeerInfo]| {
        let picked = members
            .iter()
            .copied()
            .min_by_key(|&p| (machine_load(p), load(p), p.name.as_str()))?;
        Some(roomier(picked, members, |p| (machine_load(p), load(p))))
    };
    let machine_reason = |picked: &PeerInfo, rival: &PeerInfo| {
        if machine_load(picked) < machine_load(rival) {
            lighter_machine(picked, rival, pending)
        } else if machine_load(picked) == machine_load(rival)
            && load(picked) == load(rival)
            && clearly_roomier(picked, rival)
        {
            Some(roomier_machine(picked, rival))
        } else {
            None
        }
    };
    let first = by_tasks(pool)?;
    if step.checks.is_empty() {
        let picked = by_load(pool)?;
        let why = machine_reason(picked, first).map(|why| format!("on {}: {why}", picked.name));
        return Some((picked, why));
    }
    let timed: HashMap<&str, Vec<&str>> = pool
        .iter()
        .map(|p| (p.name.as_str(), history.timed_out(&p.name, step)))
        .collect();
    let mut kept: Vec<&'a PeerInfo> = pool
        .iter()
        .copied()
        .filter(|p| timed[p.name.as_str()].is_empty())
        .collect();
    if kept.is_empty() {
        kept = pool.to_vec();
    }
    // With telemetry, where it is expected to finish soonest (issue #1113).
    if let Some((picked, said, skipped)) =
        by_forecast(step, &kept, history, heavy, &load, &machine_load)
    {
        let mut why = Vec::new();
        if !kept.iter().any(|p| p.name == first.name) {
            why.push(timed_out_text(&first.name, &timed[first.name.as_str()]));
        }
        // Nothing to say when it goes where the fewest tasks first by name would.
        if picked.name != first.name || !why.is_empty() || !skipped.is_empty() {
            why.push(said);
        }
        why.extend(skipped);
        let why = (!why.is_empty()).then(|| format!("on {}: {}", picked.name, why.join("; ")));
        return Some((picked, why));
    }
    let typical: HashMap<&str, Option<u64>> = kept
        .iter()
        .map(|p| (p.name.as_str(), history.typical(&p.name, step)))
        .collect();
    let picked = kept.iter().copied().min_by_key(|&p| {
        let time = typical[p.name.as_str()];
        (
            machine_load(p),
            load(p),
            time.is_none(),
            time,
            p.name.as_str(),
        )
    })?;
    let picked = roomier(picked, &kept, |p| {
        (machine_load(p), load(p), typical[p.name.as_str()])
    });
    let mut why = Vec::new();
    let first_kept = if kept.iter().any(|p| p.name == first.name) {
        first
    } else {
        why.push(timed_out_text(&first.name, &timed[first.name.as_str()]));
        by_tasks(&kept)?
    };
    let rival = by_load(&kept)?;
    // Room only explains the pick when check times didn't decide it.
    if let Some(reason) = machine_reason(picked, first_kept)
        && (machine_load(picked) < machine_load(first_kept) || rival.name == picked.name)
    {
        why.push(reason);
    }
    if rival.name != picked.name
        && let Some(mine) = typical[picked.name.as_str()]
    {
        let theirs = typical[rival.name.as_str()];
        why.push(sooner_text(step, mine, &rival.name, theirs));
    }
    let why = (!why.is_empty()).then(|| format!("on {}: {}", picked.name, why.join("; ")));
    Some((picked, why))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Evidence;
    use crate::llm::{Access, Provider};
    use crate::plan::pull_requests::{PullRequestRoutes, branch_holder};
    use crate::plan::routing::{checked_work_maker, shift_left_out, shift_reason};
    use crate::plan::running::{folder_wait_progress, independent_wait_progress};
    use crate::plan::testing::{
        any_peer, checked_peers, learned, machine_with, missing_pnpm, rust_toolchain,
        worktree_peers,
    };
    use crate::plan::{Plan, Squad, StepState};
    use crate::shares::ShareInfo;
    use std::collections::BTreeMap;

    /// The name of the peer [`choose_peer`] picks for a step that checks no other step's
    /// work, or why it can't pick one.
    fn chosen(
        step: &Step,
        peers: &[PeerInfo],
        squads: &SquadStore,
        busy: &HashMap<String, usize>,
    ) -> Result<String, String> {
        choose_peer(step, peers, squads, busy, None, &CheckHistory::default())
            .map(|c| c.peer.name)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn squad_steps_pick_the_least_busy_capable_member() {
        let peer = |name: &str, providers: Vec<Provider>, shares: &[&str]| PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: providers,
            shares: shares
                .iter()
                .map(|s| ShareInfo {
                    name: (*s).into(),
                    access: Access::ReadOnly,
                    ..Default::default()
                })
                .collect(),
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        };
        let peers = vec![
            peer("alice", vec![Provider::Copilot], &["data", "code"]),
            peer("bob", vec![Provider::Copilot], &["data", "code"]),
            peer("carol", vec![Provider::Claude], &["data", "code"]),
            peer("dave", vec![Provider::Copilot], &["data"]),
            peer("outsider", vec![Provider::Copilot], &["data", "code"]),
        ];
        let mut squads = SquadStore::default();
        squads
            .set(
                "qa",
                vec![
                    "alice".into(),
                    "bob".into(),
                    "carol".into(),
                    "dave".into(),
                    "erin".into(),
                ],
            )
            .unwrap();
        let step = Plan::parse("t #qa:code test it").unwrap().steps.remove(0);

        let mut busy = HashMap::new();
        assert_eq!(chosen(&step, &peers, &squads, &busy).unwrap(), "alice");
        busy.insert("alice".to_owned(), 1);
        assert_eq!(chosen(&step, &peers, &squads, &busy).unwrap(), "bob");
        busy.insert("bob".to_owned(), 2);
        assert_eq!(
            chosen(&step, &peers, &squads, &busy).unwrap(),
            "alice",
            "carol lacks copilot, dave lacks the folder, erin is offline, outsider isn't a member"
        );

        let claude = Plan::parse("t #qa using claude review")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(chosen(&claude, &peers, &squads, &busy).unwrap(), "carol");
        let codex = Plan::parse("t #qa using codex review")
            .unwrap()
            .steps
            .remove(0);
        assert!(chosen(&codex, &peers, &squads, &busy).is_err());
        let nosquad = Plan::parse("t #ops review").unwrap().steps.remove(0);
        assert!(chosen(&nosquad, &peers, &squads, &busy).is_err());
        let direct = Plan::parse("t @dave:code review").unwrap().steps.remove(0);
        assert!(chosen(&direct, &peers, &squads, &busy).is_err());
        // A squad step that needs an MCP server goes only to members that offer it.
        let mut with_mcp = peers.clone();
        with_mcp[1].shares[1].mcp = vec!["browser".into()];
        let look = Plan::parse("t #qa:code mcp=browser look")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(
            chosen(&look, &with_mcp, &squads, &busy).unwrap(),
            "bob",
            "alice is less busy but offers no browser"
        );
        let err = chosen(&look, &peers, &squads, &busy).unwrap_err();
        assert!(err.contains("offers you no MCP server browser"), "{err}");

        // A step's model goes to members that allow it (their hello says which), even
        // when another is less busy; if none does, it goes as before and gets refused.
        let mut picky = peers.clone();
        picky[0].models.insert(
            Provider::Copilot,
            crate::models::ModelChoice {
                default: Some("gpt-6".into()),
                allowed: vec!["gpt-6".into()],
                ..Default::default()
            },
        );
        let busy = HashMap::new();
        let opus = Plan::parse("t #qa:code model=claude-opus-5.5 test it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(
            chosen(&opus, &picky, &squads, &busy).unwrap(),
            "bob",
            "alice is less busy but allows only gpt-6"
        );
        let gpt = Plan::parse("t #qa:code model=GPT-6 test it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(chosen(&gpt, &picky, &squads, &busy).unwrap(), "alice");
        picky[1].models = picky[0].models.clone();
        assert_eq!(
            chosen(&opus, &picky, &squads, &busy).unwrap(),
            "alice",
            "none allows it: the least busy, which will say why it refuses"
        );
        // The same for its reasoning effort.
        picky[0].models.insert(
            Provider::Copilot,
            crate::models::ModelChoice {
                efforts: vec!["low".into()],
                ..Default::default()
            },
        );
        picky[1].models.clear();
        let deep = Plan::parse("t #qa:code effort=max test it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(
            chosen(&deep, &picky, &squads, &busy).unwrap(),
            "bob",
            "alice is less busy but allows only low reasoning"
        );
    }

    #[test]
    fn squad_selection_leaves_out_locally_and_remotely_paused_peers_and_says_why() {
        let peer = |name| any_peer(name, vec![Provider::Copilot], &["data"]);
        let mut alice = peer("alice");
        alice.paused = true;
        let mut bob = peer("bob");
        bob.load = Some(crate::agent::PeerLoad {
            paused: true,
            ..Default::default()
        });
        let peers = [alice, bob, peer("carol")];
        let squads = SquadStore {
            squads: vec![Squad {
                name: "dev".into(),
                members: peers.iter().map(|p| p.name.clone()).collect(),
            }],
        };
        for target in ["#dev", "#any"] {
            let step = Plan::parse(&format!("work {target} fix it"))
                .unwrap()
                .steps
                .remove(0);
            let choose = |peers: &[PeerInfo]| {
                choose_peer(
                    &step,
                    peers,
                    &squads,
                    &HashMap::from([("carol".to_owned(), 3)]),
                    None,
                    &CheckHistory::default(),
                )
            };
            let selected = choose(&peers).unwrap();
            assert_eq!(selected.peer.name, "carol");
            let why = selected.why.unwrap();
            assert!(why.contains("alice is paused by you"), "{why}");
            assert!(why.contains("bob is paused by its owner"), "{why}");
            let waiting = pause_wait(&choose(&peers[..2]).unwrap_err()).unwrap();
            assert!(
                waiting.starts_with(&format!("waiting for a member of {target} to resume")),
                "{waiting}"
            );
            assert!(
                waiting.contains("alice is paused by you")
                    && waiting.contains("bob is paused by its owner")
            );
        }
    }

    #[test]
    fn any_steps_go_to_the_least_busy_connected_peer_that_can_run_them() {
        let copilot = || vec![Provider::Copilot];
        let peers = vec![
            any_peer("alice", copilot(), &["data", "proofkin"]),
            any_peer("bob", copilot(), &["data", "proofkin"]),
            any_peer("carol", vec![Provider::Claude], &["data", "proofkin"]),
            any_peer("dave", copilot(), &["data"]),
        ];
        let squads = SquadStore::default();
        let step = Plan::parse("t #any:proofkin fix it")
            .unwrap()
            .steps
            .remove(0);
        let mut busy = HashMap::from([("alice".to_owned(), 2), ("bob".to_owned(), 1)]);
        assert_eq!(
            chosen(&step, &peers, &squads, &busy).unwrap(),
            "bob",
            "carol and dave are idle, but carol runs no copilot and dave shares no proofkin"
        );
        busy.insert("bob".to_owned(), 3);
        assert_eq!(chosen(&step, &peers, &squads, &busy).unwrap(), "alice");
        let data = Plan::parse("t #any fix it").unwrap().steps.remove(0);
        assert_eq!(chosen(&data, &peers, &squads, &busy).unwrap(), "dave");
        // None able: the error a squad gives, naming #any, with why each can't.
        let web = Plan::parse("t #any:web fix it").unwrap().steps.remove(0);
        let err = chosen(&web, &peers, &squads, &busy).unwrap_err();
        assert!(
            err.starts_with(
                "no online member of squad #any can run it: alice shares no folder 'web' with you"
            ) && err.contains("carol doesn't serve copilot"),
            "{err}"
        );
        let err = chosen(&step, &[], &squads, &busy).unwrap_err();
        assert_eq!(err, "no online member of squad #any can run it");
        // A squad saved as `any` before it was built in keeps working as written.
        let mut legacy = SquadStore::default();
        legacy.squads.push(Squad {
            name: "any".into(),
            members: vec!["alice".into()],
        });
        assert_eq!(chosen(&step, &peers, &legacy, &busy).unwrap(), "alice");
    }

    /// A squad step that checks another step's work (`apply=`) goes to a member other than
    /// the one that made it, a busier one too; it goes there only when no other member can
    /// run it, and the choice says so. One that moved away from a member (left out of the
    /// peers it may go to) still avoids the one that made the work while another can take it.
    #[test]
    fn squad_steps_that_check_work_go_to_a_member_other_than_the_one_that_made_it() {
        let mut peers = worktree_peers(&["w1", "w2", "w3"]);
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        squads
            .set("trio", vec!["w1".into(), "w2".into(), "w3".into()])
            .unwrap();
        let plan = Plan::parse(
            "impl #dev:app make it\n\
             review after impl #dev:app apply=impl check it\n\
             trio after impl #trio:app apply=impl check it\n\
             any after impl #any:app apply=impl check it",
        )
        .unwrap();
        let (review, trio, any) = (&plan.steps[1], &plan.steps[2], &plan.steps[3]);
        let busy = HashMap::from([("w2".to_owned(), 2), ("w3".to_owned(), 5)]);
        let history = CheckHistory::default();
        let pick = |step: &Step, peers: &[PeerInfo], by: Option<&str>| {
            let choice = choose_peer(step, peers, &squads, &busy, by, &history).unwrap();
            (choice.peer.name, choice.note)
        };
        assert_eq!(pick(review, &peers, None), ("w1".to_owned(), None));
        assert_eq!(
            pick(review, &peers, Some("w1")),
            ("w2".to_owned(), None),
            "w1 made the work: w2 checks it, busier as it is"
        );
        assert_eq!(pick(any, &peers, Some("w1")), ("w2".to_owned(), None));
        assert_eq!(pick(trio, &peers, Some("w2")), ("w1".to_owned(), None));
        // It moved away from w2 (w2 refused it): w3 takes it, not w1, as w3 can.
        let untried = [peers[0].clone(), peers[2].clone()];
        assert_eq!(pick(trio, &untried, Some("w1")), ("w3".to_owned(), None));
        // Only w1 can run it (w2 doesn't share app with worktrees): it runs there, saying so.
        peers[1].shares[0].worktrees = false;
        let (peer, note) = pick(review, &peers, Some("w1"));
        assert_eq!(peer, "w1");
        assert_eq!(
            note.as_deref(),
            Some("checked by the same peer that made the work (w1): no other member could run it")
        );
        assert_eq!(pick(review, &peers, Some("w2")), ("w1".to_owned(), None));
    }

    /// A step that builds new work can stay on its maker, but goes by load like any
    /// other step. It isn't reported as a same-peer check.
    #[test]
    fn squad_steps_that_build_on_work_can_run_on_the_member_that_made_it() {
        let peers = worktree_peers(&["w1", "w2"]);
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        let plan = Plan::parse(
            "impl #dev:app issue=#10 make it\n\
             next after impl #dev:app apply=impl issue=#11 build on it\n\
             review after impl #dev:app apply=impl check it",
        )
        .unwrap();
        let states = BTreeMap::from([(
            "impl".into(),
            StepState::Done {
                peer: "w1".into(),
                output: String::new(),
                evidence: None,
                verified: false,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            },
        )]);
        let history = CheckHistory::default();
        let pick = |step: &Step, busier: &str| {
            let maker = checked_work_maker(&plan, step, &states);
            let busy = HashMap::from([(busier.to_owned(), 2)]);
            let choice = choose_peer(step, &peers, &squads, &busy, maker, &history).unwrap();
            (choice.peer.name, choice.note)
        };
        assert_eq!(pick(&plan.steps[1], "w2"), ("w1".to_owned(), None));
        assert_eq!(pick(&plan.steps[1], "w1"), ("w2".to_owned(), None));
        assert_eq!(pick(&plan.steps[2], "w2"), ("w2".to_owned(), None));
    }

    #[test]
    fn checks_waiting_for_a_machine_slot_count_against_its_members() {
        let mut peers = checked_peers(&["w1", "w2"]);
        for peer in &mut peers {
            peer.machine = Some(crate::protocol::MachineInfo {
                id: uuid::Uuid::new_v4().to_string(),
                tasks_running: 1,
                checks_running: 0,
                checks_waiting: 0,
                resources: None,
                task_budget: None,
                check_slots: None,
                limits: Default::default(),
                owner: None,
                host: None,
                guests: Vec::new(),
                moved: None,
                joined_from: None,
                budgets: Default::default(),
            });
        }
        let step = Plan::parse("work #any:app verify=test check it")
            .unwrap()
            .steps
            .remove(0);
        let busy = [("w1", 1), ("w2", 1)];
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let pick = |peers: &[PeerInfo]| learned(&step, peers, &squads, &history, &busy);

        peers[0].machine.as_mut().unwrap().checks_running = 1;
        assert_eq!(
            pick(&peers),
            ("w1".into(), None),
            "don't count a running check twice"
        );
        peers[0].machine.as_mut().unwrap().checks_waiting = 3;
        let (peer, why) = pick(&peers);
        assert_eq!(peer, "w2");
        assert!(
            why.unwrap()
                .starts_with("on w2: this machine has less work than w1's")
        );

        // Prefer the first machine again as soon as the other has the longer queue.
        peers[1].machine.as_mut().unwrap().checks_waiting = 4;
        assert_eq!(pick(&peers), ("w1".into(), None));
    }

    /// Issue #1107: a squad step skips a member whose queue is full and says so; with every
    /// member's queue full it waits at the boss, as a step pinned to a full peer does. A peer
    /// that doesn't report its queue limit (an older release) is never full.
    #[test]
    fn squad_placement_skips_a_member_with_a_full_queue_and_a_pinned_step_waits() {
        let mut peers = checked_peers(&["w1", "w2"]);
        let full = crate::agent::PeerLoad {
            running: 2,
            queued: 10,
            slots: 2,
            queue_limit: Some(10),
            ..Default::default()
        };
        peers[0].load = Some(full);
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let any = parse("work #any:app check it");
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            (
                "w2".into(),
                Some("on w2: w1 skipped: its queue is full, 10 of 10".into())
            )
        );

        let waiting = |step: &Step, peers: &[PeerInfo]| {
            let Err(error) = choose_peer(step, peers, &squads, &HashMap::new(), None, &history)
            else {
                panic!("the step waits");
            };
            pause_wait(&error).expect("a wait at the boss, not a failure")
        };
        let pinned = parse("work @w1:app check it");
        assert_eq!(
            waiting(&pinned, &peers),
            "waiting: w1's queue is full, 10 of 10"
        );
        peers[1].load = Some(full);
        assert_eq!(
            waiting(&any, &peers),
            "waiting: every member of #any that can run it has a full queue: w1's queue is full, 10 of 10; w2's queue is full, 10 of 10"
        );

        // A slot frees: the step goes.
        peers[0].load = Some(crate::agent::PeerLoad { running: 1, ..full });
        assert_eq!(learned(&pinned, &peers, &squads, &history, &[]).0, "w1");
        let older = crate::agent::PeerLoad {
            queue_limit: None,
            ..full
        };
        peers[1].load = Some(older);
        peers[0].load = Some(full);
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            (
                "w2".into(),
                Some("on w2: w1 skipped: its queue is full, 10 of 10".into())
            ),
            "an older peer keeps today's unbounded queue"
        );
    }

    /// Issue #4895: a Windows worker that reports no PowerShell 7 gets no step whose model gets a
    /// shell: a squad step goes to another member, saying why, and waits when no member has one,
    /// as one pinned there does, both with what helps. It still gets a step that only reads or
    /// goes to a folder without full access, and a peer that reports nothing gets every step.
    #[test]
    fn a_step_with_a_shell_skips_a_worker_without_powershell_7_and_waits_when_none_has_it() {
        let lacking = |why| crate::agent::PeerLoad {
            slots: 2,
            no_powershell: Some(why),
            ..Default::default()
        };
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].load = Some(lacking(NoPowershell::Missing));
        peers[1].load = Some(crate::agent::PeerLoad {
            slots: 2,
            ..Default::default()
        });
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let any = parse("work #any:app fix it");
        let none = "has no PowerShell 7 that starts in the sandbox";
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            ("w2".into(), Some(format!("on w2: w1 skipped: it {none}")))
        );
        let reads = parse("ask #any:app access=read What does it do?");
        assert_eq!(
            learned(&reads, &peers, &squads, &history, &[]),
            ("w1".into(), None)
        );

        let error = |step: &Step, peers: &[PeerInfo]| {
            choose_peer(step, peers, &squads, &HashMap::new(), None, &history)
                .map(|choice| choice.peer.name)
                .expect_err("it waits")
        };
        let waits = |step: &Step, peers: &[PeerInfo]| pause_wait(&error(step, peers)).unwrap();
        let help = "`winget install --id Microsoft.PowerShell -e --source winget \
                    --installer-type wix`";
        let to_w1 = parse("work @w1:app fix it");
        assert_eq!(
            waits(&to_w1, &peers),
            format!("waiting: w1 {none}: run {help} on it, or move the step (Move to…)")
        );
        // One with a fallback squad goes there at once, as when its peer refused its model.
        assert_eq!(
            error(&to_w1, &peers)
                .downcast_ref::<ModelWait>()
                .map(|w| w.why.clone()),
            Some(format!("w1 {none}"))
        );
        peers[1].load = peers[0].load;
        let squad = "waiting for a member of #any with a PowerShell 7 that starts in the sandbox: \
                     w1, w2 have none";
        assert_eq!(
            waits(&any, &peers),
            format!("{squad}; on one of them, run {help}")
        );

        // Nobody has to do anything while Proofkin brings it; nor does installing one help where
        // the sandbox is what doesn't start.
        for (why, pinned, all) in [
            (
                NoPowershell::Bringing,
                "Proofkin is bringing it there",
                "Proofkin is bringing it to w1",
            ),
            (
                NoPowershell::Other,
                "its tools on the Peers page say what helps",
                "their tools on the Peers page say what helps",
            ),
        ] {
            peers[0].load = Some(lacking(why));
            peers[1].load = peers[0].load;
            assert_eq!(
                waits(&to_w1, &peers),
                format!("waiting: w1 {none}: {pinned}, or move the step (Move to…)")
            );
            assert_eq!(waits(&any, &peers), format!("{squad}; {all}"));
        }

        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.access = Access::WorkspaceWrite;
        }
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]).0,
            "w1",
            "its model gets no shell in a folder without full access"
        );
    }

    /// Issue #4895: a pull request step's rounds run a model with a shell, unless all are off.
    #[test]
    fn a_pull_request_steps_rounds_keep_off_a_worker_without_powershell_7() {
        let mut peers = checked_peers(&["w1"]);
        peers[0].load = Some(crate::agent::PeerLoad {
            slots: 2,
            no_powershell: Some(NoPowershell::Missing),
            ..Default::default()
        });
        let ship = |options: &str| {
            Plan::parse(&format!(
                "build @w1:app fix it\nship after build pr @w1:app {options} Ship it"
            ))
            .unwrap()
            .steps
            .remove(1)
        };
        assert!(no_shell(&ship(""), &peers[0]).is_some());
        assert!(no_shell(&ship("comments=off ci=off"), &peers[0]).is_some());
        let off = ship("update=off comments=off ci=off");
        assert_eq!(no_shell(&off, &peers[0]), None);
    }

    /// Only Copilot's shell is PowerShell 7: a step Claude runs goes to a worker without one, as
    /// does a pull request step whose rounds Claude runs there, by the work they follow.
    #[test]
    fn claudes_steps_and_rounds_go_to_a_worker_without_powershell_7() {
        let mut peers = checked_peers(&["w1"]);
        peers[0].capabilities = vec![Provider::Copilot, Provider::Claude];
        peers[0].load = Some(crate::agent::PeerLoad {
            slots: 2,
            no_powershell: Some(NoPowershell::Missing),
            ..Default::default()
        });
        let plan = |using: &str| {
            let text =
                format!("build @w1:app using {using} fix it\nship after build pr @w1:app Ship it");
            Plan::parse(&text).unwrap()
        };
        let lacks = |plan: &Plan, states: &BTreeMap<String, StepState>, peer: &PeerInfo| {
            [0, 1].map(|at| {
                let step = crate::plan::with_round_provider(plan, None, &plan.steps[at], states);
                no_shell(&step, peer).is_some()
            })
        };
        let (claude, copilot) = (plan("claude"), plan("copilot"));
        let mut states = BTreeMap::new();
        assert_eq!(lacks(&claude, &states, &peers[0]), [false, false]);
        assert_eq!(lacks(&copilot, &states, &peers[0]), [true, true]);

        // What ran the work counts, not what the plan names.
        let mut evidence = committed_work("w1");
        evidence.provider = Some(Provider::Copilot);
        let done = StepState::Done {
            peer: "w1".into(),
            output: String::new(),
            evidence: Some(evidence),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        states.insert("build".to_owned(), done);
        assert_eq!(lacks(&claude, &states, &peers[0]), [false, true]);
        // A worker that doesn't serve it runs the rounds on its own first provider.
        peers[0].capabilities = vec![Provider::Claude];
        assert_eq!(lacks(&claude, &states, &peers[0]), [false, false]);
    }

    /// A load whose hourly quota for the boss has `used` of 20 tasks, the next freeing at
    /// Unix second `frees_at` (#2205).
    fn quota_load(used: u32, frees_at: u64) -> crate::agent::PeerLoad {
        crate::agent::PeerLoad {
            slots: 2,
            quota: Some(crate::agent::QuotaStand {
                per_hour: 20,
                used,
                frees_at: Some(frees_at),
            }),
            ..Default::default()
        }
    }

    /// Issue #2205: a squad step skips a member at its hourly limit for the boss, as it skips
    /// one with a full queue, and its card says when the member frees a task; with every member
    /// at its limit it waits at the boss. A step pinned to a member at its limit waits at the
    /// boss, its card saying so, and goes once a task leaves the member's hour.
    #[test]
    fn a_squad_step_skips_a_member_at_its_hourly_limit_and_a_pinned_step_waits_for_it() {
        let at = 1_800_000_000;
        let clock = crate::model_refusals::clock(at);
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].load = Some(quota_load(20, at));
        peers[1].load = Some(quota_load(19, at));
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let any = parse("work #any:app check it");
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            (
                "w2".into(),
                Some(format!(
                    "on w2: w1 skipped: it reached its hourly limit (20 tasks): it frees one at \
                     {clock}"
                ))
            )
        );

        let waiting = |step: &Step, peers: &[PeerInfo]| {
            let Err(error) = choose_peer(step, peers, &squads, &HashMap::new(), None, &history)
            else {
                panic!("the step waits");
            };
            pause_wait(&error).expect("a wait at the boss, not a failure")
        };
        let pinned = parse("work @w1:app check it");
        assert_eq!(
            waiting(&pinned, &peers),
            format!("waiting for w1's hourly limit (20 tasks): it frees one at {clock}")
        );
        peers[1].load = Some(quota_load(20, at + 600));
        let later = crate::model_refusals::clock(at + 600);
        assert_eq!(
            waiting(&any, &peers),
            format!(
                "waiting for an hourly limit on #any: w1's hourly limit (20 tasks): it frees one \
                 at {clock}; w2's hourly limit (20 tasks): it frees one at {later}"
            )
        );

        // A task leaves w1's hour: the steps go.
        peers[0].load = Some(quota_load(19, at + 3600));
        assert_eq!(learned(&pinned, &peers, &squads, &history, &[]).0, "w1");
        assert_eq!(learned(&any, &peers, &squads, &history, &[]).0, "w1");
    }

    /// Issue #2205: a pull request step that needs the member holding its branch waits at the
    /// boss while that member is at its hourly limit, its card saying when the member frees a
    /// task, rather than failing for want of another member; it goes to the member once a task
    /// leaves its hour. A round of the step counted there already (no quota holding it back)
    /// goes at once.
    #[test]
    fn a_pull_request_step_waits_for_its_branch_holders_hourly_limit() {
        let mut peers = checked_peers(&["w1", "w2"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
        }
        let plan =
            Plan::parse("build #devboxes:app Build it\nship after build pr #devboxes:app").unwrap();
        let ship = &plan.steps[1];
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["w1".into(), "w2".into()])
            .unwrap();
        let routes = PullRequestRoutes::new(&plan, &squads);
        let states = BTreeMap::from([
            (
                "build".to_owned(),
                StepState::Done {
                    peer: "w1".into(),
                    output: "built".into(),
                    evidence: Some(committed_work("w1")),
                    verified: true,
                    patch: None,
                    model: None,
                    note: None,
                    pull: None,
                    built_on: None,
                    repo: None,
                    handed_on_by: Vec::new(),
                },
            ),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let holder = branch_holder(&routes, None, ship, &states);
        assert_eq!(holder, Some("w1"));
        let route = |peer: &PeerInfo| routes.refusal(ship, peer, Some(&states));
        let place = |peers: &[PeerInfo]| {
            choose_peer_with(
                ship,
                peers,
                &squads,
                &HashMap::new(),
                &HashMap::new(),
                &[],
                None,
                &CheckHistory::default(),
                None,
                false,
                &HashMap::new(),
                holder,
                None,
                route,
            )
        };
        let at = 1_800_000_000;
        peers[0].load = Some(quota_load(20, at));
        let error = place(&peers).unwrap_err();
        assert_eq!(
            pause_wait(&error),
            Some(format!(
                "waiting for w1's hourly limit (20 tasks): it frees one at {}",
                crate::model_refusals::clock(at)
            ))
        );

        // A task leaves its hour: the step goes to it.
        peers[0].load = Some(quota_load(19, at + 3600));
        assert_eq!(place(&peers).unwrap().peer.name, "w1");
        // A round of the step w1 counted already: its quota doesn't hold the step back.
        peers[0].load = Some(crate::agent::PeerLoad {
            quota: None,
            ..quota_load(20, at)
        });
        assert_eq!(place(&peers).unwrap().peer.name, "w1");
    }

    /// Issue #1963: a squad or `#any` step skips a member whose provider refused the model it
    /// needs a short while ago (even one whose list offers the model), one whose model list is
    /// empty and one whose list lacks the model, and its card says why. A step that names no
    /// model needs the one the member would run it with, and a member whose list the boss
    /// never read isn't skipped. With no member that can run the model the step waits at the
    /// boss; a step pinned to a peer that refused it waits there, saying why, until the
    /// refusal's wait ends.
    #[test]
    fn placement_skips_peers_that_cant_run_the_steps_model_and_a_pinned_step_waits() {
        use crate::model_refusals::{ModelRefused, Refusal};
        use crate::models::{ModelChoice, Offered};
        let offered = |id: &str| Offered {
            id: id.into(),
            name: id.into(),
            ..Default::default()
        };
        let mut peers = checked_peers(&["w1", "w2", "w3", "w4"]);
        let refused = ModelRefused {
            provider: Provider::Copilot,
            model: "claude-opus-5.5".into(),
            default: false,
            said: "Model \"claude-opus-5.5\" is not available.".into(),
        };
        let wait = std::time::Duration::from_secs(1800);
        let refusal = Refusal::new(refused.clone(), crate::runs::unix_now(), wait);
        peers[0].refusals = vec![refusal.clone()];
        peers[0].offers = BTreeMap::from([(Provider::Copilot, vec![offered("claude-opus-5.5")])]);
        peers[0].models = BTreeMap::from([(
            Provider::Copilot,
            ModelChoice {
                default: Some("claude-opus-5.5".into()),
                ..Default::default()
            },
        )]);
        peers[1].offers = BTreeMap::from([(Provider::Copilot, Vec::new())]);
        peers[2].offers = BTreeMap::from([(Provider::Copilot, vec![offered("gpt-5.5")])]);
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);

        let named = parse("work #any:app model=claude-opus-5.5 do it");
        let refused_why = format!("w1 skipped: {}", refusal.summary());
        let empty_why = "w2 skipped: its Copilot model list is empty";
        let lacks_why = "w3 skipped: its Copilot model list doesn't offer claude-opus-5.5";
        assert_eq!(
            learned(&named, &peers, &squads, &history, &[]),
            (
                "w4".into(),
                Some(format!("on w4: {refused_why}; {empty_why}; {lacks_why}"))
            ),
            "w4's list was never read"
        );
        // Named none: w1 would run its default, which it refused; w3 names no default.
        let plain = parse("work #any:app do it");
        assert_eq!(
            learned(&plain, &peers, &squads, &history, &[]),
            (
                "w3".into(),
                Some(format!("on w3: {refused_why}; {empty_why}"))
            )
        );
        // With no default, w3 would run the first model it allows, which its list lacks.
        let mut allowing = peers.clone();
        allowing[2].models = BTreeMap::from([(
            Provider::Copilot,
            ModelChoice {
                allowed: vec!["claude-opus-5.5".into()],
                ..Default::default()
            },
        )]);
        assert_eq!(
            learned(&plain, &allowing, &squads, &history, &[]),
            (
                "w4".into(),
                Some(format!("on w4: {refused_why}; {empty_why}; {lacks_why}"))
            )
        );

        // No member can run it: it waits, rather than fail.
        let three = &peers[..3];
        let error = choose_peer(&named, three, &squads, &HashMap::new(), None, &history)
            .expect_err("no member can run it");
        assert_eq!(
            pause_wait(&error).expect("a wait at the boss, not a failure"),
            format!(
                "waiting for a member of #any that can run claude-opus-5.5: {refused_why}; \
                 {empty_why}; {lacks_why}"
            )
        );
        assert!(error.is::<ModelWait>());

        // Pinned to the peer that refused it: it waits there, saying why and until when.
        let pinned = parse("work @w1:app model=claude-opus-5.5 do it");
        let error = choose_peer(&pinned, &peers, &squads, &HashMap::new(), None, &history)
            .expect_err("it waits");
        assert_eq!(
            pause_wait(&error).expect("a wait at the boss, not a failure"),
            format!(
                "waiting: {} on w1: \"Model \"claude-opus-5.5\" is not available.\"; it goes to \
                 w1 again at {}, or move it (Move to…)",
                refusal.summary(),
                refusal.again()
            )
        );
        // Its wait over, it goes there again; the warning stays until w1 runs the model.
        peers[0].refusals = vec![Refusal::new(refused, crate::runs::unix_now() - 1800, wait)];
        assert_eq!(learned(&pinned, &peers, &squads, &history, &[]).0, "w1");
        assert_eq!(
            learned(&named, &peers, &squads, &history, &[]),
            (
                "w1".into(),
                Some(format!("on w1: {empty_why}; {lacks_why}"))
            )
        );
    }

    /// #4476: a squad or `#any` step skips a member whose provider's sign-in failed, whatever
    /// its model, and says why; steps on the member's other providers still go there. With no
    /// member signed in it waits at the boss. A step sent to the peer by name still goes there.
    #[test]
    fn placement_skips_a_peer_for_the_provider_whose_sign_in_failed_and_only_for_it() {
        use crate::model_refusals::Refusal;
        let mut peers = checked_peers(&["w1", "w2"]);
        for peer in &mut peers {
            peer.capabilities = vec![Provider::Copilot, Provider::Claude];
        }
        let failure = Refusal::signed_out(Provider::Copilot, 1_760_000_000);
        peers[0].refusals = vec![failure.clone()];
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let why = failure.summary();
        for text in [
            "work #any:app do it",
            "work #any:app model=claude-opus-5.5 do it",
            "work #any:app model=gpt-5.5 do it",
        ] {
            assert_eq!(
                learned(&parse(text), &peers, &squads, &history, &[]),
                ("w2".into(), Some(format!("on w2: w1 skipped: {why}"))),
                "{text}"
            );
        }
        let claude = parse("work #any:app using claude do it");
        assert_eq!(
            learned(&claude, &peers, &squads, &history, &[]).0,
            "w1",
            "its Claude sign-in works"
        );
        // A deployment that does Copilot's work on another model still gets it.
        let mut covered = peers.clone();
        covered[0].refusals[0].falls_back = true;
        let copilot = parse("work #any:app do it");
        assert_eq!(learned(&copilot, &covered, &squads, &history, &[]).0, "w1");

        let plain = parse("work #any:app do it");
        let error = choose_peer(
            &plain,
            &peers[..1],
            &squads,
            &HashMap::new(),
            None,
            &history,
        )
        .expect_err("no member is signed in");
        assert_eq!(
            pause_wait(&error).expect("a wait at the boss, not a failure"),
            format!(
                "waiting for a member of #any signed in to Copilot: w1 skipped: {why}; sign in on \
                 one, then send it a Copilot task by name"
            )
        );

        let pinned = parse("work @w1:app do it");
        assert_eq!(learned(&pinned, &peers, &squads, &history, &[]).0, "w1");
        assert_eq!(
            model_wait(&pinned, &peers[0]),
            None,
            "a resume sends it too"
        );
        // Once the step failed there itself, it waits for the sign-in.
        let wait = signed_out_wait(&pinned, &peers[0]).expect("a wait");
        assert_eq!(
            wait.text,
            format!(
                "waiting: {}, then send it a Copilot task by name, or move it (Move to…)",
                failure.warning("w1")
            )
        );
        assert!(signed_out_wait(&pinned, &peers[1]).is_none());
        assert!(signed_out_wait(&claude, &peers[0]).is_none());
    }

    /// A squad or `#any` step goes to a member whose Rust in the step's folder can pass its
    /// checks while one can, and its progress says which member it skipped and why; a
    /// missing component only counts for the step's own checks, and when no member's
    /// toolchain can pass, one still runs it.
    #[test]
    fn squad_steps_prefer_members_whose_rust_meets_the_folders_rust_version() {
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].shares[0].toolchain = Some(rust_toolchain(Some(false), &[], &["lint", "test"]));
        peers[1].shares[0].toolchain = Some(crate::protocol::ShareToolchain {
            rustc: Some("1.95.0".into()),
            meets: Some(true),
            ..Default::default()
        });
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let pick =
            |peers: &[PeerInfo], text: &str| learned(&parse(text), peers, &squads, &history, &[]);

        assert_eq!(
            pick(&peers, "work #any:app verify=test check it"),
            (
                "w2".into(),
                Some(
                    "on w2: w1 skipped in 'app': Rust 1.93.1, needs 1.94: its lint and test \
                     checks will fail"
                        .into()
                )
            )
        );
        assert_eq!(
            pick(&peers, "work #any:app check it").0,
            "w2",
            "a model in the folder may build it too"
        );
        assert_eq!(
            pick(&peers, "work #any:web verify=test check it"),
            ("w1".into(), None),
            "web's toolchain isn't known"
        );

        // A missing clippy holds a member back only from steps that run the checks it fails.
        peers[0].shares[0].toolchain = Some(rust_toolchain(None, &["clippy"], &["lint"]));
        assert_eq!(
            pick(&peers, "work #any:app verify=test check it"),
            ("w1".into(), None)
        );
        assert_eq!(
            pick(&peers, "work #any:app verify=lint,test check it"),
            (
                "w2".into(),
                Some(
                    "on w2: w1 skipped in 'app': Rust 1.93.1 without clippy: its lint check \
                     will fail"
                        .into()
                )
            )
        );

        // With no member that can pass, the usual order decides (the plan check warned).
        peers[1].shares[0].toolchain = Some(rust_toolchain(Some(false), &[], &["lint", "test"]));
        assert_eq!(
            pick(&peers, "work #any:app verify=lint check it"),
            ("w1".into(), None)
        );
    }

    /// A squad or `#any` step skips a member where a tool the step's checks need is missing
    /// or too old while another member can pass them, and its progress says why (#1154): a
    /// tool holds a member back only from steps whose checks need it, a member held back by
    /// both its Rust and a tool gives both reasons, and when no member can pass, one still
    /// runs it.
    #[test]
    fn squad_steps_skip_members_whose_tools_cant_pass_the_steps_checks() {
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].shares[0].tools = vec![missing_pnpm()];
        peers[1].shares[0].tools = vec![crate::protocol::ShareTool {
            tool: "pnpm".into(),
            version: Some("9.1.0".into()),
            ..Default::default()
        }];
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let pick =
            |peers: &[PeerInfo], text: &str| learned(&parse(text), peers, &squads, &history, &[]);

        assert_eq!(
            pick(&peers, "work #any:app verify=test check it"),
            (
                "w2".into(),
                Some(
                    "on w2: w1 skipped in 'app': pnpm isn't installed: its test check will fail"
                        .into()
                )
            )
        );
        assert_eq!(
            pick(&peers, "work #any:app verify=lint check it"),
            ("w1".into(), None),
            "lint doesn't need pnpm"
        );
        assert_eq!(
            pick(&peers, "work #any:web verify=test check it"),
            ("w1".into(), None),
            "web's tools are fine"
        );

        // Its Rust and a tool both hold w1 back: its progress gives both reasons.
        peers[0].shares[0].toolchain = Some(rust_toolchain(Some(false), &[], &["lint", "test"]));
        assert_eq!(
            pick(&peers, "work #any:app verify=test check it"),
            (
                "w2".into(),
                Some(
                    "on w2: w1 skipped in 'app': Rust 1.93.1, needs 1.94: its lint and test \
                     checks will fail; pnpm isn't installed: its test check will fail"
                        .into()
                )
            )
        );

        // With no member that can pass, the usual order decides (the plan check warned).
        peers[0].shares[0].toolchain = None;
        peers[1].shares[0].tools = vec![missing_pnpm()];
        assert_eq!(
            pick(&peers, "work #any:app verify=test check it"),
            ("w1".into(), None)
        );
    }

    /// A squad or `#any` step never goes to an agent on the boss's own machine while a member
    /// elsewhere can run it, though that machine is less busy; it does when none can.
    #[test]
    fn squad_steps_avoid_the_boss_machine_while_another_member_can_run_them() {
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].machine = Some(machine_with("boss-machine", (12, 16), (400, 500), 10));
        peers[1].machine = Some(machine_with("elsewhere", (4, 16), (100, 500), 50));
        peers[1].machine.as_mut().unwrap().tasks_running = 1;
        let busy = HashMap::from([("w2".to_owned(), 1)]);
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let step = Plan::parse("work #any:app check it")
            .unwrap()
            .steps
            .remove(0);
        let choose = |own: Option<&str>, refused: Option<&str>| {
            choose_peer_with(
                &step,
                &peers,
                &squads,
                &busy,
                &HashMap::new(),
                &[],
                None,
                &history,
                own,
                false,
                &HashMap::new(),
                None,
                None,
                |p: &PeerInfo| (refused == Some(p.name.as_str())).then(|| "it is busy".to_owned()),
            )
            .unwrap()
            .peer
            .name
        };
        assert_eq!(choose(None, None), "w1", "the less busy machine");
        assert_eq!(choose(Some("boss-machine"), None), "w2");
        assert_eq!(
            choose(Some("boss-machine"), Some("w2")),
            "w1",
            "the only member that can run it"
        );
    }

    /// With work kept off this machine (`proofkin machine work off`), a squad or `#any`
    /// step never goes to an agent on the boss's own machine, even when no member elsewhere
    /// can run it: it waits, saying why. A step named for that agent still goes to it.
    #[test]
    fn with_work_off_no_squad_step_goes_to_an_agent_on_the_boss_machine() {
        let mut peers = checked_peers(&["w1", "w2"]);
        peers[0].machine = Some(machine_with("boss-machine", (12, 16), (400, 500), 10));
        peers[1].machine = Some(machine_with("elsewhere", (4, 16), (100, 500), 50));
        let squads = SquadStore::default();
        let history = CheckHistory::default();
        let choose = |text: &str, refused: Option<&str>| {
            let step = Plan::parse(text).unwrap().steps.remove(0);
            choose_peer_with(
                &step,
                &peers,
                &squads,
                &HashMap::new(),
                &HashMap::new(),
                &[],
                None,
                &history,
                Some("boss-machine"),
                true,
                &HashMap::new(),
                None,
                None,
                |p: &PeerInfo| (refused == Some(p.name.as_str())).then(|| "it is busy".to_owned()),
            )
            .map(|choice| choice.peer.name)
        };
        assert_eq!(choose("work #any:app check it", None).unwrap(), "w2");
        let error = choose("work #any:app check it", Some("w2")).unwrap_err();
        assert_eq!(
            pause_wait(&error).as_deref(),
            Some(
                "waiting: work is kept off this machine (w1 is on it) and no member of #any elsewhere can run it; proofkin machine work on lets it run here"
            )
        );
        assert_eq!(choose("work @w1:app check it", None).unwrap(), "w1");
    }

    /// Issue #3938: with work kept off this machine, a pull request step still goes to the peer
    /// there that holds its branch, its card saying why. An open pull request goes to a member
    /// elsewhere that can take it over, and never to another agent on this machine. Steps of a
    /// squad or `#any`, and those moved to their fallback, still wait.
    #[test]
    fn with_work_off_only_the_pull_request_step_of_a_branch_held_here_runs_here() {
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for (peer, machine) in peers.iter_mut().zip(["boss", "boss", "elsewhere"]) {
            peer.machine = Some(machine_with(machine, (12, 16), (400, 500), 10));
            peer.shares[0].pull_requests = true;
        }
        let mut squads = SquadStore::default();
        let members = ["w1", "w2", "w3"].map(String::from).to_vec();
        squads.set("devboxes", members).unwrap();
        // Where `step` goes when only `able` can run it, w1 holding its branch.
        let place = |step: &Step, able: &[&str], work_off: bool| {
            choose_peer_with(
                step,
                &peers,
                &squads,
                &HashMap::from([("w1".to_owned(), 5)]),
                &HashMap::new(),
                &[],
                None,
                &CheckHistory::default(),
                Some("boss"),
                work_off,
                &HashMap::new(),
                Some("w1"),
                None,
                |p: &PeerInfo| (!able.contains(&p.name.as_str())).then(|| "it can't".to_owned()),
            )
            .map(|choice| (choice.peer.name, choice.note))
        };
        let plan = "build #devboxes:app Build it\nship after build pr #devboxes:app";
        let ship = Plan::parse(plan).unwrap().steps.remove(1);
        let here = "runs here though work is kept off this machine: its branch is here";
        let on = |peer: &str, note: Option<&str>| (peer.to_owned(), note.map(str::to_owned));
        assert_eq!(place(&ship, &["w1"], true).unwrap(), on("w1", Some(here)));
        assert_eq!(place(&ship, &["w1"], false).unwrap(), on("w1", None));
        // Its pull request open, others could take it over: w2 is less busy, but also here.
        let able = ["w1", "w2"];
        assert_eq!(place(&ship, &able, true).unwrap(), on("w1", Some(here)));
        let able = ["w1", "w2", "w3"];
        assert_eq!(place(&ship, &able, true).unwrap(), on("w3", None));
        let error = place(&ship, &["w2"], true).unwrap_err();
        assert!(pause_wait(&error).is_some_and(|text| text.contains("(w2 is on it)")));

        let step = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let mut moved = step("work @gone:app or #devboxes check it");
        moved.target = Target::Squad(moved.fallback.take().unwrap().squad);
        for step in [
            step("work #devboxes:app check it"),
            step("work #any:app check it"),
            moved,
        ] {
            let error = place(&step, &["w1"], true).unwrap_err();
            let text = pause_wait(&error).unwrap_or_default();
            assert!(
                text.starts_with("waiting: work is kept off this machine (w1 is on it)"),
                "{:?}: {error:#}",
                step.target
            );
        }
    }

    /// Issue #3938: a pull request step goes to the peer that holds its branch while that peer
    /// drains (#1249), when the only other member that can run it is one work is kept off. With
    /// work on, or another member elsewhere, it goes to that one instead.
    #[test]
    fn with_work_off_a_draining_branch_holder_isnt_passed_over_for_a_peer_kept_off() {
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        for (peer, machine) in peers.iter_mut().zip(["boss", "boss", "elsewhere"]) {
            peer.machine = Some(machine_with(machine, (12, 16), (400, 500), 10));
            peer.shares[0].pull_requests = true;
        }
        let plan = "build #any:app Build it\nship after build pr #any:app";
        let ship = Plan::parse(plan).unwrap().steps.remove(1);
        let place = |able: &[&str], work_off: bool| {
            choose_peer_with(
                &ship,
                &peers,
                &SquadStore::default(),
                &HashMap::new(),
                &HashMap::new(),
                &[],
                None,
                &CheckHistory::default(),
                Some("boss"),
                work_off,
                &w1_drains(1),
                Some("w1"),
                None,
                |p: &PeerInfo| (!able.contains(&p.name.as_str())).then(|| "it can't".to_owned()),
            )
            .map(|choice| choice.peer.name)
        };
        assert_eq!(place(&["w1", "w2"], true).unwrap(), "w1");
        assert_eq!(place(&["w1", "w2"], false).unwrap(), "w2");
        assert_eq!(place(&["w1", "w2", "w3"], true).unwrap(), "w3");
    }

    /// Issue #3938: a pull request step that follows its open pull request again on this machine
    /// still says why it runs here, once, beside what it says of the pull request.
    #[test]
    fn a_step_kept_with_its_branch_still_says_so_when_it_follows_its_pull_request_again() {
        let again = "following the open pull request again: it was cancelled";
        let note = still_branch_here(Some(BRANCH_HERE), again.to_owned());
        let mut text = format!("pull request #7 is open; {again}");
        let said = format!("{text}; {BRANCH_HERE}");
        add_note(&mut text, &note);
        assert_eq!(text, said);
        add_note(&mut text, &note);
        assert_eq!(text, said);
        assert_eq!(still_branch_here(Some("other"), again.to_owned()), again);
    }

    /// Peers sharing folder "app" with worktrees, as `apply=` needs, each on the machine its
    /// pair names ("boss" is the boss's own in [`review_placed`]).
    fn on_machines(names: &[(&str, &str)]) -> Vec<PeerInfo> {
        let mut peers = worktree_peers(&names.iter().map(|&(name, _)| name).collect::<Vec<_>>());
        for (peer, &(_, machine)) in peers.iter_mut().zip(names) {
            peer.machine = Some(machine_with(machine, (12, 16), (400, 500), 10));
        }
        peers
    }

    /// Where a review of the work of step docs, which `by` did, goes among `peers` (#1671), all
    /// of them members of #devboxes with `busy` tasks each, when the boss runs on machine `own`
    /// and keeps work off it if `work_off`.
    fn review_placed(
        peers: &[PeerInfo],
        busy: &[(&str, usize)],
        by: Option<&str>,
        own: Option<&str>,
        work_off: bool,
    ) -> Result<Choice> {
        let mut squads = SquadStore::default();
        let members = peers.iter().map(|p| p.name.clone()).collect();
        squads.set("devboxes", members).unwrap();
        let plan = Plan::parse(REVIEWED_DOCS).unwrap();
        let busy = busy.iter().map(|&(name, n)| (name.to_owned(), n)).collect();
        choose_peer_with(
            &plan.steps[1],
            peers,
            &squads,
            &busy,
            &HashMap::new(),
            &[],
            by,
            &CheckHistory::default(),
            own,
            work_off,
            &HashMap::new(),
            None,
            None,
            |_| None,
        )
    }

    /// A plan whose review checks the work of its docs step.
    const REVIEWED_DOCS: &str = "docs #devboxes:app write the docs\n\
                                 review after docs #devboxes:app apply=docs check them";

    /// Issue #1671: a check's independence (#402) comes before sparing the boss's own machine.
    /// A review of docs, which devbox did, goes to the less busy member on the boss's machine
    /// when the only others are there, not back to devbox, and its card says why. A member
    /// off that machine that didn't do the work still goes first, though it is busier.
    #[test]
    fn a_review_whose_only_independent_members_are_on_the_boss_machine_goes_there() {
        let mut peers = on_machines(&[
            ("devbox", "elsewhere"),
            ("office", "boss"),
            ("office2", "boss"),
        ]);
        let busy = [("office", 1)];
        let choice = review_placed(&peers, &busy, Some("devbox"), Some("boss"), false).unwrap();
        assert_eq!(
            (
                choice.peer.name.as_str(),
                choice.note,
                choice.why.as_deref()
            ),
            (
                "office2",
                None,
                Some("on office2: devbox skipped: it did docs, which this step checks")
            )
        );

        peers.extend(on_machines(&[("w3", "third")]));
        let busy = [("w3", 2)];
        let choice = review_placed(&peers, &busy, Some("devbox"), Some("boss"), false).unwrap();
        assert_eq!((choice.peer.name.as_str(), choice.why), ("w3", None));
    }

    /// Issue #1671: with work kept off the boss's machine, a review whose only members besides
    /// the one that did the work are on that machine waits at the boss, as for a free folder,
    /// rather than go to the member that did the work, and its card says why. It goes to a
    /// member elsewhere that didn't do the work as soon as one can take it, and to one on the
    /// boss's machine once work may run there again.
    #[test]
    fn with_work_off_a_review_waits_instead_of_going_to_the_member_that_did_the_work() {
        let peers = on_machines(&[
            ("devbox", "elsewhere"),
            ("office", "boss"),
            ("office2", "boss"),
        ]);
        let error = review_placed(&peers, &[], Some("devbox"), Some("boss"), true).unwrap_err();
        assert!(error.is::<IndependentWait>(), "{error:#}");
        assert!(waits_for_member(&error));
        assert_eq!(pause_wait(&error), None);
        assert_eq!(
            error.to_string(),
            "waiting for a member other than devbox, which did docs: work is kept off this \
             machine (office, office2 are on it) and no other member of #devboxes elsewhere can \
             run it; proofkin machine work on lets it run here"
        );
        let card = independent_wait_progress(error.to_string());
        assert_eq!(
            (card.phase, card.waiting),
            (Phase::Queued, Some(Waiting::Other))
        );

        let mut more = peers.clone();
        more.extend(on_machines(&[("w3", "third")]));
        let choice = review_placed(&more, &[], Some("devbox"), Some("boss"), true).unwrap();
        assert_eq!(choice.peer.name, "w3");
        let choice = review_placed(&peers, &[], Some("devbox"), Some("boss"), false).unwrap();
        assert_eq!(choice.peer.name, "office");
    }

    /// Issue #1671: without the boss's machine involved (none known, or no member on it), a
    /// check goes where it did before, work kept off or not: to the least busy member other
    /// than the one that did the work, though that one is less busy, and to that one, saying
    /// so, only when no other can run it.
    #[test]
    fn without_the_boss_machine_involved_a_checks_order_is_unchanged() {
        let peers = on_machines(&[("w1", "m1"), ("w2", "m2"), ("w3", "m3")]);
        let mut alone = peers.clone();
        for peer in &mut alone[1..] {
            peer.shares[0].worktrees = false;
        }
        let same = "checked by the same peer that made the work (w1): no other member could run it";
        for own in [None, Some("boss")] {
            for work_off in [false, true] {
                let place = |peers: &[PeerInfo], busy: &[(&str, usize)], by: Option<&str>| {
                    let choice = review_placed(peers, busy, by, own, work_off).unwrap();
                    (choice.peer.name, choice.note, choice.why)
                };
                let with = format!("boss on {own:?}, work off: {work_off}");
                let to = |peer: &str| (peer.to_owned(), None, None);
                assert_eq!(place(&peers, &[], None), to("w1"), "{with}");
                assert_eq!(place(&peers, &[], Some("w1")), to("w2"), "{with}");
                let busy = [("w2", 2)];
                assert_eq!(place(&peers, &busy, Some("w1")), to("w3"), "{with}");
                let busy = [("w2", 1), ("w3", 1)];
                assert_eq!(place(&peers, &busy, Some("w1")), to("w2"), "{with}");
                assert_eq!(
                    place(&alone, &[], Some("w1")),
                    ("w1".to_owned(), Some(same.to_owned()), None),
                    "{with}"
                );
            }
        }
    }

    /// Issue #1671: a check that no member but the one that did the work can run isn't
    /// independent: it runs there, work kept off the boss's machine or not (the member that
    /// can't run it there doesn't count), and the run's record says so, as its card does.
    #[test]
    fn a_check_that_cant_be_independent_is_recorded_as_such() {
        let mut peers = on_machines(&[("devbox", "elsewhere"), ("office", "boss")]);
        peers[1].shares[0].worktrees = false;
        let same =
            "checked by the same peer that made the work (devbox): no other member could run it";
        for work_off in [false, true] {
            let choice =
                review_placed(&peers, &[], Some("devbox"), Some("boss"), work_off).unwrap();
            assert_eq!(
                (choice.peer.name.as_str(), choice.note.as_deref()),
                ("devbox", Some(same)),
                "work off: {work_off}"
            );
        }

        let choice = review_placed(&peers, &[], Some("devbox"), Some("boss"), true).unwrap();
        let done = || StepState::Done {
            peer: "devbox".into(),
            output: String::new(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let states = BTreeMap::from([
            ("docs".to_owned(), done()),
            ("review".to_owned(), done().noted(choice.note)),
        ]);
        let plan = Plan::parse(REVIEWED_DOCS).unwrap();
        let record = crate::runs::RunRecord::new("boss", "id", REVIEWED_DOCS, &plan, &states, 0);
        let report = record.render_markdown();
        assert!(report.contains(&format!("- Note: {same}\n")), "{report}");
    }

    /// Members of #devboxes sharing folder "app" with worktrees, each on the machine its triple
    /// names ("boss" is the boss's own in [`placed`]) with the number it gives of its 2 task
    /// slots in use (#1714). Each machine runs its members' tasks, under the task budget
    /// `budgets` gives it, if any.
    fn loaded(members: &[(&str, &str, u32)], budgets: &[(&str, u32)]) -> Vec<PeerInfo> {
        let names: Vec<(&str, &str)> = members.iter().map(|&(name, at, _)| (name, at)).collect();
        let mut peers = on_machines(&names);
        for (peer, &(_, at, running)) in peers.iter_mut().zip(members) {
            peer.load = Some(crate::agent::PeerLoad {
                running,
                slots: 2,
                queue_limit: Some(10),
                ..Default::default()
            });
            let machine = peer.machine.as_mut().unwrap();
            machine.tasks_running = members.iter().filter(|m| m.1 == at).map(|m| m.2).sum();
            machine.task_budget = budgets.iter().find(|b| b.0 == at).map(|b| b.1);
        }
        peers
    }

    /// Where a squad step of #devboxes building in folder "app" goes among `peers`, all of them
    /// members, each as busy as the tasks it runs, when the boss runs on machine "boss" and keeps
    /// work off it if `work_off` (#1714): the member, and why, as its card says.
    fn placed(peers: &[PeerInfo], work_off: bool) -> Result<(String, Option<String>)> {
        placed_with(&devboxes_build(), peers, work_off, None)
    }

    /// [`placed`], for squad step `step` of #devboxes, `folders` saying how busy each member's
    /// folder for it is, if known.
    fn placed_with(
        step: &Step,
        peers: &[PeerInfo],
        work_off: bool,
        folders: Option<&HashMap<String, FolderUse>>,
    ) -> Result<(String, Option<String>)> {
        let mut squads = SquadStore::default();
        let members = peers.iter().map(|p| p.name.clone()).collect();
        squads.set("devboxes", members).unwrap();
        let busy = peers
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    p.load.map_or(0, |load| load.running as usize),
                )
            })
            .collect();
        let choice = choose_peer_with(
            step,
            peers,
            &squads,
            &busy,
            &HashMap::new(),
            &[],
            None,
            &CheckHistory::default(),
            Some("boss"),
            work_off,
            &HashMap::new(),
            None,
            folders,
            |_| None,
        )?;
        Ok((choice.peer.name, choice.why))
    }

    /// Issue #1714: while no member off the boss's machine can start a squad step now (every
    /// slot of its own is in use, or its machine runs as many tasks as its budget allows), it
    /// goes to a member on the boss's machine that can, rather than queue behind their work, and
    /// its card says why, naming each. A check of devbox's work goes there too rather than back
    /// to devbox, which has a free slot: the check's independence comes first (#1671).
    #[test]
    fn a_squad_step_goes_to_the_boss_machine_while_no_member_elsewhere_has_a_free_slot() {
        let boss = |peer: &str, full: &str| {
            (
                peer.to_owned(),
                Some(format!(
                    "on {peer} (the boss's machine): no member elsewhere has a free slot ({full})"
                )),
            )
        };
        // As in the issue: devbox and devbox2 are full, their machine at its budget of 4, and
        // the members on the boss's machine are idle.
        let mut peers = loaded(
            &[
                ("devbox", "far", 2),
                ("devbox2", "far", 2),
                ("office", "boss", 0),
                ("office2", "boss", 0),
            ],
            &[("far", 4), ("boss", 3)],
        );
        assert_eq!(
            placed(&peers, false).unwrap(),
            boss("office", "devbox 2 of 2, devbox2 2 of 2")
        );
        // With their queues full too, it goes there rather than wait at the boss.
        for peer in &mut peers[..2] {
            peer.load.as_mut().unwrap().queued = 10;
        }
        assert_eq!(
            placed(&peers, false).unwrap(),
            boss(
                "office",
                "devbox 2 of 2 and 10 queued, devbox2 2 of 2 and 10 queued"
            )
        );

        // devbox2 has a free slot, but its machine runs 3 tasks, its budget; and on the boss's
        // machine office has no free slot: office2 does.
        let peers = loaded(
            &[
                ("devbox", "far", 2),
                ("devbox2", "far", 1),
                ("office", "boss", 2),
                ("office2", "boss", 0),
            ],
            &[("far", 3)],
        );
        assert_eq!(
            placed(&peers, false).unwrap(),
            boss("office2", "devbox 2 of 2, devbox2's machine 3 of 3")
        );

        let peers = loaded(
            &[
                ("devbox", "far", 0),
                ("devbox2", "far", 2),
                ("office", "boss", 0),
            ],
            &[],
        );
        let busy = [("devbox2", 2)];
        let choice = review_placed(&peers, &busy, Some("devbox"), Some("boss"), false).unwrap();
        assert_eq!(
            (choice.peer.name.as_str(), choice.why.as_deref()),
            (
                "office",
                Some(
                    "on office (the boss's machine): no member elsewhere has a free slot \
                     (devbox2 2 of 2); devbox skipped: it did docs, which this step checks"
                )
            )
        );
    }

    /// Issue #1714: while a member off the boss's machine can start a squad step now, the step
    /// goes off that machine as before, though a member on it is idle, and its card says nothing
    /// of it. A machine without a task budget is under it, and a member that doesn't say how
    /// busy it is (an older peer) counts as having a free slot.
    #[test]
    fn a_squad_step_goes_elsewhere_while_a_member_there_has_a_free_slot() {
        let members = [
            ("devbox", "far", 2),
            ("devbox2", "far", 1),
            ("office", "boss", 0),
        ];
        let unchanged = ("devbox2".to_owned(), None);
        let peers = loaded(&members, &[("far", 4)]);
        assert_eq!(placed(&peers, false).unwrap(), unchanged);
        let mut peers = loaded(&members, &[]);
        assert_eq!(placed(&peers, false).unwrap(), unchanged);
        peers[1].load = None;
        assert_eq!(placed(&peers, false).unwrap(), unchanged);
    }

    /// Issue #1714: while no member can start a squad step now, on the boss's machine or off it,
    /// the step goes off the boss's machine, as before. There, a member with a free slot can't
    /// start it either while its machine runs as many tasks as its budget allows or is under one
    /// of its floors, or its folder for the step is busy; nor does the step go to one whose tools
    /// fail its checks while a member elsewhere can pass them.
    #[test]
    fn a_squad_step_goes_elsewhere_while_no_member_can_start_it_now() {
        let peers = loaded(
            &[
                ("devbox", "far", 2),
                ("devbox2", "far", 2),
                ("office", "boss", 2),
            ],
            &[],
        );
        assert_eq!(placed(&peers, false).unwrap(), ("devbox".to_owned(), None));
        let peers = loaded(
            &[
                ("devbox", "far", 2),
                ("office", "boss", 1),
                ("office2", "boss", 1),
            ],
            &[("boss", 2)],
        );
        assert_eq!(placed(&peers, false).unwrap(), ("devbox".to_owned(), None));

        // office is idle, so the step goes there, but not once its machine is under its memory
        // floor, its app folder is busy, or pnpm, which the step's test check needs, is missing.
        let mut peers = loaded(&[("devbox", "far", 2), ("office", "boss", 0)], &[]);
        let elsewhere = ("devbox".to_owned(), None);
        assert_eq!(placed(&peers, false).unwrap().0, "office");
        let mut low = peers.clone();
        let resources = low[1].machine.as_mut().unwrap().resources.as_mut();
        resources.unwrap().memory_available = Some(1 << 30);
        assert_eq!(placed(&low, false).unwrap(), elsewhere);
        let used = FolderUse {
            folder: "app".into(),
            used: 1,
            limit: 1,
            by: vec!["plan 402's build".into()],
        };
        let busy = HashMap::from([("office".to_owned(), used)]);
        let build = devboxes_build();
        assert_eq!(
            placed_with(&build, &peers, false, Some(&busy)).unwrap(),
            elsewhere
        );
        let tested = tested_build(&mut peers);
        assert_eq!(
            placed_with(&tested, &peers, false, None).unwrap().0,
            "office"
        );
        peers[1].shares[0].tools = vec![missing_pnpm()];
        assert_eq!(
            placed_with(&tested, &peers, false, None).unwrap(),
            elsewhere
        );
    }

    /// Issue #2266: a squad step skips a member whose machine runs as many tasks as its budget
    /// allows, and every other member of that machine though its own report says a slot is free,
    /// while a member on another machine can run it, though theirs is the least busy machine;
    /// its card says why. A step queued on office for that budget doesn't move to office2
    /// either, but to devbox; nor does one queued on devbox for its own slots, office's report of
    /// their machine counting for office2. While every member's machine is at its budget, it goes
    /// where it went before.
    #[test]
    fn a_squad_step_skips_the_members_of_a_machine_at_its_task_budget_while_another_has_room() {
        let mut peers = loaded(
            &[
                ("office", "e55d7401", 1),
                ("office2", "e55d7401", 0),
                ("devbox", "far", 2),
            ],
            &[("e55d7401", 1)],
        );
        peers[1].machine.as_mut().unwrap().tasks_running = 0;
        peers[2].load.as_mut().unwrap().slots = 4;
        let skipped = "on devbox: office skipped: its machine has no free slot (1 of 1 in use); \
                       office2 skipped: its machine has no free slot (1 of 1 in use)";
        assert_eq!(
            placed(&peers, false).unwrap(),
            ("devbox".to_owned(), Some(skipped.to_owned()))
        );
        let build = devboxes_build();
        let card = "waiting for a free slot on this machine: 1 of 1 in use (next in line)";
        assert_eq!(
            shifted_from(&build, &peers, "office", card, None, false),
            Some((
                "devbox".to_owned(),
                format!("{card}; devbox can start it now")
            ))
        );
        peers[2].load.as_mut().unwrap().running = 4;
        assert_eq!(shifted(&build, &peers, "devbox", None, false), None);
        peers[2].load.as_mut().unwrap().running = 2;
        peers[2].machine.as_mut().unwrap().task_budget = Some(2);
        assert_eq!(placed(&peers, false).unwrap(), ("office2".to_owned(), None));
    }

    /// Issue #2268: a WSL agent its Windows host confirms is a member of the host's machine: a
    /// squad step skips both while their tasks fill the host's task budget, though each one's
    /// own report has room, and goes to a member on another machine. A step queued on the WSL
    /// agent for its own budget, which counts only its own tasks, moves to the Windows agent,
    /// which the host's budget lets start it now.
    #[test]
    fn a_wsl_member_counts_against_its_windows_hosts_task_budget() {
        let on = |budgets: &[(&str, u32)]| {
            let mut peers = loaded(
                &[
                    ("office", "e55d7401", 1),
                    ("wsl", "wsl-home", 1),
                    ("devbox", "far", 2),
                ],
                budgets,
            );
            let wsl = peers[1].id.to_string();
            peers[0].machine.as_mut().unwrap().guests = vec![wsl];
            peers[1].machine.as_mut().unwrap().host = Some("e55d7401".into());
            crate::machine_link::merge(&mut peers, None);
            peers
        };
        let mut peers = on(&[("e55d7401", 2), ("wsl-home", 2)]);
        peers[2].load.as_mut().unwrap().slots = 4;
        let skipped = "on devbox: office skipped: its machine has no free slot (2 of 2 in use); \
                       wsl skipped: its machine has no free slot (2 of 2 in use)";
        assert_eq!(
            placed(&peers, false).unwrap(),
            ("devbox".to_owned(), Some(skipped.to_owned()))
        );

        let peers = on(&[("e55d7401", 3), ("wsl-home", 1)]);
        let card = "waiting for a free slot on this machine: 1 of 1 in use (next in line)";
        assert_eq!(
            shifted_from(&devboxes_build(), &peers, "wsl", card, None, false),
            Some((
                "office".to_owned(),
                format!("{card}; office can start it now")
            ))
        );
    }

    /// [`devboxes_build`] with its test check (`verify=test`), `peers` sharing folder "app" with
    /// that check and the full access it needs.
    fn tested_build(peers: &mut [PeerInfo]) -> Step {
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.access = Access::Full;
            share.checks = vec!["test".into()];
        }
        Plan::parse("build #devboxes:app verify=test build it")
            .unwrap()
            .steps
            .remove(0)
    }

    /// Issue #1714: with work kept off the boss's machine (`proofkin machine work off`), a squad
    /// step never goes there for a free slot: it goes to a full member elsewhere, as before, and
    /// once their queues are full it waits at the boss, saying why.
    #[test]
    fn with_work_off_a_squad_step_never_goes_to_the_boss_machine_for_a_free_slot() {
        let mut peers = loaded(
            &[
                ("devbox", "far", 2),
                ("devbox2", "far", 2),
                ("office", "boss", 0),
            ],
            &[("far", 4)],
        );
        assert_eq!(placed(&peers, true).unwrap(), ("devbox".to_owned(), None));
        for peer in &mut peers[..2] {
            peer.load.as_mut().unwrap().queued = 10;
        }
        let error = placed(&peers, true).unwrap_err();
        assert_eq!(
            pause_wait(&error).as_deref(),
            Some(
                "waiting: work is kept off this machine (office is on it) and no member of \
                 #devboxes elsewhere can run it; proofkin machine work on lets it run here"
            )
        );
    }

    /// Where squad step `step` of #devboxes, which its member `holder` queued for a free slot,
    /// moves as the boss looks again (#1286), among `peers`, all of them members as busy as the
    /// tasks each runs: the members that can't start it now, and the one that did the work it
    /// checks (`maker`), left out, squad placement picks among the others, the boss running on
    /// machine "boss" and keeping work off it if `work_off` (#1714). The member, and why, as
    /// its card then says; none while it stays where it is queued.
    fn shifted(
        step: &Step,
        peers: &[PeerInfo],
        holder: &str,
        maker: Option<&str>,
        work_off: bool,
    ) -> Option<(String, String)> {
        let card = format!("waiting for a free slot on {holder} (next in line)");
        shifted_from(step, peers, holder, &card, maker, work_off)
    }

    /// [`shifted`], its member `holder` saying of it `card`.
    fn shifted_from(
        step: &Step,
        peers: &[PeerInfo],
        holder: &str,
        card: &str,
        maker: Option<&str>,
        work_off: bool,
    ) -> Option<(String, String)> {
        let members: Vec<&PeerInfo> = peers.iter().collect();
        let at = peers.iter().find(|p| p.name == holder).unwrap();
        let full = FullMachine::of(at, card);
        let left_out = shift_left_out(step, &members, holder, full.as_ref(), maker, |_, _| {
            Vec::new()
        });
        let left: Vec<PeerInfo> = peers
            .iter()
            .filter(|p| p.name != holder && !left_out.iter().any(|(out, _)| out.name == p.name))
            .cloned()
            .collect();
        let mut squads = SquadStore::default();
        let names = peers.iter().map(|p| p.name.clone()).collect();
        squads.set("devboxes", names).unwrap();
        let busy = peers
            .iter()
            .map(|p| (p.name.clone(), p.load.map_or(0, |l| l.running as usize)))
            .collect();
        let next = choose_peer_with(
            step,
            &left,
            &squads,
            &busy,
            &HashMap::new(),
            &[],
            maker,
            &CheckHistory::default(),
            Some("boss"),
            work_off,
            &HashMap::new(),
            None,
            None,
            |_| None,
        );
        let queued = Some((at, card));
        let why = shift_reason("devboxes", true, queued, &next, Some("boss"), &left_out)?;
        Some((next.unwrap().peer.name, why))
    }

    /// Issue #1714: a squad step queued on a full member moves to a member that can start it
    /// now, as a pull request step's round does (#1670): off the boss's machine first, here
    /// devbox3, which has a free slot, rather than devbox2, which has less work but none. While
    /// only a member on the boss's machine can start it, it moves there, and its card says why
    /// as when a step is placed there. It never moves there with work kept off that machine, and
    /// stays where it is queued while no member can start it now. A check of devbox2's work never
    /// moves to devbox2 (#1671). On a squad all on the boss's machine, its card is as before. It
    /// never moves to a member whose tools fail its checks while its own member's pass them.
    #[test]
    fn a_squad_step_queued_on_a_full_member_moves_to_one_that_can_start_it_now() {
        let build = devboxes_build();
        let mut peers = loaded(
            &[
                ("devbox", "far", 2),
                ("devbox2", "near", 2),
                ("devbox3", "third", 3),
                ("office", "boss", 0),
            ],
            &[],
        );
        peers[0].load.as_mut().unwrap().queued = 1;
        peers[2].load.as_mut().unwrap().slots = 4;
        let card = "waiting for a free slot on devbox (next in line)";
        assert_eq!(
            shifted(&build, &peers, "devbox", None, false),
            Some((
                "devbox3".to_owned(),
                format!("{card}; devbox3 can start it now")
            ))
        );

        // devbox3's machine runs as many tasks as its budget allows: only office can start it.
        peers[2].machine.as_mut().unwrap().task_budget = Some(3);
        assert_eq!(
            shifted(&build, &peers, "devbox", None, false),
            Some((
                "office".to_owned(),
                format!(
                    "{card}; on office (the boss's machine): no member elsewhere has a free slot \
                     (devbox 2 of 2 and 1 queued, devbox2 2 of 2, devbox3's machine 3 of 3)"
                )
            ))
        );
        assert_eq!(shifted(&build, &peers, "devbox", None, true), None);
        peers[3].load.as_mut().unwrap().running = 2;
        assert_eq!(shifted(&build, &peers, "devbox", None, false), None);

        let review = Plan::parse(REVIEWED_DOCS).unwrap().steps.remove(1);
        let mut peers = loaded(
            &[
                ("devbox", "far", 2),
                ("devbox2", "far", 0),
                ("office", "boss", 0),
            ],
            &[],
        );
        peers[0].load.as_mut().unwrap().queued = 1;
        assert_eq!(
            shifted(&review, &peers, "devbox", Some("devbox2"), false),
            Some((
                "office".to_owned(),
                format!(
                    "{card}; on office (the boss's machine): no member elsewhere has a free slot \
                     (devbox 2 of 2 and 1 queued); devbox2 skipped: it did docs, which this step \
                     checks"
                )
            ))
        );
        peers[2].load.as_mut().unwrap().running = 2;
        assert_eq!(
            shifted(&review, &peers, "devbox", Some("devbox2"), false),
            None
        );

        // A squad all on the boss's machine passes over no member elsewhere: its card says only
        // who can start it now, as before.
        let peers = loaded(&[("office", "boss", 2), ("office2", "boss", 0)], &[]);
        assert_eq!(
            shifted(&build, &peers, "office", None, false),
            Some((
                "office2".to_owned(),
                "waiting for a free slot on office (next in line); office2 can start it now"
                    .to_owned()
            ))
        );

        // There, pnpm, which the step's test check needs, is missing: it stays on devbox.
        let mut peers = loaded(&[("devbox", "far", 2), ("office", "boss", 0)], &[]);
        let tested = tested_build(&mut peers);
        let moved = |peers: &[PeerInfo]| Some(shifted(&tested, peers, "devbox", None, false)?.0);
        assert_eq!(moved(&peers).as_deref(), Some("office"));
        peers[1].shares[0].tools = vec![missing_pnpm()];
        assert_eq!(moved(&peers), None);
    }

    /// Where `step` goes among w1, idle, and w2, which runs two steps, with w1 `draining` or
    /// not. Their folders take pull request steps.
    fn place_by_drain(step: &Step, draining: &HashMap<String, UpgradeDrain>) -> Result<Choice> {
        let mut peers = checked_peers(&["w1", "w2"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
            share.team = true;
        }
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["w1".into(), "w2".into()])
            .unwrap();
        squads.set("solo", vec!["w1".into()]).unwrap();
        choose_peer_with(
            step,
            &peers,
            &squads,
            &HashMap::from([("w2".to_owned(), 2)]),
            &HashMap::new(),
            &[],
            None,
            &CheckHistory::default(),
            None,
            false,
            draining,
            None,
            None,
            |_| None,
        )
    }

    /// A peer draining so it can upgrade gets no new squad, `#any` or fallback step, though
    /// it is the least busy, and the choice says why; a squad of only draining members waits,
    /// saying why. Once its upgrade failed, it takes them again.
    #[test]
    fn a_draining_peer_gets_no_squad_any_or_fallback_steps_until_its_upgrade_fails() {
        let step = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let mut moved = step("work @w1:app or #devboxes check it");
        moved.target = Target::Squad(moved.fallback.take().unwrap().squad);
        let draining = w1_drains(0);
        let mut failed = w1_drains(0);
        failed.get_mut("w1").unwrap().failed = true;
        for step in [
            step("work #any:app check it"),
            step("work #devboxes:app check it"),
            moved,
        ] {
            let choice = place_by_drain(&step, &draining).unwrap();
            assert_eq!(choice.peer.name, "w2", "{:?}", step.target);
            assert!(
                choice
                    .why
                    .as_deref()
                    .is_some_and(|why| why.contains("w1 skipped: draining to upgrade to v0.54.0")),
                "{:?}",
                choice.why
            );
            for draining in [&HashMap::new(), &failed] {
                let choice = place_by_drain(&step, draining).unwrap();
                assert_eq!(choice.peer.name, "w1", "{:?}", step.target);
            }
        }
        let solo = step("work #solo:app check it");
        let error = place_by_drain(&solo, &draining).unwrap_err();
        assert_eq!(
            pause_wait(&error).as_deref(),
            Some("waiting: w1 is draining to upgrade and no other member of #solo can run it")
        );
        assert_eq!(place_by_drain(&solo, &failed).unwrap().peer.name, "w1");
    }

    /// Issue #4163: a model or team step pinned to a draining peer waits for its upgrade, saying
    /// how many steps still run there; so does one with a fallback squad. It starts there if the
    /// peer doesn't drain, if its upgrade failed or if none came in time.
    #[test]
    fn a_step_pinned_to_a_draining_peer_waits_for_its_upgrade_until_it_fails_or_is_overdue() {
        let mut failed = w1_drains(0);
        failed.get_mut("w1").unwrap().failed = true;
        // The first step to start there once it is overdue runs: the next ones start too.
        let mut overdue = w1_drains(1);
        overdue.get_mut("w1").unwrap().overdue = true;
        for text in [
            "work @w1:app check it",
            "work @w1:app or #devboxes check it",
            "work team @w1:app check it",
        ] {
            let step = Plan::parse(text).unwrap().steps.remove(0);
            for (running, state) in [
                (2, "2 steps still run there"),
                (1, "1 step still runs there"),
                (
                    0,
                    "no step runs there now; this one starts there anyway if no upgrade comes \
                     within 30 minutes",
                ),
            ] {
                let error = place_by_drain(&step, &w1_drains(running)).unwrap_err();
                assert_eq!(
                    pause_wait(&error),
                    Some(format!("waits for w1 to upgrade to v0.54.0 ({state})")),
                    "{text}"
                );
            }
            for draining in [&HashMap::new(), &failed, &overdue] {
                let choice = place_by_drain(&step, draining).unwrap();
                assert_eq!(choice.peer.name, "w1", "{text}: {draining:?}");
            }
        }
        // A pull request step pinned to it follows the branch it holds there (#1249).
        let plan = Plan::parse("build @w1:app Build it\nship after build pr @w1:app").unwrap();
        let choice = place_by_drain(&plan.steps[1], &w1_drains(1)).unwrap();
        assert_eq!(choice.peer.name, "w1");
    }

    /// Signed work `peer` committed to branch p2p/boss/1-1 in folder "app".
    fn committed_work(peer: &str) -> Evidence {
        let key = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(
            crate::evidence::EvidenceKind::Task,
            peer,
            key.public(),
            key.public(),
            1,
        );
        evidence.git = Some(crate::evidence::GitCommit {
            branch: "p2p/boss/1-1".into(),
            base: "base".into(),
            commit: Some("c1".into()),
            files: vec!["parser.rs".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        evidence
    }

    /// w1 drains to upgrade while `running` steps run there.
    fn w1_drains(running: usize) -> HashMap<String, UpgradeDrain> {
        let drain = UpgradeDrain {
            version: "0.54.0".into(),
            running,
            ..Default::default()
        };
        HashMap::from([("w1".to_owned(), drain)])
    }

    /// Where a step of #devboxes (w1 and w2) or #solo (w1) goes while w1 drains to upgrade,
    /// with `holder` holding its branch and `route` refusing members as a run's routes do.
    fn place_while_w1_drains(
        peers: &[PeerInfo],
        step: &Step,
        holder: Option<&str>,
        route: &dyn Fn(&PeerInfo) -> Option<String>,
    ) -> Result<Choice> {
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["w1".into(), "w2".into()])
            .unwrap();
        squads.set("solo", vec!["w1".into()]).unwrap();
        choose_peer_with(
            step,
            peers,
            &squads,
            &HashMap::new(),
            &HashMap::new(),
            &[],
            None,
            &CheckHistory::default(),
            None,
            false,
            &w1_drains(1),
            holder,
            None,
            route,
        )
    }

    /// A draining member that holds a branch still takes that branch's pull request step,
    /// and the step's card says why (#1249); a new squad step still skips it, and waits,
    /// saying why, when no other member can run it.
    #[test]
    fn a_draining_member_takes_the_pull_request_for_the_branch_it_holds() {
        let mut peers = checked_peers(&["w1", "w2"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
        }
        let plan =
            Plan::parse("build #devboxes:app Build it\nship after build pr #devboxes:app").unwrap();
        let ship = &plan.steps[1];
        let squads = SquadStore::default();
        let routes = PullRequestRoutes::new(&plan, &squads);
        let states = BTreeMap::from([
            (
                "build".to_owned(),
                StepState::Done {
                    peer: "w1".into(),
                    output: "built".into(),
                    evidence: Some(committed_work("w1")),
                    verified: true,
                    patch: None,
                    model: None,
                    note: None,
                    pull: None,
                    built_on: None,
                    repo: None,
                    handed_on_by: Vec::new(),
                },
            ),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let holder = branch_holder(&routes, None, ship, &states);
        assert_eq!(holder, Some("w1"));
        let route = |peer: &PeerInfo| routes.refusal(ship, peer, Some(&states));
        let choice = place_while_w1_drains(&peers, ship, holder, &route).unwrap();
        assert_eq!(choice.peer.name, "w1");
        assert_eq!(
            choice.why.as_deref(),
            Some(
                "on w1: w1 is draining to upgrade to v0.54.0, but takes this step: only it holds its branch"
            )
        );

        let step = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let anyone = |_: &PeerInfo| None::<String>;
        let work = step("work #devboxes:app check it");
        let choice = place_while_w1_drains(&peers, &work, None, &anyone).unwrap();
        assert_eq!(choice.peer.name, "w2");
        assert!(
            choice
                .why
                .as_deref()
                .is_some_and(|why| why.contains("w1 skipped: draining to upgrade to v0.54.0")),
            "{:?}",
            choice.why
        );
        let solo = step("work #solo:app check it");
        let error = place_while_w1_drains(&peers, &solo, None, &anyone).unwrap_err();
        assert_eq!(
            pause_wait(&error).as_deref(),
            Some("waiting: w1 is draining to upgrade and no other member of #solo can run it")
        );
    }

    /// A draining member still runs a round on its own pull request (#1249): the pull request
    /// step following it again goes back to the member that opened it, saying why, while no
    /// other member can take it over; once one can, the drain keeps it off the draining one.
    #[test]
    fn a_draining_member_still_runs_a_round_on_its_own_pull_request() {
        let mut peers = checked_peers(&["w1", "w2"]);
        for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
            share.pull_requests = true;
            share.worktrees = true;
            share.repo = Some("octo/app".into());
        }
        peers[0].shares[0].pull_request_takeover = true;
        let plan =
            Plan::parse("build #devboxes:app Build it\nship after build pr #devboxes:app").unwrap();
        let ship = &plan.steps[1];
        let pull: crate::resume::ContinuedPull = serde_json::from_value(serde_json::json!({
            "request": {
                "pull": {"number": 7, "url": "https://github.com/octo/app/pull/7"},
                "signed": committed_work("w1"),
                "from": "w1",
                "why": "the step was cancelled by you",
            },
            "repo": {"host": "github.com", "slug": "octo/app"},
        }))
        .unwrap();
        let squads = SquadStore::default();
        let routes = PullRequestRoutes::new(&plan, &squads);
        let states = BTreeMap::new();
        let holder = branch_holder(&routes, Some(&pull), ship, &states);
        assert_eq!(holder, Some("w1"));
        let route = |peer: &PeerInfo| {
            (!pull.accepts_peer(ship, peer)).then(|| format!("{} can't take it over", peer.name))
        };
        let choice = place_while_w1_drains(&peers, ship, holder, &route).unwrap();
        assert_eq!(choice.peer.name, "w1");
        assert_eq!(
            choice.why.as_deref(),
            Some(
                "on w1: w1 is draining to upgrade to v0.54.0, but takes this step: only it holds its branch"
            )
        );

        peers[1].shares[0].pull_request_takeover = true;
        let choice = place_while_w1_drains(&peers, ship, holder, &route).unwrap();
        assert_eq!(choice.peer.name, "w2");
    }

    /// A squad step of #devboxes building in folder "app" (#1286).
    fn devboxes_build() -> Step {
        Plan::parse("build #devboxes:app build it")
            .unwrap()
            .steps
            .remove(0)
    }

    /// Issue #1286: how busy a member's folder is for a step, from what its peer reports. A
    /// newer peer's folder runs as many tasks as its limit, counting every agent's tasks in
    /// it, or any number without one; an older peer reports neither, so each of its folders
    /// counts as running one task at a time: the boss's own.
    #[test]
    fn a_members_folder_is_busy_at_its_task_limit_and_an_older_peers_at_one_task() {
        use crate::protocol::FolderTasks;
        let step = devboxes_build();
        let mut peer = checked_peers(&["worker3"]).remove(0);
        let own = ["plan 402's build".to_owned()];
        let older = folder_use(&step, &peer, &[]).unwrap();
        assert_eq!((older.used, older.limit, older.full()), (0, 1, false));
        let older = folder_use(&step, &peer, &own).unwrap();
        assert_eq!((older.used, older.limit, older.full()), (1, 1, true));
        assert_eq!(older.users(), "plan 402's build is using it");

        let app = peer.shares.iter_mut().find(|s| s.name == "app").unwrap();
        app.task_limit = Some(2);
        app.tasks = Some(FolderTasks {
            running: 1,
            queued: 1,
            yours: 0,
        });
        let newer = folder_use(&step, &peer, &[]).unwrap();
        assert_eq!((newer.used, newer.limit, newer.full()), (2, 2, true));
        assert_eq!(newer.users(), "2 other agents' tasks are using it");
        let app = peer.shares.iter_mut().find(|s| s.name == "app").unwrap();
        app.tasks = Some(FolderTasks {
            running: 1,
            queued: 0,
            yours: 1,
        });
        let mine = folder_use(&step, &peer, &own).unwrap();
        assert_eq!(
            (mine.used, mine.full()),
            (1, false),
            "its own task counts once"
        );
        let app = peer.shares.iter_mut().find(|s| s.name == "app").unwrap();
        app.task_limit = None;
        assert_eq!(folder_use(&step, &peer, &own), None, "no limit: any number");
    }

    /// Issue #1286: a squad step goes only to a member whose folder can start it now: never
    /// to one whose folder runs as many tasks as it may while another's is free, and the
    /// choice says why. When no member's can, it waits at the boss, saying so, and goes to
    /// the first member that frees up.
    #[test]
    fn a_squad_step_goes_only_where_its_folder_can_start_it_now() {
        use crate::protocol::FolderTasks;
        let step = devboxes_build();
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        let mut squads = SquadStore::default();
        let members = peers.iter().map(|p| p.name.clone()).collect();
        squads.set("devboxes", members).unwrap();
        let history = CheckHistory::default();
        let busy_with = |peer: &mut PeerInfo, others: u32, own: u32| {
            let app = peer.shares.iter_mut().find(|s| s.name == "app").unwrap();
            app.task_limit = Some(1);
            app.tasks = Some(FolderTasks {
                running: others + own,
                queued: 0,
                yours: own,
            });
        };
        for peer in &mut peers {
            busy_with(peer, 0, 0);
        }
        let place = |peers: &[PeerInfo]| {
            let folders: HashMap<String, FolderUse> = peers
                .iter()
                .filter_map(|peer| {
                    let app = peer.shares.iter().find(|s| s.name == "app")?;
                    let own = match app.tasks {
                        Some(tasks) if tasks.yours > 0 => vec!["plan 402's build".to_owned()],
                        _ => Vec::new(),
                    };
                    Some((peer.name.clone(), folder_use(&step, peer, &own)?))
                })
                .collect();
            choose_peer_with(
                &step,
                peers,
                &squads,
                &HashMap::new(),
                &HashMap::new(),
                &[],
                None,
                &history,
                None,
                false,
                &HashMap::new(),
                None,
                Some(&folders),
                |_| None,
            )
        };
        assert_eq!(
            place(&peers).unwrap().peer.name,
            "w1",
            "every folder is free"
        );

        busy_with(&mut peers[0], 0, 1);
        let choice = place(&peers).unwrap();
        assert_eq!(choice.peer.name, "w2");
        let why = choice.why.unwrap_or_default();
        assert!(
            why.contains("w1 skipped: plan 402's build is using its app folder"),
            "{why}"
        );

        busy_with(&mut peers[1], 1, 0);
        busy_with(&mut peers[2], 1, 0);
        let error = place(&peers).unwrap_err();
        assert!(error.is::<FolderWait>(), "{error:#}");
        assert_eq!(pause_wait(&error), None);
        assert_eq!(
            error.to_string(),
            "waiting for a free app folder on #devboxes (3 busy)"
        );
        let card = folder_wait_progress(error.to_string());
        assert_eq!(
            (card.phase, card.waiting),
            (Phase::Queued, Some(Waiting::Folder))
        );

        busy_with(&mut peers[2], 0, 0);
        assert_eq!(
            place(&peers).unwrap().peer.name,
            "w3",
            "the first that frees up"
        );
    }

    /// Of the equally busy members of a squad, a step with checks (`verify=`) goes to the one
    /// whose checks typically take the least time in the step's folder, as the boss's
    /// evidence runs say; one with no history comes after those with one, and a busier one
    /// after the least busy. The choice says why when that isn't the least busy member first
    /// by name. Runs older than 14 days, in another folder or of other checks don't count; a
    /// step without checks, or with no history, goes by load and name as before.
    #[test]
    fn squad_steps_with_checks_go_to_the_member_whose_checks_take_the_least_time() {
        use crate::check_history::testing::{run, step as ran};
        let (now, hour) = (crate::runs::unix_now(), 3600);
        let peers = checked_peers(&["w1", "w2", "w3"]);
        let mut squads = SquadStore::default();
        squads
            .set("dev", vec!["w1".into(), "w2".into(), "w3".into()])
            .unwrap();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let fix = parse("fix #dev:app verify=test fix it");
        let pick = |step: &Step, history: &CheckHistory, busy: &[(&str, usize)]| {
            learned(step, &peers, &squads, history, busy)
        };
        let usual = |name: &str| (name.to_owned(), None);
        let why = |name: &str, text: &str| (name.to_owned(), Some(format!("on {name}: {text}")));
        assert_eq!(pick(&fix, &CheckHistory::default(), &[]), usual("w1"));

        let history = CheckHistory::of_runs(
            &[run(vec![
                ran("w2", "app", now - hour, &[("test", 540, Some(0))]),
                ran("w3", "app", now - hour, &[("test", 240, Some(0))]),
            ])],
            now,
        );
        let no_run = "and w1 has no recent passing run of them";
        assert_eq!(
            pick(&fix, &history, &[]),
            why("w3", &format!("its test checks take 4 min, {no_run}"))
        );
        assert_eq!(
            pick(&fix, &history, &[("w1", 1)]),
            why("w3", "its test checks take 4 min, w2's 9 min")
        );
        assert_eq!(
            pick(&fix, &history, &[("w3", 1)]),
            why("w2", &format!("its test checks take 9 min, {no_run}"))
        );
        assert_eq!(
            pick(&fix, &history, &[("w2", 1), ("w3", 1)]),
            usual("w1"),
            "the least busy goes first"
        );
        assert_eq!(
            pick(&parse("fix #dev:app fix it"), &history, &[]),
            usual("w1"),
            "no checks: by load and name"
        );

        // Older than 14 days, in another folder, or of other checks: they don't count there.
        let elsewhere = CheckHistory::of_runs(
            &[run(vec![
                ran("w2", "app", now - 15 * 24 * hour, &[("test", 60, Some(0))]),
                ran("w3", "web", now - hour, &[("test", 60, Some(0))]),
                ran("w3", "app", now - hour, &[("lint", 60, Some(0))]),
            ])],
            now,
        );
        assert_eq!(pick(&fix, &elsewhere, &[]), usual("w1"));
        let web = parse("fix #dev:web verify=test fix it");
        assert_eq!(
            pick(&web, &elsewhere, &[]),
            why("w3", &format!("its test checks take 1 min, {no_run}"))
        );
        let lint = parse("fix #dev:app verify=lint fix it");
        assert_eq!(
            pick(&lint, &elsewhere, &[]),
            why("w3", &format!("its lint checks take 1 min, {no_run}"))
        );
    }

    /// A squad member (of the built-in #any too) whose last run of one of a step's checks in
    /// its folder timed out (no exit code) is left out, the least busy as it is, while another
    /// member didn't time out; the choice says so, and why it went to the member it did of the
    /// rest. It still gets the step when no other member can run it, or every one's last run
    /// timed out; a newer run that finished counts instead, and steps with other checks don't
    /// mind.
    #[test]
    fn squad_steps_leave_out_a_member_whose_last_check_timed_out() {
        use crate::check_history::testing::{run, step as ran};
        let (now, hour) = (crate::runs::unix_now(), 3600);
        let mut peers = checked_peers(&["w1", "w2", "w3"]);
        let mut squads = SquadStore::default();
        squads.set("dev", vec!["w1".into(), "w2".into()]).unwrap();
        squads
            .set("trio", vec!["w1".into(), "w2".into(), "w3".into()])
            .unwrap();
        squads.set("solo", vec!["w1".into()]).unwrap();
        let parse = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let fix = parse("fix #dev:app verify=test fix it");
        let timed_out = [
            ran("w1", "app", now - hour, &[("test", 1800, None)]),
            ran("w1", "app", now - 2 * hour, &[("test", 60, Some(0))]),
        ];
        let history = CheckHistory::of_runs(&[run(timed_out.to_vec())], now);
        let left_out = |name: &str| {
            let why = format!("on {name}: w1's last test check timed out");
            (name.to_owned(), Some(why))
        };
        assert_eq!(
            learned(&fix, &peers, &squads, &history, &[]),
            left_out("w2")
        );
        assert_eq!(
            learned(&fix, &peers, &squads, &history, &[("w2", 3)]),
            left_out("w2"),
            "busier as w2 is"
        );
        // The built-in #any learns as any squad does.
        let any = parse("fix #any:app verify=test fix it");
        assert_eq!(
            learned(&any, &peers, &squads, &history, &[]),
            left_out("w2")
        );
        // Of the rest, w3's checks take less time than w2's.
        let trio = parse("fix #trio:app verify=test fix it");
        let mut faster = timed_out.to_vec();
        faster.extend([
            ran("w2", "app", now - hour, &[("test", 540, Some(0))]),
            ran("w3", "app", now - hour, &[("test", 240, Some(0))]),
        ]);
        let faster = CheckHistory::of_runs(&[run(faster)], now);
        let reason = "w1's last test check timed out; its test checks take 4 min, w2's 9 min";
        assert_eq!(
            learned(&trio, &peers, &squads, &faster, &[]),
            ("w3".to_owned(), Some(format!("on w3: {reason}")))
        );
        let usual = ("w1".to_owned(), None);
        let lint = parse("fix #dev:app verify=lint fix it");
        assert_eq!(learned(&lint, &peers, &squads, &history, &[]), usual);
        let solo = parse("fix #solo:app verify=test fix it");
        assert_eq!(learned(&solo, &peers, &squads, &history, &[]), usual);
        // A newer run of w1's that passed.
        let mut since = timed_out.to_vec();
        since.push(ran("w1", "app", now - 60, &[("test", 70, Some(0))]));
        let since = CheckHistory::of_runs(&[run(since)], now);
        assert_eq!(learned(&fix, &peers, &squads, &since, &[]), usual);
        // w2's last run timed out too: neither is left out.
        let mut both = timed_out.to_vec();
        both.push(ran("w2", "app", now - hour, &[("test", 1800, None)]));
        let both = CheckHistory::of_runs(&[run(both)], now);
        assert_eq!(learned(&fix, &peers, &squads, &both, &[]), usual);
        // w2 has no test check in app: only w1 can run it.
        for share in &mut peers[1].shares {
            share.checks = vec!["lint".into()];
        }
        assert_eq!(learned(&fix, &peers, &squads, &history, &[]), usual);
    }
}
