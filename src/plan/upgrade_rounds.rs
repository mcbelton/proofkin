//! A peer waiting to upgrade hands its pull request rounds on (#2898). A pull request step's
//! peer holds the branch, so the step's review, CI-fix, conflict and update rounds all run
//! there: a peer following several pull requests whose rounds come one after another never
//! has an idle moment to upgrade in. Once its upgrade request has waited past the boss's round
//! drain time (`proofkin plans upgrade-round-drain`, 3 hours by default), counted from when it
//! was first asked, the boss moves each of its pull request steps on a squad to another member
//! of the step's squad, as a round its peer can't start moves (#1670): that member takes the
//! pull request over, with what the round in progress kept and the replies its model wrote
//! (#1600, #1677), and the step stays a step of its squad. It goes only to a member whose
//! folder for the step can push to the pull request's branch with the repository's own
//! account, as its agent checked it ([`crate::repo_account::github_for`]), and not to one
//! that waits to upgrade too. With no such member, its rounds stay on the peer, and the step's
//! card says why. A step its plan pins to a peer, or its owner moved to one, stays where it is.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::placement::{Choice, pause_wait};
use super::round_moves::{RoundMember, RoundMove, round_squad};
use super::running::SHIFT_LOOK;
use super::{Plan, SquadStore, Step, StepState, Target};
use crate::agent::{PeerGone, PeerInfo, UpgradeWait};

/// How often the run looks again for a running pull request step whose peer waited past the
/// round drain time, when nothing else wakes it.
pub(super) const ROUND_DRAIN_LOOK: Duration = Duration::from_secs(60);

/// When the run last looked for pull request steps to hand on from peers waiting to upgrade,
/// and why each step that stays couldn't move, as its card says.
#[derive(Debug, Default)]
pub(super) struct RoundDrains {
    looked: Option<Instant>,
    stays: HashMap<String, String>,
}

impl RoundDrains {
    /// Whether to look now: at most every [`SHIFT_LOOK`].
    pub(super) fn due(&mut self, now: Instant) -> bool {
        if self
            .looked
            .is_some_and(|looked| now.duration_since(looked) < SHIFT_LOOK)
        {
            return false;
        }
        self.looked = Some(now);
        true
    }

    /// Step `id` stays on its peer, its card saying `note`: what the card said before, when
    /// that changed.
    pub(super) fn stay(&mut self, id: &str, note: String) -> Option<Option<String>> {
        if self.stays.get(id) == Some(&note) {
            return None;
        }
        Some(self.stays.insert(id.to_owned(), note))
    }

    /// Step `id` moved, or its peer no longer waits: what its card said, if anything.
    pub(super) fn moved(&mut self, id: &str) -> Option<String> {
        self.stays.remove(id)
    }

    /// Why step `id`'s rounds stay on its peer, as its card says it: each new word from its
    /// peer says it again.
    pub(super) fn stays(&self, id: &str) -> Option<&str> {
        self.stays.get(id).map(String::as_str)
    }

    /// The steps whose rounds stayed but are no longer to hand on (`due`, see [`drained`]),
    /// each with what its card said: their peer upgraded or no longer waits, or the step ended
    /// or merges its base.
    pub(super) fn lapsed(&mut self, due: &[Drained]) -> Vec<(String, String)> {
        let gone: Vec<String> = self
            .stays
            .keys()
            .filter(|id| !due.iter().any(|drained| drained.id == **id))
            .cloned()
            .collect();
        gone.into_iter()
            .filter_map(|id| {
                let note = self.stays.remove(&id)?;
                Some((id, note))
            })
            .collect()
    }
}

/// `text` without `note`, as [`super::round_moves::noted`] added it.
pub(super) fn unnoted(text: &str, note: &str) -> String {
    text.replace(&format!("; {note}"), "")
}

/// A running pull request step to hand on: its ID, its squad, its peer and that peer's wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Drained {
    pub(super) id: String,
    pub(super) squad: String,
    pub(super) peer: String,
    pub(super) wait: UpgradeWait,
}

/// The running pull request steps of `plan`, in `states`, whose peer waited past the round
/// drain time (`waits`, by peer name): those on a squad, as the run routes them now
/// (`targets`, see [`round_squad`]). A step whose round merges its base branch in or resolves
/// the conflicts it brought (`merging`) finishes it first: only review and CI-fix rounds hand
/// on what they kept and replied (#1600, #1677).
pub(super) fn drained(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    targets: &BTreeMap<String, Target>,
    waits: &HashMap<String, UpgradeWait>,
) -> Vec<Drained> {
    plan.steps
        .iter()
        .filter_map(|step| {
            let Some(StepState::Running { peer, progress }) = states.get(&step.id) else {
                return None;
            };
            if progress.as_ref().is_some_and(|progress| progress.merging) {
                return None;
            }
            let wait = waits.get(peer).filter(|wait| wait.rounds)?;
            let squad = round_squad(step, targets.get(&step.id))?;
            Some(Drained {
                id: step.id.clone(),
                squad: squad.to_owned(),
                peer: peer.clone(),
                wait: wait.clone(),
            })
        })
        .collect()
}

/// Why `member` can't push to pull request step `step`'s branch with its repository's own
/// account, as its agent checked the step's folder there: none when it can.
pub(super) fn push_refusal(step: &Step, member: &PeerInfo) -> Option<String> {
    let folder = step.share.as_deref().unwrap_or_default();
    let name = &member.name;
    let Some(share) = member.shares.iter().find(|share| share.name == folder) else {
        return Some(format!("{name} shares no folder '{folder}'"));
    };
    match &share.github_check {
        None => Some(format!(
            "{name} hasn't said whether it can push to '{folder}''s repository"
        )),
        Some(check) if !check.repo_account => Some(format!(
            "{name} didn't check '{folder}' with the repository's own account (its release is older)"
        )),
        Some(check) if !check.ok => {
            Some(format!("{name} can't push to '{folder}': {}", check.said))
        }
        Some(_) => None,
    }
}

/// Why pull request step `step`'s rounds don't go to `member`: it waits to upgrade too
/// (`waits`, by name), or it can't push to its branch with its repository's own account (see
/// [`push_refusal`]). None when they may.
fn refusal(step: &Step, member: &PeerInfo, waits: &HashMap<String, UpgradeWait>) -> Option<String> {
    match waits.get(&member.name) {
        Some(wait) => Some(format!(
            "{} waits to upgrade to v{} too",
            member.name, wait.version
        )),
        None => push_refusal(step, member),
    }
}

/// The members among `members` (the online members of pull request step `step`'s squad),
/// besides `holder`, its peer waiting to upgrade, that its rounds don't go to, with why (see
/// [`refusal`]).
pub(super) fn left_out(
    step: &Step,
    members: &[&PeerInfo],
    holder: &str,
    waits: &HashMap<String, UpgradeWait>,
) -> Vec<(String, String)> {
    members
        .iter()
        .filter(|member| member.name != holder)
        .filter_map(|member| Some((member.name.clone(), refusal(step, member, waits)?)))
        .collect()
}

/// The members pull request step `step`, handed on to `member` from a peer waiting to upgrade
/// (#2898), goes to none of as it is placed, whether to `member` or, once `member` can't take
/// it, to another member of its squad: those of the squad online among `peers` its rounds
/// don't go to now (see [`left_out`]), as `waits` (by name) say. None for a step not handed on
/// so.
pub(super) fn drain_left_out(
    member: &RoundMember,
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    waits: &HashMap<String, UpgradeWait>,
) -> Vec<String> {
    let Some(holder) = &member.drained_from else {
        return Vec::new();
    };
    let members = squads.online(&member.squad, peers).unwrap_or_default();
    left_out(step, &members, holder, waits)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// Why `holder` hands its rounds on, its upgrade request to v`wait.version` having waited
/// since `wait.since` at `now` (Unix seconds): "w1 has waited 3 h to upgrade to v0.40.0".
pub(super) fn waited(holder: &str, wait: &UpgradeWait, now: u64) -> String {
    format!(
        "{holder} has waited {} to upgrade to v{}",
        crate::agent::waited_text(now.saturating_sub(wait.since)),
        wait.version
    )
}

/// What becomes of pull request step `step` on `#squad`, whose peer `holder` waited past the
/// round drain time (`why` says how long, see [`waited`]), once squad placement picked `next`
/// for it among the members its rounds may go to, `blocked` naming the others and why (see
/// [`left_out`]): it moves to the member picked; else its rounds stay on `holder`. Placement
/// reads the members again, so the member it picked is checked again as placement saw it (see
/// [`refusal`]): one that came online only since `blocked` was made gets no round unchecked.
pub(super) fn hand_on(
    step: &Step,
    squad: &str,
    holder: &str,
    why: &str,
    blocked: &[(String, String)],
    waits: &HashMap<String, UpgradeWait>,
    next: &Result<Choice>,
) -> RoundMove {
    let mut why_not: Vec<String> = blocked.iter().map(|(_, why)| why.clone()).collect();
    match next {
        Ok(choice) => match refusal(step, &choice.peer, waits) {
            Some(refused) => why_not.push(refused),
            None => {
                let peer = choice.peer.name.clone();
                let why = format!("to {peer}: {why}");
                return RoundMove::To { peer, why };
            }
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
    RoundMove::Stays(if why_not.is_empty() {
        format!("its rounds stay on {holder}, though {why}: no other member of #{squad} is online")
    } else {
        format!(
            "its rounds stay on {holder}, though {why}: no other member of #{squad} can take them: {}",
            why_not.join("; ")
        )
    })
}

/// What the card of pull request step whose peer `holder` waited past the round drain time
/// (`why`) says when the step can't move with its pull request: `cant`.
pub(super) fn cant_hand_on(holder: &str, why: &str, cant: &str) -> String {
    format!(
        "its rounds stay on {holder}, though {why}: it can't move with its pull request: {cant}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_history::CheckHistory;
    use crate::github_policy::RepoCheck;
    use crate::plan::SquadStore;
    use crate::plan::placement::choose_peer;
    use crate::plan::testing::checked_peers;

    /// Two pull request steps on #devboxes, in folder "app".
    const PLAN: &str = "build-a #devboxes:app Build A\n\
                        ship-a after build-a pr #devboxes:app Ship A\n\
                        build-b #devboxes:app Build B\n\
                        ship-b after build-b pr #devboxes:app Ship B";

    /// A push check of folder "app": passed or not, with the repository's own account or not.
    fn check(ok: bool, repo_account: bool) -> RepoCheck {
        RepoCheck {
            ok,
            said: if ok {
                "mona can push to acme/app".into()
            } else {
                "mona can only read acme/app".into()
            },
            repo_account,
            ..RepoCheck::default()
        }
    }

    /// Members of #devboxes sharing "app" linked to acme/app and taking pull requests over, each
    /// with its push check, and the squad.
    fn devboxes(checks: &[(&str, Option<RepoCheck>)]) -> (Vec<PeerInfo>, SquadStore) {
        let names: Vec<&str> = checks.iter().map(|(name, _)| *name).collect();
        let mut peers = checked_peers(&names);
        for (peer, (_, check)) in peers.iter_mut().zip(checks) {
            for share in &mut peer.shares {
                share.pull_requests = true;
                share.pull_request_takeover = true;
                share.worktrees = true;
                share.repo = Some("acme/app".into());
                share.github_check = check.clone();
            }
        }
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", names.iter().map(|n| (*n).to_owned()).collect())
            .unwrap();
        (peers, squads)
    }

    fn wait(since: u64, rounds: bool) -> UpgradeWait {
        UpgradeWait {
            version: "0.40.0".into(),
            since,
            draining: true,
            rounds,
            now: false,
            installing: false,
            running: 0,
            holds: Vec::new(),
        }
    }

    fn running(peer: &str) -> StepState {
        StepState::Running {
            peer: peer.into(),
            progress: None,
        }
    }

    /// Where step `id`, on `holder`, goes as the run looks: the members its rounds don't go to
    /// left out, squad placement picks among the others.
    fn look(
        plan: &Plan,
        drained: &Drained,
        peers: &[PeerInfo],
        squads: &SquadStore,
        waits: &HashMap<String, UpgradeWait>,
        now: u64,
    ) -> RoundMove {
        let step = plan.steps.iter().find(|s| s.id == drained.id).unwrap();
        let members: Vec<&PeerInfo> = peers.iter().collect();
        let blocked = left_out(step, &members, &drained.peer, waits);
        let others: Vec<PeerInfo> = peers
            .iter()
            .filter(|peer| peer.name != drained.peer)
            .filter(|peer| !blocked.iter().any(|(name, _)| *name == peer.name))
            .cloned()
            .collect();
        let history = CheckHistory::default();
        let next = choose_peer(step, &others, squads, &HashMap::new(), None, &history);
        let why = waited(&drained.peer, &drained.wait, now);
        hand_on(
            step,
            &drained.squad,
            &drained.peer,
            &why,
            &blocked,
            waits,
            &next,
        )
    }

    /// Issue #2898: w1 follows two pull requests whose rounds come one after another, so it is
    /// never idle to upgrade. Before its wait passes the round drain time, neither moves. Once
    /// it has, each goes to w2, which pushes to acme/app with the repository's own account;
    /// never to w3, whose check passed only with another account (an older release), nor to
    /// w4, which waits to upgrade too. A step pinned to w1 stays.
    #[test]
    fn a_peer_past_the_round_drain_hands_both_pull_requests_to_a_member_that_pushes() {
        let plan = Plan::parse(&format!(
            "{PLAN}\nfix @w1:app Fix\npinned after fix pr @w1:app Pinned"
        ))
        .unwrap();
        let (peers, squads) = devboxes(&[
            ("w1", Some(check(true, true))),
            ("w2", Some(check(true, true))),
            ("w3", Some(check(true, false))),
            ("w4", Some(check(true, true))),
        ]);
        let states: BTreeMap<String, StepState> = ["ship-a", "ship-b", "pinned"]
            .into_iter()
            .map(|id| (id.to_owned(), running("w1")))
            .collect();
        let now = 1_800_000_000;
        let since = now - 3 * 3600;
        let w4 = wait(now - 60, false);
        let before = HashMap::from([
            ("w1".to_owned(), wait(since, false)),
            ("w4".into(), w4.clone()),
        ]);
        assert!(drained(&plan, &states, &BTreeMap::new(), &before).is_empty());

        let waits = HashMap::from([("w1".to_owned(), wait(since, true)), ("w4".into(), w4)]);
        let due = drained(&plan, &states, &BTreeMap::new(), &waits);
        let ids: Vec<&str> = due.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["ship-a", "ship-b"], "the pinned step stays");
        for drained in &due {
            assert_eq!(
                (drained.squad.as_str(), drained.peer.as_str()),
                ("devboxes", "w1")
            );
            assert_eq!(
                look(&plan, drained, &peers, &squads, &waits, now),
                RoundMove::To {
                    peer: "w2".into(),
                    why: "to w2: w1 has waited 3 h to upgrade to v0.40.0".into(),
                },
            );
        }
        let step = plan.steps.iter().find(|s| s.id == "ship-a").unwrap();
        let members: Vec<&PeerInfo> = peers.iter().collect();
        assert_eq!(
            left_out(step, &members, "w1", &waits),
            [
                (
                    "w3".to_owned(),
                    "w3 didn't check 'app' with the repository's own account (its release is older)"
                        .to_owned()
                ),
                ("w4".to_owned(), "w4 waits to upgrade to v0.40.0 too".to_owned()),
            ]
        );
    }

    /// Issue #2898: a member that can't push to the pull request's branch with the repository's
    /// own account never gets a round: with no other member that can, both steps stay on w1,
    /// and their cards say why.
    #[test]
    fn a_member_that_cant_push_with_the_repositorys_account_never_gets_a_round() {
        let plan = Plan::parse(PLAN).unwrap();
        let (peers, squads) = devboxes(&[
            ("w1", Some(check(true, true))),
            ("w2", Some(check(false, true))),
            ("w3", Some(check(true, false))),
            ("w4", None),
        ]);
        let states: BTreeMap<String, StepState> = ["ship-a", "ship-b"]
            .into_iter()
            .map(|id| (id.to_owned(), running("w1")))
            .collect();
        let now = 1_800_000_000;
        let waits = HashMap::from([("w1".to_owned(), wait(now - 4 * 3600 - 600, true))]);
        let due = drained(&plan, &states, &BTreeMap::new(), &waits);
        assert_eq!(due.len(), 2);
        for drained in &due {
            assert_eq!(
                look(&plan, drained, &peers, &squads, &waits, now),
                RoundMove::Stays(
                    "its rounds stay on w1, though w1 has waited 4 h 10 min to upgrade to \
                     v0.40.0: no other member of #devboxes can take them: w2 can't push to \
                     'app': mona can only read acme/app; w3 didn't check 'app' with the \
                     repository's own account (its release is older); w4 hasn't said whether \
                     it can push to 'app''s repository"
                        .into()
                ),
            );
        }
    }

    /// Issue #2898: a round merging its pull request's base branch in, or resolving the
    /// conflicts that brought, keeps no work a member could resume: its step isn't handed on
    /// until that round ends, and is once its peer is back to review or CI-fix rounds.
    #[test]
    fn a_round_merging_its_base_finishes_before_its_step_is_handed_on() {
        use crate::protocol::{Phase, Progress};

        let plan = Plan::parse(PLAN).unwrap();
        let progress = |merging: bool| StepState::Running {
            peer: "w1".into(),
            progress: Some(Progress {
                merging,
                ..Progress::new(Phase::PullRequest, "pull request #7: resolving conflicts")
            }),
        };
        let mut states = BTreeMap::from([
            ("ship-a".to_owned(), progress(true)),
            ("ship-b".to_owned(), running("w1")),
        ]);
        let waits = HashMap::from([("w1".to_owned(), wait(1_800_000_000 - 3 * 3600, true))]);
        let ids = |states: &BTreeMap<String, StepState>| -> Vec<String> {
            drained(&plan, states, &BTreeMap::new(), &waits)
                .into_iter()
                .map(|d| d.id)
                .collect()
        };
        assert_eq!(ids(&states), ["ship-b"]);
        states.insert("ship-a".into(), progress(false));
        assert_eq!(ids(&states), ["ship-a", "ship-b"]);
    }

    /// Issue #2898: why a step's rounds stay on its peer is said again with each new word from
    /// its peer, and once the step is no longer to hand on, the card stops saying it.
    #[test]
    fn why_rounds_stay_is_kept_on_the_card_until_the_step_is_no_longer_handed_on() {
        let mut drains = RoundDrains::default();
        let note = "its rounds stay on w1, though w1 has waited 3 h to upgrade to v0.40.0: no \
                    other member of #devboxes is online";
        assert_eq!(drains.stay("ship-a", note.into()), Some(None));
        assert_eq!(drains.stay("ship-a", note.into()), None, "unchanged");
        assert_eq!(drains.stays("ship-a"), Some(note));
        let due = |id: &str| Drained {
            id: id.into(),
            squad: "devboxes".into(),
            peer: "w1".into(),
            wait: wait(0, true),
        };
        assert!(drains.lapsed(&[due("ship-a")]).is_empty());
        assert_eq!(drains.stays("ship-a"), Some(note));
        let lapsed = drains.lapsed(&[due("ship-b")]);
        assert_eq!(lapsed, [("ship-a".to_owned(), note.to_owned())]);
        assert_eq!(drains.stays("ship-a"), None);
        let card = format!("pull request #7: waiting for review; {note}");
        assert_eq!(unnoted(&card, note), "pull request #7: waiting for review");
    }

    /// Issue #2898: a step handed on from a peer waiting to upgrade, placed again (its member
    /// went away while it was handed on), goes to none of the members its rounds may not go
    /// to: one that can't push with the repository's own account, or that waits to upgrade
    /// too. A step moved for another reason keeps no such limit.
    #[test]
    fn a_step_handed_on_from_a_waiting_peer_keeps_its_limits_when_placed_again() {
        let plan = Plan::parse(PLAN).unwrap();
        let step = plan.steps.iter().find(|s| s.id == "ship-a").unwrap();
        let (peers, squads) = devboxes(&[
            ("w1", Some(check(true, true))),
            ("w2", Some(check(true, true))),
            ("w3", Some(check(true, false))),
            ("w4", Some(check(true, true))),
            ("w5", Some(check(true, true))),
        ]);
        let now = 1_800_000_000;
        let waits = HashMap::from([
            ("w1".to_owned(), wait(now - 3 * 3600, true)),
            ("w4".to_owned(), wait(now - 60, false)),
        ]);
        let online: Vec<PeerInfo> = peers.into_iter().filter(|p| p.name != "w2").collect();
        let member = |drained_from: Option<&str>| RoundMember {
            squad: "devboxes".into(),
            peer: "w2".into(),
            drained_from: drained_from.map(Into::into),
            sign_in: None,
        };
        assert_eq!(
            drain_left_out(&member(Some("w1")), step, &online, &squads, &waits),
            ["w3", "w4"]
        );
        assert!(drain_left_out(&member(None), step, &online, &squads, &waits).is_empty());
    }

    /// Issue #2898: placement reads the members again, so it can pick one that came online only
    /// after the run left out those that can't take the rounds. Such a member still gets no
    /// round unless it pushes with the repository's own account and doesn't wait to upgrade.
    #[test]
    fn a_member_placement_picks_after_the_look_is_checked_before_it_gets_a_round() {
        let plan = Plan::parse(PLAN).unwrap();
        let step = plan.steps.iter().find(|s| s.id == "ship-a").unwrap();
        let (peers, squads) = devboxes(&[
            ("w2", Some(check(true, true))),
            ("w3", Some(check(true, false))),
        ]);
        let now = 1_800_000_000;
        let waits = HashMap::from([
            ("w1".to_owned(), wait(now - 3 * 3600, true)),
            ("w2".to_owned(), wait(now - 60, false)),
        ]);
        let why = waited("w1", &waits["w1"], now);
        let history = CheckHistory::default();
        let picked = |name: &str| {
            let member = peers.iter().find(|p| p.name == name).unwrap().clone();
            let next = choose_peer(step, &[member], &squads, &HashMap::new(), None, &history);
            assert_eq!(next.as_ref().unwrap().peer.name, name);
            hand_on(step, "devboxes", "w1", &why, &[], &waits, &next)
        };
        let stays = |said: &str| {
            RoundMove::Stays(format!(
                "its rounds stay on w1, though w1 has waited 3 h to upgrade to v0.40.0: no other \
                 member of #devboxes can take them: {said}"
            ))
        };
        assert_eq!(
            picked("w3"),
            stays("w3 didn't check 'app' with the repository's own account (its release is older)")
        );
        assert_eq!(picked("w2"), stays("w2 waits to upgrade to v0.40.0 too"));
    }
}
