//! The peer reviews of pull requests an agent remembers across restarts (#4770), in its
//! profile's `peer-reviews.json`: as a boss, those its peers posted for it, so that it asks each
//! once for a head; as a reviewer, those it posted for its peers, so that it knows which review
//! threads are its own and which head it reviewed last. Only a review posted is remembered: one
//! that failed or was refused may be asked for again. A boss also keeps how long each head has
//! waited for a review, which a merge may wait for ([`HeadWait`]), which agents did work of
//! each pull request ([`ReviewRecords::worked`]), and the reviews it asked for and has no answer
//! of ([`ReviewRecords::asks`]), which may be posted all the same.

use std::path::PathBuf;

use anyhow::{Context, Result};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::peer_review::{PendingReview, PostedReview, ReviewAnswer, ReviewOutcome, ReviewerInfo};
use crate::profile::Profile;
use crate::store::{FileLock, write_atomic};

/// The most reviews kept on each side; the oldest go first.
const MAX_KEPT: usize = 500;

/// The most reviews a boss keeps that may hold a merge (see [`trim`]).
const MAX_HOLDING: usize = 2_000;

/// Ends why the boss went on without a review of a head, for the head an update made of it.
const ONLY_MERGED: &str = " (only its base branch was merged in since)";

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

    /// Whether its peer runs a version that doesn't say when it read only a part of a long diff:
    /// each that does counts the changes it requests without a thread, too.
    pub(crate) fn is_by_old_version(&self) -> bool {
        self.answer.unthreaded.is_none()
    }

    /// Whether its peer itself read all there was to review, not only asked GitHub's Copilot to,
    /// and each change it requests has a review thread: a later review may build on it. Not one
    /// by a version that doesn't say whether it did.
    pub(crate) fn is_whole(&self) -> bool {
        matches!(
            self.answer.outcome,
            ReviewOutcome::Commented | ReviewOutcome::ChangesRequested
        ) && !self.is_by_old_version()
            && self.answer.unread.is_empty()
            && !self.has_unthreaded()
    }

    /// Whether it is the review of `head` that a merge waits for: a whole one, by an agent that
    /// did none of the work.
    pub(crate) fn reviewed(&self, head: &str) -> bool {
        self.is_of(head) && self.is_whole() && !self.by_worker
    }

    /// Whether it may still hold its pull request's merge: by its open threads, or by a change it
    /// requests without one.
    fn may_hold(&self) -> bool {
        self.answer.findings > 0 || self.has_unthreaded()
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

/// The agents that did work of a pull request, as the boss keeps them.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PullWorkers {
    /// The pull request's address.
    pull: String,
    workers: Vec<EndpointId>,
}

/// A review the boss asked for and has no answer of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Asking {
    /// The pull request's address.
    pull: String,
    peer: EndpointId,
    #[serde(flatten)]
    review: PendingReview,
}

impl Asking {
    fn is_of(&self, pull: &str, peer: &EndpointId, head: &str) -> bool {
        self.pull.eq_ignore_ascii_case(pull)
            && self.peer == *peer
            && self.review.head.eq_ignore_ascii_case(head)
    }
}

/// Leaves the newest [`MAX_KEPT`] of `records` that can't hold a merge, and far more of those that
/// may: without one of these, a merge would go on past that review's open threads. Those of a
/// pull request that merged are gone by then ([`ReviewRecords::landed`]).
fn trim(records: &mut Vec<ReviewRecord>) {
    let holding = records.iter().filter(|record| record.may_hold()).count();
    let mut over = [
        (records.len() - holding).saturating_sub(MAX_KEPT),
        holding.saturating_sub(MAX_HOLDING),
    ];
    records.retain(|record| {
        let over = &mut over[usize::from(record.may_hold())];
        let goes = *over > 0;
        *over -= usize::from(goes);
        !goes
    });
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workers: Vec<PullWorkers>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    asking: Vec<Asking>,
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

    /// The reviews of the pull request at `pull` this agent posted for `requester`, oldest first.
    pub(crate) fn given_to(
        &self,
        requester: Option<EndpointId>,
        pull: &str,
    ) -> Result<Vec<ReviewRecord>> {
        let mut records = self.of_pull(Side::Given, pull)?;
        records.retain(|record| Some(record.peer) == requester);
        Ok(records)
    }

    /// How the current head of the pull request at `pull` waits for a review.
    pub(crate) fn current_wait(&self, pull: &str) -> Result<Option<HeadWait>> {
        let mut waits = self.load()?.waits;
        waits.retain(|wait| wait.pull.eq_ignore_ascii_case(pull));
        Ok(waits.pop())
    }

    /// The wait of `head` after `change`, where the caller knew `head` as the current one of the
    /// pull request at `pull` at `known_ms`. It starts at `now_ms` unless it is the current one's
    /// already: a head that comes back after another waits anew. Where another became the current
    /// one since `known_ms`, the caller is late: that one stays so.
    pub(crate) fn wait(
        &self,
        pull: &str,
        head: &str,
        known_ms: u64,
        now_ms: u64,
        change: impl FnOnce(&mut HeadWait),
    ) -> Result<HeadWait> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let of_pull = |wait: &HeadWait| wait.pull.eq_ignore_ascii_case(pull);
        let last = saved.waits.iter().rposition(of_pull);
        let at = saved.waits.iter().position(|wait| wait.is_of(pull, head));
        let late = last.filter(|last| at != Some(*last) && saved.waits[*last].asked_ms > known_ms);
        let before = at
            .filter(|_| at == last || late.is_some())
            .map(|at| saved.waits[at].clone());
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
        if before.as_ref() == Some(&wait) {
            return Ok(wait);
        }
        match (at, late) {
            (Some(at), Some(_)) => saved.waits[at] = wait.clone(),
            (None, Some(last)) => saved.waits.insert(last, wait.clone()),
            (at, None) => {
                if let Some(at) = at {
                    saved.waits.remove(at);
                }
                saved.waits.push(wait.clone());
            }
        }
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

    /// Adds `workers` to the agents that did work of the pull request at `pull`, which no one is
    /// ever taken from: all of them.
    pub(crate) fn worked(&self, pull: &str, workers: &[EndpointId]) -> Result<Vec<EndpointId>> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let at = (saved.workers.iter()).position(|of| of.pull.eq_ignore_ascii_case(pull));
        let before = at.map_or_else(Vec::new, |at| saved.workers[at].workers.clone());
        let mut all = before.clone();
        for worker in workers {
            if !all.contains(worker) {
                all.push(*worker);
            }
        }
        if all.len() == before.len() {
            return Ok(all);
        }
        // The pull requests worked on last are kept.
        if let Some(at) = at {
            saved.workers.remove(at);
        }
        saved.workers.push(PullWorkers {
            pull: pull.to_owned(),
            workers: all.clone(),
        });
        let over = saved.workers.len().saturating_sub(MAX_KEPT);
        saved.workers.drain(..over);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)?;
        Ok(all)
    }

    /// The boss asks `peer` for `review` of the pull request at `pull`, which may be posted
    /// though its answer never comes.
    pub(crate) fn asks(&self, pull: &str, peer: EndpointId, review: PendingReview) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let asking = Asking {
            pull: pull.to_owned(),
            peer,
            review,
        };
        if saved.asking.contains(&asking) {
            return Ok(());
        }
        (saved.asking).retain(|old| !old.is_of(pull, &peer, &asking.review.head));
        saved.asking.push(asking);
        let over = saved.asking.len().saturating_sub(MAX_KEPT);
        saved.asking.drain(..over);
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)
    }

    /// `peer` refused to review the pull request at `pull` at `head`: it posts nothing.
    pub(crate) fn refused(&self, pull: &str, peer: &EndpointId, head: &str) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let before = saved.asking.len();
        saved.asking.retain(|old| !old.is_of(pull, peer, head));
        if saved.asking.len() == before {
            return Ok(());
        }
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)
    }

    /// The reviews of the pull request at `pull` the boss asked for and has no answer of.
    pub(crate) fn pending(&self, pull: &str) -> Result<Vec<PendingReview>> {
        let asking = self.load()?.asking.into_iter();
        Ok(asking
            .filter(|asking| asking.pull.eq_ignore_ascii_case(pull))
            .map(|asking| asking.review)
            .collect())
    }

    /// The pull request at `pull` merged: nothing waits for its reviews any more.
    pub(crate) fn landed(&self, pull: &str) -> Result<()> {
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        let other = |of: &str| !of.eq_ignore_ascii_case(pull);
        saved.asked.retain(|record| other(&record.pull));
        saved.asking.retain(|asking| other(&asking.pull));
        saved.waits.retain(|wait| other(&wait.pull));
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)
    }

    /// Whether the boss went on without a review of the pull request at `pull` at `head`.
    pub(crate) fn went_on(&self, pull: &str, head: &str) -> Result<bool> {
        let waits = self.load()?.waits;
        Ok((waits.iter()).any(|wait| wait.is_of(pull, head) && wait.went_on.is_some()))
    }

    /// The pull request at `pull` got head `to` only because its base branch was merged into
    /// `from`: if the boss went on without a review of `from`, it does without one of `to`.
    pub(crate) fn carry_went_on(
        &self,
        pull: &str,
        from: &str,
        to: &str,
        now_ms: u64,
    ) -> Result<()> {
        let waits = self.load()?.waits;
        // Told again of a head it knows, as after a restart, it takes none as a new one.
        let known = waits.iter().any(|wait| wait.is_of(pull, to));
        let note = (waits.into_iter())
            .find(|wait| wait.is_of(pull, from))
            .and_then(|wait| wait.went_on);
        if let Some(mut note) = note {
            if !note.ends_with(ONLY_MERGED) {
                note.push_str(ONLY_MERGED);
            }
            let known_ms = if known { 0 } else { now_ms };
            self.wait(pull, to, known_ms, now_ms, |wait| {
                wait.went_on.get_or_insert(note);
            })?;
        }
        Ok(())
    }

    /// Remembers `record`, unless it says that no review was posted.
    pub(crate) fn add(&self, side: Side, record: ReviewRecord) -> Result<()> {
        if !record.is_posted() {
            return Ok(());
        }
        let _lock = FileLock::acquire(&self.path)?;
        let mut saved = self.load()?;
        if saved.side(side).contains(&record) {
            return Ok(());
        }
        match side {
            Side::Asked => {
                if let Some(head) = &record.answer.head {
                    (saved.asking).retain(|old| !old.is_of(&record.pull, &record.peer, head));
                }
                saved.asked.push(record);
                trim(&mut saved.asked);
            }
            Side::Given => {
                saved.given.push(record);
                let over = saved.given.len().saturating_sub(MAX_KEPT);
                saved.given.drain(..over);
            }
        }
        write_atomic(&self.path, &serde_json::to_vec_pretty(&saved)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PULL: &str = "https://github.com/acme/app/pull/7";

    fn records(dir: &std::path::Path) -> ReviewRecords {
        ReviewRecords {
            path: dir.join("peer-reviews.json"),
        }
    }

    fn review(pull: &str, head: &str, findings: usize) -> ReviewRecord {
        ReviewRecord {
            pull: pull.into(),
            peer: iroh::SecretKey::from_bytes(&[7; 32]).public(),
            name: "ada".into(),
            offer: None,
            by_worker: false,
            answer: ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                head: Some(head.into()),
                findings,
                unthreaded: Some(0),
                ..ReviewAnswer::default()
            },
        }
    }

    /// Issue #4770: the pull request goes from head a to b and back to a, long after a's limit
    /// passed: a waits anew. Word of b that comes late changes b's wait, not which is current.
    #[test]
    fn a_head_that_comes_back_waits_anew_and_a_late_word_of_an_old_one_changes_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let records = records(dir.path());
        let current = || {
            let wait = records.current_wait(PULL).unwrap().unwrap();
            (wait.head, wait.asked_ms, wait.went_on)
        };
        let went_on = |wait: &mut HeadWait| wait.went_on = Some("no one reviewed it".into());
        records.wait(PULL, "a", 10, 10, went_on).unwrap();
        records.wait(PULL, "b", 20, 20, |_| ()).unwrap();
        assert_eq!(current(), ("b".into(), 20, None));
        records.wait(PULL, "a", 30, 30, |_| ()).unwrap();
        assert_eq!(current(), ("a".into(), 30, None));
        assert!(!records.went_on(PULL, "a").unwrap());

        let late = records.wait(PULL, "b", 25, 40, |wait| wait.take("ada", 40));
        let late = late.unwrap();
        assert_eq!((late.asked_ms, late.taken.unwrap().at_ms), (20, 40));
        assert_eq!(current(), ("a".into(), 30, None));
        records.wait(PULL, "a", 50, 50, |_| ()).unwrap();
        assert_eq!(current(), ("a".into(), 30, None), "it is the same wait");
    }

    /// Issue #4770: the boss forgets the oldest reviews, but not one that may have an open thread,
    /// until its pull request merges: without it, the merge would go on past that thread.
    #[test]
    fn a_review_with_findings_is_kept_until_its_pull_request_merges() {
        let found = review(PULL, "a", 1);
        let mut kept = vec![found.clone()];
        kept.extend((0..=MAX_KEPT).map(|n| review("other", &n.to_string(), 0)));
        trim(&mut kept);
        assert_eq!(kept.len(), MAX_KEPT + 1);
        assert_eq!(kept[0], found);
        assert!(kept[1].is_of("1"), "the oldest without one goes");

        let dir = tempfile::tempdir().unwrap();
        let records = records(dir.path());
        records.add(Side::Asked, found.clone()).unwrap();
        records.add(Side::Asked, review("other", "b", 1)).unwrap();
        assert_eq!(records.of_pull(Side::Asked, PULL).unwrap(), [found]);
        records.landed(PULL).unwrap();
        assert!(records.of_pull(Side::Asked, PULL).unwrap().is_empty());
        assert_eq!(records.of_pull(Side::Asked, "other").unwrap().len(), 1);
    }

    /// Issue #5074: the records keep each finding's rating across a restart, with whether it
    /// crosses a security boundary. Those of an earlier release, which have none, still load, and
    /// so do those with a word of a later one: that finding alone is unrated.
    #[test]
    fn ratings_are_kept_and_records_of_other_releases_still_load() {
        let finding = |severity: &str| {
            serde_json::json!({ "path": "src/a.rs", "line": 3, "rating": {
                "goes_wrong": "Anyone can read the key.",
                "happens_when": "They ask for it by name.",
                "severity": severity,
                "likelihood": "only made on purpose",
                "security": true,
            }})
        };
        let dir = tempfile::tempdir().unwrap();
        let records = records(dir.path());
        let mut rated = review(PULL, "b", 1);
        rated.answer.rated = vec![serde_json::from_value(finding("serious")).unwrap()];
        records.add(Side::Asked, review(PULL, "a", 1)).unwrap();
        records.add(Side::Asked, rated.clone()).unwrap();

        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&records.path).unwrap()).unwrap();
        let old = &saved["asked"][0]["answer"];
        assert!(old.get("rated").is_none(), "as an earlier release: {old}");
        let mut later = saved["asked"][1].clone();
        later["answer"]["rated"] = serde_json::json!([finding("dire"), finding("serious")]);
        saved["asked"].as_array_mut().unwrap().push(later);
        std::fs::write(&records.path, saved.to_string()).unwrap();

        let kept = records.of_pull(Side::Asked, PULL).unwrap();
        assert_eq!(kept[..2], [review(PULL, "a", 1), rated.clone()]);
        let security = |at: usize| {
            let rating = kept[2].answer.rated[at].rating.as_ref();
            rating.map(|rating| rating.security)
        };
        assert_eq!((security(0), security(1)), (None, Some(true)));
    }

    /// Issue #5074: what a reviewer builds its next review on is of that pull request and for that
    /// boss only, after a restart too, and a review that failed adds nothing to it.
    #[test]
    fn a_reviewers_history_is_of_one_pull_request_and_one_requester_without_failed_reviews() {
        let dir = tempfile::tempdir().unwrap();
        let first = review(PULL, "first", 1);
        let mut others = review(PULL, "second", 1);
        others.peer = iroh::SecretKey::from_bytes(&[8; 32]).public();
        let mut failed = review(PULL, "third", 0);
        failed.answer.outcome = ReviewOutcome::Failed;
        let elsewhere = review("https://github.com/acme/app/pull/8", "fourth", 1);
        for record in [&first, &others, &failed, &elsewhere] {
            let kept = records(dir.path()).add(Side::Given, record.clone());
            kept.unwrap();
        }
        let history = |peer| records(dir.path()).given_to(peer, PULL).unwrap();
        assert_eq!(history(Some(first.peer)), [first]);
        assert_eq!(history(Some(others.peer)), [others]);
        assert!(history(None).is_empty());
    }

    /// Issue #4770: a peer's review may open threads before the boss has its answer, or though it
    /// never comes. The boss knows whom it asked, after a restart too, until the answer says that
    /// the review is posted or refused. One that failed may have been posted.
    #[test]
    fn a_review_asked_for_is_known_until_its_answer_also_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let posted = review(PULL, "a", 1);
        let asked = |head: &str| PendingReview {
            login: "ada-gh".into(),
            head: head.into(),
        };
        let pending = || records(dir.path()).pending(PULL).unwrap();
        for head in ["a", "b"] {
            let asks = records(dir.path()).asks(PULL, posted.peer, asked(head));
            asks.unwrap();
        }
        assert_eq!(pending(), [asked("a"), asked("b")]);
        let mut failed = posted.clone();
        failed.answer.outcome = ReviewOutcome::Failed;
        records(dir.path()).add(Side::Asked, failed).unwrap();
        assert_eq!(pending().len(), 2);
        records(dir.path())
            .add(Side::Asked, posted.clone())
            .unwrap();
        assert_eq!(pending(), [asked("b")]);
        let refused = records(dir.path()).refused(PULL, &posted.peer, "b");
        refused.unwrap();
        assert!(pending().is_empty());
    }
}
