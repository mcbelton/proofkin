//! A resumed run ships a pull request step from the kept work of the step that made its branch
//! (#2176). Only the member that committed that branch can open the pull request from it (see
//! [`super::holder_waits`]): while it is offline, or no longer on the allowlist, no member can.
//! The run kept that work as a patch (`runs/<id>/<step>.patch`). A run that resumes it makes the
//! branch again from that patch on a member that can take the pull request step, rather than
//! wait for the member holding it again: the step that made the branch runs again there, from
//! its kept work, which that member commits as it was, without the model, unless it no longer
//! applies cleanly (see [`crate::llm::LlmTask::kept_work`]); then its model resolves the
//! conflicts. The pull request step then opens its pull request from that member's branch. The
//! kept work goes with the Microsoft 365 labels of the result it was kept from, as earlier work
//! does: only to a member that may receive them. If no member can make it again, or making it
//! fails, even before its task is sent, the pull request step fails saying why, and the step
//! that made the branch ends as it did in the run resumed, its kept work there for another
//! resume. The step waits for the member holding the branch instead (#4013) while no other
//! online member can make that branch (see [`super::holder_waits::other_makes`]). It does so too
//! while none can take the kept work, or may receive it (see [`may_not_receive`]), in a run the
//! boss resumed by itself or if no online member could make the branch as the run was resumed.

use std::collections::{BTreeMap, HashMap};

use super::holder_waits::{Holder, Presence, holder_of, presence};
use super::m365::{m365_refusal, result_labels, sent_labels};
use super::routing::fresh_recipients;
use super::{Maker, Plan, RunContext, SquadStore, Step, StepState, Target};
use crate::agent::{Agent, PeerInfo};

/// A branch made again from kept work: for which pull request step, the member that holds it
/// and where that is, the kept work, and how the step that made it ended in the run resumed.
struct Remake {
    pr: String,
    holder: Holder,
    presence: Presence,
    patch: String,
    before: StepState,
}

impl Remake {
    /// What the card and the result of the step made again say.
    fn note(&self) -> String {
        format!(
            "made again from its kept work for step {}: {} holds its branch and {}",
            self.pr,
            self.holder.peer,
            self.presence.said()
        )
    }
}

/// The branches a run makes again from kept work, by the step that made each.
#[derive(Default)]
pub(super) struct Remakes(HashMap<String, Remake>);

impl Remakes {
    /// Starts making the branch `holder` holds, where `presence` says, again for pull request
    /// step `pr`, from `patch`, the kept work of the step that made it, which ended as `before`
    /// in the run resumed.
    pub(super) fn start(
        &mut self,
        pr: &str,
        (holder, presence): (Holder, Presence),
        patch: String,
        before: StepState,
    ) {
        let remake = Remake {
            pr: pr.to_owned(),
            holder,
            presence,
            patch,
            before,
        };
        self.0.insert(remake.holder.source.clone(), remake);
    }

    /// What the card of pull request step `pr` says while the step that made its branch is
    /// made again.
    pub(super) fn waited_for(&self, pr: &str) -> Option<String> {
        let remake = self.0.values().find(|remake| remake.pr == pr)?;
        Some(format!(
            "waiting for step {} to be made again from its kept work: {} holds its branch and {}",
            remake.holder.source,
            remake.holder.peer,
            remake.presence.said()
        ))
    }

    /// The kept work step `id` is made again from, while it is, and what its card says.
    pub(super) fn work(&self, id: &str) -> Option<(String, String)> {
        let remake = self.0.get(id)?;
        Some((remake.patch.clone(), remake.note()))
    }

    /// The agents that did the kept work step `id` is made again from, while it is.
    pub(super) fn makers(&self, id: &str) -> Vec<Maker> {
        self.0
            .get(id)
            .map(|remake| remake.before.makers())
            .unwrap_or_default()
    }

    /// What the result of step `id` says, while it is made again.
    pub(super) fn note(&self, id: &str) -> Option<String> {
        self.0.get(id).map(Remake::note)
    }

    /// The Microsoft 365 labels of the kept work step `id` is made again from, while it is:
    /// those of the result it was kept from. Its task goes only to a member that may receive
    /// them, and with them, as earlier work does.
    pub(super) fn labels(&self, id: &str) -> Option<Vec<String>> {
        result_labels(&self.0.get(id)?.before)
    }

    /// The steps made again that `states` says ended before their task was sent: no member
    /// could take one, or one was refused where it went. Each ends as [`Self::ended`] says, so
    /// its pull request step fails saying why, rather than be skipped or wait for it.
    pub(super) fn settled(&self, states: &BTreeMap<String, StepState>) -> Vec<String> {
        self.0
            .keys()
            .filter(|id| states.get(*id).is_some_and(StepState::finished))
            .cloned()
            .collect()
    }

    /// Step `id` ended as `state`. Made again, it ends so if it is done. Else it ends as it did
    /// in the run resumed, and its pull request step fails saying why: that step's id and
    /// state come back with it.
    pub(super) fn ended(
        &mut self,
        id: &str,
        state: StepState,
    ) -> (StepState, Option<(String, StepState)>) {
        let Some(remake) = self.0.remove(id) else {
            return (state, None);
        };
        let (peer, why, machine_stop, judged) = match &state {
            StepState::Done { .. } => return (state, None),
            StepState::Failed {
                peer,
                error,
                machine_stop,
                judged,
                ..
            } => (
                peer.clone(),
                error.clone(),
                machine_stop.clone(),
                judged.clone(),
            ),
            StepState::Skipped { reason } => (None, reason.clone(), None, None),
            StepState::Cancelled { peer, by, .. } => {
                (peer.clone(), format!("{by} cancelled it"), None, None)
            }
            StepState::Waiting | StepState::WaitingForPeer { .. } | StepState::Running { .. } => {
                (None, "it didn't end".to_owned(), None, None)
            }
        };
        let on = peer.map(|peer| format!(" on {peer}")).unwrap_or_default();
        let failed = StepState::Failed {
            peer: None,
            error: format!(
                "{}, and making it again from the kept work{on} failed: {why}",
                remake.holder.holds(remake.presence)
            ),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            // A machine stop there is one here too: the boss resumes it by itself.
            machine_stop,
            // Its own answer failed it: `why` is its model's words (#4569).
            judged,
        };
        (remake.before, Some((remake.pr, failed)))
    }

    /// Each step still made again, with how it ended in the run resumed: it ends so again when
    /// the run stops.
    pub(super) fn unfinished(&mut self) -> Vec<(String, StepState)> {
        self.0
            .drain()
            .map(|(id, remake)| (id, remake.before))
            .collect()
    }
}

/// The member holding the branch pull request step `step`, sent where `target` says, opens its
/// pull request from, and where it is, when a resumed run makes that branch again from its kept
/// work rather than wait for it: on a squad, while that member isn't online.
pub(super) fn away_holder(
    agent: &Agent,
    plan: &Plan,
    step: &Step,
    target: &Target,
    states: &BTreeMap<String, StepState>,
    squads: &SquadStore,
) -> Option<(Holder, Presence)> {
    if !matches!(target, Target::Squad(_)) {
        return None;
    }
    let holder = holder_of(plan, step, target, states, squads)?;
    let presence = presence(agent, &holder);
    (presence != Presence::Here).then_some((holder, presence))
}

/// The connected members that may not receive the kept work of `step`, which ended as `kept`,
/// for the Microsoft 365 content its task would hold (see [`sent_labels`]): the labels of that
/// result, those the step is marked with and what it gets from the steps before it. Sent it to
/// make its branch again, the step would be refused there.
pub(super) fn may_not_receive(
    agent: &Agent,
    ctx: &RunContext,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    step: &Step,
    kept: &StepState,
) -> Vec<String> {
    let labels = result_labels(kept).unwrap_or_default();
    if sent_labels(ctx, plan, states, step, &labels).is_none() {
        return Vec::new();
    }
    let recipients = fresh_recipients(agent, ctx);
    let carries = super::managed::Carries {
        own: false,
        m365: true,
        work: None,
    };
    agent
        .peers()
        .into_iter()
        .filter(|peer| {
            super::managed::refusal(step, peer, &recipients, &carries).is_some()
                || m365_refusal(
                    agent, ctx, plan, states, step, &labels, &peer.name, &peer.id,
                )
                .is_some()
        })
        .map(|peer| peer.name)
        .collect()
}

/// Why the branch `holder` holds, where `presence` says, can't be made again: `error`, why no
/// member can.
pub(super) fn unplaced(holder: &Holder, presence: Presence, error: &str) -> String {
    format!(
        "{}, and no member can make it again from the kept work: {error}",
        holder.holds(presence)
    )
}

/// Why `peer` doesn't make `step`'s branch again from its kept work: its folder can't take a
/// patch, or it runs a release from before [`crate::llm::KEPT_WORK_SINCE`], which would run its
/// model on the work.
pub(super) fn refusal(step: &Step, peer: &PeerInfo) -> Option<String> {
    let folder = step.share.as_deref().unwrap_or(crate::shares::DATA_SHARE);
    let edits = peer.shares.iter().any(|share| {
        share.name == folder
            && share.worktrees
            && share.access >= crate::llm::Access::WorkspaceWrite
    });
    if !edits {
        return Some(format!(
            "its kept work needs edit access in a folder shared with --worktrees; '{folder}' on \
             {} isn't",
            peer.name
        ));
    }
    let since = crate::llm::KEPT_WORK_SINCE;
    let version = peer.version.as_deref().filter(|_| peer.older_than(since))?;
    Some(format!(
        "{} runs v{version}: it would run its model on the kept work (v{since} commits it as it \
         was)",
        peer.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Step review, done on `peer`, its work kept as `patch`.
    fn reviewed(peer: &str, patch: Option<&str>) -> StepState {
        StepState::Done {
            peer: peer.into(),
            output: "reviewed".into(),
            evidence: None,
            verified: true,
            patch: patch.map(Into::into),
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    fn w1() -> Holder {
        Holder {
            peer: "w1".into(),
            source: "review".into(),
        }
    }

    /// Issue #2176: while a branch is made again from kept work, its pull request step's card and
    /// the step made again say why; done, the step ends as made again. If it fails, the step
    /// ends as it did in the run resumed, kept work and all, and its pull request step fails
    /// saying why, a machine stop there being one here too.
    #[test]
    fn a_branch_made_again_from_kept_work_keeps_that_work_if_making_it_fails() {
        let kept = || reviewed("w1", Some("the kept work"));
        let start = |remakes: &mut Remakes, presence| {
            remakes.start("ship", (w1(), presence), "the kept work".into(), kept());
        };
        let mut remakes = Remakes::default();
        assert_eq!(remakes.waited_for("ship"), None);
        start(&mut remakes, Presence::Away);
        assert_eq!(
            remakes.waited_for("ship").as_deref(),
            Some(
                "waiting for step review to be made again from its kept work: w1 holds its \
                 branch and is offline"
            )
        );
        let note = "made again from its kept work for step ship: w1 holds its branch and is \
                    offline";
        assert_eq!(
            remakes.work("review"),
            Some(("the kept work".to_owned(), note.to_owned()))
        );
        assert_eq!(remakes.note("review").as_deref(), Some(note));
        let made = reviewed("w2", Some("the work made again"));
        assert_eq!(remakes.ended("review", made.clone()), (made.clone(), None));
        assert_eq!(remakes.work("review"), None);
        assert_eq!(remakes.ended("review", made.clone()), (made, None));

        start(&mut remakes, Presence::Gone);
        let mut lost = StepState::failed(Some("w2".into()), "w2 dropped".into());
        if let StepState::Failed { machine_stop, .. } = &mut lost {
            *machine_stop = Some("w2 dropped".into());
        }
        let (review, failed) = remakes.ended("review", lost);
        assert_eq!(review, kept());
        let Some((
            pr,
            StepState::Failed {
                peer,
                error,
                machine_stop,
                ..
            },
        )) = &failed
        else {
            panic!("{failed:?}");
        };
        assert_eq!((pr.as_str(), peer), ("ship", &None));
        assert_eq!(
            error,
            "w1 holds the branch from step review and is no longer on the allowlist, and making \
             it again from the kept work on w2 failed: w2 dropped"
        );
        assert_eq!(machine_stop.as_deref(), Some("w2 dropped"));

        // Its own answer failed it: its pull request step's error holds its model's words.
        start(&mut remakes, Presence::Away);
        let not_done = StepState::failed(Some("w2".into()), "Not done: no access".into())
            .judged_on(Some("NOT DONE: no access".into()));
        let (_, failed) = remakes.ended("review", not_done);
        assert!(failed.is_some_and(|(_, ship)| ship.failed_on_answer()));

        start(&mut remakes, Presence::Away);
        assert_eq!(remakes.unfinished(), [("review".to_owned(), kept())]);
        assert_eq!(remakes.waited_for("ship"), None);
    }
}
