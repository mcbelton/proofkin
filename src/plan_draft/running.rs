//! The drafts that run on this agent for a page, by the id each was asked with (#4403), so a
//! draft can be stopped while its context is gathered or its model writes.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};

/// Whether each running draft was stopped.
type Running = HashMap<String, Arc<watch::Sender<bool>>>;

/// The running drafts.
#[derive(Default)]
pub(crate) struct Drafts {
    running: Arc<Mutex<Running>>,
}

/// The draft was stopped (see [`Drafts::cancel`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stopped;

fn lock(running: &Mutex<Running>) -> MutexGuard<'_, Running> {
    running.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drafts {
    /// Registers draft `id` until what this gives is finished or dropped. None: a draft with
    /// that id runs.
    pub(crate) fn begin(&self, id: &str) -> Option<Draft> {
        let stop = Arc::new(watch::Sender::new(false));
        match lock(&self.running).entry(id.to_owned()) {
            Entry::Occupied(_) => return None,
            Entry::Vacant(free) => free.insert(stop.clone()),
        };
        Some(Draft {
            id: id.to_owned(),
            stop,
            running: self.running.clone(),
        })
    }

    /// Stops draft `id`. False: no such draft runs. After true, [`Draft::finish`] says that it
    /// was stopped.
    pub(crate) fn cancel(&self, id: &str) -> bool {
        let running = lock(&self.running);
        let Some(stop) = running.get(id) else {
            return false;
        };
        stop.send_replace(true);
        true
    }
}

/// A running draft, registered until it is finished or dropped.
pub(crate) struct Draft {
    id: String,
    stop: Arc<watch::Sender<bool>>,
    running: Arc<Mutex<Running>>,
}

impl Draft {
    /// What `work` gives, unless the draft is stopped first: `work` is then dropped, which ends
    /// a model's run. Work of a draft stopped already never starts.
    pub(crate) async fn unless_stopped<T>(
        &self,
        work: impl Future<Output = T>,
    ) -> Result<T, Stopped> {
        let mut stop = self.stop.subscribe();
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => Err(Stopped),
            out = work => Ok(out),
        }
    }

    /// Ends the draft: its id is free, and nothing can stop it any more. Whether it was
    /// stopped before.
    pub(crate) fn finish(&self) -> bool {
        let mut running = lock(&self.running);
        // Its id may be a newer draft's by now.
        if running
            .get(&self.id)
            .is_some_and(|stop| Arc::ptr_eq(stop, &self.stop))
        {
            running.remove(&self.id);
        }
        *self.stop.borrow()
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        self.finish();
    }
}

/// The executor `of`, which starts no more runs once `draft` is stopped (none: nothing stops
/// it). A draft checks an answer and asks again without a pause, so [`Draft::unless_stopped`]
/// around the whole draft alone sees a stop only once the next run has started.
pub(crate) struct Stoppable<'a> {
    pub(crate) of: &'a dyn Executor,
    pub(crate) draft: Option<&'a Draft>,
}

#[async_trait::async_trait]
impl Executor for Stoppable<'_> {
    fn providers(&self) -> Vec<Provider> {
        self.of.providers()
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        let run = self.of.execute(task, ctx);
        match self.draft {
            Some(draft) => draft
                .unless_stopped(run)
                .await
                .unwrap_or_else(|Stopped| Err(anyhow::anyhow!("the draft was stopped"))),
            None => run.await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A draft that finished can't be stopped, and dropping it later doesn't take a newer
    /// draft's same id away. One stopped before it finished says so, and starts no more work.
    #[tokio::test]
    async fn a_finished_drafts_id_is_free_and_a_stopped_one_starts_no_more_work() {
        let drafts = Drafts::default();
        let first = drafts.begin("a").unwrap();
        assert!(drafts.begin("a").is_none());
        assert_eq!(first.unless_stopped(async { 7 }).await, Ok(7));
        assert!(!first.finish());
        assert!(!drafts.cancel("a"));

        let second = drafts.begin("a").unwrap();
        drop(first);
        assert!(drafts.cancel("a"));
        let mut started = false;
        let stopped = second.unless_stopped(async { started = true }).await;
        assert_eq!(stopped, Err(Stopped));
        assert!(!started);
        assert!(second.finish());
        assert!(!drafts.cancel("a"));
    }
}
