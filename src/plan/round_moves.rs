//! A pull request step's round its peer can't start moves to a member of the step's squad that
//! can start it now (#1670). Once a pull request step's peer holds its branch, the step's
//! review, CI-fix and conflict rounds take that peer's task slots. When the peer says a round
//! waits there for a free slot, its machine's task budget or its resources, the boss looks for a
//! member of the step's squad that can start the round now, as squad placement picks one
//! (#1286), and moves the step there as Move to… does (#1309): that member takes the pull
//! request over and starts the round at once, and the peer the step leaves drops the round. The
//! step stays a step of its squad, so a later round can move again. The boss looks again while
//! the round waits, and the step's card says why no other member could take it meanwhile. A
//! step its plan pins to a peer (`pr @peer:folder`), or its owner moved to one, stays where it
//! is, and so does a round that has started, until it ends: a try of it that stopped tries
//! again on its peer, with what it kept. What the peer a step left said of its round, which
//! reaches the boss once the step went on, moves it no further. A round never moves to another
//! member of the machine its peer says has no free slot in its task budget, and it doesn't move
//! back to a member it moved off for a few minutes, unless that member is the only other one
//! that can take it (#2266): with no member that can start it now, it waits on its peer.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::checking::unable;
use super::placement::{Choice, FullMachine, pause_wait};
use super::routing::{round_blocked, start_refusal};
use super::running::SHIFT_LOOK;
use super::{Plan, Step, Target};
use crate::agent::{PeerGone, PeerInfo, PeerLoad};
use crate::protocol::{Phase, Progress};

/// How a peer's agent says a task waits for one of its task slots, or for its machine's task
/// budget ("waiting for a free slot on this machine: 3 of 3 in use").
const SLOT_WAIT: &str = "waiting for a free slot on ";

/// How long a pull request step's round that moved off a member doesn't move back to it
/// (#2266), unless that member is the only one besides the round's peer that can take it.
pub(super) const ROUND_RETURN: Duration = Duration::from_secs(5 * 60);

/// A round of a pull request step that its peer queued for a free slot, its machine's task
/// budget or its resources (#1670): the round, as the peer names it ("CI fix 1 of 3"; older
/// peers don't), and what it waits for, as the peer says it ("waiting for a free slot on w1").
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QueuedRound {
    pub(super) round: Option<String>,
    pub(super) wait: String,
}

impl QueuedRound {
    /// The round that `progress`, as a pull request step's peer said it, says waits there. None
    /// for anything else, a round waiting for a free folder and one that started among them.
    pub(super) fn of(progress: &Progress) -> Option<Self> {
        if progress.phase != Phase::Queued || progress.waiting.is_some() {
            return None;
        }
        let text = progress.text.as_str();
        let at = text.find("waiting for ")?;
        let round = text[..at]
            .strip_suffix(": ")
            .filter(|round| !round.is_empty());
        // Without its place in line: "(next in line)".
        let wait = &text[at..];
        let wait = wait.rsplit_once(" (").map_or(wait, |(wait, _)| wait);
        let held = wait.starts_with(SLOT_WAIT) || crate::resources::is_wait(wait);
        held.then(|| Self {
            round: round.map(str::to_owned),
            wait: wait.to_owned(),
        })
    }

    /// What kind of round it is, as its step's card says: a "CI-fix round", "review round",
    /// "conflict round" or "update round", or a "round" its peer didn't name.
    pub(super) fn kind(&self) -> &'static str {
        let round = self.round.as_deref().unwrap_or_default();
        [
            ("CI fix", "CI-fix round"),
            ("review round", "review round"),
            ("conflict update", "conflict round"),
            ("update with", "update round"),
        ]
        .iter()
        .find(|(name, _)| round.starts_with(name))
        .map_or("round", |(_, kind)| kind)
    }

    /// Why `holder`, whose load is `load`, can't start it now, as the card of the step that
    /// moves for it says: "w1 had no free slot for its CI-fix round (2 of 2 in use)".
    pub(super) fn held(&self, holder: &str, load: Option<PeerLoad>) -> String {
        let kind = self.kind();
        if let Some(used) = self.wait.strip_prefix(crate::check_slots::MACHINE_FULL) {
            let used = used.strip_prefix(": ").map(|used| format!(" ({used})"));
            return format!(
                "{holder}'s machine had no free slot for its {kind}{}",
                used.unwrap_or_default()
            );
        }
        if self.wait.starts_with(SLOT_WAIT) {
            let used = load.map(|load| format!(" ({} of {} in use)", load.running, load.slots));
            return format!(
                "{holder} had no free slot for its {kind}{}",
                used.unwrap_or_default()
            );
        }
        format!(
            "{holder} held back its {kind} for its machine ({})",
            self.wait
        )
    }
}

/// A running pull request step's round its peer queued (#1670), when the boss last looked for a
/// member that can start it now, and why none could, which the step's card says meanwhile.
#[derive(Debug, Default)]
struct RoundWait {
    queued: Option<QueuedRound>,
    looked: Option<Instant>,
    stays: Option<String>,
    /// A round whose model ran for the step's task hasn't ended: a try of it that stopped (for
    /// its machine, or GitHub's connection) tries again on its peer with what it kept (#1588),
    /// which a member the step moved to wouldn't have.
    begun: bool,
}

impl RoundWait {
    /// Takes in what its peer says: a round it queued, or anything else, which ends the wait. A
    /// round that started never moves, nor does any round while one whose model ran hasn't
    /// ended.
    fn saw(&mut self, progress: &Progress) {
        if progress.last_round.is_some() {
            self.begun = false;
        } else if progress.phase == Phase::Running && progress.attempt.is_some() {
            self.begun = true;
        }
        match QueuedRound::of(progress).filter(|_| !self.begun) {
            Some(round) => self.queued = Some(round),
            None => {
                *self = Self {
                    begun: self.begun,
                    ..Self::default()
                };
            }
        }
    }

    /// Whether to look for a member that can start its round now: as soon as it waits, then
    /// every [`SHIFT_LOOK`] while it does, as for a queued squad step (#1286).
    fn due(&mut self, now: Instant) -> bool {
        let looked = self
            .looked
            .is_some_and(|looked| now.duration_since(looked) < SHIFT_LOOK);
        if self.queued.is_none() || looked {
            return false;
        }
        self.looked = Some(now);
        true
    }
}

/// A run's pull request steps on a squad, and those whose round waits on their peer (#1670).
pub(super) struct RoundWaits {
    /// The run's pull request steps on a squad: only their rounds move.
    steps: HashSet<String>,
    waits: HashMap<String, RoundWait>,
    /// How many progress reports the run took in, of all its steps; and, by step whose task
    /// ended, how many it will have taken in once it took in those still on their way then
    /// (see [`RoundWaits::ended`]).
    taken: u64,
    stale: HashMap<String, u64>,
    /// By step, the members its rounds moved off within [`ROUND_RETURN`], and when (#2266).
    left: HashMap<String, Vec<(String, Instant)>>,
}

impl RoundWaits {
    /// The round waits of `plan`'s pull request steps on a squad: none waits yet.
    pub(super) fn new(plan: &Plan) -> Self {
        let steps = plan
            .steps
            .iter()
            .filter(|step| step.pr && matches!(step.target, Target::Squad(_)))
            .map(|step| step.id.clone())
            .collect();
        Self {
            steps,
            waits: HashMap::new(),
            taken: 0,
            stale: HashMap::new(),
            left: HashMap::new(),
        }
    }

    /// Takes in the run's next progress report, step `id`'s: what its peer says of it, for a
    /// pull request step on a squad. One its peer sent of a task that ended before the run took
    /// it in says nothing of where the step is now.
    pub(super) fn saw(&mut self, id: &str, progress: &Progress) {
        self.taken += 1;
        if !self.steps.contains(id) {
            return;
        }
        if let Some(&last) = self.stale.get(id) {
            if self.taken <= last {
                return;
            }
            self.stale.remove(id);
        }
        self.waits.entry(id.to_owned()).or_default().saw(progress);
    }

    /// Step `id`'s task ended, with `pending` of the run's progress reports still on their way:
    /// no round of it waits. The run takes in a task's end before the reports on their way, so
    /// those its peer sent of that task are among them: none says a round of the step's next
    /// task waits, which would move it back, or on, from where it went (#1670).
    pub(super) fn ended(&mut self, id: &str, pending: usize) {
        self.waits.remove(id);
        if self.steps.contains(id) {
            self.stale
                .insert(id.to_owned(), self.taken + pending as u64);
        }
    }

    /// Whether a round waits on its peer: the run looks again soon.
    pub(super) fn waiting(&self) -> bool {
        self.waits.values().any(|wait| wait.queued.is_some())
    }

    /// The steps whose waiting round to look at now, with the round, but those `skip` says (see
    /// [`RoundWait::due`]).
    pub(super) fn due(
        &mut self,
        now: Instant,
        skip: impl Fn(&str) -> bool,
    ) -> Vec<(String, QueuedRound)> {
        let mut due = Vec::new();
        for (id, wait) in &mut self.waits {
            if skip(id) || !wait.due(now) {
                continue;
            }
            if let Some(queued) = &wait.queued {
                due.push((id.clone(), queued.clone()));
            }
        }
        due
    }

    /// Why no other member could take step `id`'s waiting round, as its card says.
    pub(super) fn stays(&self, id: &str) -> Option<&str> {
        self.waits.get(id)?.stays.as_deref()
    }

    /// Step `id`'s waiting round stays on its peer, its card saying `note`: what the card said
    /// of it before, when that changed.
    pub(super) fn stay(&mut self, id: &str, note: String) -> Option<Option<String>> {
        let wait = self.waits.get_mut(id)?;
        if wait.stays.as_ref() == Some(&note) {
            return None;
        }
        Some(wait.stays.replace(note))
    }

    /// Step `id`'s round moved off `member` at `now` (#2266): it doesn't move back there for
    /// [`ROUND_RETURN`], unless that member is the only one that can take it.
    pub(super) fn moved_off(&mut self, id: &str, member: &str, now: Instant) {
        let left = self.left.entry(id.to_owned()).or_default();
        left.retain(|(name, at)| {
            name != member && now.saturating_duration_since(*at) < ROUND_RETURN
        });
        left.push((member.to_owned(), now));
    }

    /// The members step `id`'s rounds moved off within [`ROUND_RETURN`] before `now`, each with
    /// how long ago (#2266).
    pub(super) fn left(&self, id: &str, now: Instant) -> Vec<(String, Duration)> {
        self.left
            .get(id)
            .into_iter()
            .flatten()
            .map(|(name, at)| (name.clone(), now.saturating_duration_since(*at)))
            .filter(|(_, ago)| *ago < ROUND_RETURN)
            .collect()
    }
}

/// The member of squad `squad` the boss moved a step to: a pull request step, for a round its
/// peer couldn't start (#1670), or a squad step queued on its member, as one that can start it
/// now (#1714).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RoundMember {
    pub(super) squad: String,
    pub(super) peer: String,
    /// The peer waiting to upgrade the step was handed on from (#2898): placed, it goes to
    /// none of the members its rounds may not go to (see
    /// [`super::upgrade_rounds::drain_left_out`]), whether to this member or another.
    pub(super) drained_from: Option<String>,
}

impl RoundMember {
    /// `step`, as its run routes it now, sent to this member: none once its owner moved it off
    /// the squad the member was picked from (Move to…), where it goes instead.
    pub(super) fn step(&self, step: &Step) -> Option<Step> {
        matches!(&step.target, Target::Squad(squad) if *squad == self.squad).then(|| Step {
            target: Target::Peer(self.peer.clone()),
            ..step.clone()
        })
    }
}

/// The squad pull request step `planned`, as its plan has it, moves within for a round its peer
/// can't start (#1670), its owner having moved it to `moved`, if anywhere: its plan's squad, or
/// the one its owner moved it to. A step the boss moves for a round stays a step of that squad.
/// None for a step its plan pins to a peer (`pr @peer:folder`) or its owner moved to one: it
/// stays where it is.
pub(super) fn round_squad<'a>(planned: &'a Step, moved: Option<&'a Target>) -> Option<&'a str> {
    let Target::Squad(squad) = &planned.target else {
        return None;
    };
    if !planned.pr {
        return None;
    }
    match moved {
        None => Some(squad),
        Some(Target::Squad(to)) => Some(to),
        Some(_) => None,
    }
}

/// The members among `members` (the online members of pull request step `step`'s squad),
/// besides `holder`, the peer its round waits on, that the round doesn't move to now, with why:
/// those that can't start it now (see [`round_blocked`], #1670), among them every other member
/// of `full`, `holder`'s machine when `holder` says its task budget has no free slot; and those
/// it moved off lately (`left`, each with how long ago), unless such a member is the only one
/// besides `holder` that can take it, `takes` saying whether a member can take its pull request
/// over (#2266).
pub(super) fn round_left_out(
    step: &Step,
    members: &[&PeerInfo],
    holder: &str,
    full: Option<&FullMachine>,
    left: &[(String, Duration)],
    takes: impl Fn(&PeerInfo) -> bool,
    own: impl Fn(&PeerInfo, &str) -> Vec<String>,
) -> Vec<(String, String)> {
    let mut out = round_blocked(step, members.iter().copied(), holder, full, own);
    for (name, ago) in left {
        let listed = name == holder || out.iter().any(|(out, _)| out == name);
        let online = members.iter().any(|member| member.name == *name);
        let others = members.iter().any(|member| {
            member.name != holder && member.name != *name && can_take(step, member) && takes(member)
        });
        if !listed && online && others {
            let why = format!(
                "it moved off {name} {} and doesn't go back within {} minutes",
                ago_text(*ago),
                ROUND_RETURN.as_secs() / 60
            );
            out.push((name.clone(), why));
        }
    }
    out
}

/// Whether `member` could take pull request step `step`'s round over, however busy it is:
/// not paused, and able to take the step (see [`unable`]).
fn can_take(step: &Step, member: &PeerInfo) -> bool {
    member.pause().is_none()
        && member.load.is_none_or(|load| !load.paused)
        && unable(step, member).is_none()
}

/// How long ago something was, as a card says it: "less than a minute ago", "3 minutes ago".
fn ago_text(ago: Duration) -> String {
    match ago.as_secs() / 60 {
        0 => "less than a minute ago".to_owned(),
        1 => "1 minute ago".to_owned(),
        n => format!("{n} minutes ago"),
    }
}

/// What becomes of a pull request step whose round waits on its peer (#1670): see
/// [`round_move`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RoundMove {
    /// It moves to this member, saying why: "to w3: w1 had no free slot for its CI-fix round
    /// (2 of 2 in use)".
    To { peer: String, why: String },
    /// Its round waits on its peer, its card saying why no other member could take it.
    Stays(String),
}

/// What becomes of pull request step's round `queued`, which its peer `holder` can't start
/// (`held` says why, see [`QueuedRound::held`]), once squad placement picked `next` for it among
/// the members of `#squad` it may move to now, `blocked` naming the others and why (see
/// [`round_left_out`], #1670): it moves to the member picked, if that one can start it now;
/// else it waits on `holder`, with no task sent or stopped, until a slot there frees up.
pub(super) fn round_move(
    squad: &str,
    holder: &str,
    queued: &QueuedRound,
    held: &str,
    blocked: &[(String, String)],
    next: &Result<Choice>,
) -> RoundMove {
    let mut why_not: Vec<String> = blocked.iter().map(|(_, why)| why.clone()).collect();
    match next {
        Ok(choice) => match start_refusal(&choice.peer) {
            None => {
                let peer = choice.peer.name.clone();
                let why = format!("to {peer}: {held}");
                return RoundMove::To { peer, why };
            }
            Some(why) => why_not.push(why),
        },
        // No member was left to place it on: those left out say why.
        Err(error) if error.is::<PeerGone>() => {}
        Err(error) => {
            let said = pause_wait(error).unwrap_or_else(|| format!("{error:#}"));
            let none = format!("no online member of squad #{squad} can run it: ");
            let said = said
                .strip_prefix("waiting: ")
                .or_else(|| said.strip_prefix(&none))
                .unwrap_or(&said);
            why_not.push(said.to_owned());
        }
    }
    let kind = queued.kind();
    RoundMove::Stays(if why_not.is_empty() {
        format!("its {kind} waits on {holder}: no other member of #{squad} is online")
    } else {
        format!(
            "its {kind} waits on {holder}: no other member of #{squad} can start it now: {}",
            why_not.join("; ")
        )
    })
}

/// What the card of a pull request step whose round `queued` waits on `holder` says when the
/// step can't move with its pull request (#1670): `why`.
pub(super) fn cant_move(holder: &str, queued: &QueuedRound, why: &str) -> String {
    format!(
        "its {} waits on {holder}: it can't move with its pull request: {why}",
        queued.kind()
    )
}

/// `text`, a step's card, saying `note` in place of `before`, what it said before, if anything.
pub(super) fn noted(text: &str, before: Option<&str>, note: &str) -> String {
    let text = before.map_or_else(
        || text.to_owned(),
        |before| text.replace(&format!("; {before}"), ""),
    );
    format!("{text}; {note}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{PeerInfo, PeerLoad};
    use crate::check_history::CheckHistory;
    use crate::plan::placement::choose_peer;
    use crate::plan::testing::{checked_peers, machine_with};
    use crate::plan::{Plan, SquadStore};
    use crate::protocol::{FolderTasks, Waiting};
    use std::time::Duration;

    /// Members w1 to w4 of #devboxes, each sharing folder "app" with pull requests (and taking
    /// them over), with `running` of their 2 task slots in use, and the squad.
    fn devboxes(running: &[u32]) -> (Vec<PeerInfo>, SquadStore) {
        let names: Vec<String> = (1..=running.len()).map(|n| format!("w{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut peers = checked_peers(&names);
        for (peer, running) in peers.iter_mut().zip(running) {
            peer.load = Some(PeerLoad {
                running: *running,
                slots: 2,
                queue_limit: Some(10),
                ..Default::default()
            });
            for share in &mut peer.shares {
                share.pull_requests = true;
                share.pull_request_takeover = true;
                share.worktrees = true;
                share.repo = Some("acme/app".into());
            }
        }
        let mut squads = SquadStore::default();
        let members = peers.iter().map(|peer| peer.name.clone()).collect();
        squads.set("devboxes", members).unwrap();
        (peers, squads)
    }

    /// A plan whose pull request step "ship" on #devboxes, in folder "app", has a timeout.
    const PLAN: &str = "build #devboxes:app Build it\nship after build pr #devboxes:app timeout=1h";

    /// The pull request step of [`PLAN`].
    fn ship() -> Step {
        Plan::parse(PLAN).unwrap().steps.remove(1)
    }

    /// The round waits of a run of [`PLAN`].
    fn round_waits() -> RoundWaits {
        RoundWaits::new(&Plan::parse(PLAN).unwrap())
    }

    /// What w1, holding the step's branch, says of its round `text`.
    fn queued(text: &str) -> Progress {
        Progress::new(Phase::Queued, text)
    }

    /// Where the step whose round waits on `holder` goes, as the run looks: the members that
    /// can't start it now left out, squad placement picks among the others.
    fn look(step: &Step, peers: &[PeerInfo], squads: &SquadStore, said: &str) -> RoundMove {
        let round = QueuedRound::of(&queued(said)).expect("a round that waits");
        look_from(step, peers, squads, &peers[0].name, &round, &[])
    }

    /// Where the step whose round `round` waits on `holder` goes as the run looks, its rounds
    /// having moved off the members `left` lately, each that long ago: the members it doesn't
    /// move to now left out (see [`round_left_out`]), squad placement picks among the others.
    fn look_from(
        step: &Step,
        peers: &[PeerInfo],
        squads: &SquadStore,
        holder: &str,
        round: &QueuedRound,
        left: &[(String, Duration)],
    ) -> RoundMove {
        let at = peers.iter().find(|peer| peer.name == holder).unwrap();
        let held = round.held(holder, at.load);
        let full = FullMachine::of(at, &round.wait);
        let members: Vec<&PeerInfo> = peers.iter().collect();
        let blocked = round_left_out(
            step,
            &members,
            holder,
            full.as_ref(),
            left,
            takes_over,
            |_, _| Vec::new(),
        );
        let others: Vec<PeerInfo> = peers
            .iter()
            .filter(|peer| peer.name != holder)
            .filter(|peer| !blocked.iter().any(|(name, _)| *name == peer.name))
            .cloned()
            .collect();
        let history = CheckHistory::default();
        let next = choose_peer(step, &others, squads, &HashMap::new(), None, &history);
        round_move("devboxes", holder, round, &held, &blocked, &next)
    }

    /// Whether `member` can take the pull request of [`ship`] over, as the run asks of a member
    /// it moves a round to: its folder "app" takes over pull requests another member started.
    fn takes_over(member: &PeerInfo) -> bool {
        member
            .shares
            .iter()
            .any(|share| share.name == "app" && share.pull_request_takeover)
    }

    /// [`devboxes`] w1 to wN with `running` of their 2 task slots in use, each on the machine
    /// `machines` names, the reports of w1's machine saying it runs `tasks` tasks under its
    /// `budget`.
    fn on_machines(
        running: &[u32],
        machines: &[&str],
        tasks: u32,
        budget: Option<u32>,
    ) -> (Vec<PeerInfo>, SquadStore) {
        let (mut peers, squads) = devboxes(running);
        for (peer, id) in peers.iter_mut().zip(machines) {
            peer.machine = Some(machine_with(id, (12, 16), (400, 500), 10));
        }
        let first = peers[0].machine.clone().unwrap();
        for machine in peers.iter_mut().filter_map(|peer| peer.machine.as_mut()) {
            if machine.id == first.id {
                machine.tasks_running = tasks;
                machine.task_budget = budget;
            }
        }
        (peers, squads)
    }

    /// What w1 says of its CI-fix round while its machine, at a task budget of 1, runs another
    /// plan's step, as in #2266.
    const BUDGET_WAIT: &str =
        "CI fix 2 of 3: waiting for a free slot on this machine: 1 of 1 in use (next in line)";

    /// Issue #2266: w1 and w2 run on one machine at its task budget of 1, which another plan's
    /// step takes, and w1's CI-fix round waits there for a free slot. As the boss looks every
    /// few seconds for the 9 minutes the round went back and forth in the issue, it never moves
    /// to w2, so no task is sent and none stopped, though the machine's last report says it has
    /// a free slot or no budget: w1's word counts for its machine. Its card says it waits there
    /// for a free slot, and why no other member can take it.
    #[test]
    fn a_round_waits_on_a_machine_at_its_task_budget_and_never_moves_to_another_member_of_it() {
        let step = ship();
        let none = |_: &str| false;
        let stays = "its CI-fix round waits on w1: no other member of #devboxes can start it \
                     now: w2 is on w1's machine, which has no free slot (1 of 1 in use)";
        for (tasks, budget) in [(0, Some(1)), (1, None)] {
            let (peers, squads) = on_machines(&[0, 0], &["e55d7401", "e55d7401"], tasks, budget);
            let mut moves = round_waits();
            let start = Instant::now();
            moves.saw("ship", &queued(BUDGET_WAIT));
            let mut sent = Vec::new();
            let mut looks = 0;
            let mut now = start;
            while now <= start + Duration::from_secs(9 * 60) {
                for (id, round) in moves.due(now, none) {
                    looks += 1;
                    match look_from(&step, &peers, &squads, "w1", &round, &moves.left(&id, now)) {
                        RoundMove::To { peer, .. } => sent.push(peer),
                        RoundMove::Stays(note) => {
                            assert_eq!(note, stays, "{tasks} tasks, budget {budget:?}");
                            moves.stay(&id, note);
                        }
                    }
                }
                now += SHIFT_LOOK;
            }
            assert!(looks > 100, "it looked every few seconds: {looks}");
            assert!(sent.is_empty(), "it moved to {sent:?}");
            assert_eq!(moves.stays("ship"), Some(stays));
        }
        assert_eq!(
            noted(BUDGET_WAIT, None, stays),
            "CI fix 2 of 3: waiting for a free slot on this machine: 1 of 1 in use (next in \
             line); its CI-fix round waits on w1: no other member of #devboxes can start it now: \
             w2 is on w1's machine, which has no free slot (1 of 1 in use)"
        );
    }

    /// Issue #2266: w1 and w2 share a machine whose task budget of 1 w1 says has no free slot,
    /// though the machine's last report says one is free, and w3, on another machine, has room.
    /// w1's CI-fix round moves to w3, once: not to w2, though w2's machine looks less busy than
    /// w3's, and not again on what w1 said of it before its task there ended. Had another task
    /// taken w3's slots first, the round would wait there: it doesn't move back to w1 within 5
    /// minutes, though w1 has room again, while w2 could take it too; it does once they pass,
    /// or at once when w1 is the only other member that can take its pull request over.
    #[test]
    fn a_round_moves_once_to_a_member_with_room_on_another_machine_and_not_back_for_a_while() {
        let (mut peers, squads) = on_machines(
            &[0, 0, 0],
            &["e55d7401", "e55d7401", "f00dfeed"],
            0,
            Some(1),
        );
        peers[0].load.as_mut().unwrap().queued = 1;
        peers[2].machine.as_mut().unwrap().tasks_running = 1;
        let step = ship();
        let none = |_: &str| false;
        let mut moves = round_waits();
        let start = Instant::now();
        moves.saw("ship", &queued(BUDGET_WAIT));
        let mut sent = Vec::new();
        for (id, round) in moves.due(start, none) {
            let left = moves.left(&id, start);
            if let RoundMove::To { peer, why } =
                look_from(&step, &peers, &squads, "w1", &round, &left)
            {
                assert_eq!(
                    why,
                    "to w3: w1's machine had no free slot for its CI-fix round (1 of 1 in use)"
                );
                sent.push(peer);
                // The run stops the round's task on w1 to send it to w3, w1's last report of
                // the round still on its way.
                moves.moved_off(&id, "w1", start);
                moves.ended(&id, 1);
            }
        }
        assert_eq!(sent, ["w3"]);
        moves.saw("ship", &queued(BUDGET_WAIT));
        let started = Progress {
            attempt: Some(1),
            attempts: Some(2),
            ..Progress::new(
                Phase::Running,
                "CI fix 2 of 3 · attempt 1 of 2: the model is fixing failed check `test`",
            )
        };
        moves.saw("ship", &started);
        let mut now = start + SHIFT_LOOK;
        while now <= start + Duration::from_secs(9 * 60) {
            assert!(moves.due(now, none).is_empty(), "it moved again");
            now += SHIFT_LOOK;
        }

        // Had another task taken w3's slots first, the round would wait there, while w1's
        // machine has its slot free and w2's own slots are taken.
        peers[2].load.as_mut().unwrap().running = 2;
        peers[1].load.as_mut().unwrap().running = 2;
        peers[0].load.as_mut().unwrap().queued = 0;
        let on_w3 = QueuedRound::of(&queued(
            "CI fix 2 of 3: waiting for a free slot on w3 (next in line)",
        ))
        .unwrap();
        let soon = start + Duration::from_secs(90);
        let look_at = |peers: &[PeerInfo], at: Instant| {
            look_from(&step, peers, &squads, "w3", &on_w3, &moves.left("ship", at))
        };
        assert_eq!(
            look_at(&peers, soon),
            RoundMove::Stays(
                "its CI-fix round waits on w3: no other member of #devboxes can start it now: \
                 w2 has no free slot (2 of 2 in use); it moved off w1 1 minute ago and doesn't \
                 go back within 5 minutes"
                    .into()
            )
        );
        let back =
            |decided: RoundMove| matches!(decided, RoundMove::To { peer, .. } if peer == "w1");
        assert!(back(look_at(&peers, start + ROUND_RETURN)));
        // w2 takes pull request steps in app, but doesn't take over one another member started:
        // w1 is the only other member that can take its pull request over. Nor can w2 once it
        // doesn't share app.
        for share in &mut peers[1].shares {
            share.pull_request_takeover = false;
        }
        assert!(back(look_at(&peers, soon)));
        peers[1].shares.retain(|share| share.name != "app");
        assert!(back(look_at(&peers, soon)));
    }

    /// Issue #2266: w1 can't start its CI-fix round, and w2 and w3 share another machine with a
    /// task budget of 1. w3's last report says that machine runs a task, w2's that it has a free
    /// slot: w2's report lags. The round doesn't move to w2, which would only queue it, but waits
    /// on w1, its card saying why. Once w3 reports the slot free, it moves to w2.
    #[test]
    fn a_round_never_moves_to_a_member_of_a_machine_another_agent_there_reports_at_its_budget() {
        let (mut peers, squads) =
            on_machines(&[2, 0, 1], &["e55d7401", "f00dfeed", "f00dfeed"], 0, None);
        for peer in &mut peers[1..] {
            peer.machine.as_mut().unwrap().task_budget = Some(1);
        }
        peers[2].machine.as_mut().unwrap().tasks_running = 1;
        let step = ship();
        let said = "CI fix 2 of 3: waiting for a free slot on w1 (next in line)";
        assert_eq!(
            look(&step, &peers, &squads, said),
            RoundMove::Stays(
                "its CI-fix round waits on w1: no other member of #devboxes can start it now: \
                 w2's machine has no free slot (1 of 1 in use); w3's machine has no free slot (1 \
                 of 1 in use)"
                    .into()
            )
        );
        peers[2].machine.as_mut().unwrap().tasks_running = 0;
        let RoundMove::To { peer, .. } = look(&step, &peers, &squads, said) else {
            panic!("it stays");
        };
        assert_eq!(peer, "w2");
    }

    /// Issue #1670: a pull request step's CI-fix round queued on w1, whose 2 slots are in use,
    /// moves to the member squad placement picks of those that can start it now: w3, not w2,
    /// first by name but paused by its owner. The move says why, as the step's card and its run
    /// record then do; and a round its machine's task budget or a floor holds back moves too.
    #[test]
    fn a_round_queued_on_a_full_member_moves_to_an_idle_member_skipping_a_paused_one() {
        let (mut peers, squads) = devboxes(&[2, 0, 0]);
        peers[1].load.as_mut().unwrap().paused = true;
        let step = ship();
        let said = "CI fix 1 of 3: waiting for a free slot on w1 (next in line)";
        assert_eq!(
            look(&step, &peers, &squads, said),
            RoundMove::To {
                peer: "w3".into(),
                why: "to w3: w1 had no free slot for its CI-fix round (2 of 2 in use)".into(),
            }
        );

        let budget = "review round 1 of 3: waiting for a free slot on this machine: 3 of 3 in use \
                      (1 task ahead)";
        let RoundMove::To { peer, why } = look(&step, &peers, &squads, budget) else {
            panic!("it stays");
        };
        assert_eq!(
            (peer.as_str(), why.as_str()),
            (
                "w3",
                "to w3: w1's machine had no free slot for its review round (3 of 3 in use)"
            )
        );
        let memory = "conflict update with main at `abc1234`: waiting for memory: 1.4 GiB \
                      available, the floor is 2 GiB (next in line)";
        let RoundMove::To { why, .. } = look(&step, &peers, &squads, memory) else {
            panic!("it stays");
        };
        assert_eq!(
            why,
            "to w3: w1 held back its conflict round for its machine (waiting for memory: 1.4 GiB \
             available, the floor is 2 GiB)"
        );
        // An older peer doesn't name the round.
        let older = "waiting for a free slot on w1 (next in line)";
        let RoundMove::To { why, .. } = look(&step, &peers, &squads, older) else {
            panic!("it stays");
        };
        assert_eq!(
            why,
            "to w3: w1 had no free slot for its round (2 of 2 in use)"
        );

        // Of those that can start it, the least loaded machine goes first, as squad placement
        // has it.
        let (mut peers, squads) = devboxes(&[2, 0, 0, 0]);
        peers[1].machine = Some(machine_with("busy", (12, 16), (400, 500), 10));
        peers[1].machine.as_mut().unwrap().tasks_running = 3;
        peers[2].machine = Some(machine_with("idle", (12, 16), (400, 500), 10));
        peers[3].machine = Some(machine_with("quiet", (12, 16), (400, 500), 10));
        peers[3].machine.as_mut().unwrap().tasks_running = 1;
        let RoundMove::To { peer, .. } = look(&step, &peers, &squads, said) else {
            panic!("it stays");
        };
        assert_eq!(peer, "w3");
    }

    /// Issue #1670: a round stays queued on its peer while no other member of the step's squad
    /// can start it now, and the step's card says where it waits and why no other member could
    /// take it: paused, no free slot, its machine at its task budget or under a floor, its folder
    /// busy, or none online.
    #[test]
    fn a_round_stays_queued_when_no_other_member_can_start_it_and_says_why() {
        let (mut peers, squads) = devboxes(&[2, 0, 2, 0, 0]);
        peers[1].load.as_mut().unwrap().paused = true;
        peers[3].machine = Some(machine_with("full", (12, 16), (400, 500), 10));
        peers[3].machine.as_mut().unwrap().task_budget = Some(2);
        peers[3].machine.as_mut().unwrap().tasks_running = 2;
        peers[4].machine = Some(machine_with("short", (1, 16), (400, 500), 10));
        let step = ship();
        let said = "CI fix 2 of 3: waiting for a free slot on w1 (next in line)";
        assert_eq!(
            look(&step, &peers, &squads, said),
            RoundMove::Stays(
                "its CI-fix round waits on w1: no other member of #devboxes can start it now: \
                 w2 is paused by its owner; w3 has no free slot (2 of 2 in use); w4's machine \
                 has no free slot (2 of 2 in use); w5's machine has 1 GiB available memory, \
                 under its 2 GiB floor"
                    .into()
            )
        );

        // A member whose folder runs as many tasks as it may would queue the round there too.
        let (mut peers, squads) = devboxes(&[2, 0]);
        let app = peers[1]
            .shares
            .iter_mut()
            .find(|s| s.name == "app")
            .unwrap();
        app.task_limit = Some(1);
        app.tasks = Some(FolderTasks {
            running: 1,
            queued: 0,
            yours: 0,
        });
        assert_eq!(
            look(&step, &peers, &squads, said),
            RoundMove::Stays(
                "its CI-fix round waits on w1: no other member of #devboxes can start it now: \
                 w2's app folder is busy: another agent's task is using it"
                    .into()
            )
        );

        // A member that can't take the pull request step says why, as squad placement does.
        let (mut peers, squads) = devboxes(&[2, 0]);
        peers[1].shares.retain(|s| s.name != "app");
        let RoundMove::Stays(note) = look(&step, &peers, &squads, said) else {
            panic!("it moves");
        };
        assert_eq!(
            note,
            "its CI-fix round waits on w1: no other member of #devboxes can start it now: w2 \
             shares no folder 'app' with you, so it can't open its pull request"
        );

        let (peers, squads) = devboxes(&[2]);
        assert_eq!(
            look(&step, &peers, &squads, said),
            RoundMove::Stays(
                "its CI-fix round waits on w1: no other member of #devboxes is online".into()
            )
        );
        let round = QueuedRound::of(&queued(said)).unwrap();
        assert_eq!(
            cant_move(
                "w1",
                &round,
                "w1 hasn't said yet which pull request it follows"
            ),
            "its CI-fix round waits on w1: it can't move with its pull request: w1 hasn't said \
             yet which pull request it follows"
        );
        let card = "CI fix 2 of 3: waiting for a free slot on w1 (next in line)";
        let first = noted(card, None, "no one");
        assert_eq!(first, format!("{card}; no one"));
        assert_eq!(
            noted(&first, Some("no one"), "still no one"),
            format!("{card}; still no one")
        );
    }

    /// Issue #1670: a pull request step its plan pins to a peer (`pr @peer:folder`) never moves
    /// for a round its peer can't start, nor does one its owner moved to a peer; one on a squad
    /// does, within the squad its owner moved it to if they did.
    #[test]
    fn a_pull_request_step_pinned_to_a_peer_never_moves_for_its_round() {
        let ship = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            plan.steps.into_iter().find(|s| s.id == "ship").unwrap()
        };
        let on_squad = ship("build #devboxes:app Build it\nship after build pr #devboxes:app");
        let pinned = ship("build @w1:app Build it\nship after build pr @w1:app");
        let work = ship("ship #devboxes:app Build it");
        let peer = Target::Peer("w2".into());
        let squad = |name: &str| Target::Squad(name.into());
        assert_eq!(round_squad(&on_squad, None), Some("devboxes"));
        assert_eq!(round_squad(&pinned, None), None);
        assert_eq!(round_squad(&pinned, Some(&squad("devboxes"))), None);
        assert_eq!(round_squad(&work, None), None, "not a pull request step");
        assert_eq!(
            round_squad(&on_squad, Some(&squad("others"))),
            Some("others")
        );
        assert_eq!(
            round_squad(&on_squad, Some(&peer)),
            None,
            "its owner moved it to w2"
        );
    }

    /// Issue #1670: the boss looks for a member that can start a pull request step's round as
    /// soon as its peer says the round waits for a free slot, and again every few seconds while
    /// it waits. Once the round starts (its model runs), it never moves, even when a try of it
    /// that stopped (for its machine, or GitHub's connection) waits for a free slot to try again
    /// with what it kept, until the round ends. Nor does a round that waits for a free folder,
    /// nor any other wait.
    #[test]
    fn a_started_round_never_moves() {
        let mut moves = round_waits();
        let start = Instant::now();
        let none = |_: &str| false;
        let waits = queued("CI fix 1 of 3: waiting for a free slot on w1 (1 task ahead)");
        moves.saw("ship", &waits);
        assert!(moves.waiting());
        let due = moves.due(start, none);
        assert_eq!(due.len(), 1, "at once");
        assert_eq!(due[0].1.round.as_deref(), Some("CI fix 1 of 3"));
        assert_eq!(due[0].1.wait, "waiting for a free slot on w1");
        let soon = start + Duration::from_secs(1);
        moves.saw(
            "ship",
            &queued("CI fix 1 of 3: waiting for a free slot on w1 (next in line)"),
        );
        assert!(
            moves.due(soon, none).is_empty(),
            "it looks every few seconds"
        );
        assert!(moves.due(start + SHIFT_LOOK, |id| id == "ship").is_empty());
        assert_eq!(moves.due(start + SHIFT_LOOK, none).len(), 1);
        assert_eq!(moves.stay("ship", "no one".into()), Some(None));
        assert_eq!(moves.stay("ship", "no one".into()), None, "unchanged");
        assert_eq!(moves.stays("ship"), Some("no one"));

        let started = Progress {
            attempt: Some(1),
            attempts: Some(2),
            ..Progress::new(
                Phase::Running,
                "CI fix 1 of 3 · attempt 1 of 2: the model is fixing failed check `test`",
            )
        };
        moves.saw("ship", &started);
        assert!(!moves.waiting());
        assert_eq!(moves.stays("ship"), None);
        let later = start + 3 * SHIFT_LOOK;
        assert!(moves.due(later, none).is_empty(), "its model runs");
        // The machine stopped its try: it tries again on w1 with what it kept, once a slot
        // there is free.
        let retry = Progress {
            waiting: Some(Waiting::Retry),
            ..Progress::new(
                Phase::PullRequest,
                "trying again at 12:00 UTC: the last try stopped for the machine: w1 restarted",
            )
        };
        moves.saw("ship", &retry);
        moves.saw("ship", &waits);
        assert!(!moves.waiting(), "a try of a round whose model ran");
        assert!(moves.due(later + SHIFT_LOOK, none).is_empty());
        // Once the round ended, the next one moves.
        let ended = Progress {
            last_round: Some("Fixed CI: `test`".into()),
            waiting: Some(Waiting::Github),
            ..Progress::new(Phase::PullRequest, "waiting for the checks of `abc1234`")
        };
        moves.saw("ship", &ended);
        moves.saw(
            "ship",
            &queued("CI fix 2 of 3: waiting for a free slot on w1 (next in line)"),
        );
        assert!(moves.waiting(), "a new round");

        let folder = Progress {
            waiting: Some(Waiting::Folder),
            ..queued("CI fix 1 of 3: waiting for w1's app folder: plan 402's build is using it")
        };
        let others = [
            folder,
            queued(
                "CI fix 1 of 3: waiting for folder app: another task works there (next in line)",
            ),
            Progress::new(Phase::PeerPaused, "w1 is paused by its owner"),
            Progress::new(Phase::Reconnecting, "lost the connection to w1"),
            Progress {
                waiting: Some(Waiting::Github),
                ..Progress::new(Phase::PullRequest, "waiting for GitHub's checks")
            },
        ];
        for progress in others {
            moves.saw("ship", &waits);
            assert!(moves.waiting());
            moves.saw("ship", &progress);
            assert!(!moves.waiting(), "{progress:?}");
            assert!(moves.due(later + SHIFT_LOOK, none).is_empty());
        }
        moves.saw("ship", &waits);
        moves.ended("ship", 0);
        assert!(!moves.waiting(), "its task ended");
    }

    /// Issue #1670: once a step moved for its round, what the peer it left said of that round
    /// before its task there ended, which the boss takes in after the step went to its new
    /// member, doesn't move it again: only what that member says of its own rounds does.
    #[test]
    fn what_the_peer_a_step_left_said_of_its_round_doesnt_move_it_again() {
        let mut moves = round_waits();
        let start = Instant::now();
        let none = |_: &str| false;
        let on = |peer: &str| {
            queued(&format!(
                "CI fix 1 of 3: waiting for a free slot on {peer} (next in line)"
            ))
        };
        moves.saw(
            "build",
            &queued("waiting for a free slot on w1 (next in line)"),
        );
        assert!(!moves.waiting(), "not a pull request step");
        moves.saw("ship", &on("w1"));
        assert_eq!(moves.due(start, none).len(), 1);
        // It moves to w3: its task on w1 ends with two reports on their way, w1's that the
        // round still waits there among them.
        moves.ended("ship", 2);
        moves.saw(
            "build",
            &Progress::new(Phase::Running, "the model is working"),
        );
        moves.saw("ship", &on("w1"));
        assert!(!moves.waiting(), "w1 said it before its task ended");
        assert!(moves.due(start + SHIFT_LOOK, none).is_empty());

        moves.saw("ship", &on("w3"));
        let due = moves.due(start + SHIFT_LOOK, none);
        assert_eq!(due.len(), 1, "w3 says its round waits");
        assert_eq!(due[0].1.wait, "waiting for a free slot on w3");
    }

    /// Issue #1670: a step the boss moved for its round goes to the member it picked, unless
    /// its owner moved it off that squad (Move to…) before it got there: then it goes where
    /// they said.
    #[test]
    fn a_step_its_owner_moves_while_it_moves_for_a_round_goes_where_they_said() {
        let member = RoundMember {
            squad: "devboxes".into(),
            peer: "w3".into(),
            drained_from: None,
        };
        let step = ship();
        let to = member.step(&step).map(|step| step.target);
        assert_eq!(to, Some(Target::Peer("w3".into())));
        for target in [Target::Peer("w5".into()), Target::Squad("others".into())] {
            let moved = Step {
                target: target.clone(),
                ..step.clone()
            };
            assert!(member.step(&moved).is_none(), "{target:?}");
        }
    }
}
