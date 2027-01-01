//! The boss's merge queues: with automatic merges and the strict merge queue (see
//! [`crate::profile::PlanMergeQueue`]), ready pull requests merge in turn per repository, in
//! the order they became ready. The queues live in one file per profile
//! (`merge-queue.json`), shared by the profile's running plans: the file's order is the
//! queue's order. Each plan marks its entries seen while it runs; an entry not seen for
//! [`STALE`] was left behind by a boss that stopped, and readers drop it.
//!
//! When two or more ready pull requests are at the front of a repository's queue, a plan
//! tests them together in a [`Batch`] (#1174): the base branch with each merged in, in
//! queue order, on the branch `proofkin/queue/<n>`, where CI runs once. If it passes, they
//! merge in that order with their heads unchanged; if it fails, the batch is [`Split`] to
//! find the pull request that breaks it. A pull request takes its turn alone, as before,
//! when there is no other to test it with, or while CI doesn't run on batch branches (see
//! [`Trigger`]).
//!
//! A queued pull request that waits for anything but CI on its head, such as its agent
//! merging the base branch in and resolving the conflict that brought, steps aside (#3041):
//! the next ones take their turns, and it gets its place back once it is ready again (see
//! [`Waits`]). One whose CI runs on its head after its base branch was merged in keeps its
//! place, and the next ready ones are tested on top of it in a train: a [`Batch`] whose first
//! member is that pull request at the head CI runs on. The train merges once CI passed on it,
//! and its first member passed its own CI at that head and was found ready there.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub use super::owner_merge::MergeAsk;

/// How long an entry stays without its plan marking it seen.
pub const STALE: Duration = Duration::from_secs(5 * 60);

/// How often a plan with queued pull requests reads the queues again.
pub const POLL: Duration = Duration::from_secs(1);

/// The branches batches are tested on: `proofkin/queue/<n>`.
pub const BATCH_BRANCHES: &str = "proofkin/queue/";

/// How long what a plan found about a repository's workflow triggers holds: then a plan
/// checks again, so a trigger added meanwhile starts batches.
pub const TRIGGER_FOR: Duration = Duration::from_secs(10 * 60);

/// How long the others wait for a plan that checks a repository's workflow triggers.
const CHECKING_FOR: Duration = Duration::from_secs(2 * 60);

/// How long the queues keep the pull request found to break a batch or train (see [`Broke`]).
const BROKE_FOR: Duration = Duration::from_secs(60 * 60);

/// What a card says of a pull request that waits for CI on its head.
pub(super) const WAITS_FOR_CI: &str = "waiting for CI on its head";

/// What a queued pull request waits for besides its turn (#3041), as its plan last saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Waits {
    /// Its base branch merged in, by its agent, which may resolve a conflict in a round, or by
    /// its repository's host. It steps aside meanwhile.
    Update,
    /// CI on its head, or a worker's review of it (#4770), after its base branch was merged in.
    /// It keeps its place, and the next ready ones may be tested on top of it in a train.
    Ci,
    /// Something else, such as a round of its agent's: it steps aside meanwhile.
    Other,
}

/// A ready pull request waiting for its turn to merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The repository's queue: its host and owner/repo, in lowercase.
    pub repo: String,
    /// The repository as people read it (owner/repo).
    pub slug: String,
    pub number: u64,
    pub url: String,
    /// The plan run (or, for a run without an ID, the plan's own token) and its step.
    pub run: String,
    pub step: String,
    /// When its plan last marked it seen (milliseconds since the Unix epoch).
    pub seen: u64,
    /// The ready head and its branch: with both, it may be tested in a batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// It takes its turn alone: the boss checks it, brings it up to date and merges it by
    /// itself, as with a batch size of 1.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone: bool,
    /// It is alone only for the turn it took alone (see [`Turn::Alone`]): once that turn
    /// passes to one before it, it may be tested with others again (#3041).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone_turn: bool,
    /// Held while its repository's main is failing (#1879), while a release merges its version
    /// bump (#4743), or while it waits for a worker's review (#4770): it keeps its place, and
    /// the pull requests after it take their turns, until it is released.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// What it waits for besides its turn, if anything (#3041); see [`Waits`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waits: Option<Waits>,
    /// What its plan says about who merges it (#4620), which the boss asks again before it
    /// merges it in a batch. None is an entry of an older release, which takes its turn alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<MergeAsk>,
    /// The folder of the automatic release whose version it bumps (#4742): the boss merges it
    /// only while its owner lets it release that folder's repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}

impl Entry {
    /// An entry for pull request `number` of `slug` on `host`, seen now.
    pub fn new(host: &str, slug: &str, number: u64, url: &str, run: &str, step: &str) -> Self {
        Self {
            repo: repo_key(host, slug),
            slug: slug.to_owned(),
            number,
            url: url.to_owned(),
            run: run.to_owned(),
            step: step.to_owned(),
            seen: now_ms(),
            head: None,
            branch: None,
            alone: false,
            alone_turn: false,
            held: false,
            waits: None,
            asks: Some(MergeAsk::default()),
            release: None,
        }
    }

    /// The entry with its ready head and branch, so it may be tested in a batch.
    pub fn with_head(mut self, head: &str, branch: &str) -> Self {
        self.head = Some(head.to_owned());
        self.branch = Some(branch.to_owned());
        self
    }

    /// The entry, held or not (see [`Entry::held`]).
    pub fn with_held(mut self, held: bool) -> Self {
        self.held = held;
        self
    }

    /// The entry, with what its plan says about who merges it (see [`Entry::asks`]).
    pub fn with_asks(mut self, asks: MergeAsk) -> Self {
        self.asks = Some(asks);
        self
    }

    /// The entry of the version bump of `folder`'s automatic release (see [`Entry::release`]).
    pub fn with_release(mut self, folder: &str) -> Self {
        self.release = Some(folder.to_owned());
        self
    }

    fn is(&self, run: &str, step: &str) -> bool {
        self.run == run && self.step == step
    }

    /// Whether it is in line for its turn: not held (see [`Entry::held`]), nor
    /// stepped aside while it waits for anything but CI on its head (#3041). The others go
    /// before those that aren't.
    pub fn in_line(&self) -> bool {
        !self.held && !matches!(self.waits, Some(Waits::Update | Waits::Other))
    }

    fn has_head(&self) -> bool {
        self.head.is_some() && self.branch.is_some() && self.asks.is_some()
    }

    /// Whether the boss merges it only by its owner's Merge anyway (#4620), which may end before
    /// the merge: only its own plan sees that, so it is never tested in a batch.
    fn by_anyway(&self) -> bool {
        self.asks.as_ref().is_some_and(|asks| asks.anyway)
    }

    fn batchable(&self) -> bool {
        self.has_head() && !self.alone && !self.by_anyway() && self.waits.is_none()
    }

    fn member(&self) -> Member {
        Member {
            run: self.run.clone(),
            step: self.step.clone(),
            number: self.number,
            url: self.url.clone(),
            head: self.head.clone().unwrap_or_default(),
            branch: self.branch.clone().unwrap_or_default(),
            asks: self.asks.clone(),
            release: self.release.clone(),
        }
    }
}

/// A pull request in a [`Batch`], at the head it was tested with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub run: String,
    pub step: String,
    pub number: u64,
    pub url: String,
    pub head: String,
    pub branch: String,
    /// What its plan says about who merges it (see [`Entry::asks`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<MergeAsk>,
    /// As its [`Entry::release`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
}

impl Member {
    pub fn is(&self, run: &str, step: &str) -> bool {
        self.run == run && self.step == step
    }
}

/// Where a [`Batch`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// The boss merges each member into the batch's branch.
    Building,
    /// CI runs on the batch's branch.
    Testing,
    /// CI passed on it: the boss merges the members in order.
    Merging,
}

/// Ready pull requests of one repository tested together: the base branch with each merged
/// in, in queue order, on the branch `proofkin/queue/<n>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub repo: String,
    pub slug: String,
    /// Its number, in its branch's name.
    pub n: u64,
    /// The plan run that builds, tests and merges it.
    pub run: String,
    /// In queue order, which is the order they merge in.
    pub members: Vec<Member>,
    /// How many of its members merged so far, from the first.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub merged: usize,
    pub stage: Stage,
    /// Since when it is in its stage, and when its plan last marked it seen (milliseconds
    /// since the Unix epoch).
    pub since: u64,
    pub seen: u64,
    /// It is a train (#3041): its first member is the queue's first, whose CI runs on its head
    /// after its base branch was merged in, tested at that head. The train merges once CI
    /// passed on it and its first member is ready at that head.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub train: bool,
    /// CI passed on the train: it waits for its first member's CI to pass too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub passed: bool,
}

impl Batch {
    /// The branch CI runs on: `proofkin/queue/<n>`.
    pub fn branch(&self) -> String {
        format!("{BATCH_BRANCHES}{}", self.n)
    }

    /// Its members that didn't merge yet, in order.
    pub fn unmerged(&self) -> &[Member] {
        self.members.get(self.merged..).unwrap_or_default()
    }

    fn has(&self, run: &str, step: &str) -> bool {
        self.members.iter().any(|member| member.is(run, step))
    }

    fn is(&self, other: &Batch) -> bool {
        self.repo == other.repo && self.n == other.n
    }
}

/// What a batch did with a member, for the member's plan to take (see [`take_outcome`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub run: String,
    pub step: String,
    /// The repository's queue: its host and owner/repo, in lowercase (#1894). Empty in an
    /// outcome kept from before, which was on GitHub.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// The pull request, at the head the batch tested, and its ID on its host.
    pub slug: String,
    pub number: u64,
    pub url: String,
    pub head: String,
    pub id: String,
    pub done: Done,
    pub seen: u64,
}

impl Outcome {
    fn new(batch: &Batch, member: &Member, id: &str, done: Done, now: u64) -> Self {
        Self {
            run: member.run.clone(),
            step: member.step.clone(),
            repo: batch.repo.clone(),
            slug: batch.slug.clone(),
            number: member.number,
            url: member.url.clone(),
            head: member.head.clone(),
            id: id.to_owned(),
            done,
            seen: now,
        }
    }
}

impl Outcome {
    fn is(&self, run: &str, step: &str, head: &str) -> bool {
        self.run == run && self.step == step && self.head == head
    }
}

/// What a batch did with a member's pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Done {
    /// The boss merged it.
    Merged,
    /// Someone else merged it first.
    MergedByOther,
    /// The boss left the merge to its owner, and says why.
    Left(String),
}

/// The members of a repository's batch that failed CI, still under suspicion: the next
/// batches test `size` of them at a time (halves, then each alone) to find the one that
/// breaks it. It ends once each merged, or one left the queue without merging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Split {
    pub repo: String,
    /// Their plan runs and steps, in queue order.
    pub suspects: Vec<(String, String)>,
    pub size: usize,
    /// The batch that failed: its number, and whether it was a train (#3041).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub n: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub train: bool,
}

/// The pull request found to break a batch or train that failed CI (#3041): a suspect of its
/// [`Split`] that failed its own CI and left the queue for its agent to fix it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Broke {
    pub repo: String,
    pub slug: String,
    /// The batch that failed, and whether it was a train.
    pub n: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub train: bool,
    /// The pull request, and its plan run and step.
    pub number: u64,
    pub url: String,
    pub run: String,
    pub step: String,
    /// When it was found (milliseconds since the Unix epoch).
    pub at: u64,
}

/// What a plan found about whether CI runs on a repository's batch branches (see
/// [`Trigger`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    pub repo: String,
    /// A plan is checking it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checking: bool,
    /// Why CI doesn't run on them, and what to add; empty when it does.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub missing: String,
    /// When (milliseconds since the Unix epoch).
    pub at: u64,
}

/// A ready pull request the boss added to GitHub's merge queue, or is about to, and the head it
/// added (#4620): its plan takes it out once a setting keeps its merge with its owner, though a
/// batch added it, this agent restarted or its run was resumed since. It is kept until GitHub says
/// that the pull request left the queue, merged or closed, however long that takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnGithub {
    pub run: String,
    pub step: String,
    /// The repository's queue: its host and owner/repo, in lowercase.
    pub repo: String,
    pub slug: String,
    pub number: u64,
    pub url: String,
    pub head: String,
    /// When (milliseconds since the Unix epoch).
    pub at: u64,
}

/// The profile's merge queues.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Queues {
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub batches: Vec<Batch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<Outcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<Split>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked: Vec<Checked>,
    /// The pull requests found to break batches lately, newest last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub broke: Vec<Broke>,
    /// The pull requests the boss added to GitHub's merge queue, until it finds them out of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_github: Vec<OnGithub>,
    /// How many batches the profile's plans made: the next one's number follows.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub batches_made: u64,
}

fn is_zero<T: Default + PartialEq>(n: &T) -> bool {
    *n == T::default()
}

/// Whether CI runs on a repository's batch branches (`proofkin/queue/**`), as far as the
/// boss knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// No plan checked lately.
    Unknown,
    /// A plan is checking.
    Checking,
    Covered,
    /// It doesn't: why, and what to add. Its pull requests merge one at a time meanwhile.
    Missing(String),
}

/// What a queued pull request does now (see [`turn`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Turn {
    /// It waits: another goes first, a batch it isn't in is tested, or it stepped aside.
    Wait,
    /// It is first, with none to test it with: it goes alone, and stays alone.
    Alone,
    /// A batch it is in is tested: its plan waits for the batch's [`Outcome`].
    InBatch,
    /// A batch could be tested, once the boss knows whether CI runs on batch branches: the
    /// caller checks, and records what it found with [`set_trigger`].
    CheckTrigger,
    /// The caller made this batch: it builds, tests and merges it.
    Lead(Batch),
}

/// How a batch ended (see [`end_batch`]); empty when it was given up. Its merged members
/// left their queue as they merged (see [`batch_merged`]).
#[derive(Debug, Default)]
pub struct BatchEnd {
    /// A member left to its owner: its pull request ID, and why.
    pub left: Option<(Member, String, String)>,
    /// CI failed on the batch: it is split to find the member that breaks it.
    pub failed: bool,
    /// Members that take their turn alone from now on.
    pub alone: Vec<Member>,
}

/// What a batch did with a pull request whose step ended, for the step's plan (see
/// [`Queues::ended`], #1878).
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Ended {
    /// Nothing for the plan to record.
    #[default]
    Nothing,
    /// A batch merged it: its outcome, taken, for the plan to record the merge.
    Merged(Box<Outcome>),
    /// A batch merges it now: it says what it did once the repository's host answers, which may
    /// be after the step's agent saw the merge and the step ended.
    Merging,
}

/// The queue key of a repository.
pub fn repo_key(host: &str, slug: &str) -> String {
    format!("{host}/{slug}").to_ascii_lowercase()
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, millis)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Whether `at` is less than `duration` before `now` (milliseconds since the Unix epoch).
fn within(at: u64, now: u64, duration: Duration) -> bool {
    now.saturating_sub(at) < millis(duration)
}

fn fresh(seen: u64, now: u64) -> bool {
    within(seen, now, STALE)
}

/// The queues, without stale entries, batches and outcomes.
pub fn read_all(path: &Path) -> Queues {
    let mut queues: Queues = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    queues.drop_stale(now_ms());
    queues
}

/// The queued pull requests in order, without stale entries.
pub fn read(path: &Path) -> Vec<Entry> {
    read_all(path).entries
}

/// Changes the queues under their lock, dropping stale entries first; returns them after,
/// with what `change` returned.
pub fn update_all<T>(path: &Path, change: impl FnOnce(&mut Queues) -> T) -> Result<(Queues, T)> {
    let _lock = crate::store::FileLock::acquire(path)?;
    let mut queues = read_all(path);
    let before = serde_json::to_vec_pretty(&queues)?;
    let changed = change(&mut queues);
    let text = serde_json::to_vec_pretty(&queues)?;
    if text != before {
        crate::store::write_atomic(path, &text)
            .with_context(|| format!("writing the merge queue ({})", path.display()))?;
    }
    Ok((queues, changed))
}

/// Changes the queued pull requests under the queues' lock, dropping stale entries first;
/// returns them after.
pub fn update(path: &Path, change: impl FnOnce(&mut Vec<Entry>)) -> Result<Vec<Entry>> {
    update_all(path, |queues| change(&mut queues.entries)).map(|(queues, ())| queues.entries)
}

/// Puts `entry` at the end of its repository's queue, or, if its step is queued already,
/// keeps its place and updates it (see [`Queues::join`]).
pub fn join(path: &Path, entry: Entry) -> Result<Vec<Entry>> {
    update_all(path, |queues| queues.join(entry)).map(|(queues, ())| queues.entries)
}

/// Takes the steps' pull requests out of the queues.
pub fn leave(path: &Path, run: &str, steps: &[&str]) -> Result<Vec<Entry>> {
    update_all(path, |queues| queues.leave(run, steps)).map(|(queues, ())| queues.entries)
}

/// Takes the step's pull request out of its queue once it merged (see [`Queues::merged`]).
pub fn merged(path: &Path, run: &str, step: &str) -> Result<Queues> {
    update_all(path, |queues| queues.merged(run, step)).map(|(queues, ())| queues)
}

/// Marks the run's steps' entries seen now, so no reader drops them.
pub fn mark_seen(path: &Path, run: &str, steps: &[&str]) -> Result<Vec<Entry>> {
    let now = now_ms();
    update_all(path, |queues| queues.mark_seen(run, steps, now)).map(|(queues, ())| queues.entries)
}

/// Whether the step's pull request is the first in its repository's queue.
pub fn is_first(entries: &[Entry], run: &str, step: &str) -> bool {
    entries
        .iter()
        .find(|entry| entry.is(run, step))
        .is_some_and(|me| {
            entries
                .iter()
                .find(|entry| entry.repo == me.repo)
                .is_some_and(|first| first.is(run, step))
        })
}

/// The step's place in its repository's queue, in words: "2nd in the merge queue for
/// acme/app, after #5". Pull requests ahead of it that are held or stepped aside don't count:
/// it goes before them (see [`Entry::in_line`]).
pub fn place(entries: &[Entry], run: &str, step: &str) -> Option<String> {
    let me = entries.iter().find(|entry| entry.is(run, step))?;
    let queue: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.repo == me.repo && (e.in_line() || e.is(run, step)))
        .collect();
    let index = queue.iter().position(|entry| entry.is(run, step))?;
    let mut text = format!("{} in the merge queue for {}", ordinal(index + 1), me.slug);
    if let Some(previous) = index.checked_sub(1).map(|i| queue[i]) {
        text += &format!(", after #{}", previous.number);
    }
    Some(text)
}

/// The places of a run's queued pull requests, by step, or their batches.
pub fn places_for_run(path: &Path, run: &str) -> Vec<(String, String)> {
    let queues = read_all(path);
    let now = now_ms();
    queues
        .entries
        .iter()
        .filter(|entry| entry.run == run)
        .filter_map(|entry| Some((entry.step.clone(), queues.shown(run, &entry.step, now)?)))
        .collect()
}

/// The step's batch in words, as its card shows it: "in batch 2 of 3 with #1159 and #1170
/// · CI on the batch, 4 min so far". A train's in [`train_words`].
pub fn batch_words(batch: &Batch, run: &str, step: &str, now: u64) -> Option<String> {
    if batch.train {
        return train_words(batch, run, step, WAITS_FOR_CI, now);
    }
    let index = batch
        .members
        .iter()
        .position(|member| member.is(run, step))?;
    let others: Vec<&Member> = batch
        .members
        .iter()
        .filter(|member| !member.is(run, step))
        .collect();
    let doing = match batch.stage {
        Stage::Building => "the boss is building the batch".to_owned(),
        Stage::Testing => ci_so_far("batch", batch, now),
        Stage::Merging => "CI passed on the batch; the boss merges it in order".to_owned(),
    };
    Some(format!(
        "in batch {} of {} with {} · {doing}",
        index + 1,
        batch.members.len(),
        numbers(&others)
    ))
}

/// The step's train in words (#3041), as its card shows it: its branch, its place in it, and
/// what it waits for, such as "in train proofkin/queue/4 for acme/app, 2nd of 3, on top of #5:
/// waiting for CI on the train, 4 min so far, and for #5's own CI; then it merges right after
/// #5 with no CI run of its own". `own` is what the train's first waits for itself, such as
/// "waiting for CI on its head".
pub fn train_words(batch: &Batch, run: &str, step: &str, own: &str, now: u64) -> Option<String> {
    let index = batch
        .members
        .iter()
        .position(|member| member.is(run, step))?;
    let place = format!(
        "in train {} for {}, {} of {}",
        batch.branch(),
        batch.slug,
        ordinal(index + 1),
        batch.members.len()
    );
    let first = batch.members.first()?.number;
    let ci = ci_so_far("train", batch, now);
    if index == 0 {
        let doing = match (batch.stage, batch.passed) {
            (Stage::Building, _) => format!("{own}; the boss is building the train"),
            (Stage::Testing, false) => format!("{own}; {ci}"),
            (Stage::Testing, true) => format!("{own}; CI passed on the train"),
            (Stage::Merging, _) => {
                "CI passed on it and on the train; the boss merges them in order".to_owned()
            }
        };
        let after: Vec<&Member> = batch.members.iter().skip(1).collect();
        return Some(if after.is_empty() {
            format!("{place}: {doing}")
        } else {
            format!(
                "{place}, with {} tested on top of it: {doing}",
                numbers(&after)
            )
        });
    }
    let before: Vec<&Member> = batch.members.iter().take(index).collect();
    let then = format!(
        "then it merges right after #{} with no CI run of its own",
        batch.members[index - 1].number
    );
    let doing = match (batch.stage, batch.passed) {
        (Stage::Building, _) => "the boss is building the train".to_owned(),
        (Stage::Testing, false) => format!("waiting for {ci}, and for #{first}'s own CI; {then}"),
        (Stage::Testing, true) => {
            format!("CI passed on the train; waiting for #{first}'s own CI, {then}")
        }
        (Stage::Merging, _) => {
            format!("CI passed on the train and on #{first}; the boss merges it in order")
        }
    };
    Some(format!("{place}, on top of {}: {doing}", numbers(&before)))
}

/// How long CI has run on the batch or train (`what`): "CI on the batch, 4 min so far".
fn ci_so_far(what: &str, batch: &Batch, now: u64) -> String {
    match now.saturating_sub(batch.since) / 60_000 {
        0 => format!("CI on the {what}, under a minute so far"),
        minutes => format!("CI on the {what}, {minutes} min so far"),
    }
}

/// What the card of the pull request found to break a batch or train says (#3041): "it broke
/// train proofkin/queue/4 for acme/app: it left the merge queue for its CI-fix round, and joins
/// it again at the end once ready".
pub fn broke_words(broke: &Broke) -> String {
    let what = if broke.train { "train" } else { "batch" };
    format!(
        "it broke {what} {BATCH_BRANCHES}{} for {}: it left the merge queue for its CI-fix \
         round, and joins it again at the end once ready",
        broke.n, broke.slug
    )
}

/// The members' numbers in words: "#5, #9 and #7".
fn numbers(members: &[&Member]) -> String {
    let numbers: Vec<String> = members
        .iter()
        .map(|member| format!("#{}", member.number))
        .collect();
    match numbers.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// Whose turn it is in the step's repository (see [`Turn`]), for a batch of up to `size`
/// pull requests; it makes the batch, or marks the step alone, when that is its turn. Any
/// plan with a pull request in the repository's queue may make a batch of those at its
/// front.
pub fn turn(path: &Path, run: &str, step: &str, size: usize) -> Result<(Queues, Turn)> {
    let now = now_ms();
    update_all(path, |queues| queues.turn(run, step, size, now))
}

/// Records what a plan found about whether CI runs on the batch branches of `repo` (its
/// queue key): `missing` says why it doesn't, and what to add.
pub fn set_trigger(path: &Path, repo: &str, missing: Option<String>) -> Result<Queues> {
    let now = now_ms();
    update_all(path, |queues| {
        queues.checked.retain(|checked| checked.repo != repo);
        queues.checked.push(Checked {
            repo: repo.to_owned(),
            checking: false,
            missing: missing.unwrap_or_default(),
            at: now,
        });
    })
    .map(|(queues, ())| queues)
}

/// Marks the batch seen and in `stage` (since now, when that changes), with what its lead
/// found: a train's first member at the head CI runs on, and whether CI passed on the train.
/// `Err` says why it can't go on: it ended, or a member that didn't merge yet left its queue or
/// has another head, or the first of a train waits for more than CI on its head.
pub fn keep_batch(
    path: &Path,
    batch: &Batch,
    stage: Stage,
) -> Result<std::result::Result<Batch, String>> {
    let now = now_ms();
    update_all(path, |queues| queues.keep_batch(batch, stage, now)).map(|(_, kept)| kept)
}

/// Whether the first member of the train `batch` is ready at the head the train tested (#3041):
/// its plan found it ready there, as it joined again at that head, and it waits for nothing
/// else.
pub fn train_first_ready(path: &Path, batch: &Batch) -> bool {
    let Some(first) = batch.members.first().filter(|_| batch.train) else {
        return false;
    };
    read_all(path)
        .entry(&first.run, &first.step)
        .is_some_and(|entry| {
            entry.waits.is_none() && entry.in_line() && entry.head.as_ref() == Some(&first.head)
        })
}

/// Records that the batch's `member` merged (or was merged by someone else, see [`Done`]):
/// it leaves its queue with an outcome for its plan, which records the merge.
pub fn batch_merged(
    path: &Path,
    batch: &Batch,
    member: &Member,
    id: &str,
    done: Done,
) -> Result<()> {
    let now = now_ms();
    update_all(path, |queues| {
        queues.batch_merged(batch, member, id, done, now);
    })
    .map(|_| ())
}

/// Ends a batch (see [`BatchEnd`]): a member left to its owner leaves its queue with an
/// outcome for its plan; a failed batch is split.
pub fn end_batch(path: &Path, batch: &Batch, end: &BatchEnd) -> Result<Queues> {
    let now = now_ms();
    update_all(path, |queues| queues.end_batch(batch, end, now)).map(|(queues, ())| queues)
}

/// Takes what a batch did with the step's pull request at `head`, if it did.
pub fn take_outcome(path: &Path, run: &str, step: &str, head: &str) -> Result<Option<Outcome>> {
    update_all(path, |queues| queues.take_outcome(run, step, head)).map(|(_, outcome)| outcome)
}

impl Queues {
    /// The step's entry, if its pull request is queued.
    pub fn entry(&self, run: &str, step: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.is(run, step))
    }

    /// Puts `entry` at the end of its repository's queue, or, if its step is queued
    /// already, keeps its place and updates it; an entry that takes its turn alone stays
    /// alone.
    pub fn join(&mut self, entry: Entry) {
        match self
            .entries
            .iter_mut()
            .find(|queued| queued.is(&entry.run, &entry.step))
        {
            Some(queued) => {
                let (alone, alone_turn) = (queued.alone, queued.alone_turn);
                *queued = entry;
                queued.alone_turn = if queued.alone {
                    queued.alone_turn
                } else {
                    alone_turn
                };
                queued.alone |= alone;
            }
            None => self.entries.push(entry),
        }
    }

    /// Records that the boss added a step's pull request to GitHub's merge queue.
    pub fn added_to_github(&mut self, added: OnGithub) {
        self.on_github
            .retain(|on| !(on.run == added.run && on.step == added.step));
        self.on_github.push(added);
    }

    /// The step's pull request in GitHub's merge queue, if the boss added it there.
    pub fn on_github(&self, run: &str, step: &str) -> Option<&OnGithub> {
        self.on_github
            .iter()
            .find(|on| on.run == run && on.step == step)
    }

    /// Records that the step's pull request is no longer in GitHub's merge queue at `head`.
    pub fn left_github(&mut self, run: &str, step: &str, head: &str) {
        self.on_github
            .retain(|on| !(on.run == run && on.step == step && on.head == head));
    }

    /// Records that the step's pull request merged or closed, which ended the step: none of its
    /// heads is in GitHub's merge queue.
    pub fn ended_on_github(&mut self, run: &str, step: &str) {
        self.on_github
            .retain(|on| !(on.run == run && on.step == step));
    }

    /// Gives pull request `number` of the repository `repo` (its key), which `step` of `run` took
    /// over from another run, to that step where the boss added it to GitHub's merge queue for the
    /// other run.
    pub fn adopt_on_github(&mut self, repo: &str, number: u64, run: &str, step: &str) {
        for on in &mut self.on_github {
            if on.repo == repo && on.number == number {
                run.clone_into(&mut on.run);
                step.clone_into(&mut on.step);
            }
        }
    }

    /// Takes the steps' pull requests out of their queues.
    pub fn leave(&mut self, run: &str, steps: &[&str]) {
        self.entries
            .retain(|entry| !(entry.run == run && steps.contains(&entry.step.as_str())));
    }

    /// Records what the step's pull request waits for besides its turn (see [`Waits`]).
    pub fn set_waits(&mut self, run: &str, step: &str, waits: Option<Waits>) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.is(run, step)) {
            entry.waits = waits;
        }
    }

    /// The step's pull request lost the turn it took alone to one before it in its queue
    /// (#3041): unless something else made it go alone, it may be tested with others again,
    /// such as in a train behind the one that took its place back.
    pub fn turn_lost(&mut self, run: &str, step: &str) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.is(run, step) && entry.alone_turn)
        {
            entry.alone = false;
            entry.alone_turn = false;
        }
    }

    /// Takes the step's pull request out of its queue for its agent to fix its failing CI at
    /// `now`. One under suspicion of breaking a batch or train that failed is the one that
    /// breaks it (#3041): the queues name it for a while (see [`Broke`]), and its split ends.
    pub fn leave_for_fix(&mut self, run: &str, step: &str, now: u64) {
        if let Some(entry) = self.entry(run, step)
            && let Some(split) = self.splits.iter().find(|split| {
                split.repo == entry.repo
                    && split.suspects.iter().any(|(r, s)| r == run && s == step)
            })
        {
            let broke = Broke {
                repo: entry.repo.clone(),
                slug: entry.slug.clone(),
                n: split.n,
                train: split.train,
                number: entry.number,
                url: entry.url.clone(),
                run: run.to_owned(),
                step: step.to_owned(),
                at: now,
            };
            self.broke.retain(|old| old.repo != broke.repo);
            self.broke.push(broke);
        }
        self.leave(run, &[step]);
    }

    /// The pull request found lately to break a batch or train of `repo` (its queue key).
    pub fn broke(&self, repo: &str) -> Option<&Broke> {
        self.broke.iter().rev().find(|broke| broke.repo == repo)
    }

    /// The batch or train the step's pull request was found lately to break, if it was.
    pub fn broke_by(&self, run: &str, step: &str) -> Option<&Broke> {
        self.broke
            .iter()
            .rev()
            .find(|broke| broke.run == run && broke.step == step)
    }

    /// Takes the step's pull request out of its queue once it merged. In a split batch, it
    /// is cleared, and the others under suspicion are tested in halves again.
    pub fn merged(&mut self, run: &str, step: &str) {
        self.leave(run, &[step]);
        for split in &mut self.splits {
            let before = split.suspects.len();
            split.suspects.retain(|(r, s)| !(r == run && s == step));
            if split.suspects.len() != before {
                split.size = split.suspects.len().div_ceil(2).max(1);
            }
        }
        self.splits.retain(|split| !split.suspects.is_empty());
    }

    /// Marks the run's steps' entries seen at `now`, so no reader drops them.
    pub fn mark_seen(&mut self, run: &str, steps: &[&str], now: u64) {
        for entry in self
            .entries
            .iter_mut()
            .filter(|entry| entry.run == run && steps.contains(&entry.step.as_str()))
        {
            entry.seen = now;
        }
    }

    /// Takes what a batch did with the step's pull request at `head`, if it did.
    pub fn take_outcome(&mut self, run: &str, step: &str, head: &str) -> Option<Outcome> {
        let index = self
            .outcomes
            .iter()
            .position(|outcome| outcome.is(run, step, head))?;
        Some(self.outcomes.remove(index))
    }

    /// What a batch did with the pull request of the run's step `step`, which ended (#1878):
    /// its merge, taken for the plan to record, or that a batch merges it now. A batch merges
    /// its members in order, each only while it is still queued, so no other merges once its
    /// step ended and left its queue.
    pub fn ended(&mut self, run: &str, step: &str) -> Ended {
        let merged = self.outcomes.iter().position(|outcome| {
            outcome.run == run && outcome.step == step && outcome.done == Done::Merged
        });
        if let Some(at) = merged {
            return Ended::Merged(Box::new(self.outcomes.remove(at)));
        }
        let merging = self.batches.iter().any(|batch| {
            batch.stage == Stage::Merging
                && batch
                    .unmerged()
                    .first()
                    .is_some_and(|member| member.is(run, step))
        });
        if merging {
            Ended::Merging
        } else {
            Ended::Nothing
        }
    }

    /// Whether a batch has an outcome for the step's pull request at `head`.
    pub fn has_outcome(&self, run: &str, step: &str, head: &str) -> bool {
        self.outcomes
            .iter()
            .any(|outcome| outcome.is(run, step, head))
    }

    /// Whether the step's pull request still has its turn alone in its repository's queue
    /// (#3042): it is queued and waits for nothing else, no batch is tested there, and only
    /// pull requests that are held or stepped aside are before it (#3041).
    pub fn has_turn(&self, run: &str, step: &str) -> bool {
        let Some(me) = self
            .entry(run, step)
            .filter(|me| me.in_line() && me.waits.is_none())
        else {
            return false;
        };
        !self.batches.iter().any(|batch| batch.repo == me.repo)
            && self
                .entries
                .iter()
                .filter(|entry| entry.repo == me.repo)
                .take_while(|entry| !entry.is(run, step))
                .all(|entry| !entry.in_line())
    }

    /// The batch the step's pull request is in, if it is.
    pub fn batch_of(&self, run: &str, step: &str) -> Option<&Batch> {
        self.batches.iter().find(|batch| batch.has(run, step))
    }

    /// The step's batch, or else its place in its queue, in words (see [`batch_words`] and
    /// [`place`]).
    pub fn shown(&self, run: &str, step: &str, now: u64) -> Option<String> {
        self.batch_of(run, step)
            .and_then(|batch| batch_words(batch, run, step, now))
            .or_else(|| place(&self.entries, run, step))
    }

    /// Whether CI runs on the batch branches of `repo` (its queue key), as far as the boss
    /// knows.
    pub fn trigger(&self, repo: &str) -> Trigger {
        match self.checked.iter().find(|checked| checked.repo == repo) {
            None => Trigger::Unknown,
            Some(checked) if checked.checking => Trigger::Checking,
            Some(checked) if checked.missing.is_empty() => Trigger::Covered,
            Some(checked) => Trigger::Missing(checked.missing.clone()),
        }
    }

    fn drop_stale(&mut self, now: u64) {
        self.entries.retain(|entry| fresh(entry.seen, now));
        self.batches.retain(|batch| fresh(batch.seen, now));
        self.outcomes.retain(|outcome| fresh(outcome.seen, now));
        self.broke.retain(|broke| within(broke.at, now, BROKE_FOR));
        self.checked.retain(|checked| {
            let holds = if checked.checking {
                CHECKING_FOR
            } else {
                TRIGGER_FOR
            };
            within(checked.at, now, holds)
        });
        // A suspect that left its queue without merging was the one that broke its batch.
        let entries = &self.entries;
        self.splits.retain(|split| {
            split
                .suspects
                .iter()
                .all(|(run, step)| entries.iter().any(|entry| entry.is(run, step)))
        });
    }

    fn turn(&mut self, run: &str, step: &str, size: usize, now: u64) -> Turn {
        let Some((repo, slug)) = self
            .entry(run, step)
            .filter(|me| me.in_line())
            .map(|me| (me.repo.clone(), me.slug.clone()))
        else {
            return Turn::Wait;
        };
        if let Some(batch) = self.batches.iter().find(|batch| batch.repo == repo) {
            return if batch.has(run, step) {
                Turn::InBatch
            } else {
                Turn::Wait
            };
        }
        let limit = self
            .splits
            .iter()
            .find(|split| split.repo == repo)
            .map_or(size, |split| split.size.min(size));
        // One in line behind another lost the turn it took alone (#3041), even if no attempt
        // of its is left to find out: it may be tested with others again.
        let first = self
            .entries
            .iter()
            .position(|entry| entry.repo == repo && entry.in_line());
        for (index, entry) in self.entries.iter_mut().enumerate() {
            if entry.repo == repo && entry.in_line() && entry.alone_turn && Some(index) != first {
                entry.alone = false;
                entry.alone_turn = false;
            }
        }
        // Held pull requests keep their places, and the others go before them (#1879); so do
        // those that stepped aside (#3041).
        let line: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|entry| entry.repo == repo && entry.in_line())
            .collect();
        // While CI runs on the first's head after its base was merged in, the next ready ones
        // are tested on top of it in a train (#3041). One that goes alone for another reason
        // than its turn doesn't lead a train.
        let train = line.first().is_some_and(|first| {
            first.waits == Some(Waits::Ci)
                && first.has_head()
                && !first.by_anyway()
                && (!first.alone || first.alone_turn)
        });
        let members: Vec<Member> = if train {
            line.iter()
                .take(1)
                .chain(line.iter().skip(1).take_while(|entry| entry.batchable()))
                .take(limit)
                .map(|entry| entry.member())
                .collect()
        } else {
            line.iter()
                .take_while(|entry| entry.batchable())
                .take(limit)
                .map(|entry| entry.member())
                .collect()
        };
        if members.len() >= 2 {
            match self.trigger(&repo) {
                Trigger::Covered => {
                    self.batches_made += 1;
                    let batch = Batch {
                        repo,
                        slug,
                        n: self.batches_made,
                        run: run.to_owned(),
                        members,
                        merged: 0,
                        stage: Stage::Building,
                        since: now,
                        seen: now,
                        train,
                        passed: false,
                    };
                    self.batches.push(batch.clone());
                    return Turn::Lead(batch);
                }
                Trigger::Checking => return Turn::Wait,
                Trigger::Unknown => {
                    self.checked.push(Checked {
                        repo,
                        checking: true,
                        missing: String::new(),
                        at: now,
                    });
                    return Turn::CheckTrigger;
                }
                Trigger::Missing(_) => {}
            }
        }
        // The first goes alone once it is ready; until then, the others wait behind it.
        match self
            .entries
            .iter_mut()
            .find(|entry| entry.repo == repo && entry.in_line())
        {
            Some(first) if first.is(run, step) && first.waits.is_none() => {
                if !first.alone {
                    first.alone = true;
                    first.alone_turn = true;
                }
                Turn::Alone
            }
            _ => Turn::Wait,
        }
    }

    fn keep_batch(
        &mut self,
        batch: &Batch,
        stage: Stage,
        now: u64,
    ) -> std::result::Result<Batch, String> {
        let entries = &self.entries;
        let Some(kept) = self.batches.iter_mut().find(|kept| kept.is(batch)) else {
            return Err("it left the merge queue".to_owned());
        };
        // What its lead found: a train's first at the head CI runs on, and CI passed on it.
        if kept.train
            && let (Some(first), Some(found)) = (kept.members.first_mut(), batch.members.first())
        {
            first.head.clone_from(&found.head);
        }
        kept.passed |= batch.passed;
        // One before its members, held or stepped aside as it was made, is back in line: it has
        // its place back, before them (#3041).
        let last = kept
            .unmerged()
            .iter()
            .filter_map(|member| entries.iter().position(|e| e.is(&member.run, &member.step)))
            .max();
        if let Some(back) = last.and_then(|last| {
            entries[..last]
                .iter()
                .filter(|entry| entry.repo == kept.repo && entry.in_line())
                .find(|entry| !kept.has(&entry.run, &entry.step))
        }) {
            return Err(format!("#{} is back in line before it", back.number));
        }
        for (index, member) in kept.members.iter().enumerate().skip(kept.merged) {
            let entry = entries.iter().find(|e| e.is(&member.run, &member.step));
            // A train's first is tested at the head CI runs on; it may merge once it is ready
            // there, and waits for nothing else.
            let first = kept.train && index == 0;
            let ci = entry.is_some_and(|entry| entry.waits == Some(Waits::Ci));
            match entry {
                Some(entry) if entry.held => {
                    return Err(format!("#{} is held", member.number));
                }
                Some(_) if first && ci && stage != Stage::Merging => {}
                Some(_) if first && ci => {
                    return Err(format!("#{} waits for CI on its head", member.number));
                }
                Some(entry) if first && entry.waits.is_some() => {
                    return Err(format!(
                        "#{} waits for more than CI on its head",
                        member.number
                    ));
                }
                // The others were ready as they joined it, and wait for nothing but their turn.
                Some(entry) if entry.waits.is_some() => {
                    return Err(format!("#{} is no longer ready", member.number));
                }
                Some(entry) if entry.head.as_deref() == Some(member.head.as_str()) => {}
                Some(_) => return Err(format!("#{} has a new head", member.number)),
                None => return Err(format!("#{} left the merge queue", member.number)),
            }
        }
        kept.seen = now;
        if kept.stage != stage {
            kept.stage = stage;
            kept.since = now;
        }
        Ok(kept.clone())
    }

    fn batch_merged(&mut self, batch: &Batch, member: &Member, id: &str, done: Done, now: u64) {
        self.merged(&member.run, &member.step);
        self.outcomes
            .push(Outcome::new(batch, member, id, done, now));
        if let Some(kept) = self.batches.iter_mut().find(|kept| kept.is(batch))
            && let Some(index) = kept
                .members
                .iter()
                .position(|m| m.is(&member.run, &member.step))
        {
            kept.merged = kept.merged.max(index + 1);
            kept.seen = now;
        }
    }

    fn end_batch(&mut self, batch: &Batch, end: &BatchEnd, now: u64) {
        self.batches.retain(|kept| !kept.is(batch));
        if let Some((member, id, note)) = &end.left {
            self.leave(&member.run, &[member.step.as_str()]);
            let done = Done::Left(note.clone());
            self.outcomes
                .push(Outcome::new(batch, member, id, done, now));
        }
        if end.failed {
            self.splits.retain(|split| split.repo != batch.repo);
            self.splits.push(Split {
                repo: batch.repo.clone(),
                suspects: batch
                    .members
                    .iter()
                    .map(|member| (member.run.clone(), member.step.clone()))
                    .collect(),
                size: batch.members.len().div_ceil(2),
                n: batch.n,
                train: batch.train,
            });
        }
        for member in &end.alone {
            if let Some(entry) = self
                .entries
                .iter_mut()
                .find(|entry| entry.is(&member.run, &member.step))
            {
                entry.alone = true;
                entry.alone_turn = false;
            }
        }
    }
}

pub(crate) fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slug: &str, number: u64, run: &str, step: &str) -> Entry {
        Entry::new("github.com", slug, number, "", run, step)
    }

    #[test]
    fn pull_requests_queue_per_repository_in_the_order_they_joined() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        join(&path, entry("acme/app", 5, "r1", "a")).unwrap();
        join(&path, entry("acme/other", 9, "r2", "b")).unwrap();
        let entries = join(&path, entry("Acme/App", 7, "r2", "c")).unwrap();
        assert!(is_first(&entries, "r1", "a"));
        assert!(is_first(&entries, "r2", "b"));
        assert!(!is_first(&entries, "r2", "c"));
        assert_eq!(
            place(&entries, "r2", "c").as_deref(),
            Some("2nd in the merge queue for Acme/App, after #5")
        );
        assert_eq!(
            place(&entries, "r2", "b").as_deref(),
            Some("1st in the merge queue for acme/other")
        );
        // Joining again keeps the place; leaving and joining again goes to the end.
        let entries = join(&path, entry("acme/app", 5, "r1", "a")).unwrap();
        assert!(is_first(&entries, "r1", "a"));
        leave(&path, "r1", &["a"]).unwrap();
        let entries = join(&path, entry("acme/app", 5, "r1", "a")).unwrap();
        assert!(is_first(&entries, "r2", "c"));
        assert_eq!(
            place(&entries, "r1", "a").as_deref(),
            Some("2nd in the merge queue for acme/app, after #7")
        );
        assert_eq!(
            places_for_run(&path, "r2"),
            vec![
                (
                    "b".to_owned(),
                    "1st in the merge queue for acme/other".to_owned()
                ),
                (
                    "c".to_owned(),
                    "1st in the merge queue for Acme/App".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn an_entry_its_boss_stopped_marking_seen_leaves_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let mut old = entry("acme/app", 5, "r1", "a");
        old.seen = now_ms() - u64::try_from(STALE.as_millis()).unwrap() - 1;
        update(&path, |entries| entries.push(old)).unwrap();
        let entries = join(&path, entry("acme/app", 7, "r2", "b")).unwrap();
        assert!(is_first(&entries, "r2", "b"));
        assert_eq!(read(&path).len(), 1);
        assert_eq!(ordinal(11), "11th");
        assert_eq!(ordinal(22), "22nd");
        assert_eq!(ordinal(103), "103rd");
    }

    const APP: &str = "github.com/acme/app";

    /// Pull request `number` of acme/app, ready at a head of its own.
    fn ready(number: u64, step: &str) -> Entry {
        let url = format!("https://github.com/acme/app/pull/{number}");
        Entry::new("github.com", "acme/app", number, &url, "r1", step)
            .with_head(&format!("{number:040}"), &format!("p2p/{step}"))
    }

    fn numbers(batch: &Batch) -> Vec<u64> {
        batch.members.iter().map(|member| member.number).collect()
    }

    /// #5, #9 and #7 ready with their heads, then #11 from a boss that doesn't batch; CI
    /// runs on the repository's batch branches.
    fn four_queued(path: &Path) {
        for (number, step) in [(5, "a"), (9, "b"), (7, "c")] {
            join(path, ready(number, step)).unwrap();
        }
        join(path, entry("acme/app", 11, "r1", "d")).unwrap();
        set_trigger(path, APP, None).unwrap();
    }

    fn led(path: &Path, step: &str, size: usize) -> Batch {
        match turn(path, "r1", step, size).unwrap().1 {
            Turn::Lead(batch) => batch,
            other => panic!("{step} made no batch: {other:?}"),
        }
    }

    #[test]
    fn a_batch_takes_up_to_the_batch_size_from_the_front_of_its_queue() {
        let sizes: [(usize, Vec<u64>); 3] = [(1, vec![]), (2, vec![5, 9]), (4, vec![5, 9, 7])];
        for (size, batched) in sizes {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("merge-queue.json");
            four_queued(&path);
            if batched.is_empty() {
                // A batch of 1 is no batch: the first goes alone, and stays alone.
                assert_eq!(turn(&path, "r1", "c", size).unwrap().1, Turn::Wait);
                let (queues, first) = turn(&path, "r1", "a", size).unwrap();
                assert_eq!(first, Turn::Alone);
                assert!(queues.entries[0].alone);
                let entries = join(&path, ready(5, "a")).unwrap();
                assert!(entries[0].alone, "joining again keeps it alone");
                assert!(read_all(&path).batches.is_empty());
                continue;
            }
            // Any plan with a pull request in the queue makes the batch at its front.
            let batch = led(&path, "c", size);
            assert_eq!(numbers(&batch), batched, "size {size}");
            assert_eq!(batch.branch(), "proofkin/queue/1");
            assert_eq!(batch.stage, Stage::Building);
            // One batch at a time per repository.
            let again = turn(&path, "r1", "c", size).unwrap().1;
            let inside = batched.contains(&7);
            assert_eq!(again, if inside { Turn::InBatch } else { Turn::Wait });
            assert_eq!(turn(&path, "r1", "d", size).unwrap().1, Turn::Wait);
        }
    }

    #[test]
    fn without_ci_on_batch_branches_the_queue_goes_one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        for (number, step) in [(5, "a"), (9, "b"), (7, "c")] {
            join(&path, ready(number, step)).unwrap();
        }
        // Until the boss knows whether CI runs on batch branches, nothing goes: one plan
        // checks, and the others wait for what it finds.
        assert_eq!(read_all(&path).trigger(APP), Trigger::Unknown);
        assert_eq!(turn(&path, "r1", "c", 4).unwrap().1, Turn::CheckTrigger);
        assert_eq!(read_all(&path).trigger(APP), Trigger::Checking);
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::Wait);
        assert_eq!(turn(&path, "r1", "b", 4).unwrap().1, Turn::Wait);
        let why = "CI doesn't run on proofkin/queue/** branches";
        set_trigger(&path, APP, Some(why.to_owned())).unwrap();
        assert_eq!(read_all(&path).trigger(APP), Trigger::Missing(why.into()));
        assert_eq!(turn(&path, "r1", "c", 4).unwrap().1, Turn::Wait);
        let (queues, first) = turn(&path, "r1", "a", 4).unwrap();
        assert_eq!(first, Turn::Alone);
        assert!(queues.batches.is_empty());
        assert_eq!(queues.batches_made, 0);
        // What the boss found holds for a while; then a plan checks again.
        update_all(&path, |queues| {
            queues.checked[0].at -= millis(TRIGGER_FOR);
        })
        .unwrap();
        assert_eq!(read_all(&path).trigger(APP), Trigger::Unknown);
        // Once the first goes alone, the next ones batch behind it, after it merged.
        set_trigger(&path, APP, None).unwrap();
        assert_eq!(turn(&path, "r1", "c", 4).unwrap().1, Turn::Wait);
        update_all(&path, |queues| queues.merged("r1", "a")).unwrap();
        assert_eq!(numbers(&led(&path, "c", 4)), [9, 7]);
    }

    #[test]
    fn a_failed_batch_is_split_in_halves_then_single_pull_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        for (number, step) in [(5, "a"), (9, "b"), (7, "c"), (3, "d")] {
            join(&path, ready(number, step)).unwrap();
        }
        set_trigger(&path, APP, None).unwrap();
        let first = led(&path, "c", 4);
        assert_eq!(numbers(&first), [5, 9, 7, 3]);
        let failed = BatchEnd {
            failed: true,
            ..BatchEnd::default()
        };
        let queues = end_batch(&path, &first, &failed).unwrap();
        assert_eq!(queues.entries.len(), 4, "a failed batch keeps their places");
        assert_eq!(queues.splits[0].size, 2);
        // Its first half passes and merges in order: each plan finds its outcome.
        let half = led(&path, "c", 4);
        assert_eq!((numbers(&half), half.n), (vec![5, 9], 2));
        let half = keep_batch(&path, &half, Stage::Merging).unwrap().unwrap();
        for member in &half.members {
            let id = format!("PR_{}", member.number);
            batch_merged(&path, &half, member, &id, Done::Merged).unwrap();
        }
        let merged = read_all(&path).batches[0].clone();
        assert_eq!((merged.merged, merged.unmerged()), (2, &[][..]));
        let queues = end_batch(&path, &half, &BatchEnd::default()).unwrap();
        assert_eq!(
            queues.entries.iter().map(|e| e.number).collect::<Vec<_>>(),
            [7, 3]
        );
        assert_eq!(queues.splits[0].size, 1);
        let head = format!("{:040}", 5);
        let outcome = take_outcome(&path, "r1", "a", &head).unwrap().unwrap();
        assert_eq!((outcome.id.as_str(), outcome.done), ("PR_5", Done::Merged));
        assert_eq!(take_outcome(&path, "r1", "a", &head).unwrap(), None);
        // Then each of the other half alone: #7 first, while #3 waits.
        assert_eq!(turn(&path, "r1", "d", 4).unwrap().1, Turn::Wait);
        assert_eq!(turn(&path, "r1", "c", 4).unwrap().1, Turn::Alone);
        // #7 breaks it: it leaves for its CI-fix round, and the others batch again.
        leave(&path, "r1", &["c"]).unwrap();
        join(&path, ready(13, "e")).unwrap();
        assert!(read_all(&path).splits.is_empty());
        assert_eq!(numbers(&led(&path, "d", 4)), [3, 13]);
    }

    #[test]
    fn a_batch_stops_when_a_member_that_did_not_merge_yet_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        four_queued(&path);
        let batch = led(&path, "a", 4);
        let tested = keep_batch(&path, &batch, Stage::Testing).unwrap().unwrap();
        assert_eq!(tested.stage, Stage::Testing);
        // A member merged: only the others must stay as they were tested.
        batch_merged(&path, &tested, &tested.members[0], "PR_5", Done::Merged).unwrap();
        assert!(keep_batch(&path, &tested, Stage::Merging).unwrap().is_ok());
        join(&path, ready(9, "b").with_head(&"f".repeat(40), "p2p/b")).unwrap();
        assert_eq!(
            keep_batch(&path, &tested, Stage::Merging).unwrap(),
            Err("#9 has a new head".to_owned())
        );
        leave(&path, "r1", &["c"]).unwrap();
        join(&path, ready(9, "b")).unwrap();
        assert_eq!(
            keep_batch(&path, &tested, Stage::Merging).unwrap(),
            Err("#7 left the merge queue".to_owned())
        );
        // A member left to its owner gets its note; the others stay queued.
        let left = (tested.members[1].clone(), "PR_9".into(), "refused".into());
        let end = BatchEnd {
            left: Some(left),
            alone: vec![tested.members[2].clone()],
            ..BatchEnd::default()
        };
        let queues = end_batch(&path, &tested, &end).unwrap();
        assert_eq!(
            keep_batch(&path, &tested, Stage::Merging).unwrap(),
            Err("it left the merge queue".to_owned())
        );
        assert_eq!(
            queues.entries.iter().map(|e| e.number).collect::<Vec<_>>(),
            [11]
        );
        let head = format!("{:040}", 9);
        let outcome = take_outcome(&path, "r1", "b", &head).unwrap().unwrap();
        assert_eq!(outcome.done, Done::Left("refused".into()));
    }

    /// Issue #1878: GitHub's merge ends a step, so a step whose pull request its batch merges
    /// may end before the batch says so. Its plan finds that the batch merges it, then takes
    /// the merge, once, when the batch says so. A step whose pull request the batch doesn't
    /// merge now has nothing to wait for: a batch merges in order, each only while queued.
    #[test]
    fn a_step_that_ends_while_its_batch_merges_it_gets_the_merge_once_the_batch_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        four_queued(&path);
        let batch = led(&path, "a", 2);
        let ended = |step: &str| {
            update_all(&path, |queues| queues.ended("r1", step))
                .unwrap()
                .1
        };
        // While the batch is built and tested, it merges none of them.
        assert_eq!(ended("a"), Ended::Nothing);
        let merging = keep_batch(&path, &batch, Stage::Merging).unwrap().unwrap();
        // It merges #5 first, then #9.
        assert_eq!(ended("a"), Ended::Merging);
        assert_eq!(ended("b"), Ended::Nothing);
        batch_merged(&path, &merging, &merging.members[0], "PR_5", Done::Merged).unwrap();
        let Ended::Merged(outcome) = ended("a") else {
            panic!("the batch merged #5");
        };
        assert_eq!((outcome.number, outcome.id.as_str()), (5, "PR_5"));
        assert_eq!(ended("a"), Ended::Nothing, "its merge is taken once");
        assert_eq!(ended("b"), Ended::Merging);
    }

    fn set_waits(path: &Path, step: &str, waits: Option<Waits>) {
        update_all(path, |queues| queues.set_waits("r1", step, waits)).unwrap();
    }

    /// Issue #3041: the first steps aside while its base is merged in, and the next one takes
    /// its turn; once CI runs on its update, it has its place back, and the one that took its
    /// turn may be tested with others again.
    #[test]
    fn a_pull_request_waiting_for_more_than_ci_steps_aside_and_gets_its_place_back_once_ready() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        join(&path, ready(5, "a")).unwrap();
        join(&path, ready(9, "b")).unwrap();
        set_trigger(&path, APP, Some("no trigger".into())).unwrap();
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::Alone);
        // Behind main: its agent merges main in, and resolves a conflict.
        set_waits(&path, "a", Some(Waits::Update));
        let queues = read_all(&path);
        assert!(!queues.has_turn("r1", "a"), "#5 stepped aside");
        assert!(queues.has_turn("r1", "b"), "#5 stepped aside");
        assert_eq!(
            place(&queues.entries, "r1", "b").as_deref(),
            Some("1st in the merge queue for acme/app")
        );
        assert_eq!(turn(&path, "r1", "b", 4).unwrap().1, Turn::Alone);
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::Wait);
        // CI runs on its merge: its place is back, and #9 lost its turn alone.
        set_waits(&path, "a", Some(Waits::Ci));
        let queues = read_all(&path);
        assert!(!queues.has_turn("r1", "b"));
        assert_eq!(
            place(&queues.entries, "r1", "b").as_deref(),
            Some("2nd in the merge queue for acme/app, after #5")
        );
        update_all(&path, |queues| queues.turn_lost("r1", "b")).unwrap();
        assert!(!read_all(&path).entry("r1", "b").unwrap().alone);
        assert_eq!(turn(&path, "r1", "b", 4).unwrap().1, Turn::Wait);
        // Ready at its new head: it goes, still alone.
        join(&path, ready(5, "a").with_head(&"e".repeat(40), "p2p/a")).unwrap();
        let (queues, first) = turn(&path, "r1", "a", 4).unwrap();
        assert_eq!(first, Turn::Alone);
        assert_eq!(queues.entries[0].waits, None);
        assert!(queues.entries[0].alone);
        // One that goes alone for another reason than its turn stays alone.
        let end = BatchEnd {
            alone: vec![queues.entries[1].member()],
            ..BatchEnd::default()
        };
        let batch = Batch {
            repo: APP.into(),
            slug: "acme/app".into(),
            n: 0,
            run: "r1".into(),
            members: Vec::new(),
            merged: 0,
            stage: Stage::Building,
            since: 0,
            seen: 0,
            train: false,
            passed: false,
        };
        end_batch(&path, &batch, &end).unwrap();
        update_all(&path, |queues| queues.turn_lost("r1", "b")).unwrap();
        assert!(read_all(&path).entry("r1", "b").unwrap().alone);
    }

    /// Issue #3041: while CI runs on the first's update, the next ready ones are tested on top
    /// of it in a train, at the head CI runs on. It merges once its first is ready at that
    /// head, and stops if its first gets another head or waits for more than CI.
    #[test]
    fn the_next_ready_ones_ride_a_train_behind_a_first_whose_ci_runs_on_its_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        for (number, step) in [(5, "a"), (9, "b"), (7, "c")] {
            join(&path, ready(number, step)).unwrap();
        }
        set_trigger(&path, APP, None).unwrap();
        assert_eq!(turn(&path, "r1", "a", 1).unwrap().1, Turn::Alone);
        set_waits(&path, "a", Some(Waits::Ci));
        let mut train = led(&path, "c", 4);
        assert!(train.train);
        assert_eq!(numbers(&train), [5, 9, 7]);
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::InBatch);
        // Its lead tests #5 at the head CI runs on now.
        let tested = "f".repeat(40);
        train.members[0].head.clone_from(&tested);
        let kept = keep_batch(&path, &train, Stage::Testing).unwrap().unwrap();
        assert_eq!(kept.members[0].head, tested);
        train.passed = true;
        assert!(keep_batch(&path, &train, Stage::Testing).unwrap().is_ok());
        assert!(read_all(&path).batches[0].passed);
        assert!(!train_first_ready(&path, &train), "#5's CI still runs");
        assert_eq!(
            keep_batch(&path, &train, Stage::Merging).unwrap(),
            Err("#5 waits for CI on its head".to_owned())
        );
        // Ready at the head the train tested: it merges first.
        join(&path, ready(5, "a").with_head(&tested, "p2p/a")).unwrap();
        assert!(train_first_ready(&path, &train));
        assert!(keep_batch(&path, &train, Stage::Merging).unwrap().is_ok());
        // One after it that is no longer ready stops it too.
        set_waits(&path, "b", Some(Waits::Other));
        assert_eq!(
            keep_batch(&path, &train, Stage::Merging).unwrap(),
            Err("#9 is no longer ready".to_owned())
        );
        set_waits(&path, "b", None);
        assert!(keep_batch(&path, &train, Stage::Merging).unwrap().is_ok());
        // Ready at another head, or waiting for more than CI: the train stops.
        join(&path, ready(5, "a").with_head(&"e".repeat(40), "p2p/a")).unwrap();
        assert!(!train_first_ready(&path, &train));
        assert_eq!(
            keep_batch(&path, &train, Stage::Merging).unwrap(),
            Err("#5 has a new head".to_owned())
        );
        set_waits(&path, "a", Some(Waits::Other));
        assert_eq!(
            keep_batch(&path, &train, Stage::Testing).unwrap(),
            Err("#5 waits for more than CI on its head".to_owned())
        );
    }

    /// Issue #4620: the queues keep that a pull request is in GitHub's merge queue for as long as
    /// GitHub doesn't say that it left, also for the run that takes it over from a stopped one.
    #[test]
    fn a_pull_request_in_githubs_merge_queue_is_kept_until_it_ends_and_follows_a_resumed_run() {
        let mut queues = Queues::default();
        let long_ago = now_ms() - 30 * 24 * 60 * 60 * 1000;
        for (number, step) in [(5, "a"), (9, "b")] {
            queues.added_to_github(OnGithub {
                run: "stopped".into(),
                step: step.into(),
                repo: APP.into(),
                slug: "acme/app".into(),
                number,
                url: format!("https://github.com/acme/app/pull/{number}"),
                head: "h".into(),
                at: long_ago,
            });
        }
        queues.drop_stale(now_ms());
        queues.adopt_on_github(APP, 5, "resumed", "ship");
        assert!(queues.on_github("stopped", "a").is_none());
        assert_eq!(queues.on_github("resumed", "ship").unwrap().number, 5);
        assert_eq!(queues.on_github("stopped", "b").unwrap().number, 9);
        queues.ended_on_github("resumed", "ship");
        assert!(queues.on_github("resumed", "ship").is_none());
        assert_eq!(queues.on_github.len(), 1);
    }

    /// Issue #4620: one the boss merges only by its owner's Merge anyway takes its turn alone,
    /// and leads no train, as only its own plan sees that the click ended.
    #[test]
    fn a_merge_anyway_is_never_tested_or_merged_in_a_batch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let anyway = |entry: Entry| {
            entry.with_asks(MergeAsk {
                anyway: true,
                ..MergeAsk::default()
            })
        };
        join(&path, anyway(ready(5, "a"))).unwrap();
        for (number, step) in [(9, "b"), (7, "c")] {
            join(&path, ready(number, step)).unwrap();
        }
        set_trigger(&path, APP, None).unwrap();
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::Alone);
        set_waits(&path, "a", Some(Waits::Ci));
        assert_eq!(turn(&path, "r1", "b", 4).unwrap().1, Turn::Wait, "no train");
        leave(&path, "r1", &["a"]).unwrap();
        // One behind the others ends their batch.
        join(&path, anyway(ready(11, "d"))).unwrap();
        assert_eq!(numbers(&led(&path, "b", 4)), [9, 7]);
    }

    /// Issue #3041: a train that fails CI is split as a batch is; the pull request that leaves
    /// for its CI-fix round while under suspicion is named as the one that breaks it, and the
    /// others are tested together again.
    #[test]
    fn a_failing_train_is_split_and_the_pull_request_that_breaks_it_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        for (number, step) in [(5, "a"), (9, "b"), (7, "c"), (3, "d")] {
            join(&path, ready(number, step)).unwrap();
        }
        set_trigger(&path, APP, None).unwrap();
        assert_eq!(turn(&path, "r1", "a", 1).unwrap().1, Turn::Alone);
        set_waits(&path, "a", Some(Waits::Ci));
        let train = led(&path, "b", 4);
        assert_eq!(numbers(&train), [5, 9, 7, 3]);
        let failed = BatchEnd {
            failed: true,
            ..BatchEnd::default()
        };
        let queues = end_batch(&path, &train, &failed).unwrap();
        assert_eq!(queues.entries.len(), 4, "a failed train keeps their places");
        let split = &queues.splits[0];
        assert_eq!((split.size, split.n, split.train), (2, train.n, true));
        // Its first half, while #5's CI still runs on its update.
        let half = led(&path, "b", 4);
        assert!(half.train);
        assert_eq!(numbers(&half), [5, 9]);
        end_batch(&path, &half, &BatchEnd::default()).unwrap();
        // One that wasn't in the train names nothing when it leaves to fix its CI.
        join(&path, ready(13, "e")).unwrap();
        update_all(&path, |queues| queues.leave_for_fix("r1", "e", now_ms())).unwrap();
        assert_eq!(read_all(&path).broke(APP), None);
        // #5's own CI fails: it leaves for its fix round, named as the one that broke the train.
        update_all(&path, |queues| queues.leave_for_fix("r1", "a", now_ms())).unwrap();
        let queues = read_all(&path);
        let broke = queues.broke(APP).unwrap();
        assert_eq!((broke.number, broke.n, broke.train), (5, train.n, true));
        assert!(queues.splits.is_empty());
        let batch = led(&path, "d", 4);
        assert!(!batch.train);
        assert_eq!(numbers(&batch), [9, 7, 3]);
    }

    /// Issue #3041: one that stepped aside and is back in line has its place back from those
    /// that went on meanwhile. One that took its turn alone and is behind it again may ride
    /// its train, even when no attempt of its own is left to find out it lost its turn; a
    /// batch made behind it stops.
    #[test]
    fn one_back_in_line_takes_its_place_back_from_the_turn_or_batch_that_went_on_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        for (number, step) in [(5, "a"), (9, "b"), (7, "c")] {
            join(&path, ready(number, step)).unwrap();
        }
        set_trigger(&path, APP, None).unwrap();
        assert_eq!(turn(&path, "r1", "a", 1).unwrap().1, Turn::Alone);
        set_waits(&path, "a", Some(Waits::Update));
        assert_eq!(turn(&path, "r1", "b", 1).unwrap().1, Turn::Alone);
        // #9's attempt found it behind main, and its update ended it; ready again, it is back.
        set_waits(&path, "b", Some(Waits::Update));
        set_waits(&path, "b", None);
        set_waits(&path, "a", Some(Waits::Ci));
        let train = led(&path, "c", 4);
        assert!(train.train);
        assert_eq!(numbers(&train), [5, 9, 7]);
        // A batch made while the first stepped aside stops once it is back in line.
        let other = dir.path().join("other.json");
        for (number, step) in [(5, "a"), (9, "b"), (7, "c")] {
            join(&other, ready(number, step)).unwrap();
        }
        set_trigger(&other, APP, None).unwrap();
        set_waits(&other, "a", Some(Waits::Other));
        let batch = led(&other, "b", 4);
        assert_eq!(numbers(&batch), [9, 7]);
        assert!(keep_batch(&other, &batch, Stage::Testing).unwrap().is_ok());
        set_waits(&other, "a", None);
        assert_eq!(
            keep_batch(&other, &batch, Stage::Testing).unwrap(),
            Err("#5 is back in line before it".to_owned())
        );
    }

    /// Issue #3041: the first needs a conflict round while the next is ready. The first steps
    /// aside and the next merges alone before it. While CI runs on the first's round, nothing
    /// merges on it, and with no one behind it no train forms; once ready at its new head, it
    /// takes its turn alone, where its merge checks it against main as it is then, with the
    /// next merged in.
    #[test]
    fn a_first_in_a_conflict_round_lets_the_ready_next_merge_first_then_goes_once_ready_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        join(&path, ready(5, "a")).unwrap();
        set_trigger(&path, APP, None).unwrap();
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::Alone);
        join(&path, ready(9, "b")).unwrap();
        // Its host can't merge main in for a conflict: its agent's round does.
        set_waits(&path, "a", Some(Waits::Update));
        assert_eq!(turn(&path, "r1", "a", 4).unwrap().1, Turn::Wait);
        assert_eq!(turn(&path, "r1", "b", 4).unwrap().1, Turn::Alone);
        update_all(&path, |queues| queues.merged("r1", "b")).unwrap();
        // CI runs on its round's merge: nothing merges on it.
        set_waits(&path, "a", Some(Waits::Ci));
        let (queues, first) = turn(&path, "r1", "a", 4).unwrap();
        assert_eq!(first, Turn::Wait);
        assert!(queues.batches.is_empty(), "no train without the others");
        // Ready at its new head, it goes alone.
        let new_head = "e".repeat(40);
        join(&path, ready(5, "a").with_head(&new_head, "p2p/a")).unwrap();
        let (queues, first) = turn(&path, "r1", "a", 4).unwrap();
        assert_eq!(first, Turn::Alone);
        assert_eq!(queues.entries.len(), 1);
        assert_eq!(queues.entries[0].head.as_deref(), Some(new_head.as_str()));
        assert_eq!(queues.entries[0].waits, None);
    }

    #[test]
    fn the_card_shows_the_batch_its_place_and_how_long_ci_ran_on_it() {
        let now = now_ms();
        let member = |number: u64, step: &str| Member {
            run: "r1".into(),
            step: step.into(),
            number,
            url: String::new(),
            head: String::new(),
            branch: String::new(),
            asks: None,
            release: None,
        };
        let mut batch = Batch {
            repo: APP.into(),
            slug: "acme/app".into(),
            n: 2,
            run: "r1".into(),
            members: vec![member(1159, "a"), member(1167, "b"), member(1170, "c")],
            merged: 0,
            stage: Stage::Testing,
            since: now - 4 * 60_000 - 5_000,
            seen: now,
            train: false,
            passed: false,
        };
        assert_eq!(
            batch_words(&batch, "r1", "b", now).as_deref(),
            Some("in batch 2 of 3 with #1159 and #1170 · CI on the batch, 4 min so far")
        );
        assert_eq!(batch_words(&batch, "r1", "z", now), None);
        batch.since = now - 5_000;
        assert_eq!(
            batch_words(&batch, "r1", "a", now).as_deref(),
            Some("in batch 1 of 3 with #1167 and #1170 · CI on the batch, under a minute so far")
        );
        batch.stage = Stage::Building;
        batch.members.push(member(1180, "d"));
        assert_eq!(
            batch_words(&batch, "r1", "d", now).as_deref(),
            Some("in batch 4 of 4 with #1159, #1167 and #1170 · the boss is building the batch")
        );
        batch.stage = Stage::Merging;
        batch.members.truncate(2);
        assert_eq!(
            batch_words(&batch, "r1", "a", now).as_deref(),
            Some(
                "in batch 1 of 2 with #1167 · CI passed on the batch; the boss merges it in order"
            )
        );
        // `proofkin runs show` shows a batch member's batch, and the others' places.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        join(&path, ready(5, "a")).unwrap();
        join(&path, ready(9, "b")).unwrap();
        join(&path, entry("acme/app", 11, "r1", "d")).unwrap();
        set_trigger(&path, APP, None).unwrap();
        led(&path, "a", 4);
        assert_eq!(
            places_for_run(&path, "r1"),
            vec![
                (
                    "a".to_owned(),
                    "in batch 1 of 2 with #9 · the boss is building the batch".to_owned()
                ),
                (
                    "b".to_owned(),
                    "in batch 2 of 2 with #5 · the boss is building the batch".to_owned()
                ),
                (
                    "d".to_owned(),
                    "3rd in the merge queue for acme/app, after #9".to_owned()
                ),
            ]
        );
    }
}
