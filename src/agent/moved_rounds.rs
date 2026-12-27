//! A pull request step's review or CI-fix round that goes on where its step moves (#1600):
//! the peer it moved from hands on what the round changed and hadn't committed, with the
//! round it was and its model's answer once its model had finished, and the peer it moves to
//! applies that in its round on the same head and runs the round's checks on it, rather than
//! starting the round over. A round whose try the machine stopped as its model timed out
//! hands its work on the same way, to the round's next try here (#1677).

use std::sync::Arc;

use iroh::EndpointId;

use super::{Inner, PullAsks};
use crate::llm::Provider;
use crate::llm::policy::Workspace;
use crate::pulls::{MovedRound, Opened};
use crate::worktree::{Handover, Worktree};

/// A review or CI-fix round a pull request step runs (#1600): which round it is, where its
/// worktree hands on what it changed and hadn't committed when its requester stops the step to
/// move it, and its model's answer once its model finished.
pub(super) struct RoundHere {
    head: String,
    check: Option<String>,
    threads: Vec<String>,
    left: Arc<Handover>,
    answer: Option<Answer>,
    /// Why its try stopped, when it hands on its work for the round's next try here (#1677,
    /// see [`PullAsks::keep_round`]).
    stopped: Option<String>,
}

/// What a round's model answered, the model and its provider (none: the round's own).
#[derive(Clone)]
pub(super) struct Answer {
    pub(super) output: String,
    pub(super) model: Option<String>,
    pub(super) provider: Option<Provider>,
}

/// What the peer a pull request step moved from handed on for a round of this one, applied in
/// the round's worktree (#1600): who handed it on, its model's answer when it had finished and
/// answers this round, and else the files it changed, for the model that goes on from them.
/// Or what this peer's last try of the round kept when the machine stopped it (#1677).
pub(super) struct Handed {
    pub(super) from: String,
    /// Why this peer's last try of the round stopped, when the work is that try's: none for
    /// the work of the peer the step moved from.
    pub(super) stopped: Option<String>,
    pub(super) answer: Option<Answer>,
    pub(super) changes: Option<String>,
}

impl PullAsks {
    /// Starts this step's review or CI-fix round on `head`: the CI fix of `check`, or a review
    /// round of the threads whose latest comments are `threads`. Where its worktree hands on
    /// what it changed, if its requester stops the step to move it before it ends.
    fn begin_round(&self, head: &str, check: Option<&str>, threads: Vec<String>) -> Arc<Handover> {
        let left = Arc::new(Handover::default());
        *self.round.lock().unwrap() = Some(RoundHere {
            head: head.to_owned(),
            check: check.map(str::to_owned),
            threads,
            left: Arc::clone(&left),
            answer: None,
            stopped: None,
        });
        left
    }

    /// The machine stopped the round's try (`why`: its model timed out) before it finished
    /// (#1677): it hands on what it changed and hadn't committed as its worktree goes, as a
    /// moved round does, for the round's next try here ([`Inner::carry_round`]). A move
    /// meanwhile hands it on to the peer the step moves to instead.
    pub(super) fn keep_round(&self, why: &str) {
        if let Some(round) = self.round.lock().unwrap().as_mut() {
            round.stopped = Some(why.to_owned());
            round.left.ask();
        }
    }

    /// What the round's last try here kept for its next try ([`Self::keep_round`]), once its
    /// worktree went: why it stopped, and the round, as a move hands one on. Taken once.
    fn take_kept(&self) -> Option<(String, MovedRound)> {
        let why = self.round.lock().unwrap().as_mut()?.stopped.take()?;
        Some((why, self.moved_round()?))
    }

    /// The round's model answered and its checks run on that (`Some`), or its model works on
    /// an attempt (`None`).
    pub(super) fn round_answered(&self, answer: Option<Answer>) {
        if let Some(round) = self.round.lock().unwrap().as_mut() {
            round.answer = answer;
        }
    }

    /// Its requester stops the step to move it (#1600): a round in progress hands on what it
    /// changed and hadn't committed as its worktree goes.
    pub(super) fn hand_on_round(&self) {
        if let Some(round) = self.round.lock().unwrap().as_ref() {
            round.left.ask();
        }
    }

    /// The round it handed on, once its worktree went: none when no round was in progress,
    /// or it changed nothing.
    pub(super) fn moved_round(&self) -> Option<MovedRound> {
        if let Some(pending) = self.pending_round.lock().unwrap().take() {
            return Some(MovedRound {
                pending: Some(pending),
                head: self.head.lock().unwrap().as_deref()?.to_owned(),
                ..MovedRound::default()
            });
        }
        let round = self.round.lock().unwrap();
        let round = round.as_ref()?;
        let patch = round.left.take()?;
        let answer = round.answer.clone();
        Some(MovedRound {
            pending: None,
            unmatched: false,
            head: round.head.clone(),
            check: round.check.clone(),
            threads: round.threads.clone(),
            patch,
            answer: answer.as_ref().map(|answer| answer.output.clone()),
            model: answer.as_ref().and_then(|answer| answer.model.clone()),
            provider: answer.and_then(|answer| answer.provider),
        })
    }

    /// The round the peer the step moved from handed on, for this step's round on `head` of
    /// the same kind (the CI fix of `check`, or a review round), with that peer's name. It is
    /// taken once; a round of another kind or on another head leaves it.
    fn take_handed(&self, head: &str, check: Option<&str>) -> Option<(String, MovedRound)> {
        let mut handed = self.handed.lock().unwrap();
        let fits = handed
            .as_ref()
            .is_some_and(|(_, round)| round.head == head && round.check.as_deref() == check);
        if fits { handed.take() } else { None }
    }
}

impl Inner {
    /// What the requester of pull request step `task_id` asked of it, while it follows its
    /// pull request.
    pub(super) fn pull_asks(&self, id: &EndpointId, task_id: u64) -> Option<Arc<PullAsks>> {
        let served = self.served.lock().unwrap();
        let (_, _, asks) = served.pulls.get(&(*id, task_id))?;
        Some(Arc::clone(asks))
    }

    /// Has `wt` hand on the CI fix of `check` on `head` whose checked work an earlier try kept,
    /// now that its model revises it (#4047): only a try that began with the model's run has
    /// its worktree do so ([`Self::carry_round`]).
    pub(super) fn carry_checked_fix(
        &self,
        id: &EndpointId,
        task_id: u64,
        wt: &mut Worktree,
        head: &str,
        check: &str,
    ) {
        if let Some(asks) = self.pull_asks(id, task_id) {
            wt.hand_on(asks.begin_round(head, Some(check), Vec::new()));
        }
    }

    /// Readies `wt` for pull request step `task_id`'s round (`round`, as its card names it) on
    /// `head` (#1600): the CI fix of `check`, or a review round of the threads whose latest
    /// comments are `threads`. If its requester stops the step to move it while the round
    /// runs, `wt` hands on what the round changed and hadn't committed. And the round goes on
    /// with what the peer the step moved from handed on for it, which this applies in `wt`:
    /// with that model's answer when it had finished, and the changes apply as they were, to
    /// the same threads. Without that, it goes on with what this peer's last try of the round
    /// on `head` kept when the machine stopped it, as its model timed out (#1677), applied the
    /// same way. None when nothing was handed on or kept for it, or it doesn't apply: the
    /// round starts over, and its card says why. The work may hold only the `.proofkin/` files
    /// this round may change now: those of its `pull_changes` and the owner's grants (`allow`,
    /// see [`Inner::round_files`]), never one only the stopped round was granted.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn carry_round(
        &self,
        id: &EndpointId,
        task_id: u64,
        opened: &Opened,
        round: &str,
        wt: &mut Worktree,
        head: &str,
        check: Option<&str>,
        threads: Vec<String>,
        (pull_changes, allow): (&[String], &[String]),
    ) -> Option<Handed> {
        let asks = self.pull_asks(id, task_id)?;
        // Taken before this round begins, as that replaces the last try's round.
        let kept = asks.take_kept();
        wt.hand_on(asks.begin_round(head, check, threads.clone()));
        let (from, moved, stopped) = match asks.take_handed(head, check) {
            Some((from, moved)) => (from, moved, None),
            None => {
                let (why, moved) = kept
                    .filter(|(_, moved)| moved.head == head && moved.check.as_deref() == check)?;
                (self.name.clone(), moved, Some(why))
            }
        };
        let whose = match &stopped {
            Some(_) => "its last try".to_owned(),
            None => format!("{from}'s round"),
        };
        let files = Workspace::new(&wt.path)
            .map_err(anyhow::Error::from)
            .and_then(|workspace| self.round_files(id, task_id, &workspace, pull_changes, allow))
            .map(|(files, _)| files)
            .unwrap_or_default();
        let applied = match wt.apply_for_step(&moved.patch, &files).await {
            Ok(applied) => applied,
            Err(error) => {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                let note = format!(
                    "{round}: couldn't apply what {whose} changed and hadn't committed ({}), so \
                     the round starts over",
                    crate::runs::one_line(&why)
                );
                self.pull_progress(id, task_id, opened, &note);
                return None;
            }
        };
        let answer = moved
            .answer
            .filter(|_| applied.conflicts.is_empty() && moved.threads == threads)
            .map(|output| Answer {
                output,
                model: moved.model,
                provider: moved.provider,
            });
        let next = if answer.is_some() {
            "its checks run on them again"
        } else {
            "its model goes on from them"
        };
        let when = match &stopped {
            Some(why) => format!("when {why}"),
            None => "before the step moved here".to_owned(),
        };
        let note =
            format!("{round}: applied what {whose} changed and hadn't committed {when}; {next}");
        self.pull_progress(id, task_id, opened, &note);
        let changes = match &answer {
            Some(_) => None,
            None => wt.diff_stat().await.ok(),
        };
        Some(Handed {
            from,
            stopped,
            answer,
            changes,
        })
    }
}
