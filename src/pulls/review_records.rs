//! The peer reviews of pull requests an agent remembers across restarts (#4770), in its
//! profile's `peer-reviews.json`: as a boss, those its peers posted for it, so that it asks each
//! once for a head; as a reviewer, those it posted for its peers, so that it knows which review
//! threads are its own and which head it reviewed last. Only a review posted is remembered: one
//! that failed or was refused may be asked for again. A boss also keeps how long each head has
//! waited for a review, which a merge may wait for ([`HeadWait`]).

use std::path::PathBuf;

use anyhow::{Context, Result};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::peer_review::{PostedReview, ReviewAnswer, ReviewOutcome, ReviewerInfo};
use crate::profile::Profile;
use crate::store::{FileLock, write_atomic};

/// The most reviews kept on each side; the oldest go first.
const MAX_KEPT: usize = 500;

/// A review a peer posted on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReviewRecord {
    /// The pull request's address.
    pub pull: String,
    /// The other agent: who reviewed, or who asked for it.
    pub peer: EndpointId,
    /// Its name. Only a boss keeps it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// What the reviewer offered when it was asked. Only a boss keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offer: Option<ReviewerInfo>,
    /// Whether it signs in with the account that opened the pull request. Only a boss keeps it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_author: bool,
    /// Whether it did work of the pull request. Only a boss keeps it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_worker: bool,
    pub answer: ReviewAnswer,
}

impl ReviewRecord {
    /// Whether it says of a review that it was posted.
    pub(crate) fn is_posted(&self) -> bool {
        !matches!(
            self.answer.outcome,
            ReviewOutcome::Refused | ReviewOutcome::Failed
        )
    }

    /// Whether it reviewed `head`.
    pub(crate) fn is_of(&self, head: &str) -> bool {
        (self.answer.head.as_deref()).is_some_and(|of| of.eq_ignore_ascii_case(head))
    }

    /// Whether its peer needs no other ask about `head`. One that only asked GitHub's Copilot for a
    /// review still does once it reviews itself: `asks_copilot` says whether it doesn't.
    pub(crate) fn settles(&self, head: &str, asks_copilot: bool) -> bool {
        let requested = self.answer.outcome == ReviewOutcome::CopilotRequested;
        self.is_of(head) && (asks_copilot || !requested)
    }

    /// Whether it requests changes that may have no review thread, so that nothing else tells of
    /// them. An older agent doesn't say whether each has one.
    pub(crate) fn has_unthreaded(&self) -> bool {
        self.answer.outcome == ReviewOutcome::ChangesRequested && self.answer.unthreaded != Some(0)
    }

    /// Whether its peer itself read all there was to review, not only asked GitHub's Copilot to,
    /// and each change it requests has a review thread: a later review may build on it.
    pub(crate) fn is_whole(&self) -> bool {
        matches!(
            self.answer.outcome,
            ReviewOutcome::Commented | ReviewOutcome::ChangesRequested
        ) && self.answer.unread.is_empty()
            && !self.has_unthreaded()
    }

    /// Whether it is the review of `head` that a merge waits for: a whole one, by an agent that
    /// did none of the work.
    pub(crate) fn reviewed(&self, head: &str) -> bool {
        self.is_of(head) && self.is_whole() && !self.by_worker
    }

    /// The review on GitHub, with the login that posted it.
    pub(crate) fn posted(&self) -> Option<PostedReview> {
        PostedReview::of(&self.pull, self.answer.login.as_deref()?, &self.answer)
    }
}

/// A head's wait for a review, as the boss that asks keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HeadWait {
    /// The pull request's address.
    pub pull: String,
    pub head: String,
    /// When the boss first asked for a review of this head, or looked for a reviewer.
    pub asked_ms: u64,
    /// The first reviewer that took the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<Taken>,
    /// Those asked that may still review it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewers: Vec<String>,
    /// Why none of them can, once `reviewers` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Why the boss went on without a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub went_on: Option<String>,
}

/// Which reviewer took a request, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Taken {
    pub peer: String,
    pub at_ms: u64,
}

impl HeadWait {
    fn is_of(&self, pull: &str, head: &str) -> bool {
        self.pull.eq_ignore_ascii_case(pull) && self.head.eq_ignore_ascii_case(head)
    }

    /// `peer` took the request at `at_ms`; one that took it before stays.
    pub(crate) fn take(&mut self, peer: &str, at_ms: u64) {
        self.taken.get_or_insert_with(|| Taken {
            peer: peer.to_owned(),
            at_ms,
        });
    }
}

/// Which of an agent's records: the reviews it asked for, or those it gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Asked,
    Given,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    asked: Vec<ReviewRecord>,
    #[serde(default)]
    given: Vec<ReviewRecord>,
    /// The last of a pull request is its current head's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    waits: Vec<HeadWait>,
}

impl Saved {
    fn side(&mut self, side: Side) -> &mut Vec<ReviewRecord> {
        match side {
            Side::Asked => &mut self.asked,
            Side::Given => &mut self.given,
        }
    }
}

/// A profile's records (see the module).
#[derive(Debug, Clone)]
pub(crate) struct ReviewRecords {
    path: PathBuf,
}

impl ReviewRecords {
    pub(crate) fn of(profile: &Profile) -> Self {
        Self {
            path: profile.dir.join("peer-reviews.json"),
        }
    }

    fn load(&self) -> Result<Saved> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("reading {}", self.path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(error) => Err(error).with_context(|| format!("reading {}", self.path.display())),
        }
    }

    /// The reviews of the pull request at `pull`, oldest first.
    pub(crate) fn of_pull(&self, side: Side, pull: &str) -> Result<Vec<ReviewRecord>> {
        let mut records = std::mem::take(self.load()?.side(side));
        records.retain(|record| record.pull.eq_ignore_ascii_case(pull));
        Ok(records)
    }

    /// How the current head of the pull request at `pull` waits for a review.
    pub(crate) fn current_wait(&self, pull: &str) -> Result<Option<HeadWait>> {
        let mut waits = self.load()?.waits;
        waits.retain(|wait| wait.pull.eq_ignore_ascii_case(pull));
        Ok(waits.pop())
    }

    /// The wait of `head`, the current one of the pull request at `pull`, after `change`; it
    /// starts at `now_ms` unless it did before.
    pub(crate) fn wait(
        &self,
        pull: &str,
        head: &str,
        now_ms: u64,
        change: impl FnOnce(&mut HeadWait),
    ) -> Result<HeadWait> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let of_pull = |wait: &HeadWait| wait.pull.eq_ignore_ascii_case(pull);
        let last = saved.waits.iter().rposition(of_pull);
        let at = saved.waits.iter().position(|wait| wait.is_of(pull, head));
        let before = at.map(|at| saved.waits.remove(at));
        let mut wait = before.clone().unwrap_or_else(|| HeadWait {
            pull: pull.to_owned(),
            head: head.to_owned(),
            asked_ms: now_ms,
            taken: None,
            reviewers: Vec::new(),
            why: None,
            went_on: None,
        });
        change(&mut wait);
        if at.is_some() && at == last && before.as_ref() == Some(&wait) {
            return Ok(wait);
        }
        saved.waits.push(wait.clone());
        let over = saved.waits.len().saturating_sub(MAX_KEPT);
        saved.waits.drain(..over);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)?;
        Ok(wait)
    }

    /// `peer` took the request to review the pull request at `pull` at `head`, which may no
    /// longer be its current one.
    pub(crate) fn took(&self, pull: &str, head: &str, peer: &str, now_ms: u64) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let wait = saved.waits.iter_mut().find(|wait| wait.is_of(pull, head));
        let Some(wait) = wait.filter(|wait| wait.taken.is_none()) else {
            return Ok(());
        };
        wait.take(peer, now_ms);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)
    }

    /// Remembers `record`, unless it says that no review was posted.
    pub(crate) fn add(&self, side: Side, record: ReviewRecord) -> Result<()> {
        if !record.is_posted() {
            return Ok(());
        }
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let records = saved.side(side);
        if records.contains(&record) {
            return Ok(());
        }
        records.push(record);
        let over = records.len().saturating_sub(MAX_KEPT);
        records.drain(..over);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)
    }
}
