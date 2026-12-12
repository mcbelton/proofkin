//! The hourly task quotas members give this agent (#2205), as this agent knows them: what each
//! member last reported with its load and its answers ([`TaskQuota`]) and, between reports, the
//! tasks this agent sent it that it didn't refuse. A plan step isn't sent to a member that would
//! refuse it for its quota: a squad step goes to a member with room, and any other step waits
//! for a task to leave the member's hour ([`QuotaStand`]). A pull request step's rounds count
//! once, as the member counts them.

use std::collections::{HashMap, VecDeque};

use iroh::EndpointId;

use super::quota::StepKey;
use super::{Agent, Inner};
use crate::protocol::TaskQuota;

const HOUR_MS: u64 = 3_600_000;

/// When a member too old to say when its quota frees a task refused one for it, and this agent
/// sent it none in the last hour that leaves the hour sooner: how long until it is asked again.
const UNSAID_FREES_MS: u64 = 5 * 60_000;

/// Where a member's hourly quota for this agent stands now, as this agent knows it (#2205).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct QuotaStand {
    /// The tasks of this agent's it admits an hour.
    pub per_hour: u32,
    /// Of them, those it admitted in the last hour, or those this agent sent it since.
    pub used: u32,
    /// When the next of them leaves the hour (Unix seconds): none when this agent doesn't know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frees_at: Option<u64>,
}

impl QuotaStand {
    /// Whether the member would refuse a new task for it now.
    pub fn reached(&self) -> bool {
        self.used >= self.per_hour
    }

    /// ": it frees one at 23:41", when this agent knows when.
    fn frees(&self) -> String {
        self.frees_at
            .map(|at| format!(": it frees one at {}", crate::model_refusals::clock(at)))
            .unwrap_or_default()
    }

    /// What a step held back by member `name`'s quota says while it waits: "waiting for
    /// belton-devbox-office's hourly limit (20 tasks): it frees one at 23:41".
    pub fn waiting(&self, name: &str) -> String {
        format!("waiting for {}", self.of(name))
    }

    /// "belton-devbox-office's hourly limit (20 tasks): it frees one at 23:41".
    pub fn of(&self, name: &str) -> String {
        format!(
            "{name}'s hourly limit ({} tasks){}",
            self.per_hour,
            self.frees()
        )
    }

    /// Why a squad step skipped member `name` for it: "w1 skipped: it reached its hourly limit
    /// (20 tasks): it frees one at 23:41".
    pub fn skipped(&self, name: &str) -> String {
        format!(
            "{name} skipped: it reached its hourly limit ({} tasks){}",
            self.per_hour,
            self.frees()
        )
    }
}

/// The limit an older member's refusal for its quota names, as every version says it: "w1
/// refused the task: boss reached its limit of 20 tasks per hour".
pub(crate) fn quota_refusal_in(output: &str) -> Option<u32> {
    let (_, rest) = output.split_once(" reached its limit of ")?;
    let (limit, _) = rest.split_once(" tasks per hour")?;
    limit.trim().parse().ok()
}

/// What a member last reported of its quota for this agent.
#[derive(Debug)]
struct Report {
    per_hour: u32,
    used: u32,
    /// When the oldest of those leaves its hour (Unix milliseconds).
    frees_at_ms: Option<u64>,
    /// The pull request steps among those, whose rounds it counts none.
    steps: Vec<StepKey>,
}

/// A task this agent sent a member, counted toward its quota there.
#[derive(Debug)]
struct Sent {
    task_id: u64,
    at_ms: u64,
    step: Option<StepKey>,
    /// A report came since it was sent.
    reported: bool,
}

#[derive(Debug, Default)]
struct Member {
    report: Option<Report>,
    /// In the order they were sent, those of the last hour.
    sent: VecDeque<Sent>,
}

impl Member {
    fn prune(&mut self, now_ms: u64) {
        while self
            .sent
            .front()
            .is_some_and(|sent| sent.at_ms.saturating_add(HOUR_MS) <= now_ms)
        {
            self.sent.pop_front();
        }
    }

    /// Whether a task of pull request step `step` (none: any other task) counts: not a round of
    /// a step this agent sent it in the last hour, or one the member's report says it counted,
    /// as after this agent restarted.
    fn counts(&self, step: Option<&StepKey>) -> bool {
        step.is_none_or(|step| {
            !self
                .sent
                .iter()
                .any(|sent| sent.step.as_ref() == Some(step))
                && !self
                    .report
                    .as_ref()
                    .is_some_and(|report| report.steps.contains(step))
        })
    }

    /// When its oldest task this agent knows leaves the hour.
    fn oldest_frees(&self) -> Option<u64> {
        self.sent
            .front()
            .map(|sent| sent.at_ms.saturating_add(HOUR_MS))
    }

    fn reported(&mut self, quota: &TaskQuota, now_ms: u64) {
        self.prune(now_ms);
        for sent in &mut self.sent {
            sent.reported = true;
        }
        let frees_at_ms = match quota.frees_in_secs {
            Some(secs) => Some(now_ms.saturating_add(secs.saturating_mul(1000))),
            // An older member's refusal doesn't say when: when the oldest task this agent sent
            // it leaves the hour, else a while from now.
            None if quota.used > 0 => Some(
                self.oldest_frees()
                    .unwrap_or_else(|| now_ms.saturating_add(UNSAID_FREES_MS)),
            ),
            None => None,
        };
        self.report = Some(Report {
            per_hour: quota.per_hour,
            used: quota.used,
            frees_at_ms,
            steps: quota.steps.iter().map(StepKey::reported).collect(),
        });
    }

    /// Where it stands at `now_ms`: its report and the tasks sent since, until the report's
    /// oldest task leaves the hour; then the tasks this agent sent it in the hour. A report
    /// that counts fewer than this agent sent, as from a member that restarted, is right.
    fn stand(&mut self, now_ms: u64) -> Option<QuotaStand> {
        self.prune(now_ms);
        let report = self.report.as_ref()?;
        let own = u32::try_from(self.sent.len()).unwrap_or(u32::MAX);
        let since = self.sent.iter().filter(|sent| !sent.reported).count();
        let live = report.frees_at_ms.is_none_or(|at| now_ms < at);
        let used = if live {
            report
                .used
                .saturating_add(u32::try_from(since).unwrap_or(u32::MAX))
        } else {
            own
        };
        let frees_at_ms = report
            .frees_at_ms
            .filter(|_| live)
            .or_else(|| self.oldest_frees());
        Some(QuotaStand {
            per_hour: report.per_hour,
            used,
            frees_at: frees_at_ms.map(|ms| ms.div_ceil(1000)),
        })
    }
}

/// The hourly quotas members give this agent, by member (see the module's doc).
#[derive(Debug, Default)]
pub(super) struct MemberQuotas(HashMap<EndpointId, Member>);

impl MemberQuotas {
    /// This agent sent `peer` task `task_id` at `now_ms`, pull request step `step` if it is one.
    fn sent(&mut self, peer: EndpointId, task_id: u64, step: Option<StepKey>, now_ms: u64) {
        let member = self.0.entry(peer).or_default();
        member.prune(now_ms);
        if member.counts(step.as_ref()) {
            member.sent.push_back(Sent {
                task_id,
                at_ms: now_ms,
                step,
                reported: false,
            });
        }
    }

    /// `peer` reported its quota for this agent at `now_ms`.
    fn reported(&mut self, peer: EndpointId, quota: &TaskQuota, now_ms: u64) {
        self.0.entry(peer).or_default().reported(quota, now_ms);
    }

    /// `peer` answered task `task_id` at `now_ms`, saying `quota` or, refused (`refused`) with
    /// `output`, only that: a task it refused doesn't count, and an older member's refusal for
    /// its quota names the limit. Gives the quota its answer says, marked as what refused it.
    fn answered(
        &mut self,
        peer: EndpointId,
        task_id: u64,
        refused: bool,
        quota: Option<TaskQuota>,
        output: &str,
        now_ms: u64,
    ) -> Option<TaskQuota> {
        if refused && let Some(member) = self.0.get_mut(&peer) {
            member.sent.retain(|sent| sent.task_id != task_id);
        }
        let quota = quota.or_else(|| {
            let per_hour = quota_refusal_in(output).filter(|_| refused)?;
            Some(TaskQuota {
                per_hour,
                used: per_hour,
                frees_in_secs: None,
                refused: true,
                steps: Vec::new(),
            })
        })?;
        self.reported(peer, &quota, now_ms);
        Some(TaskQuota {
            refused: refused && quota.refused,
            ..quota
        })
    }

    /// Where `peer`'s quota stands at `now_ms` for a task of pull request step `step` (none: any
    /// other task): none when this agent doesn't know it, or a round of that step counted
    /// already, which it doesn't hold back.
    fn stand(
        &mut self,
        peer: &EndpointId,
        step: Option<&StepKey>,
        now_ms: u64,
    ) -> Option<QuotaStand> {
        let member = self.0.get_mut(peer)?;
        let stand = member.stand(now_ms)?;
        member.counts(step).then_some(stand)
    }
}

impl Inner {
    /// This agent sent `peer` task `task_id`, pull request step `step` if it is one.
    pub(super) fn quota_sent(&self, peer: EndpointId, task_id: u64, step: Option<StepKey>) {
        let now = crate::check_history::now_ms();
        self.member_quotas
            .lock()
            .unwrap()
            .sent(peer, task_id, step, now);
    }

    /// `peer` reported its quota for this agent with its load.
    pub(super) fn quota_reported(&self, peer: EndpointId, quota: &TaskQuota) {
        let now = crate::check_history::now_ms();
        self.member_quotas
            .lock()
            .unwrap()
            .reported(peer, quota, now);
    }

    /// `peer` answered task `task_id` (see [`MemberQuotas::answered`]).
    pub(super) fn quota_answered(
        &self,
        peer: EndpointId,
        task_id: u64,
        refused: bool,
        quota: Option<TaskQuota>,
        output: &str,
    ) -> Option<TaskQuota> {
        let now = crate::check_history::now_ms();
        self.member_quotas
            .lock()
            .unwrap()
            .answered(peer, task_id, refused, quota, output, now)
    }

    /// Where `peer`'s quota for this agent stands now, for any task.
    pub(super) fn quota_stand(&self, peer: &EndpointId) -> Option<QuotaStand> {
        let now = crate::check_history::now_ms();
        self.member_quotas.lock().unwrap().stand(peer, None, now)
    }
}

impl Agent {
    /// Where `peer`'s hourly quota for this agent stands now for a task of pull request step
    /// `step` of run `run` on branch `branch` (#2205): none while it doesn't hold the step back,
    /// as for a round of a step this agent sent it on that branch in the last hour, which counts
    /// once.
    pub(crate) fn pull_step_quota(
        &self,
        peer: &EndpointId,
        run: Option<&str>,
        step: &str,
        branch: &str,
    ) -> Option<QuotaStand> {
        let key = StepKey::new(run.map(str::to_owned), step.to_owned(), branch.to_owned());
        let now = crate::check_history::now_ms();
        self.inner
            .member_quotas
            .lock()
            .unwrap()
            .stand(peer, Some(&key), now)
    }
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;

    const MINUTE: u64 = 60_000;

    fn quota(per_hour: u32, used: u32, frees_in_secs: Option<u64>) -> TaskQuota {
        TaskQuota {
            per_hour,
            used,
            frees_in_secs,
            refused: false,
            steps: Vec::new(),
        }
    }

    const BRANCH: &str = "p2p/boss/1-1796000000";

    fn ship(run: &str) -> StepKey {
        StepKey::new(Some(run.into()), "ship".into(), BRANCH.into())
    }

    /// #2205: the boss counts the tasks it sends a member between its reports, and a member at
    /// its quota frees a task when the oldest leaves its hour. A round of a pull request step
    /// already counted there isn't held back, while a new step's task is.
    #[test]
    fn the_boss_counts_its_tasks_between_reports_and_a_counted_rounds_step_isnt_held_back() {
        let peer = SecretKey::generate().public();
        let mut quotas = MemberQuotas::default();
        let start = 1_800_000_000_000;
        assert_eq!(quotas.stand(&peer, None, start), None, "never reported");
        quotas.reported(peer, &quota(2, 1, Some(600)), start);
        quotas.sent(peer, 1, Some(ship("r1")), start + MINUTE);
        // Sent since the report: it counts at once.
        let stand = quotas.stand(&peer, None, start + MINUTE).unwrap();
        assert_eq!(stand.used, 2);
        assert!(stand.reached());
        assert_eq!(stand.frees_at, Some((start + 600_000) / 1000));
        // Its round, sent again, isn't held back; a new step's task is, as is the step on
        // another branch, which the member counts as a new task.
        assert_eq!(quotas.stand(&peer, Some(&ship("r1")), start + MINUTE), None);
        assert!(
            quotas
                .stand(&peer, Some(&ship("r2")), start + MINUTE)
                .is_some()
        );
        let elsewhere = StepKey::new(Some("r1".into()), "ship".into(), "p2p/boss/2-1".into());
        assert!(
            quotas
                .stand(&peer, Some(&elsewhere), start + MINUTE)
                .is_some()
        );
        // The member's next report has it; the round sent again doesn't count again.
        quotas.reported(peer, &quota(2, 2, Some(540)), start + MINUTE);
        quotas.sent(peer, 2, Some(ship("r1")), start + 2 * MINUTE);
        assert_eq!(
            quotas.stand(&peer, None, start + 2 * MINUTE).unwrap().used,
            2
        );
        // The report's oldest leaves its hour: one is free, the one this agent sent still
        // counts until its own hour ends.
        let freed = quotas.stand(&peer, None, start + 10 * MINUTE).unwrap();
        assert_eq!((freed.used, freed.reached()), (1, false));
        assert_eq!(freed.frees_at, Some((start + 61 * MINUTE) / 1000));
        let later = quotas.stand(&peer, None, start + 61 * MINUTE).unwrap();
        assert_eq!((later.used, later.frees_at), (0, None));
    }

    /// #2205: a refusal for the quota tells the boss where it stands, from the quota the answer
    /// gives or, from a member too old to report it, the limit its words name; the refused task
    /// doesn't count. Any other refusal changes nothing.
    #[test]
    fn a_quota_refusal_gives_the_boss_the_quota_even_from_an_older_member() {
        let peer = SecretKey::generate().public();
        let mut quotas = MemberQuotas::default();
        let now = 1_800_000_000_000;
        let said = "w1 refused the task: boss reached its limit of 3 tasks per hour";
        assert_eq!(quota_refusal_in(said), Some(3));
        assert_eq!(quota_refusal_in("w1's queue is full: 1 of 1"), None);

        quotas.sent(peer, 1, None, now);
        let other = quotas.answered(peer, 1, true, None, "w1 is paused", now);
        assert_eq!(other, None);
        assert_eq!(quotas.stand(&peer, None, now), None);

        quotas.sent(peer, 2, None, now);
        let answered = quotas.answered(peer, 2, true, None, said, now).unwrap();
        assert!(answered.refused);
        let stand = quotas.stand(&peer, None, now).unwrap();
        assert_eq!((stand.per_hour, stand.used), (3, 3));
        // It doesn't say when one frees: a while from now, as this agent sent it no other.
        assert_eq!(stand.frees_at, Some((now + 5 * MINUTE) / 1000));
        assert_eq!(quotas.stand(&peer, None, now + 5 * MINUTE).unwrap().used, 0);

        // A newer member's answer says it, marked as what refused the task.
        let lowered = TaskQuota {
            refused: true,
            ..quota(1, 1, Some(90))
        };
        quotas.sent(peer, 3, None, now);
        let answered = quotas.answered(peer, 3, true, Some(lowered.clone()), "", now);
        assert_eq!(answered, Some(lowered));
        let stand = quotas.stand(&peer, None, now).unwrap();
        assert_eq!((stand.per_hour, stand.used), (1, 1));
        assert_eq!(stand.frees_at, Some(now / 1000 + 90));
        assert_eq!(
            stand.waiting("w1"),
            format!(
                "waiting for w1's hourly limit (1 tasks): it frees one at {}",
                crate::model_refusals::clock(now / 1000 + 90)
            )
        );
    }

    /// #2205: the boss and a member that restarted agree. A member that restarted counts none of
    /// the boss's tasks from before, and its report holds no step back though the boss sent it
    /// more in the hour. A boss that restarted forgot what it sent, and learns from the member's
    /// report which pull request steps it counted: their rounds aren't held back, or counted.
    #[test]
    fn a_restarted_member_or_boss_holds_back_no_step_the_member_would_take() {
        let peer = SecretKey::generate().public();
        let now = 1_800_000_000_000;
        let mut quotas = MemberQuotas::default();
        quotas.reported(peer, &quota(2, 0, None), now);
        quotas.sent(peer, 1, None, now);
        quotas.sent(peer, 2, None, now);
        quotas.reported(peer, &quota(2, 2, Some(3600)), now);
        assert!(quotas.stand(&peer, None, now).unwrap().reached());
        // The member restarts: its report counts none.
        quotas.reported(peer, &quota(2, 0, None), now + MINUTE);
        let stand = quotas.stand(&peer, None, now + MINUTE).unwrap();
        assert_eq!((stand.used, stand.reached()), (0, false));

        // The boss restarts: the member's report names the step it counted.
        let mut quotas = MemberQuotas::default();
        let counted = TaskQuota {
            steps: vec![crate::protocol::CountedStep {
                run: Some("r1".into()),
                step: "ship".into(),
                branch: BRANCH.into(),
            }],
            ..quota(2, 2, Some(1800))
        };
        quotas.reported(peer, &counted, now);
        assert_eq!(quotas.stand(&peer, Some(&ship("r1")), now), None);
        assert!(
            quotas
                .stand(&peer, Some(&ship("r2")), now)
                .unwrap()
                .reached()
        );
        quotas.sent(peer, 3, Some(ship("r1")), now);
        assert_eq!(quotas.stand(&peer, None, now).unwrap().used, 2);
    }
}
