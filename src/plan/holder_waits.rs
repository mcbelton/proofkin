//! A pull request step waits for the member that holds its branch (#2111). Only the member that
//! committed the work a pull request step opens its pull request from can open it, so while
//! that member isn't connected no member can run the step, which used to fail at once. Now it
//! waits for that member, as a running step waits for its peer to reconnect: up to the same
//! grace ([`Agent::step_task_grace`], 900 s of awake time). So does a step whose member installs
//! or restarts onto an upgrade, until that ends, rather than go to it meanwhile. Its card says
//! what it waits for. Once the member is back, the step opens its pull request from it; if it
//! isn't back in time, or is no longer on the allowlist, the step fails, on a squad saying how
//! a resume ships it from the kept work on another member (#2176, see [`super::remakes`]).
//! In a run the boss resumed by itself, the step waits longer (#4013): until the member has been
//! away for 2 hours, or past its usual return if it is usually away then (#1943), by the clock,
//! the time this machine slept too, and never for less than that grace (see [`patience`]). Only
//! then is the run its owner's: the step fails saying since when the member has been away (see
//! [`gave_up_on_holder`]). Meanwhile, the boss asks none of the members holding a branch one of
//! the run's pull request steps is about to take to upgrade when idle, until the step has taken
//! it (see [`about_to_take`]).

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use chrono::TimeZone;

use super::checking::unable;
use super::controls::Moves;
use super::pull_requests::{PullRequestRoutes, committed_branch};
use super::remakes::Remakes;
use super::routing::routed;
use super::{Plan, SquadStore, Step, StepState, Target};
use crate::agent::{Agent, BranchHold, BranchHolds, PeerInfo, PinnedWait};
use crate::presence::UsualAbsence;
use crate::protocol::Waiting;
use crate::runs::unix_now;

/// How long the member holding a step's branch stays away, at least, before an automatic resume
/// gives up on it (#4013): longer for one usually away then (see [`gives_up_at`]).
const STAYS_AWAY: Duration = Duration::from_secs(2 * 60 * 60);

/// How long past its usual return a member may still come back: that is a typical time, so some
/// days it is back later.
const LATE_BACK: Duration = Duration::from_secs(30 * 60);

/// The member that holds the branch a pull request step opens its pull request from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Holder {
    /// The member, by name.
    pub(super) peer: String,
    /// The step that made the branch.
    pub(super) source: String,
}

impl Holder {
    /// What the card of a step waiting for it says, while it is where `presence` says.
    pub(super) fn waiting(&self, presence: Presence) -> String {
        let Self { peer, source } = self;
        match presence {
            Presence::Upgrading => format!(
                "waiting for {peer}, which has the branch from step {source}, to finish its \
                 upgrade and come back"
            ),
            Presence::Here | Presence::Away | Presence::Gone => {
                format!("waiting for {peer} to reconnect: it holds the branch from step {source}")
            }
        }
    }

    /// What its owner can do while a step waits for it, if it is offline, where `presence` says.
    pub(super) fn hint(&self, presence: Presence) -> Option<String> {
        (presence == Presence::Away).then(|| {
            format!(
                "{} is offline: it holds this step's branch; start its machine, or Resume later",
                self.peer
            )
        })
    }

    /// Why pull request step `step` of an automatic resume fails (#4013) once this member
    /// stayed away too long, `away` for how long and since when (Unix seconds), and how to go
    /// on. [`gave_up_on_holder`] reads it.
    pub(super) fn stayed_away(
        &self,
        step: &str,
        presence: Presence,
        elsewhere: Elsewhere,
        (time, since): (Duration, u64),
    ) -> String {
        let Self { peer, source } = self;
        let stayed = match presence {
            Presence::Upgrading => NOT_BACK,
            _ => OFFLINE,
        };
        let time = crate::check_history::span(time.as_secs() * 1000);
        let since = crate::model_refusals::clock(since);
        let go_on = match elsewhere {
            Elsewhere::Ships => format!(
                "resume with `{step}: again` to ship it from the kept work on another member"
            ),
            Elsewhere::NoPatch | Elsewhere::CantMake => format!("resume once {peer} is back"),
        };
        format!("{peer}{stayed}{time} (since {since}){HOLDS}{source}; {go_on}")
    }

    /// That it holds the branch while it is where `presence` says.
    pub(super) fn holds(&self, presence: Presence) -> String {
        format!(
            "{} holds the branch from step {} and {}",
            self.peer,
            self.source,
            presence.said()
        )
    }

    /// Why pull request step `step` fails while it is where `presence` says, and how to ship
    /// it: resumed, from the kept work of the step that made its branch, on another member
    /// (#2176), if one can (`elsewhere`).
    pub(super) fn stopped(&self, step: &str, presence: Presence, elsewhere: Elsewhere) -> String {
        let holds = self.holds(presence);
        let none = match elsewhere {
            Elsewhere::Ships => {
                return format!(
                    "{holds}: resume with `{step}: again` to ship it from the kept work on \
                     another member"
                );
            }
            Elsewhere::NoPatch => {
                "and the run kept no patch of that step's work for another member to ship it from"
            }
            Elsewhere::CantMake => "and no other online member can make that branch",
        };
        match presence {
            Presence::Gone => format!("{holds}, {none}"),
            _ => format!("{holds}, {none}: resume once {} is back", self.peer),
        }
    }
}

// The words of [`Holder::stayed_away`] that [`gave_up_on_holder`] knows it by.
const OFFLINE: &str = " has been offline for ";
const NOT_BACK: &str = " hasn't come back from its upgrade for ";
const HOLDS: &str = ": it holds the branch from step ";

/// Whether `error`, a pull request step's in a run the boss resumed by itself, says that the
/// member holding its branch stayed away too long (see [`Holder::stayed_away`]): the run is
/// its owner's.
pub(crate) fn gave_up_on_holder(error: &str) -> bool {
    [OFFLINE, NOT_BACK].iter().any(|stayed| {
        error.split_once(stayed).is_some_and(|(peer, rest)| {
            !peer.is_empty() && !peer.contains(char::is_whitespace) && rest.contains(HOLDS)
        })
    })
}

/// Whether a resume can ship a pull request step on another member than the one holding its
/// branch, from the kept work of the step that made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Elsewhere {
    Ships,
    /// The run kept no patch of that work.
    NoPatch,
    /// No other online member can make the branch, as when the step that made it has
    /// `pin=strict`: resumed, the step waits for the member holding it again (#4013).
    CantMake,
}

/// Where the member that holds a step's branch is (see [`presence`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    /// Connected, and neither installing nor restarting onto an upgrade.
    Here,
    /// Not connected, or gone on purpose and still closing its connection.
    Away,
    /// Installing or restarting onto an upgrade this boss asked for, connected or not.
    Upgrading,
    /// No longer on the allowlist: it doesn't come back.
    Gone,
}

impl Presence {
    /// Where it is, as a step's failure or card says it.
    pub(super) fn said(self) -> &'static str {
        match self {
            Presence::Here => "is online",
            Presence::Away => "is offline",
            Presence::Upgrading => "hasn't come back from its upgrade",
            Presence::Gone => "is no longer on the allowlist",
        }
    }
}

/// Where `holder` is, as `agent` knows it.
pub(super) fn presence(agent: &Agent, holder: &Holder) -> Presence {
    let name = holder.peer.as_str();
    if agent.trusted().get_by_name(name).is_none() {
        Presence::Gone
    } else if agent.restarts_for_upgrade(name) {
        Presence::Upgrading
    } else if connected(agent, name) {
        Presence::Here
    } else {
        Presence::Away
    }
}

/// Whether `agent` has a connection to member `name` that isn't closing on purpose.
fn connected(agent: &Agent, name: &str) -> bool {
    agent.departure(name).is_none() && agent.peers().iter().any(|peer| peer.name == name)
}

/// Whether `holder`, where `presence` says, can't take its step for now as it isn't connected,
/// restarting onto an upgrade or not.
pub(super) fn disconnected(agent: &Agent, holder: &Holder, presence: Presence) -> bool {
    match presence {
        Presence::Here => false,
        Presence::Away | Presence::Gone => true,
        Presence::Upgrading => !connected(agent, &holder.peer),
    }
}

/// How long a step waits for the member that holds its branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Patience {
    /// From when it began to wait, awake time, at least.
    grace: Duration,
    /// And until that member has been away for too long, if its absence counts.
    absence: Option<Absence>,
}

/// A member's absence, by which a step gives up on it by the clock (see [`gives_up_at`]).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Absence {
    /// Since when it has been away (Unix seconds), if it was seen to leave.
    since: Option<u64>,
    /// When it is usually away: none if it wasn't seen to leave.
    usual: Vec<UsualAbsence>,
}

impl From<Duration> for Patience {
    fn from(grace: Duration) -> Self {
        Self {
            grace,
            absence: None,
        }
    }
}

impl Patience {
    /// How long the member has been away and since when (Unix seconds), once a step that waited
    /// since `waited` gave up on it: since it was seen to leave, or since the step began to wait,
    /// as for one that didn't go offline to install an upgrade.
    pub(super) fn away_for(&self, waited: u64) -> (Duration, u64) {
        let left = self.absence.as_ref().and_then(|absence| absence.since);
        let since = left.unwrap_or(waited);
        let away = unix_now().saturating_sub(since);
        (Duration::from_secs(away), since)
    }
}

/// When a step of an automatic resume gives up on a member away since `left` (both Unix
/// seconds), usually away at the times `usual` in `tz` (#4013): once it has been away for
/// [`STAYS_AWAY`], or, if a usual absence is going on when it leaves or starts by then,
/// [`LATE_BACK`] past that absence's end if that is later. One at another time of day doesn't
/// count.
fn gives_up_at<Tz: TimeZone>(left: u64, usual: &[UsualAbsence], tz: &Tz) -> u64 {
    let limit = left + STAYS_AWAY.as_secs();
    usual
        .iter()
        .filter_map(|absence| absence.next(left, tz))
        .filter(|(start, _)| *start <= limit)
        .map(|(_, end)| end + LATE_BACK.as_secs())
        .fold(limit, u64::max)
}

/// How long a step of an automatic resume waits for `holder` (#4013): until [`gives_up_at`]
/// says, by when it left and when it is usually away, as `agent` learned it (#1943). That is by
/// the clock: the time this machine slept counts too. At least the grace every step's peer has
/// to come back: a member away for longer already as the wait starts, as when the boss was
/// down, may be about to connect.
pub(super) fn patience(agent: &Agent, holder: &Holder) -> Patience {
    let id = agent
        .trusted()
        .get_by_name(&holder.peer)
        .map(|peer| peer.id);
    let since = id.and_then(|id| agent.away_since(&id));
    let usual = id
        .filter(|_| since.is_some())
        .and_then(|id| agent.usual_absences().remove(&id.to_string()))
        .unwrap_or_default();
    Patience {
        grace: agent.step_task_grace(),
        absence: Some(Absence { since, usual }),
    }
}

/// Whether a pull request step fails on what [`HolderWaits::look`] said of the member holding
/// its branch: it `gave_up`, or that member is `gone` from the allowlist, and the step wasn't
/// `placed`. Placed all the same, on that member, connected as it installs an upgrade, it fails
/// only in an `automatic` resume, whose owner takes it from there (#4013); else it goes there.
pub(super) fn fails(placed: bool, gave_up: bool, gone: bool, squad: bool, automatic: bool) -> bool {
    if placed {
        automatic && gave_up && !gone
    } else {
        gave_up || (squad && gone)
    }
}

/// The member that holds the branch pull request step `step` opens its pull request from, as
/// `states` says, when only it can take the step where `target` (the step's, as routed) sends
/// it: the step is pinned to it, or it is a member of the step's squad.
pub(super) fn holder_of(
    plan: &Plan,
    step: &Step,
    target: &Target,
    states: &BTreeMap<String, StepState>,
    squads: &SquadStore,
) -> Option<Holder> {
    if !step.pr {
        return None;
    }
    let (peer, source) = committed_branch(plan, step, states)?;
    let takes = match target {
        Target::Peer(name) => name == peer,
        Target::Squad(squad) => {
            squads.is_any(squad)
                || squads
                    .get(squad)
                    .is_some_and(|squad| squad.members.iter().any(|member| member == peer))
        }
        Target::Workiq => false,
    };
    takes.then(|| Holder {
        peer: peer.to_owned(),
        source: source.to_owned(),
    })
}

/// Whether a connected member other than `holder` can both make the branch pull request step
/// `step` opens and take that step where `target` (the step's, as routed) sends it, as the plan
/// check has it: none can when the step that made the branch has `pin=strict`.
pub(super) fn other_makes(
    agent: &Agent,
    plan: &Plan,
    step: &Step,
    target: &Target,
    holder: &Holder,
    squads: &SquadStore,
) -> bool {
    let mut plan = plan.clone();
    let Some(at) = plan.steps.iter().position(|s| s.id == step.id) else {
        return false;
    };
    plan.steps[at].target = target.clone();
    let step = &plan.steps[at];
    let routes = PullRequestRoutes::new(&plan, squads);
    let makes = |peer: &PeerInfo| {
        peer.name != holder.peer
            && routes.includes(step, peer)
            && unable(step, peer).is_none()
            && routes.refusal(step, peer, None).is_none()
    };
    agent.peers().iter().any(makes)
}

/// The name of the member that [`holder_of`] finds for `step` where the plan sends it.
pub(crate) fn holds_branch(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    squads: &SquadStore,
) -> Option<String> {
    holder_of(plan, step, &step.target, states, squads).map(|holder| holder.peer)
}

/// What a pull request step does about the member that holds its branch (see
/// [`HolderWaits::look`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// It goes on as its placement says.
    Go,
    /// It waits, its card saying this.
    Wait(String),
    /// The member wasn't back in time (see [`Patience`]), or was removed from the allowlist
    /// while the step waited for it, since when (Unix seconds): the step fails, or goes on as
    /// its placement says (see [`fails`]).
    GaveUp { since: u64 },
}

/// A step's wait for the member that holds its branch, since when (Unix seconds): its timer
/// ends with its grace of awake time.
struct Wait {
    holder: Holder,
    since: u64,
    timer: tokio::task::JoinHandle<()>,
}

impl Wait {
    /// Whether the step waited for as long as `patience` says.
    fn over(&self, patience: &Patience) -> bool {
        self.timer.is_finished()
            && patience.absence.as_ref().is_none_or(|absence| {
                // It may have come back and left again between two looks: its last absence counts.
                let left = absence.since.unwrap_or(self.since);
                unix_now() >= gives_up_at(left, &absence.usual, &chrono::Local)
            })
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

/// The pull request steps of a run that wait for the member that holds their branch, by step,
/// and the branches its pull request steps are about to take (see [`about_to_take`]). A resumed
/// run's pull request step whose branch another member can make doesn't wait for that member
/// again: it waits for its branch made again from its kept work (#2176, see [`Remakes`]). One
/// whose branch no other connected member can make waits here too (#4013, see [`other_makes`]
/// and [`super::checking::preflight_resumed`]), until that member is back or one that can make
/// it connects.
#[derive(Default)]
pub(super) struct HolderWaits {
    waits: HashMap<String, Wait>,
    /// Where the branches go to hold back their members' upgrades: none in tests of the waits.
    holds: Option<BranchHolds>,
    /// The branches made again from kept work. Here, not on its own, as what the run holds
    /// across an await is part of its future (#1532).
    pub(super) remakes: Remakes,
}

impl HolderWaits {
    /// A run's waits, its branches about to be taken told to `holds`.
    pub(super) fn new(holds: BranchHolds) -> Self {
        Self {
            waits: HashMap::new(),
            holds: Some(holds),
            remakes: Remakes::default(),
        }
    }

    /// The branches the run's pull request steps are about to take now (see [`about_to_take`]).
    pub(super) fn hold(&self, branches: Vec<BranchHold>) {
        if let Some(holds) = &self.holds {
            holds.set(branches);
        }
    }

    /// The run's steps that wait for the upgrade of the peer they are pinned to now (see
    /// [`awaiting_upgrade`]).
    pub(super) fn upgrades(&self, waits: Vec<PinnedWait>) {
        if let Some(holds) = &self.holds {
            holds.set_waiting(waits);
        }
    }

    /// What step `id` does now that its placement found it member `placed` (none: no member),
    /// with `holder` the member that holds its branch and where it is (none: no member holds
    /// one that only it can take). It waits while that member is away and no member took the
    /// step, or installs or restarts onto an upgrade and no other member took it, for as long as
    /// `patience` says; then it gives up. A member that is back ends the wait: its next absence
    /// gets a grace of its own. One removed from the allowlist doesn't come back: a step that
    /// waited for it gives up at once.
    pub(super) fn look(
        &mut self,
        id: &str,
        holder: Option<(Holder, Presence)>,
        placed: Option<&str>,
        patience: impl Into<Patience>,
    ) -> Look {
        let patience = patience.into();
        let gone = matches!(holder, Some((_, Presence::Gone)));
        let waits = holder.filter(|(holder, presence)| match presence {
            Presence::Here | Presence::Gone => false,
            Presence::Away => placed.is_none(),
            Presence::Upgrading => placed.is_none_or(|peer| peer == holder.peer),
        });
        let Some((holder, presence)) = waits else {
            return match self.waits.remove(id) {
                Some(wait) if gone => Look::GaveUp { since: wait.since },
                _ => Look::Go,
            };
        };
        if self.waits.get(id).is_none_or(|wait| wait.holder != holder) {
            let wait = Wait {
                holder: holder.clone(),
                since: unix_now(),
                timer: tokio::spawn(crate::awake::sleep(patience.grace)),
            };
            self.waits.insert(id.to_owned(), wait);
        }
        let wait = &self.waits[id];
        if wait.over(&patience) {
            let since = wait.since;
            self.waits.remove(id);
            return Look::GaveUp { since };
        }
        Look::Wait(holder.waiting(presence))
    }

    /// Step `id` no longer waits for the member that holds its branch: its owner moved or
    /// paused it.
    pub(super) fn end(&mut self, id: &str) {
        self.waits.remove(id);
    }
}

/// The branches the pull request steps of `plan` are about to take (#2111): each such step
/// that hasn't started, whose steps before it are done and that `skip` doesn't leave out (it
/// is paused, or follows an open pull request), from the member that holds its branch and
/// alone can take it where `moved` sends it. The boss asks none of those members to upgrade
/// when idle until the step has taken the branch: idle, the member would restart first.
pub(super) fn about_to_take(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    moved: &Moves,
    squads: &SquadStore,
    skip: impl Fn(&str) -> bool,
) -> Vec<BranchHold> {
    plan.steps
        .iter()
        .filter(|step| step.pr && !skip(&step.id))
        .filter(|step| {
            matches!(
                states.get(&step.id),
                Some(StepState::Waiting | StepState::WaitingForPeer { .. })
            )
        })
        .filter(|step| {
            step.after
                .iter()
                .all(|before| matches!(states.get(before), Some(StepState::Done { .. })))
        })
        .filter_map(|step| {
            let target = routed(plan, step, moved, states).target.clone();
            let holder = holder_of(plan, step, &target, states, squads)?;
            Some(BranchHold {
                peer: holder.peer,
                step: step.id.clone(),
                source: holder.source,
            })
        })
        .collect()
}

/// The steps of `plan` whose cards say they wait for the upgrade of the peer they are pinned
/// to, where `moved` sends them (#4163).
pub(super) fn awaiting_upgrade(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    moved: &Moves,
) -> Vec<PinnedWait> {
    let waits = |step: &&Step| {
        matches!(states.get(&step.id), Some(StepState::WaitingForPeer { progress })
            if progress.waiting == Some(Waiting::Upgrade))
    };
    let pinned = plan.steps.iter().filter(waits).filter_map(|step| {
        let Target::Peer(peer) = routed(plan, step, moved, states).target.clone() else {
            return None;
        };
        Some(PinnedWait {
            peer,
            step: step.id.clone(),
        })
    });
    pinned.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{Evidence, EvidenceKind, GitCommit};
    use crate::protocol::{Phase, Progress};

    /// Step review, done on `peer`, its work committed to a branch, or not.
    fn reviewed(peer: &str, committed: bool) -> StepState {
        let key = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(EvidenceKind::Task, peer, key.public(), key.public(), 1);
        evidence.git = Some(GitCommit {
            branch: "p2p/boss/1-1".into(),
            base: "base".into(),
            commit: committed.then(|| "c1".into()),
            files: vec!["parser.rs".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        StepState::Done {
            peer: peer.into(),
            output: "reviewed".into(),
            evidence: Some(evidence),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    /// #devboxes (w1 and w2) and #others (w3).
    fn squads() -> SquadStore {
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["w1".into(), "w2".into()])
            .unwrap();
        squads.set("others", vec!["w3".into()]).unwrap();
        squads
    }

    fn w1() -> Holder {
        Holder {
            peer: "w1".into(),
            source: "review".into(),
        }
    }

    fn gave_up(look: Look) -> bool {
        matches!(look, Look::GaveUp { .. })
    }

    /// Issue #2111: a pull request step's branch is held by the member that committed the work
    /// it opens, when only that member can take the step where it goes: a member of its squad
    /// (or #any), or the peer it is pinned to. Work that isn't committed or done holds none.
    #[test]
    fn a_pull_request_steps_branch_is_held_by_the_member_that_committed_it() {
        let plan =
            Plan::parse("review @w1:app Review it\nship after review pr #devboxes:app").unwrap();
        let ship = &plan.steps[1];
        let squads = squads();
        let squad = Target::Squad("devboxes".into());
        let mut states = BTreeMap::from([("review".to_owned(), reviewed("w1", true))]);
        let held = |states: &BTreeMap<String, StepState>, target: &Target| {
            holder_of(&plan, ship, target, states, &squads)
        };
        assert_eq!(held(&states, &squad), Some(w1()));
        assert_eq!(held(&states, &Target::Peer("w1".into())), Some(w1()));
        assert_eq!(held(&states, &Target::Squad("any".into())), Some(w1()));
        // Where the step goes, w1 can't take it: there is nothing to wait for.
        assert_eq!(held(&states, &Target::Peer("w2".into())), None);
        assert_eq!(held(&states, &Target::Squad("others".into())), None);
        assert_eq!(
            holder_of(&plan, &plan.steps[0], &squad, &states, &squads),
            None
        );
        states.insert("review".into(), reviewed("w1", false));
        assert_eq!(held(&states, &squad), None);
        let running = StepState::Running {
            peer: "w1".into(),
            progress: None,
        };
        states.insert("review".into(), running);
        assert_eq!(held(&states, &squad), None);
    }

    /// Issue #2111: a pull request step whose branch's member is away waits for it while no
    /// member took the step, its card saying so, up to its grace; then it gives up. A member
    /// that comes back ends the wait, and its next absence gets a grace of its own. A member no
    /// longer on the allowlist, or no member holding the branch, leaves nothing to wait for: a
    /// step that waited for a member since removed gives up at once.
    #[tokio::test(start_paused = true)]
    async fn a_pull_request_step_waits_for_the_member_holding_its_branch_up_to_its_grace() {
        let grace = Duration::from_secs(60);
        let away = || Some((w1(), Presence::Away));
        let card =
            Look::Wait("waiting for w1 to reconnect: it holds the branch from step review".into());
        let mut waits = HolderWaits::default();
        assert_eq!(waits.look("ship", away(), None, grace), card);
        tokio::time::sleep(grace / 2).await;
        assert_eq!(waits.look("ship", away(), None, grace), card);
        let back = Some((w1(), Presence::Here));
        assert_eq!(waits.look("ship", back, Some("w1"), grace), Look::Go);
        assert_eq!(waits.look("ship", away(), None, grace), card);
        tokio::time::sleep(grace / 2 + Duration::from_secs(1)).await;
        assert_eq!(
            waits.look("ship", away(), None, grace),
            card,
            "a grace of its own"
        );
        tokio::time::sleep(grace / 2).await;
        assert!(gave_up(waits.look("ship", away(), None, grace)));
        let gone = || Some((w1(), Presence::Gone));
        assert_eq!(waits.look("ship", gone(), None, grace), Look::Go);
        assert_eq!(waits.look("ship", None, None, grace), Look::Go);
        assert_eq!(waits.look("ship", away(), None, grace), card);
        assert!(
            gave_up(waits.look("ship", gone(), None, grace)),
            "removed while it waited"
        );
        assert_eq!(waits.look("ship", gone(), None, grace), Look::Go);
    }

    /// Issue #4013: in an automatic resume, a pull request step gives up on the member holding its
    /// branch once that member has been away for its limit by the clock, not only this machine's
    /// awake time, and never before its grace: the member may be about to connect.
    #[tokio::test(start_paused = true)]
    async fn an_automatic_resumes_step_gives_up_on_its_branchs_member_by_the_clock() {
        let hour = 60 * 60;
        let grace = Duration::from_secs(60);
        let away = |hours: u64| Patience {
            grace,
            absence: Some(Absence {
                since: Some(unix_now() - hours * hour),
                usual: Vec::new(),
            }),
        };
        let mut waits = HolderWaits::default();
        let mut look =
            |hours: u64| waits.look("ship", Some((w1(), Presence::Away)), None, away(hours));
        assert!(matches!(look(3), Look::Wait(_)), "overdue, its grace first");
        tokio::time::sleep(grace + Duration::from_secs(1)).await;
        assert!(
            matches!(look(1), Look::Wait(_)),
            "its grace over, not its limit"
        );
        // As after this machine slept: no more awake time went by.
        assert!(gave_up(look(2)));
        let (time, since) = away(3).away_for(unix_now());
        assert!(time >= Duration::from_secs(3 * hour), "{time:?}");
        assert!(since <= unix_now() - 3 * hour);
    }

    /// Issue #4013: a member that came back and left again between two looks at a step waiting
    /// for it is away since it last left: its step doesn't give up by when it began to wait. One
    /// not seen to leave, as while it installs an upgrade, counts, and is said to be, away since
    /// the step began to wait, however late the boss gives up on it.
    #[tokio::test(start_paused = true)]
    async fn an_automatic_resumes_step_counts_its_branchs_members_last_absence_or_its_own_wait() {
        let hour = 60 * 60;
        let grace = Duration::from_secs(60);
        let away = |since: Option<u64>| Patience {
            grace,
            absence: Some(Absence {
                since,
                usual: Vec::new(),
            }),
        };
        let holder = || Some((w1(), Presence::Upgrading));
        let mut waits = HolderWaits::default();
        let first = waits.look("ship", holder(), None, away(None));
        assert!(matches!(first, Look::Wait(_)));
        tokio::time::sleep(grace + Duration::from_secs(1)).await;
        // As after this machine slept past the limit.
        let began = unix_now() - 5 * hour;
        waits.waits.get_mut("ship").unwrap().since = began;
        let left_again = away(Some(unix_now() - 2 * 60));
        let look = waits.look("ship", holder(), None, left_again);
        assert!(matches!(look, Look::Wait(_)), "{look:?}");
        let look = waits.look("ship", holder(), None, away(None));
        assert_eq!(look, Look::GaveUp { since: began });
        let (time, since) = away(None).away_for(began);
        assert_eq!(since, began);
        assert!(time >= Duration::from_secs(5 * hour), "{time:?}");
    }

    /// Issue #4013: an automatic resume gives up on a member by when it is usually away, not by
    /// how long: half an hour past its usual return if it leaves during a usual absence or up to
    /// 2 hours before one, else after 2 hours, whatever it does at another time of day.
    #[test]
    fn an_automatic_resume_gives_up_on_a_member_by_the_time_of_day_it_is_usually_away() {
        let tz = chrono::FixedOffset::west_opt(5 * 60 * 60).unwrap();
        let at = |day: u32, hour: u32, minute: u32| {
            let at = tz.with_ymd_and_hms(2026, 12, day, hour, minute, 0).unwrap();
            u64::try_from(at.timestamp()).unwrap()
        };
        let usually = |from: u32, to: u32| UsualAbsence {
            start_minute: from * 60,
            end_minute: to * 60,
            days: 6,
            of: 7,
        };
        let gives_up = |left: u64, usual: &[UsualAbsence]| gives_up_at(left, usual, &tz);
        let night = [usually(23, 7)];
        assert_eq!(gives_up(at(10, 21, 0), &night), at(11, 7, 30), "early");
        assert_eq!(gives_up(at(11, 2, 0), &night), at(11, 7, 30), "during it");
        assert_eq!(gives_up(at(11, 6, 50), &night), at(11, 8, 50), "2 h later");
        assert_eq!(gives_up(at(10, 20, 0), &night), at(10, 22, 0), "too early");
        // A 12-hour night doesn't hold off the owner of a crash in the morning.
        let long_night = [usually(20, 8)];
        assert_eq!(gives_up(at(10, 10, 0), &long_night), at(10, 12, 0));
        // With several, only the one it leaves for counts.
        let two = [usually(12, 13), usually(20, 8)];
        assert_eq!(gives_up(at(10, 11, 30), &two), at(10, 13, 30));
        assert_eq!(gives_up(at(10, 19, 0), &two), at(11, 8, 30));
    }

    /// Issue #4013: a step that gave up on the member holding its branch fails when no member
    /// took it. Placed on that member, connected as it installs an upgrade, it goes there, but
    /// not in an automatic resume, which is its owner's then.
    #[test]
    fn a_step_placed_on_an_upgrading_member_it_gave_up_on_fails_only_in_an_automatic_resume() {
        let (placed, gave_up, gone, squad) = (true, true, false, true);
        assert!(fails(placed, gave_up, gone, squad, true));
        assert!(!fails(placed, gave_up, gone, squad, false));
        assert!(!fails(placed, false, gone, squad, true), "it still waits");
        assert!(
            !fails(placed, gave_up, true, squad, true),
            "another took it"
        );
        assert!(fails(!placed, gave_up, gone, squad, false));
        assert!(!fails(!placed, false, true, false, true));
    }

    /// Issue #2111: while the member holding its branch installs or restarts onto an upgrade, a
    /// pull request step placed there waits instead, its card saying for what, within one grace
    /// as the member goes away to restart; another member that took it, it goes to.
    #[tokio::test(start_paused = true)]
    async fn a_pull_request_step_waits_for_the_member_holding_its_branch_to_finish_its_upgrade() {
        let grace = Duration::from_secs(60);
        let upgrading = || Some((w1(), Presence::Upgrading));
        let card = Look::Wait(
            "waiting for w1, which has the branch from step review, to finish its upgrade and \
             come back"
                .into(),
        );
        let mut waits = HolderWaits::default();
        assert_eq!(waits.look("ship", upgrading(), Some("w1"), grace), card);
        assert_eq!(waits.look("ship", upgrading(), Some("w2"), grace), Look::Go);
        assert_eq!(waits.look("ship", upgrading(), Some("w1"), grace), card);
        tokio::time::sleep(grace / 2).await;
        // Restarting, it isn't connected: the same wait goes on.
        assert_eq!(waits.look("ship", upgrading(), None, grace), card);
        tokio::time::sleep(grace / 2 + Duration::from_secs(1)).await;
        assert!(gave_up(waits.look("ship", upgrading(), None, grace)));
        let away = Some((w1(), Presence::Away));
        assert_eq!(waits.look("ship", away, Some("w2"), grace), Look::Go);
    }

    /// Issue #2111: a pull request step about to take its branch holds back the upgrade of the
    /// member that holds it: one that hasn't started, whose steps before it are done, that isn't
    /// left out (paused, or following an open pull request) and that only that member can take.
    #[test]
    fn a_pull_request_step_about_to_take_its_branch_holds_its_members_upgrade() {
        let plan = Plan::parse(
            "review @w1:app Review it\n\
             ok after review approve @me Ship it?\n\
             ship after ok pr #devboxes:app",
        )
        .unwrap();
        let squads = squads();
        let none = Moves::new();
        let hold = vec![BranchHold {
            peer: "w1".into(),
            step: "ship".into(),
            source: "review".into(),
        }];
        let mut states = BTreeMap::from([
            ("review".to_owned(), reviewed("w1", true)),
            ("ok".to_owned(), StepState::Waiting),
            ("ship".to_owned(), StepState::Waiting),
        ]);
        let taking = |states: &BTreeMap<String, StepState>, moved: &Moves, skip: &str| {
            about_to_take(&plan, states, moved, &squads, |id| id == skip)
        };
        assert!(taking(&states, &none, "").is_empty(), "its sign-off waits");
        let signed = StepState::Done {
            peer: "you".into(),
            output: "approved".into(),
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
        states.insert("ok".into(), signed);
        assert_eq!(taking(&states, &none, ""), hold);
        let paused = Progress::new(Phase::PeerPaused, "waiting for w1 to resume");
        states.insert(
            "ship".into(),
            StepState::WaitingForPeer { progress: paused },
        );
        assert_eq!(taking(&states, &none, ""), hold);
        assert!(taking(&states, &none, "ship").is_empty());
        let moved = Moves::from([("ship".to_owned(), Target::Peer("w2".into()))]);
        assert!(taking(&states, &moved, "").is_empty());
        let taken = StepState::Running {
            peer: "w1".into(),
            progress: None,
        };
        states.insert("ship".into(), taken);
        assert!(taking(&states, &none, "").is_empty());
        states.insert("ship".into(), StepState::failed(None, "stopped".into()));
        assert!(taking(&states, &none, "").is_empty());
    }
}
