//! A pull request step's review or CI-fix round that goes on where its step moves (#1600):
//! the peer it moved from hands on what the round changed and hadn't committed, with the
//! round it was and its model's answer once its model had finished, and the peer it moves to
//! applies that in its round on the same head and runs the round's checks on it, rather than
//! starting the round over.

use std::sync::Arc;

use iroh::EndpointId;

use super::{Inner, PullAsks};
use crate::llm::Provider;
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
pub(super) struct Handed {
    pub(super) from: String,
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
        });
        left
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
        let round = self.round.lock().unwrap();
        let round = round.as_ref()?;
        let patch = round.left.take()?;
        let answer = round.answer.clone();
        Some(MovedRound {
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

    /// Readies `wt` for pull request step `task_id`'s round (`round`, as its card names it) on
    /// `head` (#1600): the CI fix of `check`, or a review round of the threads whose latest
    /// comments are `threads`. If its requester stops the step to move it while the round
    /// runs, `wt` hands on what the round changed and hadn't committed. And the round goes on
    /// with what the peer the step moved from handed on for it, which this applies in `wt`:
    /// with that model's answer when it had finished, and the changes apply as they were, to
    /// the same threads. None when nothing was handed on for it, or it doesn't apply: the round
    /// starts over, and its card says why.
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
    ) -> Option<Handed> {
        let asks = self.pull_asks(id, task_id)?;
        wt.hand_on(asks.begin_round(head, check, threads.clone()));
        let (from, moved) = asks.take_handed(head, check)?;
        let applied = match wt.apply(&moved.patch).await {
            Ok(applied) => applied,
            Err(error) => {
                let why = crate::redact::redact(&format!("{error:#}")).0;
                let note = format!(
                    "{round}: couldn't apply what {from}'s round changed and hadn't committed \
                     ({}), so the round starts over",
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
        let note = format!(
            "{round}: applied what {from}'s round changed and hadn't committed before the step \
             moved here; {next}"
        );
        self.pull_progress(id, task_id, opened, &note);
        let changes = match &answer {
            Some(_) => None,
            None => wt.diff_stat().await.ok(),
        };
        Some(Handed {
            from,
            answer,
            changes,
        })
    }
}
