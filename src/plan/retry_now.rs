//! Trying a failed step again now, while its run goes on (#2962). A step its timeout cancelled
//! after it made progress runs again in place, from the work its member kept, with twice the
//! timeout its last attempt had: the steps skipped behind it wait again and start as usual
//! once it is done. Only this takes back skipped steps. What a run needs for it, the work each
//! timeout cut short and each step tried again so, is kept with the run's checkpoint, so it
//! outlives a restart of the boss.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::step_clock::TimedOut;
use super::{Plan, StepState, timeout_text};

/// What a step's attempt did before its timeout cancelled it, as its member last reported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutWork {
    /// The member that ran it, which keeps its unfinished work on its task's branch.
    pub peer: String,
    /// Its task's id there: the branch holding that work is named after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<u64>,
    /// The edits its model made.
    #[serde(default)]
    pub edits: u64,
    /// The files those edits changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl CutWork {
    /// Whether it made progress: work its member kept.
    pub fn progressed(&self) -> bool {
        self.edits > 0 || !self.files.is_empty()
    }
}

/// A step tried again now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retried {
    /// The timeout that cancelled its last attempt, in seconds.
    pub cut_at: u64,
    /// The timeout it runs with now, in seconds: twice that, at most 7 days.
    pub timeout: u64,
    /// What that attempt did, which it goes on from.
    pub work: CutWork,
    /// The steps skipped behind it that wait again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taken_back: Vec<String>,
}

/// What a run keeps for trying its failed steps again now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retries {
    /// What each step its timeout cancelled did in its last attempt, by step.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cut: BTreeMap<String, CutWork>,
    /// The steps tried again now, by step.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub retried: BTreeMap<String, Retried>,
}

impl Retries {
    pub fn is_empty(&self) -> bool {
        self.cut.is_empty() && self.retried.is_empty()
    }
}

/// Why a step can't be tried again now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotEligible {
    /// It didn't fail because its timeout cancelled it.
    NotTimedOut,
    /// Its timeout cancelled it before it made any progress: there is no work to go on from.
    NoProgress,
    /// Its run already ended: resume the run instead.
    RunEnded,
}

impl std::fmt::Display for NotEligible {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotTimedOut => {
                "it didn't time out: only a step its timeout cancelled can be tried again now"
            }
            Self::NoProgress => {
                "it made no progress before its timeout cancelled it: there is no kept work to go \
                 on from"
            }
            Self::RunEnded => "its run already ended: resume the run instead",
        })
    }
}

impl std::error::Error for NotEligible {}

/// Whether step `id` of `plan`, in a run still going whose steps are in `states` and that kept
/// `retries`, can be tried again now: the timeout that cancelled it if so, else why not. Only a
/// step that failed because its timeout cancelled it after it made progress can; an
/// availability step never can.
pub fn eligible(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    retries: &Retries,
    id: &str,
) -> Result<TimedOut, NotEligible> {
    let step = plan.steps.iter().find(|step| step.id == id);
    let timed_out = match (step, states.get(id)) {
        (Some(step), Some(StepState::Failed { error, .. })) if step.availability.is_none() => {
            TimedOut::of_error(error)
        }
        _ => None,
    };
    let timed_out = timed_out.ok_or(NotEligible::NotTimedOut)?;
    match retries.cut.get(id) {
        Some(cut) if cut.progressed() => Ok(timed_out),
        _ => Err(NotEligible::NoProgress),
    }
}

/// The steps of `plan` skipped behind step `id`, directly or through others, that wait again
/// once `id` does: each that waits for no other step that failed, was skipped or cancelled.
pub(super) fn taken_back(
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    id: &str,
) -> Vec<String> {
    let mut open: BTreeSet<&str> = BTreeSet::from([id]);
    let mut taken = Vec::new();
    loop {
        let before = taken.len();
        for step in &plan.steps {
            if open.contains(step.id.as_str())
                || !matches!(states.get(&step.id), Some(StepState::Skipped { .. }))
            {
                continue;
            }
            let behind = step.after.iter().any(|dep| open.contains(dep.as_str()));
            let blocked = step.after.iter().any(|dep| {
                !open.contains(dep.as_str())
                    && matches!(
                        states.get(dep),
                        Some(
                            StepState::Failed { .. }
                                | StepState::Skipped { .. }
                                | StepState::Cancelled { .. }
                        )
                    )
            });
            if behind && !blocked {
                open.insert(&step.id);
                taken.push(step.id.clone());
            }
        }
        if taken.len() == before {
            return taken;
        }
    }
}

/// Tries step `id` again now in `states`, if it is eligible (see [`eligible`]): it and the
/// steps skipped behind it wait again. What it is tried again with.
pub(crate) fn retry(
    plan: &Plan,
    states: &mut BTreeMap<String, StepState>,
    retries: &Retries,
    id: &str,
) -> Result<Retried, NotEligible> {
    let timed_out = eligible(plan, states, retries, id)?;
    let taken_back = taken_back(plan, states, id);
    for step in std::iter::once(id).chain(taken_back.iter().map(String::as_str)) {
        states.insert(step.to_owned(), StepState::Waiting);
    }
    Ok(Retried {
        cut_at: timed_out.timeout,
        timeout: timed_out.doubled(),
        work: retries.cut.get(id).cloned().unwrap_or_default(),
        taken_back,
    })
}

impl Retried {
    /// What its card and result say of it.
    pub(super) fn note(&self) -> String {
        format!(
            "tried again now with timeout={}: its timeout={} cut it short after {} edit{}",
            timeout_text(self.timeout),
            timeout_text(self.cut_at),
            self.work.edits,
            if self.work.edits == 1 { "" } else { "s" }
        )
    }

    /// What its task's prompt says of the attempt cut short, to go on from its work.
    pub(super) fn prompt(&self) -> String {
        let branch = match self.work.task_id {
            Some(task) => format!("a branch whose name ends with /{task}-<stamp> (p2p/…/{task}-…)"),
            None => "its task's branch".to_owned(),
        };
        let files = if self.work.files.is_empty() {
            String::new()
        } else {
            format!(" It changed {}.", self.work.files.join(", "))
        };
        let facts = format!(
            "An earlier attempt at this step, on {}, was cancelled by its timeout={} after {} \
             edits.{files} {} kept that unfinished work, committed on {branch} in this \
             repository (its commit's subject ends with \"(unfinished)\").",
            self.work.peer,
            timeout_text(self.cut_at),
            self.work.edits,
            self.work.peer,
        );
        format!(
            "{}\nIf that branch is here, bring its changes into your workspace and go on from \
             them rather than start over; else do the task. You have timeout={} this time.",
            crate::boundary::wrap("the attempt its timeout cut short", &facts),
            timeout_text(self.timeout)
        )
    }
}

type KeepRetries = Arc<dyn Fn(&Retries, &[String]) + Send + Sync>;

/// A step asked to be tried again now, with where its run answers: what it is tried again
/// with, once that is kept, or why not.
pub(super) type Asked = (
    String,
    tokio::sync::oneshot::Sender<Result<Retried, NotEligible>>,
);

/// A plan run's [`Retries`]: its owner asks to try a step again now, its runner does it. Each
/// change is handed to the function [`RunRetries::set_keep`] gave, with the steps it made wait
/// again, if any, so both are kept at once.
#[derive(Clone)]
pub struct RunRetries {
    tx: Arc<tokio::sync::watch::Sender<Retries>>,
    changing: Arc<Mutex<()>>,
    keep: Arc<Mutex<Option<KeepRetries>>>,
    /// The steps asked to be tried again now, not taken yet; none once its run takes no more.
    asks: Arc<Mutex<Option<Vec<Asked>>>>,
}

impl std::fmt::Debug for RunRetries {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunRetries").field(&self.now()).finish()
    }
}

impl Default for RunRetries {
    fn default() -> Self {
        Self::new(Retries::default())
    }
}

impl RunRetries {
    /// A run's retries, as its checkpoint kept them.
    pub fn new(retries: Retries) -> Self {
        Self {
            tx: Arc::new(tokio::sync::watch::Sender::new(retries)),
            changing: Arc::default(),
            keep: Arc::default(),
            asks: Arc::new(Mutex::new(Some(Vec::new()))),
        }
    }

    pub fn now(&self) -> Retries {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<Retries> {
        self.tx.subscribe()
    }

    /// Has `keep` save the retries with the steps a change made wait again, from now on.
    pub fn set_keep(&self, keep: impl Fn(&Retries, &[String]) + Send + Sync + 'static) {
        let _changing = self.changing.lock().unwrap();
        *self.keep.lock().unwrap() = Some(Arc::new(keep));
    }

    /// Asks its run to try step `id` again now: the run does it if the step is eligible then
    /// (see [`eligible`]). Answered once the run took it: what it is tried again with, that
    /// kept, or why not; [`NotEligible::RunEnded`] once the run takes no more asks.
    pub async fn ask(&self, id: &str) -> Result<Retried, NotEligible> {
        let (answer, answered) = tokio::sync::oneshot::channel();
        {
            let mut asks = self.asks.lock().unwrap();
            let Some(asks) = asks.as_mut() else {
                return Err(NotEligible::RunEnded);
            };
            asks.push((id.to_owned(), answer));
        }
        self.tx.send_modify(|_| {});
        answered.await.unwrap_or(Err(NotEligible::RunEnded))
    }

    /// The steps asked to be tried again now, once.
    pub(super) fn take_asks(&self) -> Vec<Asked> {
        self.asks
            .lock()
            .unwrap()
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Its run takes no more asks, if none waits to be taken: true then. Each asked later is
    /// refused, its run having ended.
    pub(super) fn close_if_none_asked(&self) -> bool {
        let mut asks = self.asks.lock().unwrap();
        if asks.as_ref().is_some_and(|asks| !asks.is_empty()) {
            return false;
        }
        *asks = None;
        true
    }

    /// Its run takes no more asks: those not taken yet are refused, its run having ended.
    pub(super) fn close(&self) {
        let left = self.asks.lock().unwrap().take();
        for (_, answer) in left.into_iter().flatten() {
            let _ = answer.send(Err(NotEligible::RunEnded));
        }
    }

    /// Step `id`'s attempt its timeout cancelled did `work`.
    pub(crate) fn cut(&self, id: &str, work: CutWork) {
        self.change(&[], |retries| {
            retries.cut.insert(id.to_owned(), work);
        });
    }

    /// Step `id` is tried again now as `retried` says.
    pub(crate) fn retried(&self, id: &str, retried: Retried) {
        let again: Vec<String> = std::iter::once(id.to_owned())
            .chain(retried.taken_back.iter().cloned())
            .collect();
        self.change(&again, |retries| {
            retries.cut.remove(id);
            retries.retried.insert(id.to_owned(), retried);
        });
    }

    fn change(&self, again: &[String], change: impl FnOnce(&mut Retries)) {
        let _changing = self.changing.lock().unwrap();
        self.tx.send_modify(change);
        let keep = self.keep.lock().unwrap().clone();
        if let Some(keep) = keep {
            keep(&self.now(), again);
        }
    }

    /// Step `id`, tried again now, if it was.
    pub fn of(&self, id: &str) -> Option<Retried> {
        self.tx.borrow().retried.get(id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks `retries` to try step `id` again now, in the background, once the ask waits.
    async fn asking(
        retries: &RunRetries,
        id: &'static str,
    ) -> tokio::task::JoinHandle<Result<Retried, NotEligible>> {
        let asked = retries.clone();
        let task = tokio::spawn(async move { asked.ask(id).await });
        while !retries
            .asks
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|asks| asks.iter().any(|(step, _)| step == id))
        {
            tokio::task::yield_now().await;
        }
        task
    }

    /// Issue #2962: an ask to try a step again now is answered only once its run took it, with
    /// what the run says; the run doesn't stop taking asks while one waits, and one it didn't
    /// take before it stopped, or made after, is refused as its run ended.
    #[tokio::test]
    async fn an_ask_is_answered_by_its_run_or_refused_once_the_run_takes_no_more() {
        let retries = RunRetries::default();
        let first = asking(&retries, "a").await;
        assert!(!retries.close_if_none_asked(), "a waits to be taken");
        let tried = Retried {
            cut_at: 60,
            timeout: 120,
            work: CutWork::default(),
            taken_back: vec!["c".into()],
        };
        let [(step, answer)] = <[Asked; 1]>::try_from(retries.take_asks()).unwrap();
        assert_eq!(step, "a");
        answer.send(Ok(tried.clone())).unwrap();
        assert_eq!(first.await.unwrap(), Ok(tried));

        let left = asking(&retries, "b").await;
        retries.close();
        assert_eq!(left.await.unwrap(), Err(NotEligible::RunEnded));
        assert_eq!(retries.ask("b").await, Err(NotEligible::RunEnded));

        let idle = RunRetries::default();
        assert!(idle.close_if_none_asked());
        assert_eq!(idle.ask("a").await, Err(NotEligible::RunEnded));
        assert!(idle.take_asks().is_empty());
    }
}
