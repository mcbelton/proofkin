//! A pull request step's check run that was cancelled on its head, and that no other run of
//! its job replaced (#1717): the step re-runs its GitHub Actions job once, and again on a
//! person's Retry, saves each re-run on the pull request, and its card says what it did and
//! what it waits for (see [`crate::pulls::reruns`]). None of this is a CI failure: no CI-fix
//! round runs for it, and the pull request isn't ready meanwhile.

use iroh::EndpointId;

use super::Inner;
use crate::github::{JobRerun, Repeat, retry_transient};
use crate::protocol::Waiting;
use crate::pulls::reruns::{NeedsPerson, Next, Saved};
use crate::pulls::reviews::MaintenanceRounds;
use crate::pulls::{CancelledCheck, Opened, PullHead, PullRequests};
use crate::shares::Share;

/// What a pull request step's card says of a cancelled check, and what it waits for.
pub(super) struct CancelledWait {
    pub(super) note: String,
    pub(super) waiting: Waiting,
    /// Its Retry re-runs the check's job.
    pub(super) retry: bool,
    /// The step re-ran the check's job just now.
    pub(super) reran: bool,
}

impl CancelledWait {
    /// It waits for GitHub, saying `note`.
    fn github(note: &str) -> Self {
        Self {
            note: redact(note),
            waiting: Waiting::Github,
            retry: false,
            reran: false,
        }
    }

    /// It waits for a person, as `why` says of `check`.
    fn person(check: &CancelledCheck, why: &NeedsPerson) -> Self {
        Self {
            note: redact(&check.needs_person(why)),
            waiting: Waiting::Person,
            retry: why.retry(),
            reran: false,
        }
    }
}

fn redact(text: &str) -> String {
    crate::redact::redact(text).0
}

impl Inner {
    /// What pull request step `task_id` of `id` does about `check`, a check run cancelled on
    /// its head `tip` that no other run of its job replaced, and what its card says. It re-runs
    /// the check's job once, and again when a person `asked` (Retry) while it waits for one
    /// (see [`crate::pulls::reruns::CancelledReruns::next`]); `rounds` keeps what it did.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn rerun_cancelled(
        &self,
        pulls: &dyn PullRequests,
        id: &EndpointId,
        task_id: u64,
        share: &Share,
        opened: &Opened,
        tip: &PullHead,
        check: &CancelledCheck,
        rounds: &mut MaintenanceRounds,
        asked: bool,
    ) -> CancelledWait {
        let (run, job, after_run) = match rounds.cancelled.next(check, asked, rounds.loaded) {
            Next::Rerun {
                run,
                job,
                after_run,
            } => (run, job, after_run),
            Next::Reran => return CancelledWait::github(&check.reran()),
            Next::Person(why) => return CancelledWait::person(check, &why),
            Next::Wait => return CancelledWait::github(&format!("waiting for {}", check.wait())),
        };
        if after_run {
            match pulls.workflow_run_finished(&share.name, run).await {
                Ok(true) => {}
                Ok(false) => return CancelledWait::github(&check.after_run()),
                Err(error) => {
                    return CancelledWait::github(&check.not_rerun(&format!("{error:#}")));
                }
            }
        }
        match pulls.rerun_job(&share.name, run, job).await {
            Ok(JobRerun::Started) => {
                rounds.cancelled.reran(check, job);
                // Saved on the pull request, a restart doesn't re-run it again.
                let body = Saved::of(check, job).comment(check);
                let said = retry_transient(Repeat::IfUnsent, || {
                    pulls.comment(&share.name, &tip.id, &body)
                })
                .await;
                if let Err(error) = said {
                    let note = format!(
                        "re-ran `{}`, but couldn't say so on the pull request, so after a restart \
                         it may re-run it again: {error:#}",
                        check.name
                    );
                    self.pull_progress(id, task_id, opened, &redact(&note));
                }
                CancelledWait {
                    reran: true,
                    ..CancelledWait::github(&check.reran())
                }
            }
            Ok(JobRerun::RunUnfinished) => {
                rounds.cancelled.after_run(check, job);
                CancelledWait::github(&check.after_run())
            }
            Ok(JobRerun::Refused(why)) => {
                rounds.cancelled.refused(check, job, why.clone());
                CancelledWait::person(check, &NeedsPerson::Refused(why))
            }
            Err(error) => {
                if asked {
                    rounds.cancelled.keep_asked(check, job);
                }
                CancelledWait::github(&check.not_rerun(&format!("{error:#}")))
            }
        }
    }
}
