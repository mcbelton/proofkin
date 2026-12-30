//! The closed set of statuses the web UI shows for steps, tasks and plans (#2620, guideline 2.1
//! in `docs/ux-guidelines.md`): one or two words each, a lifecycle (what a part is doing) kept
//! apart from an outcome (how it ended). Paused (it resumes) is apart from Skipped (it won't
//! run), Timed out apart from Failed, and Lost contact, whose work may still run, is never
//! Failed. A plan rolls its steps up worst first, with counts in words ([`roll_up`]).

use serde::Serialize;

use crate::plan::{StepState, TimedOut};
use crate::protocol::{Phase, Progress, Waiting};

/// A step's, task's or plan's status, worst first: the order [`roll_up`] names them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// It ended with an error of its own.
    Failed,
    /// Its `timeout=` stopped it (a task stopped at its timeout).
    TimedOut,
    /// Its peer went away: its connection dropped while it worked there, or it ended because
    /// its peer stopped, went offline or wasn't reachable. Its work may still run there.
    LostContact,
    /// It waits for its owner: a sign-off of theirs, a person's look at its pull request, or a
    /// merge the boss left to them.
    NeedsYou,
    /// A stop was asked for, and the peers running its work haven't all confirmed it yet.
    Cancelling,
    /// It doesn't run now and resumes by itself: its owner paused it or its plan, or it waits
    /// unsent for its peer to resume or come back.
    Paused,
    /// Work happens for it now (a model or a check).
    Running,
    /// It hasn't started, or it is underway but only waits (for GitHub, a slot, a peer...).
    Waiting,
    /// A person or its plan stopped it.
    Cancelled,
    /// It won't run: a step it needed didn't succeed.
    Skipped,
    /// It finished.
    Done,
}

impl Status {
    /// Every status, worst first.
    pub const ALL: [Status; 11] = [
        Status::Failed,
        Status::TimedOut,
        Status::LostContact,
        Status::NeedsYou,
        Status::Cancelling,
        Status::Paused,
        Status::Running,
        Status::Waiting,
        Status::Cancelled,
        Status::Skipped,
        Status::Done,
    ];

    /// How the API names it: `needs_you`, `timed_out`...
    pub fn key(self) -> &'static str {
        match self {
            Status::Failed => "failed",
            Status::TimedOut => "timed_out",
            Status::LostContact => "lost_contact",
            Status::NeedsYou => "needs_you",
            Status::Cancelling => "cancelling",
            Status::Paused => "paused",
            Status::Running => "running",
            Status::Waiting => "waiting",
            Status::Cancelled => "cancelled",
            Status::Skipped => "skipped",
            Status::Done => "done",
        }
    }

    /// The status named `key` (see [`Status::key`]); none for a word this release doesn't know,
    /// as a newer one may have saved.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.key() == key)
    }

    /// What its chip says.
    pub fn word(self) -> &'static str {
        match self {
            Status::Failed => "Failed",
            Status::TimedOut => "Timed out",
            Status::LostContact => "Lost contact",
            Status::NeedsYou => "Needs you",
            Status::Cancelling => "Cancelling…",
            Status::Paused => "Paused",
            Status::Running => "Running",
            Status::Waiting => "Waiting",
            Status::Cancelled => "Cancelled",
            Status::Skipped => "Skipped",
            Status::Done => "Done",
        }
    }

    /// Whether it is an outcome (how a part ended), not a lifecycle state. Lost contact is
    /// neither for sure: its work may still run at its peer.
    pub fn ended(self) -> bool {
        matches!(
            self,
            Status::Failed | Status::TimedOut | Status::Cancelled | Status::Skipped | Status::Done
        )
    }

    /// `count` parts in it, in words: "1 failed", "2 need you".
    pub fn counted(self, count: usize) -> String {
        let words = match self {
            Status::NeedsYou if count == 1 => "needs you",
            Status::NeedsYou => "need you",
            Status::Cancelling => "cancelling",
            other => return format!("{count} {}", other.word().to_lowercase()),
        };
        format!("{count} {words}")
    }

    /// A plan step's, in state `state`. A step that ended failing says why it did: its
    /// timeout (Timed out) or its peer going away (Lost contact) apart from an error of its own.
    pub fn of_step(state: &StepState) -> Self {
        match state {
            StepState::Waiting => Status::Waiting,
            StepState::WaitingForPeer { progress } => {
                Self::of_progress(progress, false).unwrap_or(Status::Waiting)
            }
            StepState::Running { progress, .. } => progress
                .as_ref()
                .and_then(|progress| Self::of_progress(progress, true))
                .unwrap_or(Status::Running),
            StepState::Done { .. } => Status::Done,
            StepState::Failed {
                error,
                machine_stop,
                ..
            } => {
                if TimedOut::of_error(error).is_some() {
                    Status::TimedOut
                } else if machine_stop
                    .as_deref()
                    .is_some_and(|stop| !crate::github::PushRefused::is_stop(stop))
                {
                    // GitHub refusing its push stops it too, but its peer is there still.
                    Status::LostContact
                } else {
                    Status::Failed
                }
            }
            StepState::Skipped { .. } => Status::Skipped,
            StepState::Cancelled { .. } => Status::Cancelled,
        }
    }

    /// A task's or step's that ended with `error`: Timed out where its timeout stopped it, Lost
    /// contact where its peer went away, else Failed.
    pub fn of_error(error: &anyhow::Error) -> Self {
        if error.downcast_ref::<TimedOut>().is_some()
            || TimedOut::of_error(&format!("{error:#}")).is_some()
        {
            Status::TimedOut
        } else if error.downcast_ref::<crate::agent::PeerGone>().is_some() {
            Status::LostContact
        } else {
            Status::Failed
        }
    }

    /// What `progress`, a step's or task's while it hasn't ended, says of its status, if it says
    /// more than that it runs: `sent` once its peer has it. A sign-off the boss waits for before
    /// it sends the step is its owner's; one its peer waits for is that peer's owner's.
    pub fn of_progress(progress: &Progress, sent: bool) -> Option<Self> {
        let owner = match progress.waiting {
            Some(Waiting::Person) => true,
            Some(Waiting::Signoff) => !sent,
            _ => false,
        };
        // A `.proofkin/` change its owner hasn't approved yet waits for them (#3040).
        let unapproved = progress.owner_merge.as_ref().is_some_and(|o| !o.approved);
        if owner || progress.merge_left || progress.merge_owner || progress.retry || unapproved {
            return Some(Status::NeedsYou);
        }
        match progress.phase {
            Phase::Reconnecting => Some(Status::LostContact),
            // It goes on by itself once the member holding its branch is back (#4013), or its
            // peer has upgraded (#4163).
            Phase::PeerPaused
                if matches!(progress.waiting, Some(Waiting::Holder | Waiting::Upgrade)) =>
            {
                Some(Status::Waiting)
            }
            Phase::PeerPaused => Some(Status::Paused),
            Phase::Queued => Some(Status::Waiting),
            _ if progress.waiting.is_some() => Some(Status::Waiting),
            _ => None,
        }
    }
}

/// A plan's status from its parts': the worst of them, and how many are in each, in words and
/// worst first ("1 failed · 2 need you · 5 done"). None for no parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RollUp {
    pub worst: Status,
    pub text: String,
}

/// The roll-up of `parts` (see [`RollUp`]).
pub fn roll_up(parts: impl IntoIterator<Item = Status>) -> Option<RollUp> {
    let mut counts = std::collections::BTreeMap::new();
    for part in parts {
        *counts.entry(part).or_insert(0usize) += 1;
    }
    let worst = *counts.keys().next()?;
    let text = counts
        .into_iter()
        .map(|(status, count)| status.counted(count))
        .collect::<Vec<_>>()
        .join(" · ");
    Some(RollUp { worst, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(error: &str, machine_stop: Option<&str>) -> StepState {
        StepState::Failed {
            peer: Some("w1".into()),
            error: error.into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: machine_stop.map(str::to_owned),
            judged: None,
        }
    }

    fn running(progress: Progress) -> StepState {
        StepState::Running {
            peer: "w1".into(),
            progress: Some(progress),
        }
    }

    /// Issue #2620: Paused (it resumes) and Skipped (it won't run) are two statuses, with their
    /// own words: Paused is a lifecycle state, Skipped an outcome.
    #[test]
    fn paused_resumes_and_is_apart_from_skipped_which_wont_run() {
        let paused = StepState::WaitingForPeer {
            progress: Progress::new(Phase::PeerPaused, "waiting for w1 to resume"),
        };
        let skipped = StepState::Skipped {
            reason: "build failed".into(),
        };
        assert_eq!(Status::of_step(&paused), Status::Paused);
        assert_eq!(Status::of_step(&skipped), Status::Skipped);
        assert!(!Status::Paused.ended() && Status::Skipped.ended());
        assert_ne!(Status::Paused.word(), Status::Skipped.word());
        // A step that waits for its turn, unpaused, only waits.
        let queued = StepState::WaitingForPeer {
            progress: Progress::new(Phase::Queued, "waiting for a free folder"),
        };
        assert_eq!(Status::of_step(&queued), Status::Waiting);
        // So does one whose branch's member is away: it goes on by itself (#4013).
        let holder = StepState::WaitingForPeer {
            progress: Progress {
                waiting: Some(Waiting::Holder),
                ..Progress::new(Phase::PeerPaused, "waiting for w1 to reconnect")
            },
        };
        assert_eq!(Status::of_step(&holder), Status::Waiting);
    }

    /// Issue #2620: a step that waits for its owner needs them: a person's look at its pull
    /// request, a merge the boss left to them, a round that needs a person, or a sign-off the
    /// boss waits for before it sends the step. A sign-off its peer waits for (that peer's
    /// owner's), or GitHub, only waits.
    #[test]
    fn a_step_that_waits_for_its_owner_needs_you() {
        let waiting = |waiting| Progress {
            waiting: Some(waiting),
            ..Progress::new(Phase::PullRequest, "waiting")
        };
        assert_eq!(
            Status::of_step(&running(waiting(Waiting::Person))),
            Status::NeedsYou
        );
        let left = Progress {
            merge_left: true,
            ..waiting(Waiting::Merge)
        };
        assert_eq!(Status::of_step(&running(left)), Status::NeedsYou);
        // A ready pull request whose merge is its owner's to make waits for them; one the
        // boss merges only waits.
        let owner = Progress {
            merge_owner: true,
            ..waiting(Waiting::Merge)
        };
        assert_eq!(Status::of_step(&running(owner)), Status::NeedsYou);
        assert_eq!(
            Status::of_step(&running(waiting(Waiting::Merge))),
            Status::Waiting
        );
        let retry = Progress {
            retry: true,
            ..Progress::new(Phase::PullRequest, "the CI-fix round failed")
        };
        assert_eq!(Status::of_step(&running(retry)), Status::NeedsYou);
        let approval = StepState::WaitingForPeer {
            progress: Progress {
                waiting: Some(Waiting::Signoff),
                ..Progress::new(Phase::Queued, "waiting for your approval")
            },
        };
        assert_eq!(Status::of_step(&approval), Status::NeedsYou);
        assert_eq!(
            Status::of_step(&running(waiting(Waiting::Signoff))),
            Status::Waiting
        );
        assert_eq!(
            Status::of_step(&running(waiting(Waiting::Github))),
            Status::Waiting
        );
        assert_eq!(
            Status::of_step(&running(Progress::new(Phase::Running, "the model works"))),
            Status::Running
        );
        assert_eq!(Status::NeedsYou.word(), "Needs you");
    }

    /// Issue #2620: a step its `timeout=` stopped timed out, apart from one that failed, also
    /// as an older release worded it.
    #[test]
    fn a_step_its_timeout_stopped_timed_out_and_did_not_fail() {
        let cut = TimedOut {
            timeout: 600,
            ran: Some(600),
            waited: Some(30),
        };
        assert_eq!(
            Status::of_step(&failed(&cut.to_string(), None)),
            Status::TimedOut
        );
        let older = "cancelled: it took longer than its timeout=10m";
        assert_eq!(Status::of_step(&failed(older, None)), Status::TimedOut);
        assert_eq!(
            Status::of_step(&failed("test failed: 2 tests", None)),
            Status::Failed
        );
        assert!(Status::TimedOut.ended());
        assert_eq!(Status::TimedOut.word(), "Timed out");
        assert_eq!(Status::of_error(&anyhow::Error::new(cut)), Status::TimedOut);
    }

    /// Issue #2620: a step whose peer went away lost contact and never failed: while its
    /// connection is down it may still work there, and once it ended because its peer stopped
    /// or wasn't reachable (a machine stop), its error isn't its own.
    #[test]
    fn a_step_whose_peer_went_away_lost_contact_and_never_failed() {
        let reconnecting = running(Progress::new(Phase::Reconnecting, "w1 dropped"));
        assert_eq!(Status::of_step(&reconnecting), Status::LostContact);
        assert!(!Status::of_step(&reconnecting).ended());
        let gone = failed("connection to w1 closed", Some("connection to w1 closed"));
        assert_eq!(Status::of_step(&gone), Status::LostContact);
        assert_ne!(Status::of_step(&gone), Status::Failed);
        assert_eq!(Status::LostContact.word(), "Lost contact");
        // GitHub refusing its push stopped it, not its peer going away: it failed.
        let refused = failed(
            "git push failed: rate limited",
            Some("GitHub refused the push (rate limited) after retries"),
        );
        assert_eq!(Status::of_step(&refused), Status::Failed);
        // A task on its own whose peer went away, too.
        let gone = anyhow::Error::new(crate::agent::PeerGone("w1 is not connected".into()))
            .context("sending the task");
        assert_eq!(Status::of_error(&gone), Status::LostContact);
        assert_eq!(Status::of_error(&anyhow::anyhow!("boom")), Status::Failed);
    }

    /// Issue #2620: a stop that is asked for says Cancelling… until its work has stopped, and
    /// only Cancelled once it has.
    #[test]
    fn cancelling_is_a_lifecycle_state_until_it_is_cancelled() {
        assert!(!Status::Cancelling.ended() && Status::Cancelled.ended());
        assert_eq!(Status::Cancelling.word(), "Cancelling…");
        let cancelled = StepState::Cancelled {
            peer: Some("w1".into()),
            by: "boss".into(),
            why: None,
        };
        assert_eq!(Status::of_step(&cancelled), Status::Cancelled);
    }

    /// Issue #2620: a plan's roll-up names its worst part first, with counts in words.
    #[test]
    fn a_roll_up_names_the_worst_part_first_with_counts_in_words() {
        use Status::*;
        let rolled = roll_up([Done, NeedsYou, Done, Failed, NeedsYou, Done, Done, Done]).unwrap();
        assert_eq!(rolled.worst, Failed);
        assert_eq!(rolled.text, "1 failed · 2 need you · 5 done");
        let rolled = roll_up([Running, LostContact, TimedOut, NeedsYou]).unwrap();
        assert_eq!(
            rolled.text,
            "1 timed out · 1 lost contact · 1 needs you · 1 running"
        );
        assert_eq!(roll_up([]), None);
    }

    /// The set is closed: each status has one key, the one the API sends, and a key this
    /// release doesn't know (a newer one's) is none, not another status.
    #[test]
    fn each_status_has_one_key_and_an_unknown_key_is_none() {
        for status in Status::ALL {
            assert_eq!(serde_json::to_value(status).unwrap(), status.key());
            assert_eq!(Status::from_key(status.key()), Some(status));
        }
        let mut sorted = Status::ALL;
        sorted.sort();
        assert_eq!(sorted, Status::ALL, "ALL is worst first");
        assert_eq!(Status::from_key("blocked"), None);
    }
}
