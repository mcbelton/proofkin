//! A pull request step waits for the member that holds its branch (#2111). Only the member that
//! committed the work a pull request step opens its pull request from can open it, so while
//! that member isn't connected no member can run the step, which used to fail at once. Now it
//! waits for that member, as a running step waits for its peer to reconnect: up to the same
//! grace ([`Agent::step_task_grace`], 900 s of awake time). So does a step whose member installs
//! or restarts onto an upgrade, until that ends, rather than go to it meanwhile. Its card says
//! what it waits for. Once the member is back, the step opens its pull request from it; if it
//! isn't back in time, or is no longer on the allowlist, the step fails, on a squad saying how
//! a resume ships it from the kept work on another member (#2176, see [`super::remakes`]).
//! Meanwhile, the boss asks none of the members holding a branch one of the run's pull request
//! steps is about to take to upgrade when idle, until the step has taken it (see
//! [`about_to_take`]).

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use super::controls::Moves;
use super::pull_requests::committed_branch;
use super::remakes::Remakes;
use super::routing::routed;
use super::{Plan, SquadStore, Step, StepState, Target};
use crate::agent::{Agent, BranchHold, BranchHolds};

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
    fn waiting(&self, presence: Presence) -> String {
        let until = match presence {
            Presence::Upgrading => "to finish its upgrade and come back",
            Presence::Here | Presence::Away | Presence::Gone => "to come back",
        };
        format!(
            "waiting for {}, which has the branch from step {}, {until}",
            self.peer, self.source
        )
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
    /// (#2176), if the run kept a patch of that work (`kept`).
    pub(super) fn stopped(&self, step: &str, presence: Presence, kept: bool) -> String {
        let holds = self.holds(presence);
        let none = "and the run kept no patch of that step's work for another member to ship it \
                    from";
        match (kept, presence) {
            (true, _) => format!(
                "{holds}: resume with `{step}: again` to ship it from the kept work on another \
                 member"
            ),
            (false, Presence::Gone) => format!("{holds}, {none}"),
            (false, _) => format!("{holds}, {none}: resume once {} is back", self.peer),
        }
    }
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
    } else if agent.departure(name).is_none() && agent.peers().iter().any(|p| p.name == name) {
        Presence::Here
    } else {
        Presence::Away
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

/// What a pull request step does about the member that holds its branch (see
/// [`HolderWaits::look`]).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// It goes on as its placement says.
    Go,
    /// It waits, its card saying this.
    Wait(String),
    /// The member wasn't back within the step's grace, or was removed from the allowlist while
    /// the step waited for it: the step goes on as its placement says, and fails if that found
    /// no member.
    GaveUp,
}

/// A step's wait for the member that holds its branch: up to its grace of awake time.
struct Wait {
    holder: Holder,
    timer: tokio::task::JoinHandle<()>,
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

/// The pull request steps of a run that wait for the member that holds their branch, by step,
/// and the branches its pull request steps are about to take (see [`about_to_take`]). A resumed
/// run's pull request step doesn't wait for that member again: it waits for its branch made
/// again from its kept work (#2176, see [`Remakes`]).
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

    /// What step `id` does now that its placement found it member `placed` (none: no member),
    /// with `holder` the member that holds its branch and where it is (none: no member holds
    /// one that only it can take). It waits while that member is away and no member took the
    /// step, or installs or restarts onto an upgrade and no other member took it, up to `grace`
    /// from when it began to wait; then it gives up. A member that is back ends the wait: its
    /// next absence gets a grace of its own. One removed from the allowlist doesn't come back:
    /// a step that waited for it gives up at once.
    pub(super) fn look(
        &mut self,
        id: &str,
        holder: Option<(Holder, Presence)>,
        placed: Option<&str>,
        grace: Duration,
    ) -> Look {
        let gone = matches!(holder, Some((_, Presence::Gone)));
        let waits = holder.filter(|(holder, presence)| match presence {
            Presence::Here | Presence::Gone => false,
            Presence::Away => placed.is_none(),
            Presence::Upgrading => placed.is_none_or(|peer| peer == holder.peer),
        });
        let Some((holder, presence)) = waits else {
            let waited = self.waits.remove(id).is_some();
            return if waited && gone {
                Look::GaveUp
            } else {
                Look::Go
            };
        };
        if self.waits.get(id).is_none_or(|wait| wait.holder != holder) {
            let wait = Wait {
                holder: holder.clone(),
                timer: tokio::spawn(crate::awake::sleep(grace)),
            };
            self.waits.insert(id.to_owned(), wait);
        }
        if self.waits[id].timer.is_finished() {
            self.waits.remove(id);
            return Look::GaveUp;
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
        let card = Look::Wait(
            "waiting for w1, which has the branch from step review, to come back".into(),
        );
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
        assert_eq!(waits.look("ship", away(), None, grace), Look::GaveUp);
        let gone = || Some((w1(), Presence::Gone));
        assert_eq!(waits.look("ship", gone(), None, grace), Look::Go);
        assert_eq!(waits.look("ship", None, None, grace), Look::Go);
        assert_eq!(waits.look("ship", away(), None, grace), card);
        assert_eq!(
            waits.look("ship", gone(), None, grace),
            Look::GaveUp,
            "removed while it waited"
        );
        assert_eq!(waits.look("ship", gone(), None, grace), Look::Go);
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
        assert_eq!(waits.look("ship", upgrading(), None, grace), Look::GaveUp);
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
