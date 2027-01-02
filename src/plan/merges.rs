//! The boss's side of pull request steps: review declines and merge ready work.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::merge_queue::{
    self, Batch, BatchEnd, Done, Ended, Entry, Member, OnGithub, Outcome, Stage, Turn, Waits,
};
use super::owner_merge::{MergeAsk, MergeRule, Ruling, in_proofkin, protected_change};
use super::release_bump::{may_queue, permitted};
use super::review_wait::{self, Gate};
use super::{
    HoldTold, Journal, Plan, RunCancellation, RunContext, RunPauses, SentStep, SentWork, Step,
    StepState,
};
use crate::agent::{Agent, Delivered, PeerInfo, RunSection};
use crate::audit::{
    AuditEntry, AuditLog, MergeHoldEvent, MergeHoldRecord, OwnerMergeEvent, OwnerMergeRecord,
};
use crate::check_history::CheckHistory;
use crate::evidence::{Evidence, EvidenceKind, sha256_hex};
use crate::github::{
    BatchBuild, BranchUpdate, LabeledChecks, MergeRefusal, MergeStart, OpenReviewThread,
    PlanMergeCheck, PullState, QueueState, Repeat, UnattendedPull, UnattendedSeen, rate_limit,
    retry_transient,
};
use crate::llm::{Access, LlmTask};
use crate::owner_keeps::{Settings, Who, who_signs_off};
use crate::profile::{PlanMerge, PlanMergeQueue, Profile};
use crate::project::StepRepo;
use crate::protocol::{
    Ci, DeclinedReview, OwnerMerge, Phase, Progress, PullNeeds, ReadyPullRequest, Waiting,
};
use crate::pulls::approval_need::ApprovalReport;
use crate::pulls::ci::CheckLimits;
use crate::pulls::retry::{PullRef, PullWork, Watching};
use crate::pulls::review_records::{ReviewRecord, ReviewRecords, Side};
use crate::pulls::reviews::{self, DeclineDecision};
use crate::pulls::skill_sizes::SkillSizes;
use crate::pulls::{
    BaseChanged, BatchCi, ChangedFile, ChecksVerdict, ChecksWait, MergeHost, MergeWrite, PullBase,
};
use crate::repo_account::RepoHost;
use crate::resume::ContinuedPull;
use crate::retro::RoundKind;
use crate::tracker::GhApi;

/// The first release whose agents merge the base in when the boss asks ([`Message::PullUpdate`]).
///
/// [`Message::PullUpdate`]: crate::protocol::Message::PullUpdate
const PULL_UPDATE_SINCE: &str = "0.53.0";
/// How long a queued pull request waits for its folder's agent to merge the base in before
/// the boss merges it in through its repository's host (#1164, #1894).
const AGENT_UPDATE_WAIT: Duration = Duration::from_secs(5 * 60);
/// How long a pull request whose branch was updated keeps its place while CI runs on it.
const UPDATE_CI_WAIT: Duration = Duration::from_secs(60 * 60);
/// How long a pull request the boss merges without its peer keeps its place in its merge queue
/// while its host makes it wait, as when it computes its mergeability again once the base moved
/// (#3115).
const HOST_WAIT_GRACE: Duration = Duration::from_secs(2 * 60);
/// How long the plan goes by what it last found of a ready head's wait for a worker's review.
const REVIEW_LOOK: Duration = Duration::from_secs(1);
/// How often a plan marks its queued pull requests seen (see [`merge_queue::STALE`]).
const SEEN_EVERY: Duration = Duration::from_secs(30);
/// The note a ready head keeps while the boss works on its merge: a restart finds it.
const MERGE_INTERRUPTED: &str =
    "the boss's previous merge attempt was interrupted; the merge is left to you";
/// The note of a ready head whose pull request was closed without a merge before the boss
/// merged it (#2805): not a merge it left to its owner.
const CLOSED_UNMERGED: &str =
    "the boss didn't merge it: the pull request was closed without being merged";
/// How long a batch's branch waits for CI to start before the boss finds that CI doesn't run
/// on batch branches (#1174).
const BATCH_CI_START_WAIT: Duration = Duration::from_secs(10 * 60);
/// How long the boss checks a batch's pull requests: their CI passed already.
const BATCH_MEMBER_WAIT: Duration = Duration::from_secs(2 * 60);

#[derive(Default)]
pub(super) struct Merges {
    pulls: HashMap<String, Pull>,
    pub(super) jobs: JoinSet<Attempt>,
    queue: Queue,
    /// A ready pull request waits only because every merge is held: the plan then looks
    /// at the profile every [`merge_queue::POLL`], to go on once they're released.
    frozen_waiting: bool,
    /// A ready pull request is held while its repository's main is failing (#1879), or its
    /// merge is held and main may start or stop failing meanwhile (#4575): the plan then looks
    /// every [`merge_queue::POLL`], to go on, or say so, once the issue closes or opens. So it
    /// does while a release's version bump holds one (#4743).
    main_waiting: bool,
    /// A ready pull request waits for its owner only by its project's or its repository's
    /// setting, or as a setting couldn't be read (#4620): the plan then looks every
    /// [`merge_queue::POLL`], to go on once that changes.
    kept_waiting: bool,
    /// Its owner's Merge anyway has the boss merge a pull request a setting keeps with them
    /// (#4620): the plan looks every [`merge_queue::POLL`] until it merges, as another break of
    /// main meanwhile ends that.
    anyway_waiting: bool,
    /// A ready pull request waits for a worker's review (#4770).
    review_waiting: bool,
    /// Whether every merge was held (#1125) as the plan last looked: the clock of a step whose
    /// pull request is ready then leaves that time out of its timeout (#2607).
    frozen: bool,
    /// Requested once the plan ends: a batch it builds or tests is given up (#1174).
    leading: RunCancellation,
    /// The project of several repositories the plan is in (`project:`), read once it has a
    /// ready pull request: they merge in its order (#1158).
    project: Option<Option<crate::project::Project>>,
    /// The repository each step works in, as far as the plan has seen: a step whose peer
    /// disconnects keeps its place in the project's order.
    repos: BTreeMap<String, crate::project::StepRepo>,
    /// Steps that ended while a batch merged their pull requests, before the batch said so:
    /// the plan records each merge once the batch says what it did, and the run goes on until
    /// then (#1878).
    ended: HashMap<String, SentStep>,
}

/// Who a step's `merge=hold` held its merge for (#1125).
pub(super) const PLANNED_HOLD: &str = "you (merge=hold)";

struct Pull {
    sent: SentStep,
    stopped: RunCancellation,
    checking: bool,
    review_note: Option<(PullRef, Option<Box<str>>, String)>,
    /// The notes its card's [`Progress::warnings`] last got from here, which newer ones replace.
    warned: Vec<String>,
    /// While its ready pull request is in its repository's merge queue.
    queued: Option<Queued>,
    /// The note of a merge the boss left to its owner that its card shows, and what the
    /// step waited for before it (#1132).
    left_shown: Option<(String, Option<Waiting>)>,
    /// The ready head its repository's host couldn't update for a conflict: it waits for the
    /// step's conflict round out of the merge queue, and joins again once a new head is ready
    /// (#1164).
    conflicted: Option<String>,
    /// While its ready pull request waits for the plan's pull requests in repositories that
    /// land before its own in the project's order: why, as its card shows it (#1158).
    landing: Option<String>,
    /// The ready head its owner asked the boss to merge again after the boss left it to
    /// them (#1132): a pull request it lands after that ended without merging doesn't hold
    /// it back again.
    released: Option<String>,
    /// The plan's sign-offs its merge waits for, as the plan last looked: those not yet
    /// approved, but for any that runs after it, directly or through other steps, as that
    /// one starts only once the pull request step ended (#1510).
    signoffs: Vec<String>,
    /// Who holds this merge (its own hold or a freeze of all merges).
    held_by: Option<String>,
    /// The boss's reason a ready pull request waits, and the peer's note to restore on release.
    ready_shown: Option<(String, String)>,
    /// The ready head whose stuck check the boss re-ran, and what its card says of it
    /// (#1623).
    rerun_note: Option<(String, String)>,
    /// The ready head on which the boss stopped waiting for a check run from the workflows its
    /// step's labels start, and what its card says of it (#1646).
    labeled_note: Option<(String, String)>,
    /// The ready head whose merge checks got an answer gh couldn't read, and what its card
    /// says of it (#3351).
    unread_note: Option<(String, String)>,
    /// Both tips whose files the boss checked and found safe to merge (#2300, #3366).
    cleared: Option<Revision>,
    /// The `.proofkin/` change of its ready head whose merge the boss left to its owner, which
    /// its card shows for Merge as owner, and whether its owner approved it (#3040).
    owner_merge: Option<OwnerMerge>,
    /// While its ready pull request is held because its repository's main is failing (#1879):
    /// the open `P0` issue that says so.
    main_failing: Option<u64>,
    /// Who merges it, as the plan last read the settings (#4620): read again on each pass while
    /// it is ready.
    ruling: Option<Ruling>,
    /// While its ready pull request is held because a release of its repository merges its
    /// version bump (#4743), and main isn't failing: why.
    release_hold: Option<String>,
    /// While its ready pull request is in GitHub's merge queue, which its base branch's rules
    /// require (#2496): its card's words, and since when; set by the merge that added it.
    github_queue: GithubQueue,
    /// What its card last showed of it.
    github_shown: Option<(String, u64)>,
    /// When the boss last tried to take it out of GitHub's merge queue for a setting that keeps
    /// its merge with its owner, with no merge of its own that follows it there (#4620).
    github_left_at: Option<Instant>,
    /// Its ready head's review threads as the boss read them right before it merged (#3363):
    /// a comment came on one after a round resolved it, or the boss couldn't read them.
    threads: Option<ThreadsHeld>,
    /// Whether its ready head waits for a worker's review (#4770), as the plan last looked.
    review: Option<ReviewLook>,
    /// What its card shows that its ready head's wait for a review needs of a person, and the
    /// wait to restore once it doesn't (#4770).
    review_shown: Option<(String, Option<Waiting>)>,
}

struct ReviewLook {
    head: String,
    /// When the plan first saw that head ready.
    known_ms: u64,
    gate: Gate,
    at: Instant,
}

impl Pull {
    /// Looks again whether the head `ready` names waits for a worker's review: whether that
    /// changed what its card says.
    fn look_at_review(&mut self, profile: &Profile, ready: &ReadyPullRequest) -> bool {
        let of_head = (self.review.as_ref()).filter(|look| look.head == ready.head);
        if of_head.is_some_and(|look| look.at.elapsed() < REVIEW_LOOK) {
            return false;
        }
        let now = merge_queue::now_ms();
        let known_ms = of_head.map_or(now, |look| look.known_ms);
        let gate = review_wait::gate(profile, &pull_ref(ready), &ready.head, known_ms, now);
        let same = of_head.is_some_and(|look| look.gate == gate);
        self.review = Some(ReviewLook {
            head: ready.head.clone(),
            known_ms,
            gate,
            at: Instant::now(),
        });
        !same
    }

    fn review_of(&self, head: &str) -> Option<&Gate> {
        (self.review.as_ref())
            .filter(|look| look.head == head)
            .map(|look| &look.gate)
    }

    fn waits_for_review(&self, head: &str) -> bool {
        self.review_of(head).is_some_and(Gate::waits)
    }

    /// Whether it keeps its turn while a worker reviews `head`, which its queue's own update
    /// made: else each merge of another meanwhile would have it updated and reviewed again
    /// (#4770). For as long as CI on an update may run.
    fn reviews_update(&self, head: &str) -> bool {
        self.review_of(head).is_some_and(Gate::comes)
            && (self.queued.as_ref())
                .and_then(|queued| queued.updated.as_ref())
                .is_some_and(|(of, since)| of == head && since.elapsed() < UPDATE_CI_WAIT)
    }
}

fn pull_ref(ready: &ReadyPullRequest) -> PullRef {
    PullRef {
        number: ready.number,
        url: ready.url.clone(),
    }
}

impl Pull {
    /// Whether the boss merges it, as its card says: as the settings said last, else as its
    /// peer was told.
    fn boss_merges(&self) -> bool {
        self.ruling
            .as_ref()
            .map_or_else(|| told_boss_merges(&self.sent), |ruling| ruling.boss_may)
    }
}

/// A ready head the boss didn't merge for its review threads (see [`Pull::threads`]).
struct ThreadsHeld {
    head: String,
    hold: ThreadsHold,
    at: Instant,
}

/// Why the boss didn't merge a ready head for its review threads (#3363), as its card says it.
struct ThreadsHold {
    pull: String,
    /// Threads the next round can take, even if the boss couldn't reopen another one.
    opened: BTreeSet<String>,
    reopen_failed: bool,
    /// A writer's thread is open that the step's worker may not know of yet, as a review the
    /// merge waited for just came (#4770): the boss checks the head again on a later pass.
    unseen: bool,
    note: String,
    read_error: Option<String>,
}

impl ThreadsHold {
    /// A hold for the open thread the merge's checks found (see [`Self::unseen`]).
    fn unseen(error: &anyhow::Error) -> Self {
        Self {
            pull: String::new(),
            opened: BTreeSet::new(),
            reopen_failed: false,
            unseen: true,
            note: format!(
                "the boss didn't merge: {}; it checks again on a later pass",
                waiting_reason(error)
            ),
            read_error: None,
        }
    }

    fn note(&self) -> &String {
        self.read_error.as_ref().unwrap_or(&self.note)
    }

    fn read_failed(&mut self, error: anyhow::Error) {
        let why = crate::redact::redact(&format!("{error:#}")).0;
        self.read_error = Some(format!(
            "the boss couldn't read the review threads, so it didn't merge: {}; it reads \
             them again on its next pass",
            super::cut_text(&crate::runs::one_line(&why), 300)
        ));
    }

    /// How long its ready head waits before the boss reads its review threads again.
    fn reread(&self) -> Duration {
        if self.read_error.is_some() || self.reopen_failed || self.unseen {
            THREADS_REREAD
        } else {
            THREADS_REOPENED_REREAD
        }
    }

    async fn still_open(&self, agent: &Agent, profile: &Profile, sent: &SentStep) -> Result<bool> {
        let SentWork::Task { task, .. } = &sent.work else {
            bail!("the step didn't send a pull request task");
        };
        let (host, slug) = repository(agent, sent, task)?;
        let profile = profile.reload()?;
        let creds = crate::pulls::merge_host(&profile, &host, &slug).await?;
        let github = creds
            .github()
            .context("the pull request is no longer on GitHub")?;
        // After a partial failure, let the normal checks reach the disputed threads again
        // unless an open writer thread would turn the hold into a rejection (#3436).
        reviews::has_open_thread_matching(github, &slug, &self.pull, self.reopen_failed, |id| {
            self.opened.contains(id)
        })
        .await
    }
}

/// How long a ready head whose review threads the boss couldn't read, or couldn't open again,
/// waits before the boss reads them again (#3363).
const THREADS_REREAD: Duration = Duration::from_secs(30);

/// How long a ready head held for a review thread the boss opened again waits, while the
/// step's next round doesn't take it, before the boss reads its threads again: a person may
/// have resolved the thread meanwhile (#3363).
const THREADS_REOPENED_REREAD: Duration = Duration::from_secs(120);

/// The review threads the boss opened again right before a merge, each by its ID and latest
/// comment's (#3363): one found resolved again with no new comment was resolved by a person,
/// and doesn't hold the merge again.
static OPENED_AGAIN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(Default::default);

/// A pull request's place in GitHub's merge queue, as its merge sees it (see
/// [`Pull::github_queue`]).
type GithubQueue = std::sync::Arc<std::sync::Mutex<Option<(String, u64)>>>;

/// Where a merge says that its pull request is in GitHub's merge queue.
struct GithubFollow {
    /// For its card (#2496).
    shown: GithubQueue,
    /// The queues' file, and its run's key there, which keep it over a restart (#4620, see
    /// [`merge_queue::OnGithub`]).
    queues: Option<QueueTurn>,
}

/// What a pull request's card says while it is in GitHub's merge queue (#2496).
const IN_GITHUB_QUEUE: &str = "in GitHub's merge queue";

/// Why a pull request isn't added to GitHub's merge queue when the boss can't keep that it was
/// (#4620, see [`merge_queue::OnGithub`]); what failed follows.
const UNKEPT_QUEUE: &str =
    "the boss couldn't save that it adds the pull request to GitHub's merge queue, so it didn't";

/// What it says once its merge is kept with its owner, but the boss couldn't take it out of
/// the queue (#4620); why follows.
const STAYS_IN_GITHUB_QUEUE: &str =
    "in GitHub's merge queue already, which will merge it: the boss couldn't take it out for you";

/// How often the boss looks at a pull request it added to GitHub's merge queue.
const GITHUB_QUEUE_POLL: Duration = Duration::from_secs(30);

/// How long the boss follows a pull request in GitHub's merge queue before it leaves it there
/// to its owner.
const GITHUB_QUEUE_LIMIT: Duration = Duration::from_secs(12 * 60 * 60);

/// How many reads of GitHub's merge queue may fail in a row before the boss stops following.
const GITHUB_QUEUE_READS: u32 = 10;

#[derive(Default)]
struct Queued {
    /// Its place in words, as the plan card shows it, and since when it waits for its
    /// update.
    shown: Option<String>,
    shown_since: Option<u64>,
    /// Its update: the boss found it behind its base branch. It steps aside while the base is
    /// merged in, and keeps its place while CI runs on the merge (#3041).
    updating: Option<Updating>,
    /// The ready head its last update made, and since when: it keeps its turn while a worker
    /// reviews that head (#4770).
    updated: Option<(String, Instant)>,
}

/// A queued pull request's update: its base branch merged into its branch (#1164).
struct Updating {
    /// The ready head that was behind, and the base branch.
    head: String,
    base: String,
    /// The host of its repository (#1894).
    host: RepoHost,
    /// When the boss found it behind.
    since: Instant,
    since_ms: u64,
    by: UpdateBy,
    /// When its plan first saw CI run on its agent's merge (#3041): the round before it, which
    /// may resolve a conflict, takes no one's turn.
    ci_since: Option<Instant>,
}

enum UpdateBy {
    /// The boss asked the step's agent.
    Agent,
    /// Through its repository's host, as its agent can't (why, in words); `merged` once the
    /// host did.
    Host {
        why: String,
        merged: Option<Instant>,
    },
    /// Its host couldn't merge it in for a conflict: the step's agent resolves it in a round
    /// (#3041). It steps aside meanwhile.
    Conflict,
}

impl UpdateBy {
    /// Whether the base branch is merged in on its branch, as far as the boss knows: CI may
    /// run on the merge then. Its agent's merge shows in its progress.
    fn pushed(&self) -> bool {
        match self {
            Self::Agent | Self::Conflict => true,
            Self::Host { merged, .. } => merged.is_some(),
        }
    }
}

impl Updating {
    fn new(head: String, base: String, host: RepoHost, by: UpdateBy) -> Self {
        Self {
            head,
            base,
            host,
            since: Instant::now(),
            since_ms: merge_queue::now_ms(),
            by,
            ci_since: None,
        }
    }

    /// Whether CI on the update ran longer than [`UPDATE_CI_WAIT`]: it leaves the queue then.
    /// While its agent merges the base in, it stepped aside and holds no one up (#3041), so
    /// only the time CI runs on its merge counts.
    fn waited_too_long(&self, now: Instant) -> bool {
        let from = match &self.by {
            UpdateBy::Host {
                merged: Some(at), ..
            } => Some(*at),
            UpdateBy::Host { merged: None, .. } => Some(self.since),
            UpdateBy::Agent | UpdateBy::Conflict => self.ci_since,
        };
        from.is_some_and(|from| now.saturating_duration_since(from) >= UPDATE_CI_WAIT)
    }

    /// What the queue waits for, in words: "waiting for its agent to merge main in, and for CI
    /// on the merge".
    fn doing(&self) -> String {
        let (base, host) = (&self.base, host_words(self.host));
        match &self.by {
            UpdateBy::Agent => {
                format!("waiting for its agent to merge {base} in, and for CI on the merge")
            }
            UpdateBy::Host { why, merged: None } => {
                format!("waiting for {host} to merge {base} in, as the boss asked ({why})")
            }
            UpdateBy::Host {
                why,
                merged: Some(_),
            } => format!(
                "waiting for CI on the merge: the boss merged {base} in through {host} ({why})"
            ),
            UpdateBy::Conflict => format!(
                "waiting for its agent to resolve its conflict with {base}, and for CI on the \
                 merge; {host} couldn't merge {base} in"
            ),
        }
    }

    /// Why its host's own word that it may merge isn't enough.
    fn why(&self) -> String {
        let mergeable = match self.host {
            RepoHost::Github => "GitHub's Ready to merge isn't enough",
            RepoHost::AzureRepos => "Azure DevOps' passing branch policies aren't enough",
        };
        format!("{mergeable}: {} moved since its CI ran", self.base)
    }

    /// What the queue waits for, after the place on the card, and what becomes of its place
    /// meanwhile (`place`, such as [`KEEPS_PLACE`]).
    fn words(&self, place: &str) -> String {
        format!(": {}; {place}. {}", self.doing(), self.why())
    }
}

/// What a queued pull request's card says of its place while it waits in line.
const KEEPS_PLACE: &str = "it keeps its place";

/// What the card of the step's queued pull request says (#3041): its train or batch, or else
/// its place in its queue, and what it waits for: its update, or CI on its head. One that
/// stepped aside says which pull request it lets go ahead of it, and that it gets its place
/// back once ready again.
fn queue_words(
    queues: &merge_queue::Queues,
    run: &str,
    step: &str,
    updating: Option<&Updating>,
    now: u64,
) -> Option<String> {
    if let Some(batch) = queues.batch_of(run, step) {
        if !batch.train {
            let mut text = merge_queue::batch_words(batch, run, step, now)?;
            if let Some(updating) = updating {
                text.push_str(&updating.words(KEEPS_PLACE));
            }
            return Some(text);
        }
        // The train's first says what its own CI waits for.
        let first = batch.members.first().is_some_and(|m| m.is(run, step));
        return match updating.filter(|_| first) {
            Some(updating) => {
                let text = merge_queue::train_words(batch, run, step, &updating.doing(), now)?;
                Some(if batch.stage == Stage::Merging {
                    text
                } else {
                    format!("{text}. {}", updating.why())
                })
            }
            None => merge_queue::batch_words(batch, run, step, now),
        };
    }
    let entry = queues.entry(run, step)?;
    let mut text = merge_queue::place(&queues.entries, run, step)?;
    if let merge_queue::Trigger::Missing(why) = queues.trigger(&entry.repo) {
        text.push_str(" · one at a time: ");
        text.push_str(&why);
    }
    let place = if entry.held || entry.in_line() {
        KEEPS_PLACE.to_owned()
    } else {
        stepped_aside(&queues.entries, entry)
    };
    match (updating, entry.waits) {
        (Some(updating), _) => text.push_str(&updating.words(&place)),
        (None, Some(Waits::Ci)) => {
            text.push_str(&format!(": {}; {place}", merge_queue::WAITS_FOR_CI));
        }
        (None, Some(Waits::Update | Waits::Other)) => {
            text.push_str(&format!(
                ": waiting for its agent to report it ready again; {place}"
            ));
        }
        (None, None) => {}
    }
    Some(text)
}

/// What becomes of the place of `entry`, which stepped aside (#3041): the next pull request
/// in line behind it goes ahead of it, and it gets its place back once ready again. With none
/// behind it, it keeps its place.
fn stepped_aside(entries: &[Entry], entry: &Entry) -> String {
    let next = entries
        .iter()
        .skip_while(|e| !(e.run == entry.run && e.step == entry.step))
        .skip(1)
        .find(|e| e.repo == entry.repo && e.in_line());
    match next {
        Some(next) => format!(
            "it lets #{} go ahead of it, and gets its place back once ready again",
            next.number
        ),
        None => KEEPS_PLACE.to_owned(),
    }
}

/// What the boss's words call `host`.
fn host_words(host: RepoHost) -> &'static str {
    match host {
        RepoHost::Github => "GitHub",
        RepoHost::AzureRepos => "Azure DevOps",
    }
}

/// This plan's view of the profile's merge queues (see [`merge_queue`]).
#[derive(Default)]
struct Queue {
    path: Option<PathBuf>,
    /// The run's key in the queues: its ID, or a token of this plan's own.
    run: String,
    queues: merge_queue::Queues,
    read_at: Option<Instant>,
    seen_at: Option<Instant>,
}

impl Queue {
    fn open(&mut self, ctx: &RunContext, profile: &Profile) {
        if self.path.is_some() {
            return;
        }
        static PLANS: AtomicU64 = AtomicU64::new(0);
        self.path = Some(profile.merge_queue_path());
        self.run = ctx.run_id.clone().unwrap_or_else(|| {
            format!(
                "plan-{}-{}-{}",
                std::process::id(),
                merge_queue::now_ms(),
                PLANS.fetch_add(1, Ordering::Relaxed)
            )
        });
        for (step, pull) in &ctx.resume.pulls {
            adopt_on_github(&profile.merge_queue_path(), &self.run, step, pull);
        }
    }

    /// Reads the queues again, at most every [`merge_queue::POLL`], and marks `steps` seen
    /// every [`SEEN_EVERY`].
    fn refresh(&mut self, steps: &[&str]) {
        let Some(path) = &self.path else {
            return;
        };
        if !steps.is_empty() && self.seen_at.is_none_or(|at| at.elapsed() >= SEEN_EVERY) {
            self.seen_at = Some(Instant::now());
            self.read_at = Some(Instant::now());
            let now = merge_queue::now_ms();
            self.change("update", |queues, run| queues.mark_seen(run, steps, now));
        } else if self
            .read_at
            .is_none_or(|at| at.elapsed() >= merge_queue::POLL)
        {
            self.read_at = Some(Instant::now());
            self.queues = merge_queue::read_all(path);
        }
    }

    /// Changes the queues under their lock (see [`merge_queue::update_all`]), and keeps them
    /// as they are after.
    fn change<T: Default>(
        &mut self,
        what: &str,
        change: impl FnOnce(&mut merge_queue::Queues, &str) -> T,
    ) -> T {
        let Some(path) = &self.path else {
            return T::default();
        };
        let run = self.run.as_str();
        match merge_queue::update_all(path, |queues| change(queues, run)) {
            Ok((queues, changed)) => {
                self.queues = queues;
                changed
            }
            Err(error) => {
                eprintln!("could not {what} the merge queue: {error:#}");
                T::default()
            }
        }
    }

    fn contains(&self, step: &str) -> bool {
        self.entry(step).is_some()
    }

    /// The step's pull request in GitHub's merge queue, if the boss added it there (#4620).
    fn on_github(&self, step: &str) -> Option<&OnGithub> {
        self.queues.on_github(&self.run, step)
    }

    /// Forgets the step's pull request in GitHub's merge queue, as it merged or closed.
    fn ended_on_github(&mut self, step: &str) {
        let known = (self.path.as_ref()).is_some_and(|path| {
            merge_queue::read_all(path)
                .on_github(&self.run, step)
                .is_some()
        });
        if known {
            self.change("update", |queues, run| queues.ended_on_github(run, step));
        }
    }

    fn join(&mut self, entry: Entry) {
        self.change("join", |queues, _| queues.join(entry));
    }

    fn leave(&mut self, steps: &[&str]) {
        if !steps.is_empty() {
            self.change("leave", |queues, run| queues.leave(run, steps));
        }
    }

    /// Takes the step's merged pull request out of its queue (see [`merge_queue::Queues::merged`]).
    fn merged(&mut self, step: &str) {
        self.change("leave", |queues, run| queues.merged(run, step));
    }

    /// Whose turn it is in the step's repository, for batches of up to `size` (see
    /// [`merge_queue::turn`]).
    fn turn(&mut self, step: &str, size: usize) -> Turn {
        let Some(path) = &self.path else {
            return Turn::Wait;
        };
        // While a batch is tested in the repository, or its first pull request goes alone,
        // the others wait without taking the queues' lock.
        if let Some(me) = self.entry(step) {
            let run = self.run.as_str();
            if let Some(batch) = self.queues.batches.iter().find(|b| b.repo == me.repo) {
                return if batch.members.iter().any(|member| member.is(run, step)) {
                    Turn::InBatch
                } else {
                    Turn::Wait
                };
            }
            // Held pull requests and those that stepped aside don't hold the others up; one
            // whose CI runs after its update may lead a train (#3041).
            let first = self
                .queues
                .entries
                .iter()
                .find(|e| e.repo == me.repo && e.in_line());
            if first.is_some_and(|first| {
                first.alone && first.waits.is_none() && (first.run != run || first.step != step)
            }) {
                return Turn::Wait;
            }
        }
        match merge_queue::turn(path, &self.run, step, size) {
            Ok((queues, turn)) => {
                self.queues = queues;
                turn
            }
            Err(error) => {
                eprintln!("could not update the merge queue: {error:#}");
                Turn::Wait
            }
        }
    }

    /// Takes what a batch did with the step's pull request at `head`, if it did.
    fn take_outcome(&mut self, step: &str, head: &str) -> Option<Outcome> {
        if !self.queues.has_outcome(&self.run, step, head) {
            return None;
        }
        self.change("update", |queues, run| queues.take_outcome(run, step, head))
    }

    /// What batches did with the pull requests of `steps`, whose steps ended (see
    /// [`merge_queue::Queues::ended`]), in their order. Those of `leaving` leave their queues in
    /// the same change, so no batch merges one of them after it unless it was merging it then.
    fn ended(&mut self, steps: &[&str], leaving: &[&str]) -> Vec<Ended> {
        self.change("update", |queues, run| {
            let ended = steps.iter().map(|step| queues.ended(run, step)).collect();
            queues.leave(run, leaving);
            ended
        })
    }

    /// The step's train, batch or place in words, as its card shows it, with what it waits
    /// for (see [`queue_words`]), and why its repository's pull requests go one at a time when
    /// CI doesn't run on batch branches.
    fn shown(&self, step: &str, updating: Option<&Updating>) -> Option<String> {
        queue_words(
            &self.queues,
            &self.run,
            step,
            updating,
            merge_queue::now_ms(),
        )
    }

    fn entry(&self, step: &str) -> Option<&Entry> {
        self.queues.entry(&self.run, step)
    }
}

pub(super) struct Attempt {
    step: String,
    task: u64,
    kind: AttemptKind,
    note: String,
    /// What the boss did that a restart would cut short (#1800), such as a merge or a reply
    /// on GitHub, holds this agent busy until the run has taken in how it went.
    section: Option<RunSection>,
}

enum AttemptKind {
    Merge(String),
    Review(PullRef, Option<Box<str>>),
    /// The head's CI passed, but it doesn't contain its base branch's current commit.
    Behind {
        head: String,
        base: String,
    },
    /// The head the folder's agent reported ready didn't contain its base branch's current
    /// commit, so its repository's host was asked to merge the base in: what it did, or why it
    /// refused.
    Updated {
        head: String,
        outcome: std::result::Result<HostUpdate, String>,
    },
    /// The pull request was told its merge is held or released.
    Told,
    /// The plan's work on a merge queue batch or on its repository's workflow triggers
    /// (#1174): what it did is in the queues.
    Queue,
    /// A check of the ready head was stuck in progress, and the boss re-ran its job (#1623):
    /// the head and the check's name. The boss checks the head again.
    Reran {
        head: String,
        check: String,
    },
    /// No check run from a workflow the step's labels start appeared on the ready head in time
    /// (#1646): the head and what its card says. The boss checks the head again, without
    /// waiting for them.
    LabeledMissing {
        head: String,
        note: String,
    },
    /// The boss read the files the ready head (this one) changes (#1814, #2300): with no note,
    /// none is in `.proofkin/` and it may merge; the note says why its merge is left to the
    /// owner, with the `.proofkin/` change its owner may approve (#3040).
    Paths(Revision, Option<Box<OwnerMerge>>),
    /// Its owner merged the pull request while the boss read the files it changes (#2805): it
    /// is cleared, unlike one that changes nothing in `.proofkin/` keeping its owner's
    /// approval, and its merge in its turn finds it merged.
    MergedMeanwhile(Revision),
    /// The host saw another target before the worker reported it.
    BaseChanged(Revision, PullBase),
    /// Just before its merge, the ready head (this one) was found held while its repository's
    /// main is failing (#1879): not a merge attempt, the plan holds it.
    Held(String),
    /// A hold for review threads, or `None` once normal merge checks can resume (#3363, #3436).
    /// Neither is a merge attempt.
    Threads {
        head: String,
        hold: Option<ThreadsHold>,
    },
    /// Just before its merge, the ready head (this one) no longer had its turn in its merge
    /// queue (#3042): not a merge attempt, it waits for its turn again.
    NotTurn(String),
    /// Just before its merge, a setting kept the ready head's (this one's) merge with its owner
    /// (#4620): not a merge attempt, it waits for them.
    Kept(String),
    /// A setting keeps the merge of the head the boss added to GitHub's merge queue (this one)
    /// with its owner, and no merge of the boss's follows it there (#4620): the boss took it
    /// out, or with a note, couldn't.
    LeftGithub(String),
    /// gh's answer to one of the merge's checks of the ready head couldn't be read, even after
    /// the checks asked again (#3351): the head and what its card says. Not a merge attempt:
    /// the boss checks the head again, and it keeps its place in its merge queue.
    Unread {
        head: String,
        note: String,
    },
}

/// What the merge of the ready `head` that ended in `result` makes of it, and its note.
fn merge_attempt(result: Result<MergeOutcome>, head: String) -> (AttemptKind, String) {
    match result {
        Ok(MergeOutcome::Merged) => (AttemptKind::Merge(head), String::new()),
        Ok(MergeOutcome::Closed) => (AttemptKind::Merge(head), CLOSED_UNMERGED.to_owned()),
        Ok(MergeOutcome::Held) => (AttemptKind::Held(head), String::new()),
        Ok(MergeOutcome::Threads(hold)) => (
            AttemptKind::Threads {
                head,
                hold: Some(hold),
            },
            String::new(),
        ),
        Ok(MergeOutcome::NotTurn) => (AttemptKind::NotTurn(head), String::new()),
        Ok(MergeOutcome::Kept) => (AttemptKind::Kept(head), String::new()),
        Ok(MergeOutcome::Behind { base }) => (AttemptKind::Behind { head, base }, String::new()),
        Ok(MergeOutcome::Reran { check }) => (AttemptKind::Reran { head, check }, String::new()),
        Ok(MergeOutcome::LabeledMissing { note }) => {
            (AttemptKind::LabeledMissing { head, note }, String::new())
        }
        Err(error) => {
            let why = waiting_reason(&error);
            // An answer gh couldn't read says nothing of the pull request: the boss checks it
            // again, and doesn't leave its merge to a person for it (#3351).
            if why.contains(crate::github::UNREADABLE) {
                let note = format!("{why}; the boss checks it again");
                return (AttemptKind::Unread { head, note }, String::new());
            }
            (
                AttemptKind::Merge(head),
                format!("the boss left the merge to you: {why}"),
            )
        }
    }
}

/// What [`try_merge`] did: it merged, found the head behind its base, re-ran the job of
/// check `check`, stuck in progress (#1623), stopped waiting for the checks the step's
/// labels start (#1646), found it held while main is failing (#1879), or found its turn in
/// its merge queue gone (#3042), or its merge kept with its owner by a setting (#4620), or held
/// it for its review threads (#3363). `Merged` too when
/// its pull request was merged meanwhile, and `Closed` when it was closed without a merge
/// (#2805).
enum MergeOutcome {
    Merged,
    Behind { base: String },
    Reran { check: String },
    LabeledMissing { note: String },
    Held,
    NotTurn,
    Kept,
    Threads(ThreadsHold),
    Closed,
}

/// What came of asking the host of a queued pull request to merge its base in (see
/// [`update_through_host`]): what the host did, or that the pull request was merged or closed
/// meanwhile (#2805), and the boss had nothing to update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostUpdate {
    Branch(BranchUpdate),
    Ended(PullEnd),
}

/// How a pull request ended before the boss merged it (#2805).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PullEnd {
    Merged,
    Closed,
}

struct Revision {
    head: String,
    base: String,
    base_commit: String,
}

impl Revision {
    fn of(ready: &ReadyPullRequest) -> Self {
        Self {
            head: ready.head.clone(),
            base: ready.base.clone(),
            base_commit: ready.base_commit.clone(),
        }
    }

    fn matches(&self, ready: &ReadyPullRequest) -> bool {
        self.head == ready.head && self.base == ready.base && self.base_commit == ready.base_commit
    }
}

struct ReviewBatch {
    pull: PullRef,
    declines: BTreeMap<String, DeclinedReview>,
    scope: String,
}

impl Merges {
    pub(super) fn watch(&mut self, ctx: &RunContext, step: &Step, sent: &SentStep) {
        if ctx.owner_profile.is_some() && step.pr {
            self.pulls.insert(
                step.id.clone(),
                Pull {
                    sent: sent.clone(),
                    stopped: RunCancellation::default(),
                    checking: false,
                    review_note: None,
                    warned: Vec::new(),
                    queued: None,
                    left_shown: None,
                    conflicted: None,
                    landing: None,
                    released: None,
                    signoffs: Vec::new(),
                    held_by: None,
                    ready_shown: None,
                    rerun_note: None,
                    labeled_note: None,
                    unread_note: None,
                    cleared: None,
                    owner_merge: None,
                    main_failing: None,
                    ruling: None,
                    release_hold: None,
                    github_queue: GithubQueue::default(),
                    github_shown: None,
                    github_left_at: None,
                    threads: None,
                    review: None,
                    review_shown: None,
                },
            );
        }
    }

    pub(super) fn stop(&mut self, agent: &Agent, ctx: &RunContext, step: &str) {
        self.end(agent, ctx, step, "the pull request step ended");
    }

    /// The step's pull request merged: it isn't in GitHub's merge queue any more (#4620). One
    /// whose step ended otherwise may still be, for a resumed run to take out.
    pub(super) fn landed(&mut self, step: &str) {
        self.queue.ended_on_github(step);
    }

    /// Stops following the step's pull request, which leaves its merge queue. A merge a batch
    /// made for it, or makes now, is recorded (see [`Self::record_ended`]).
    fn end(&mut self, agent: &Agent, ctx: &RunContext, step: &str, why: &str) {
        let Some(pull) = self.pulls.remove(step) else {
            return;
        };
        pull.stopped.request(why);
        let leaving: &[&str] = if pull.queued.is_some() { &[step] } else { &[] };
        let ended = self.queue.ended(&[step], leaving).pop().unwrap_or_default();
        self.record_ended(agent, ctx, step, pull.sent, ended);
    }

    /// Records the merge a batch made for step `step`, which ended: at once if the batch said
    /// so before the plan took it, or once it does if it merges the step's pull request now.
    /// GitHub's merge is what ends the step, so its agent may see it before GitHub answers the
    /// boss (#1878).
    fn record_ended(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        step: &str,
        sent: SentStep,
        ended: Ended,
    ) {
        match ended {
            Ended::Merged(outcome) => {
                if let Some(profile) = &ctx.owner_profile {
                    let run = ctx.run_id.clone();
                    spawn_outcome(&mut self.jobs, agent, profile, run, step, &sent, *outcome);
                }
            }
            Ended::Merging => {
                self.ended.insert(step.to_owned(), sent);
            }
            Ended::Nothing => {}
        }
    }

    /// Records the merges of the steps that ended while a batch merged their pull requests,
    /// for those whose batch said what it did since (#1878).
    fn settle_ended(&mut self, agent: &Agent, ctx: &RunContext) {
        if self.ended.is_empty() {
            return;
        }
        let steps: Vec<String> = self.ended.keys().cloned().collect();
        let names: Vec<&str> = steps.iter().map(String::as_str).collect();
        let found = self.queue.ended(&names, &[]);
        for (step, ended) in steps.iter().zip(found) {
            if ended != Ended::Merging
                && let Some(sent) = self.ended.remove(step)
            {
                self.record_ended(agent, ctx, step, sent, ended);
            }
        }
    }

    /// Ends the plan's work on its pull requests. A merge a batch of this plan made for one of
    /// them, or makes now, is recorded before the run ends: the batch's job says what it did
    /// before it ends. Only a plan stopped while another plan's batch merges one of them leaves
    /// that merge unrecorded; otherwise the run went on until the batch said so.
    pub(super) async fn finish(&mut self, agent: &Agent, ctx: &RunContext) {
        let steps: Vec<String> = self.pulls.keys().cloned().collect();
        for step in steps {
            self.end(agent, ctx, &step, "the plan ended");
        }
        self.leading.request("the plan ended");
        // Abort verification, but let a merge request already sent to GitHub report its result.
        while self.jobs.join_next().await.is_some() {}
        self.settle_ended(agent, ctx);
        self.ended.clear();
        while self.jobs.join_next().await.is_some() {}
    }

    /// Whether a ready pull request of this plan waits in a merge queue: the plan then
    /// looks at the queues every [`merge_queue::POLL`].
    pub(super) fn queued(&self) -> bool {
        self.pulls.values().any(|pull| pull.queued.is_some())
    }

    /// Whether every merge is held (#1125, #2607): as [`Self::start_ready`] last read it for
    /// the pull requests the boss merges for the plan, else, for those it only watches, as the
    /// owner's profile says now.
    pub(super) fn frozen(&self, ctx: &RunContext) -> bool {
        if !self.pulls.is_empty() {
            return self.frozen;
        }
        ctx.owner_profile
            .as_ref()
            .and_then(|profile| profile.reload().ok())
            .is_some_and(|profile| profile.config.plan_merge_freeze.is_some())
    }

    /// Whether the plan looks at the merge queues and the profile's merge freeze every
    /// [`merge_queue::POLL`]: a ready pull request waits in a queue, or for every merge to
    /// be released, or for its repository's main to pass, or its merge is held, or a setting
    /// other than the boss's own keeps it with its owner, whose Merge anyway may have the boss
    /// merge it, or a step ended while a batch merged its pull request, or the boss added one to
    /// GitHub's merge queue, which a setting may keep with its owner since (#4620).
    pub(super) fn polls(&self) -> bool {
        self.frozen_waiting
            || self.main_waiting
            || self.kept_waiting
            || self.anyway_waiting
            || self.review_waiting
            || self.queued()
            || self.recording()
            || self.in_github_queue()
            || (self.pulls.keys()).any(|step| self.queue.on_github(step).is_some())
            || self.rereads_threads()
    }

    /// Whether step `step`'s ready pull request waits for a worker's review (#4770): its
    /// step's timeout leaves that wait out.
    pub(super) fn waits_for_review(&self, step: &str) -> bool {
        self.pulls
            .get(step)
            .and_then(|pull| pull.review.as_ref())
            .is_some_and(|look| look.gate.waits())
    }

    /// Whether the boss held a ready head's merge for its review threads (#3363): it reads
    /// them again in a while.
    fn rereads_threads(&self) -> bool {
        self.pulls.values().any(|pull| pull.threads.is_some())
    }

    /// Whether a ready pull request of this plan is in GitHub's merge queue, or its card still
    /// says so (#2496): its card follows it.
    fn in_github_queue(&self) -> bool {
        self.pulls
            .values()
            .any(|pull| pull.github_shown.is_some() || pull.github_queue.lock().unwrap().is_some())
    }

    /// Whether a step ended while a batch merged its pull request, and the batch is yet to say
    /// what it did: the run goes on until it does, to record the merge (#1878).
    pub(super) fn recording(&self) -> bool {
        !self.ended.is_empty()
    }

    /// Records in the queues what each of the plan's queued pull requests waits for besides its
    /// turn (#3041), as its step's progress shows it (see [`Waits`]). One found ready at a new
    /// head is done with its update.
    fn mark_waits(&mut self, states: &BTreeMap<String, StepState>) {
        for (id, pull) in &mut self.pulls {
            let progress = match states.get(id) {
                Some(StepState::Running {
                    progress: Some(progress),
                    ..
                }) => Some(progress),
                _ => None,
            };
            let ready = progress.and_then(ready);
            let Some(queued) = &mut pull.queued else {
                continue;
            };
            if let (Some(ready), Some(updating)) = (ready, &queued.updating)
                && ready.head != updating.head
            {
                queued.updating = None;
                queued.updated = Some((ready.head.clone(), Instant::now()));
            }
            let reviewed = ready.is_some_and(|ready| pull.reviews_update(&ready.head));
            let Some(queued) = &mut pull.queued else {
                continue;
            };
            let Some(entry) = self.queue.entry(id) else {
                continue;
            };
            // A new ready head joins in place of the old one, and waits for nothing else then.
            if let (Some(ready), Some(head)) = (ready, &entry.head)
                && ready.head != *head
            {
                continue;
            }
            let ci = progress.is_some_and(ci_runs);
            if let Some(updating) = &mut queued.updating
                && updating.by.pushed()
                && ci
            {
                updating.ci_since.get_or_insert_with(Instant::now);
            }
            let waits = match (&queued.updating, ready) {
                (Some(updating), _) if updating.by.pushed() && ci => Some(Waits::Ci),
                (Some(_), _) => Some(Waits::Update),
                // Its review is as CI on its head: the next ones may be tested on top of it.
                (None, Some(_)) if reviewed => Some(Waits::Ci),
                (None, Some(_)) => None,
                (None, None) if ci => Some(Waits::Ci),
                (None, None) => Some(Waits::Other),
            };
            if entry.waits != waits {
                self.queue
                    .change("update", |queues, run| queues.set_waits(run, id, waits));
            }
        }
    }

    /// Takes a queued pull request out of its queue when its step's progress shows it no
    /// longer waits only for its turn and won't be ready soon at the place it has: it waits
    /// for a person, or a round fixes its failing CI. It joins again at the end once ready.
    /// Any other round of its agent's, merging its base in (asked by the boss or not) or
    /// addressing reviews, keeps its place, stepping aside meanwhile (#3041). One that leaves
    /// to fix its failing CI while under suspicion of breaking a batch is named as the one that
    /// breaks it.
    pub(super) fn observe(&mut self, step: &str, progress: &Progress) {
        let Some(pull) = self.pulls.get_mut(step) else {
            return;
        };
        // No longer ready: the step's round takes the review thread the boss opened again
        // (#3363), and the boss reads its threads again once it is ready.
        if ready(progress).is_none() {
            pull.threads = None;
        }
        if progress.declined_reviews.is_empty() {
            pull.review_note = None;
        }
        if pull.queued.is_none() {
            return;
        }
        let round = progress.pull_round.as_ref().map(|round| &round.kind);
        // Its round fixes failing CI, or is about to.
        let ci_fix = matches!(round, Some(RoundKind::Ci)) || progress.ci == Some(Ci::Failing);
        let working = matches!(
            progress.phase,
            Phase::Running | Phase::Checking | Phase::Committing
        );
        let leaves = progress.waiting == Some(Waiting::Person)
            || matches!(round, Some(RoundKind::Ci))
            || (ci_fix && working && !progress.merging);
        if leaves {
            pull.queued = None;
            if ci_fix {
                let now = merge_queue::now_ms();
                self.queue.change("leave", |queues, run| {
                    queues.leave_for_fix(run, step, now);
                });
            } else {
                self.queue.leave(&[step]);
            }
        }
    }

    /// Drops each Merge anyway that was for another head than the ready one, or for an earlier
    /// break of its repository's main than the one that holds it now (#4620): its owner sees the
    /// new one, and clicks again.
    fn settle_anyway(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &BTreeMap<String, StepState>,
        profile: &Profile,
    ) {
        self.anyway_waiting = false;
        for (id, pull) in &self.pulls {
            let Some(step) = (plan.steps.iter())
                .find(|step| step.id == *id && ctx.pauses.merged_anyway_head(id).is_some())
            else {
                continue;
            };
            let ready = states.get(id).and_then(ready_in);
            let on_github = self.queue.on_github(id);
            let failing = pull_repo(agent, &pull.sent, on_github, ready, self.repos.get(id))
                .and_then(|repo| {
                    let current = profile.reload().ok()?;
                    ThroughHold::of(&current, ctx, plan, step).held_by(
                        &current,
                        &repo.slug,
                        closes(&pull.sent),
                    )
                });
            let ready = ready.map(|ready| ready.head.as_str());
            self.anyway_waiting |= anyway_stands(&ctx.pauses, id, ready, failing);
        }
    }

    /// Starts the boss's work on ready pull requests: delegated reviews of declines, and
    /// merges. Returns the steps whose place in a merge queue, or merge note, changed.
    /// `history` gives how long each folder's CI checks took, for their limits (#1623).
    pub(super) fn start_ready(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &BTreeMap<String, StepState>,
        history: &CheckHistory,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let Some(profile) = &ctx.owner_profile else {
            return changed;
        };
        // A batch said what it did with a pull request whose step ended meanwhile (#1878).
        self.settle_ended(agent, ctx);
        if self.pulls.is_empty() || ctx.cancellation.requested() {
            return changed;
        }
        self.queue.open(ctx, profile);
        let queued: Vec<&str> = self
            .pulls
            .iter()
            .filter(|(_, pull)| pull.queued.is_some())
            .map(|(step, _)| step.as_str())
            .collect();
        self.queue.refresh(&queued);
        self.settle_anyway(agent, ctx, plan, states, profile);
        self.mark_waits(states);
        let freeze = profile
            .reload()
            .ok()
            .and_then(|p| p.config.plan_merge_freeze);
        self.frozen = freeze.is_some();
        let approved = approved_signoffs(plan, states);
        for (id, pull) in &mut self.pulls {
            let signoffs = holding_signoffs(plan, &approved, id);
            let held_by = ctx
                .pauses
                .merge_hold(id)
                .or_else(|| freeze.clone())
                .map(|h| h.by);
            if pull.signoffs != signoffs || pull.held_by != held_by {
                pull.signoffs = signoffs;
                pull.held_by = held_by;
                if states.get(id).and_then(ready_in).is_some() {
                    changed.push(id.clone());
                }
            }
            // Who merges it, by the settings as saved now (#4620): whoever started the plan, and
            // whatever they said then.
            let ready = states.get(id).and_then(ready_in);
            let on_github = self.queue.on_github(id).cloned();
            if (ready.is_some()
                || pull.queued.is_some()
                || pull.ruling.is_none()
                || on_github.is_some())
                && let Some(step) = plan.steps.iter().find(|step| step.id == *id)
            {
                let repo = pull_repo(
                    agent,
                    &pull.sent,
                    on_github.as_ref(),
                    ready,
                    self.repos.get(id),
                );
                let ruling = MergeAsk::settle(plan, step, &ctx.pauses, repo, profile);
                if pull.ruling.as_ref() != Some(&ruling) {
                    pull.ruling = Some(ruling);
                    if ready.is_some() {
                        changed.push(id.clone());
                    }
                }
                // Kept with its owner while CI runs on its update, say: the others go on.
                if !pull.boss_merges() && !pull.checking && pull.queued.take().is_some() {
                    self.queue.leave(&[id.as_str()]);
                    changed.push(id.clone());
                }
                leave_github_queue(&mut self.jobs, agent, profile, pull, on_github);
            }
        }
        // Every merge held (#1125): ready pull requests leave their queues and wait.
        self.frozen_waiting = false;
        self.main_waiting = false;
        self.kept_waiting = false;
        self.review_waiting = false;
        // A project's pull requests merge in its order (#1158): what each repository's
        // pull requests wait for is looked at once one is ready.
        let project = self
            .project
            .get_or_insert_with(|| crate::project::of_plan(profile, plan).ok().flatten())
            .clone()
            .filter(|_| {
                self.pulls
                    .keys()
                    .any(|id| states.get(id).and_then(ready_in).is_some())
            });
        let landing = project.map(|project| {
            let now = landing_repos(agent, profile, plan, &self.pulls);
            keep_repos(&mut self.repos, now, states);
            (project, self.repos.clone())
        });
        for step in &plan.steps {
            // A paused pull request step isn't reviewed or merged until resumed (#1035). It
            // waits for a person, so it leaves its merge queue and joins again once resumed.
            if ctx.pauses.holds(&step.id) {
                if let Some(pull) = self.pulls.get_mut(&step.id)
                    && !pull.checking
                    && pull.queued.take().is_some()
                {
                    self.queue.leave(&[step.id.as_str()]);
                    changed.push(step.id.clone());
                }
                continue;
            }
            let Some(pull) = self.pulls.get_mut(&step.id).filter(|p| !p.checking) else {
                continue;
            };
            let StepState::Running {
                progress: Some(progress),
                ..
            } = &states[&step.id]
            else {
                continue;
            };
            // Its owner asked the boss to try a merge it left to them again (#1132): the note
            // goes, and the boss checks and merges the pull request below as it would have. An
            // ask for a head its card showed is for that head alone (#2623): once the ready head
            // moved on, the ask goes, and the owner reviews the new head.
            if let Some(asked) = ctx.pauses.take_merge_retry(&step.id)
                && let Some(ready) = ready(progress)
                && asked
                    .as_deref()
                    .is_none_or(|head| head.eq_ignore_ascii_case(&ready.head))
                && pull
                    .sent
                    .merge_attempts
                    .get(&ready.head)
                    .is_some_and(|note| !note.is_empty())
            {
                pull.sent.merge_attempts.remove(&ready.head);
                pull.released = Some(ready.head.clone());
                keep(ctx, &step.id, &pull.sent);
                changed.push(step.id.clone());
            }
            tell_hold(
                &mut self.jobs,
                agent,
                ctx,
                profile,
                &step.id,
                pull.sent.task_id,
                progress,
            );
            if pull.review_shown.is_none()
                && let Some(batch) = review_batch(plan, step, &pull.sent, progress)
                && let Ok(current) = profile.reload()
                && declines_kept(&current, plan, step, &batch.pull).is_none()
            {
                // Reserve these declines before the model runs, including across restart.
                pull.sent
                    .reviewed_declines
                    .entry(pull_key(&batch.pull))
                    .or_default()
                    .extend(
                        batch
                            .declines
                            .values()
                            .map(|decline| (decline.thread_id.clone(), decline.comment_id.clone())),
                    );
                keep(ctx, &step.id, &pull.sent);
                pull.checking = true;
                let (agent, run, plan, step, sent) = (
                    agent.clone(),
                    ctx.run_id.clone(),
                    plan.clone(),
                    step.clone(),
                    pull.sent.clone(),
                );
                let (stopped, cancelled) = (pull.stopped.clone(), ctx.cancellation.clone());
                // Its model and its replies on the pull request hold this agent busy (#1800): a
                // restart would leave the declines it reserved to its owner.
                let section = agent.try_run_section();
                let head = progress.head.clone();
                self.jobs.spawn(async move {
                    let note = try_review(
                        &agent,
                        &current,
                        run.as_deref(),
                        &plan,
                        &step,
                        &sent,
                        &batch,
                        &stopped,
                        &cancelled,
                    )
                    .await
                    .unwrap_or_else(|error| {
                        format!(
                            "the boss left the declined comments to you: {}",
                            waiting_reason(&error)
                        )
                    });
                    Attempt {
                        step: step.id,
                        task: sent.task_id,
                        kind: AttemptKind::Review(batch.pull, head),
                        note,
                        section,
                    }
                });
                continue;
            }
            // The wait of its head for a worker's review starts as it is ready, held or not
            // (#4770).
            match ready(progress) {
                Some(ready) => {
                    if pull.look_at_review(profile, ready) {
                        changed.push(step.id.clone());
                    }
                    self.review_waiting |= pull.waits_for_review(&ready.head);
                }
                None => pull.review = None,
            }
            // A held merge (#1125): the step keeps its pull request ready, and reviews of
            // declines go on above; the boss doesn't merge it. It leaves its merge queue, and
            // joins again at the end once released.
            if ctx.pauses.merge_hold(&step.id).is_some() || freeze.is_some() {
                self.frozen_waiting |= freeze.is_some() && ready(progress).is_some();
                if pull.queued.take().is_some() {
                    self.queue.leave(&[step.id.as_str()]);
                    changed.push(step.id.clone());
                }
                if pull.landing.take().is_some() {
                    changed.push(step.id.clone());
                }
                // Whether main's failure holds it too: the hold isn't due until main passes
                // (#4575).
                let mergeable = ready(progress).filter(|ready| {
                    pull.boss_merges()
                        && pull.signoffs.is_empty()
                        && !pull.sent.merge_attempts.contains_key(&ready.head)
                });
                let failing = mergeable.and_then(|ready| {
                    let current = profile.reload().ok()?;
                    self.main_waiting = true;
                    main_failing(&current, ctx, plan, step, &pull.sent, ready)
                });
                if pull.main_failing != failing {
                    pull.main_failing = failing;
                    changed.push(step.id.clone());
                }
                pull.release_hold = None;
                continue;
            }
            // Its merge waits for the plan's sign-offs that don't run after it (#1510).
            let signed_off = pull.signoffs.is_empty();
            let Some(ready) = ready(progress).filter(|_| !step.merge_owner && signed_off) else {
                continue;
            };
            // Its owner approved the `.proofkin/` change of this head the boss left to them
            // (#3040): the note goes, and it joins its merge queue as any other pull request.
            if let Some(change) = pull
                .owner_merge
                .as_mut()
                .filter(|change| change.at(ready) && !change.approved)
                && let Some(approval) = ctx.pauses.owner_merge(&step.id)
                && change.confirmed_by(&approval)
            {
                change.mark_approved(approval.by);
                pull.sent.merge_attempts.remove(&ready.head);
                pull.cleared = Some(Revision::of(ready));
                keep(ctx, &step.id, &pull.sent);
                changed.push(step.id.clone());
            }
            // A restart forgets the `.proofkin/` change behind a note that leaves its merge to
            // its owner: the boss reads it again, so its owner may still approve it (#3040).
            if pull.owner_merge.as_ref().is_none_or(|o| !o.at(ready))
                && pull
                    .sent
                    .merge_attempts
                    .get(&ready.head)
                    .is_some_and(|note| note.contains(NEVER_ON_ITS_OWN))
            {
                pull.sent.merge_attempts.remove(&ready.head);
            }
            if pull.sent.merge_attempts.contains_key(&ready.head) {
                continue;
            }
            // Its host couldn't merge the base in for a conflict: the step's round resolves it.
            if pull.conflicted.as_ref() == Some(&ready.head) {
                continue;
            }
            // Right before its merge, a comment came on a review thread a round resolved: it
            // leaves its merge queue while the step's next round takes it. Or the boss couldn't
            // read its review threads: it reads them again a little later (#3363). Either way,
            // it reads them again in a while: a person may have resolved the thread meanwhile.
            if let Some(held) = pull.threads.as_ref().filter(|held| held.head == ready.head) {
                if (held.hold.unseen || !held.hold.opened.is_empty())
                    && pull.queued.take().is_some()
                {
                    self.queue.leave(&[step.id.as_str()]);
                    changed.push(step.id.clone());
                }
                if held.at.elapsed() < merge_retry_wait(held.hold.reread()) {
                    continue;
                }
                // The worker may still report the old ready head. Don't put it back through
                // the ordinary writer-thread check: that leaves the head to its owner (#3436).
                if !held.hold.opened.is_empty() {
                    let ThreadsHeld { head, mut hold, .. } = pull.threads.take().unwrap();
                    pull.checking = true;
                    let (agent, profile) = (agent.clone(), profile.clone());
                    let (step, sent) = (step.id.clone(), pull.sent.clone());
                    self.jobs.spawn(async move {
                        let hold = match hold.still_open(&agent, &profile, &sent).await {
                            Ok(true) => {
                                hold.read_error = None;
                                Some(hold)
                            }
                            Ok(false) => None,
                            Err(error) => {
                                hold.read_failed(error);
                                Some(hold)
                            }
                        };
                        Attempt {
                            step,
                            task: sent.task_id,
                            kind: AttemptKind::Threads { head, hold },
                            note: String::new(),
                            section: None,
                        }
                    });
                    continue;
                }
            }
            let profile = profile.reload();
            // A pull request a setting keeps with its owner isn't the boss's to merge (#4620):
            // it leaves its merge queue, so the others don't wait for its owner.
            let kept = !pull.boss_merges();
            let strict = !kept
                && profile
                    .as_ref()
                    .is_ok_and(|p| p.config.plan_merge_queue == PlanMergeQueue::Strict);
            if !strict && pull.queued.take().is_some() {
                self.queue.leave(&[step.id.as_str()]);
                changed.push(step.id.clone());
            }
            if kept {
                if pull.landing.take().is_some() {
                    changed.push(step.id.clone());
                }
                // Its card still says that main is failing, and offers Merge anyway, which has
                // the boss merge it: that is its owner's own click.
                let by_place = pull.ruling.as_ref().is_some_and(|r| r.kept_by_place);
                // A batch may be adding it to GitHub's merge queue right now.
                let batch = self.queue.queues.batch_of(&self.queue.run, &step.id);
                self.kept_waiting |= by_place || profile.is_err() || batch.is_some();
                let failing = profile
                    .as_ref()
                    .ok()
                    .filter(|_| by_place)
                    .and_then(|current| main_failing(current, ctx, plan, step, &pull.sent, ready));
                if pull.main_failing != failing || pull.release_hold.is_some() {
                    pull.main_failing = failing;
                    pull.release_hold = None;
                    changed.push(step.id.clone());
                }
                continue;
            }
            // In a project, the plan's pull requests in repositories that land before this
            // one's merge first (#1158): it waits out of its merge queue, and joins at the end
            // once they have merged. If one of them ended without merging, the merge is left
            // to its owner, who may ask the boss to try it again.
            let hold = landing
                .as_ref()
                .and_then(|(project, repos)| {
                    crate::project::hold(project, plan, &step.id, repos, states)
                })
                .filter(|hold| !(hold.stopped && pull.released.as_ref() == Some(&ready.head)));
            if let Some(hold) = hold {
                if pull.queued.take().is_some() {
                    self.queue.leave(&[step.id.as_str()]);
                    changed.push(step.id.clone());
                }
                let words = hold.words();
                if hold.stopped {
                    pull.sent.merge_attempts.insert(
                        ready.head.clone(),
                        format!("the boss left the merge to you: {words}"),
                    );
                    keep(ctx, &step.id, &pull.sent);
                    pull.landing = None;
                    changed.push(step.id.clone());
                } else if pull.landing.as_ref() != Some(&words) {
                    pull.landing = Some(words);
                    changed.push(step.id.clone());
                }
                continue;
            }
            if pull.landing.take().is_some() {
                changed.push(step.id.clone());
            }
            // The boss never merges a change to `.proofkin/` on its own, whatever its plan said
            // or who started the run (#1814, #2300): the skills and plan conventions there are
            // its owner's to merge, as the boss's lessons pull requests are. It reads what the
            // ready head changes before it joins its merge queue or merges, even when its owner
            // asked the boss to try the merge again: only their approval of that very change
            // (Merge as owner, #3040) lets it merge.
            if ready.base.is_empty()
                || ready.base_commit.is_empty()
                || !pull.cleared.as_ref().is_some_and(|at| at.matches(ready))
            {
                if let Ok(current) = &profile {
                    pull.cleared = None;
                    pull.checking = true;
                    let (agent, current) = (agent.clone(), current.clone());
                    let (step, sent, ready) = (step.id.clone(), pull.sent.clone(), ready.clone());
                    self.jobs.spawn(async move {
                        let read = files_left(&agent, &current, &sent, &ready).await;
                        let at = Revision::of(&ready);
                        let (kind, note) = match read {
                            Ok(Some((note, change))) => (AttemptKind::Paths(at, change), note),
                            Ok(None) => (AttemptKind::Paths(at, None), String::new()),
                            Err(ReadStopped::Ended(PullEnd::Closed)) => {
                                (AttemptKind::Paths(at, None), CLOSED_UNMERGED.into())
                            }
                            Err(ReadStopped::Ended(PullEnd::Merged)) => {
                                (AttemptKind::MergedMeanwhile(at), String::new())
                            }
                            Err(ReadStopped::BaseChanged(base)) => {
                                (AttemptKind::BaseChanged(at, base), String::new())
                            }
                        };
                        // It only reads what the head changes: a restart has it read again.
                        Attempt {
                            step,
                            task: sent.task_id,
                            kind,
                            note,
                            section: None,
                        }
                    });
                }
                continue;
            }
            // While its repository's main is really failing, the boss merges no other pull
            // request there (#1879): one whose Closes names the issue, or whose plan tracks its
            // run on it, fixes main and goes on, as does one its owner released with Merge
            // anyway. A held one keeps its place in its merge queue, and goes on in its turn
            // once the issue closes.
            let failing = profile
                .as_ref()
                .ok()
                .and_then(|current| main_failing(current, ctx, plan, step, &pull.sent, ready));
            // Nor any while a release merges its version bump there, but the bump and a fix it
            // may wait for (#4743).
            let release = profile
                .as_ref()
                .ok()
                .filter(|_| failing.is_none())
                .and_then(|now| release_hold(now, ctx, plan, step, &pull.sent, ready));
            let held = failing.is_some() || release.is_some();
            self.main_waiting |= held;
            if pull.main_failing != failing || pull.release_hold != release {
                pull.main_failing = failing;
                pull.release_hold = release;
                changed.push(step.id.clone());
            }
            // So does one that waits for a worker's review of its head (#4770): those after it
            // take their turns meanwhile, unless that head is of its own update.
            let reviewed = pull.reviews_update(&ready.head);
            let held = held || !reviewed && pull.waits_for_review(&ready.head);
            let run = self.queue.run.as_str();
            let asks = MergeAsk::of(plan, step, &ctx.pauses);
            let entry = queue_entry(agent, &pull.sent, ready, run, &step.id, ctx.release)
                .map(|entry| entry.with_held(held).with_asks(asks))
                .map(|entry| Entry {
                    waits: reviewed.then_some(Waits::Ci),
                    ..entry
                });
            if strict && (entry.is_some() || self.queue.contains(&step.id)) {
                // A batch merged it, or left its merge to its owner (#1174).
                if let Some(outcome) = self.queue.take_outcome(&step.id, &ready.head) {
                    if let Ok(current) = &profile {
                        pull.sent
                            .merge_attempts
                            .insert(ready.head.clone(), MERGE_INTERRUPTED.into());
                        keep(ctx, &step.id, &pull.sent);
                        pull.checking = true;
                        let run = ctx.run_id.clone();
                        let sent = &pull.sent;
                        spawn_outcome(&mut self.jobs, agent, current, run, &step.id, sent, outcome);
                    }
                    continue;
                }
                let queued = pull.queued.get_or_insert_with(Queued::default);
                // A new head takes the place of the one that joined, and a hold or release
                // keeps it.
                let joined = self
                    .queue
                    .entry(&step.id)
                    .map(|joined| (joined.head.clone(), joined.held, joined.asks.clone()));
                if let Some(entry) = entry.filter(|entry| {
                    joined.as_ref().is_none_or(|(head, held, asks)| {
                        *head != entry.head || *held != entry.held || *asks != entry.asks
                    })
                }) {
                    self.queue.join(entry);
                }
                if held || reviewed {
                    continue;
                }
                if let Some(updating) = &mut queued.updating
                    && updating.head == ready.head
                {
                    // Its base is merged in: CI runs on the merge, and the others wait. Not
                    // through its host while its agent's round merges it in (#2805).
                    if matches!(updating.by, UpdateBy::Agent)
                        && updating.since.elapsed() >= AGENT_UPDATE_WAIT
                        && !progress.merging
                    {
                        updating.by = UpdateBy::Host {
                            why: format!(
                                "its agent didn't merge it in within {}",
                                crate::pulls::duration_words(AGENT_UPDATE_WAIT)
                            ),
                            merged: None,
                        };
                    }
                    if matches!(updating.by, UpdateBy::Host { merged: None, .. })
                        && let Some(entry) = self.queue.entry(&step.id)
                    {
                        update_through_host(
                            &mut self.jobs,
                            agent,
                            ctx,
                            &step.id,
                            pull.sent.task_id,
                            ready,
                            entry,
                        );
                        pull.checking = true;
                    }
                    continue;
                }
                // The others wait meanwhile, as do the members of a batch while it is tested.
                let size = profile
                    .as_ref()
                    .map_or(1, |p| p.config.merge_batch() as usize);
                match self.queue.turn(&step.id, size) {
                    Turn::Alone => {}
                    Turn::Wait | Turn::InBatch => continue,
                    Turn::Lead(batch) => {
                        if let (Ok(current), Some(path)) = (&profile, &self.queue.path) {
                            let lead = BatchLead {
                                agent: agent.clone(),
                                profile: current.clone(),
                                path: path.clone(),
                                batch,
                                made_ms: merge_queue::now_ms(),
                                wait: ctx.merge_checks,
                                cancelled: ctx.cancellation.clone(),
                                stopped: self.leading.clone(),
                            };
                            let (step, task) = (step.id.clone(), pull.sent.task_id);
                            self.jobs.spawn(async move {
                                lead.run().await;
                                // What it did is in the queues, kept in its own sections.
                                Attempt {
                                    step,
                                    task,
                                    kind: AttemptKind::Queue,
                                    note: String::new(),
                                    section: None,
                                }
                            });
                        }
                        continue;
                    }
                    Turn::CheckTrigger => {
                        if let (Ok(current), Some(path), Some(entry)) =
                            (&profile, &self.queue.path, self.queue.entry(&step.id))
                        {
                            let (profile, path) = (current.clone(), path.clone());
                            let (repo, slug) = (entry.repo.clone(), entry.slug.clone());
                            let (step, task) = (step.id.clone(), pull.sent.task_id);
                            let section = agent.try_run_section();
                            self.jobs.spawn(async move {
                                check_batch_trigger(&profile, &path, &repo, &slug).await;
                                Attempt {
                                    step,
                                    task,
                                    kind: AttemptKind::Queue,
                                    note: String::new(),
                                    section,
                                }
                            });
                        }
                        continue;
                    }
                }
            }
            if held || reviewed {
                continue;
            }
            // How long its folder's CI checks may run before they count as stuck (#1623).
            let folder = step.share.as_deref();
            let limits =
                CheckLimits::new(folder.map(|f| history.ci_longest(f)).unwrap_or_default());
            // Whether the boss waited for the checks its step's labels start on this head
            // already (#1646).
            let labeled_waited = pull
                .labeled_note
                .as_ref()
                .is_some_and(|(head, _)| *head == ready.head);
            let agent = agent.clone();
            let asked = step;
            let (step, ready) = (step.id.clone(), ready.clone());
            let (stopped, cancelled) = (pull.stopped.clone(), ctx.cancellation.clone());
            let (run, wait) = (ctx.run_id.clone(), ctx.merge_checks);
            // An unreadable profile stops the merge as it starts (see [`try_merge`]).
            let through = profile
                .as_ref()
                .map(|p| ThroughHold::of(p, ctx, plan, asked))
                .unwrap_or_default();
            // The head is reserved once its CI passed, as the boss merges it (see [`Reserve`]).
            let mut reserve = Reserve {
                journal: ctx.journal.clone(),
                step: step.clone(),
                sent: pull.sent.clone(),
                stopped: stopped.clone(),
                section: None,
            };
            pull.checking = true;
            // The boss reads its review threads again as it merges (#3363).
            pull.threads = None;
            let sent = pull.sent.clone();
            let github_queue = GithubFollow {
                shown: pull.github_queue.clone(),
                queues: self.queue.path.clone().map(|path| QueueTurn {
                    path,
                    run: self.queue.run.clone(),
                }),
            };
            // It took its turn in its merge queue: it merges only while it still has it.
            let turn = self
                .queue
                .path
                .clone()
                .filter(|_| strict && self.queue.contains(&step))
                .map(|path| QueueTurn {
                    path,
                    run: self.queue.run.clone(),
                });
            self.jobs.spawn(async move {
                let result = try_merge(
                    &agent,
                    profile,
                    run.as_deref(),
                    &step,
                    &sent,
                    &ready,
                    wait,
                    &limits,
                    labeled_waited,
                    strict,
                    turn,
                    through,
                    stopped,
                    cancelled,
                    &mut reserve,
                    github_queue,
                )
                .await;
                let (kind, note) = match result {
                    Err(error) if error.is::<BaseChanged>() => {
                        let base = error.downcast::<BaseChanged>().unwrap().0;
                        (
                            AttemptKind::BaseChanged(Revision::of(&ready), base),
                            String::new(),
                        )
                    }
                    result => merge_attempt(result, ready.head),
                };
                Attempt {
                    step,
                    task: sent.task_id,
                    kind,
                    note,
                    section: reserve.section,
                }
            });
        }
        for (id, pull) in &mut self.pulls {
            // In GitHub's merge queue (#2496): its card follows what the merge saw.
            let github = pull.github_queue.lock().unwrap().clone();
            if pull.github_shown != github {
                pull.github_shown = github;
                changed.push(id.clone());
            }
            let Some(queued) = &pull.queued else {
                continue;
            };
            // CI on its update ran too long: it leaves, and joins again at the end once ready.
            if !pull.checking
                && queued
                    .updating
                    .as_ref()
                    .is_some_and(|updating| updating.waited_too_long(Instant::now()))
            {
                pull.queued = None;
                self.queue.leave(&[id.as_str()]);
                changed.push(id.clone());
                continue;
            }
            let reviewed = (pull.review.as_ref()).is_some_and(|l| pull.reviews_update(&l.head));
            let Some(queued) = &mut pull.queued else {
                continue;
            };
            let mut shown = self.queue.shown(id, queued.updating.as_ref());
            if reviewed {
                // It waits as it does for CI, but for a worker.
                shown = shown.map(|words| {
                    words.replace(
                        merge_queue::WAITS_FOR_CI,
                        "waiting for a worker's review of its update",
                    )
                });
            }
            let since = shown
                .as_ref()
                .and(queued.updating.as_ref())
                .map(|updating| updating.since_ms);
            if queued.shown != shown || queued.shown_since != since {
                queued.shown = shown;
                queued.shown_since = since;
                changed.push(id.clone());
            }
        }
        changed.sort();
        changed.dedup();
        changed
    }

    pub(super) fn show_note(&mut self, step: &str, progress: &mut Progress) {
        let Some(pull) = self.pulls.get_mut(step) else {
            return;
        };
        // A skill its merge makes too large (#5014) is said once, whoever's words the card shows.
        let sizes = progress.skill_sizes.as_deref().map(str::to_owned);
        if let (Some(sizes), Some(ready)) = (&sizes, ready(progress))
            && let Some(at) = ready_note(&progress.text, ready)
        {
            let after = progress.text[at.end..].replacen(&format!("; {sizes}"), "", 1);
            progress.text.replace_range(at.end.., &after);
        }
        show_ready_note(pull, progress);
        if let Some(sizes) = &sizes {
            super::placement::add_note(&mut progress.text, sizes);
        }
        // Who merges it, and by which setting (#4620): the boss's own word, whatever the
        // folder's agent sent.
        progress.merge_by = pull
            .ruling
            .as_ref()
            .map(|ruling| Box::new(ruling.decision.clone()));
        // A ready pull request the boss doesn't merge is its owner's to merge (#2620). It isn't
        // yet while it waits for a worker's review of its head (#4770).
        progress.merge_owner = ready(progress)
            .is_some_and(|ready| !pull.waits_for_review(&ready.head))
            && !pull.boss_merges();
        progress.merge_signoff =
            ready(progress).is_some() && pull.boss_merges() && !pull.signoffs.is_empty();
        // The `.proofkin/` change of the ready head its owner may approve with Merge as owner,
        // or approved (#3040).
        progress.owner_merge = pull
            .owner_merge
            .clone()
            .filter(|change| ready(progress).is_some_and(|ready| change.at(ready)))
            .map(Box::new);
        // The boss's own word on the queue, whatever the folder's agent sent; while it waits
        // for pull requests in repositories that land before its own, why (#1158); while main
        // is failing, that it is held (#1879).
        let landing = pull.landing.clone().filter(|_| ready(progress).is_some());
        let failing = pull.main_failing.filter(|_| ready(progress).is_some());
        let release = pull.release_hold.clone();
        let release = release.filter(|_| ready(progress).is_some());
        let github = pull
            .github_shown
            .clone()
            .filter(|_| ready(progress).is_some());
        progress.main_failing = failing.map(Box::new);
        // In GitHub's merge queue, its place in the boss's own queue no longer says where it is.
        // Out of the queue, until ready again, it says which batch or train it was found to
        // break (#3041).
        let broke = (pull.queued.is_none() && ready(progress).is_none())
            .then(|| self.queue.queues.broke_by(&self.queue.run, step))
            .flatten()
            .map(merge_queue::broke_words);
        progress.merge_queue = failing
            .map(crate::fix_main::hold::held_words)
            .or(release)
            .or_else(|| github.as_ref().map(|(words, _)| words.clone()))
            .or_else(|| pull.queued.as_ref().and_then(|q| q.shown.clone()))
            .or(broke)
            .or(landing);
        progress.merge_queue_since_ms = github
            .as_ref()
            .map(|(_, since)| *since)
            .or_else(|| pull.queued.as_ref().and_then(|q| q.shown_since))
            .map(Box::new);
        let merge_note = ready(progress)
            .filter(|_| !pull.checking)
            .and_then(|ready| pull.sent.merge_attempts.get(&ready.head))
            .filter(|note| !note.is_empty())
            .cloned();
        let for_review = ready(progress)
            .filter(|_| merge_note.is_none())
            .and_then(|ready| pull.review_of(&ready.head)?.needs_person())
            .map(str::to_owned);
        if let Some((words, waiting)) = pull
            .review_shown
            .take_if(|(words, _)| for_review.as_ref() != Some(words))
            && progress.needs == Some(PullNeeds::person(&words))
        {
            progress.waiting = waiting;
            progress.needs = None;
        }
        // A merge it left to its owner that the boss tries again (#1132): the note goes.
        if let Some((note, waiting)) = pull
            .left_shown
            .take_if(|(note, _)| merge_note.as_ref() != Some(note))
            && progress.merge_left
        {
            progress.text = progress.text.replacen(&format!("; {note}"), "", 1);
            progress.waiting = waiting;
            progress.needs = None;
            progress.merge_left = false;
        }
        // A merge left to its owner waits for a person from then on, who may ask the boss to
        // try it again.
        if let Some(note) = &merge_note
            && !progress.merge_left
        {
            pull.left_shown = Some((note.clone(), progress.waiting));
            progress.merge_left = true;
            progress.waiting = Some(Waiting::Person);
            progress.needs = Some(PullNeeds::person(note));
        }
        // A change its reviewer requested that no review thread holds: no round takes it, so it
        // waits for a person, as a thread left to one does (#4770).
        if let Some(words) = for_review {
            let needs = PullNeeds::person(&words);
            if progress.waiting != Some(Waiting::Person) {
                progress.needs = Some(needs);
                pull.review_shown = Some((words, progress.waiting.replace(Waiting::Person)));
            } else if pull.review_shown.is_none() && progress.needs == Some(needs) {
                // The card says so already, as after a restart: a ready head waits to merge.
                pull.review_shown = Some((words, Some(Waiting::Merge)));
            }
        }
        let review_note = pull.review_note.as_ref().and_then(|(pr, head, note)| {
            (progress.pull.as_ref() == Some(pr) && progress.head == *head).then_some(note)
        });
        // The boss re-ran the job of the ready head's stuck check (#1623).
        let rerun_note = pull
            .rerun_note
            .as_ref()
            .filter(|(head, _)| ready(progress).is_some_and(|ready| ready.head == *head))
            .map(|(_, note)| note);
        // It went on without a check run from a workflow the step's labels start (#1646).
        let labeled_note = pull
            .labeled_note
            .as_ref()
            .filter(|(head, _)| ready(progress).is_some_and(|ready| ready.head == *head))
            .map(|(_, note)| note);
        // Its merge checks got an answer gh couldn't read, and check it again (#3351).
        let unread_note = pull
            .unread_note
            .as_ref()
            .filter(|(head, _)| ready(progress).is_some_and(|ready| ready.head == *head))
            .map(|(_, note)| note);
        // It didn't merge for the ready head's review threads (#3363).
        let threads_note = pull
            .threads
            .as_ref()
            .filter(|held| ready(progress).is_some_and(|ready| ready.head == held.head))
            .map(|held| held.hold.note());
        // It went on without a worker's review of the ready head (#4770).
        let review_wait = ready(progress)
            .and_then(|ready| pull.review_of(&ready.head)?.went_on())
            .map(str::to_owned);
        let warnings: Vec<String> = [
            review_note,
            rerun_note,
            labeled_note,
            unread_note,
            threads_note,
            review_wait.as_ref(),
        ]
        .into_iter()
        .flatten()
        .filter(|note| !note.is_empty())
        .cloned()
        .collect();
        // `needs` gives a merge left to its owner as its cause.
        for note in warnings.iter().chain(merge_note.as_ref()) {
            if !progress.text.contains(note.as_str()) {
                progress.text.push_str("; ");
                progress.text.push_str(note);
            }
        }
        progress.warnings.retain(|said| !pull.warned.contains(said));
        progress.warnings.extend_from_slice(&warnings);
        pull.warned = warnings;
    }

    pub(super) fn complete(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        states: &mut BTreeMap<String, StepState>,
        attempt: Attempt,
    ) -> Option<String> {
        // Held until how it went is kept with the run (#1800).
        let Attempt {
            step,
            task,
            kind,
            note,
            section: _taken_in,
        } = attempt;
        if matches!(kind, AttemptKind::Told | AttemptKind::Queue) {
            return None;
        }
        let pull = self
            .pulls
            .get_mut(&step)
            .filter(|p| p.sent.task_id == task)?;
        pull.checking = false;
        // Merge checks that read gh's answers end what an unreadable one said, and a later
        // unreadable one says it anew (#3351).
        let unread_before = if matches!(
            kind,
            AttemptKind::Merge(_)
                | AttemptKind::Held(_)
                | AttemptKind::NotTurn(_)
                | AttemptKind::Kept(_)
                | AttemptKind::Behind { .. }
                | AttemptKind::Reran { .. }
                | AttemptKind::LabeledMissing { .. }
                | AttemptKind::Unread { .. }
        ) {
            pull.unread_note.take()
        } else {
            None
        };
        let applies = match kind {
            AttemptKind::Merge(head) => {
                let applies = !note.is_empty()
                    && ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                pull.sent.merge_attempts.insert(head, note.clone());
                keep(ctx, &step, &pull.sent);
                // Merged, or left to the owner: either way its turn is over.
                if pull.queued.take().is_some() {
                    if note.is_empty() {
                        self.queue.merged(&step);
                    } else {
                        self.queue.leave(&[step.as_str()]);
                    }
                }
                applies
            }
            AttemptKind::Review(pr, head) => {
                let applies = !note.is_empty();
                if applies {
                    pull.review_note = Some((pr, head, note));
                }
                applies
            }
            AttemptKind::Behind { head, base } => {
                // Not a merge attempt: the head may merge once it contains the base.
                pull.sent.merge_attempts.remove(&head);
                let update_off = match &pull.sent.work {
                    SentWork::Task { task, .. } => task
                        .pull_request
                        .as_deref()
                        .is_none_or(|ask| ask.update_off),
                    _ => true,
                };
                let left = if pull.queued.is_none() {
                    // It left the queue meanwhile, and joins again once ready.
                    None
                } else if update_off {
                    Some(format!(
                        "the boss left the merge to you: {base} moved since its CI ran, and this \
                         step doesn't merge {base} into its branch (update=off)"
                    ))
                } else {
                    // The step's agent merges the base in when asked, unless it can't: then
                    // the boss merges it in through the repository's host (#1164, #1894).
                    let peer = pull.sent.peer_id.as_deref();
                    let by = match agent_cannot_update(agent, peer) {
                        None if peer.is_some_and(|peer| agent.ask_pull_update(peer, task)) => {
                            UpdateBy::Agent
                        }
                        why => UpdateBy::Host {
                            why: why.unwrap_or_else(|| "its agent isn't connected".into()),
                            merged: None,
                        },
                    };
                    let host = self.queue.entry(&step).map_or(RepoHost::Github, |entry| {
                        RepoHost::of_host(queue_host(entry))
                    });
                    if let Some(queued) = &mut pull.queued {
                        queued.updating = Some(Updating::new(head.clone(), base, host, by));
                    }
                    None
                };
                let applies = left.is_some()
                    && ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                if let Some(note) = left {
                    pull.sent.merge_attempts.insert(head, note);
                    pull.queued = None;
                    self.queue.leave(&[step.as_str()]);
                }
                keep(ctx, &step, &pull.sent);
                applies
            }
            AttemptKind::Updated { head, outcome } => {
                let Some(updating) = pull
                    .queued
                    .as_mut()
                    .and_then(|queued| queued.updating.as_mut())
                    .filter(|updating| updating.head == head)
                else {
                    // It left the queue meanwhile, and joins again once ready.
                    return None;
                };
                let base = updating.base.clone();
                let host = host_words(updating.host);
                match outcome {
                    Ok(HostUpdate::Branch(BranchUpdate::Updated | BranchUpdate::HeadMoved)) => {
                        // CI runs on the new head; it keeps its place meanwhile.
                        if let UpdateBy::Host { merged, .. } = &mut updating.by {
                            *merged = Some(Instant::now());
                        }
                        false
                    }
                    Ok(HostUpdate::Branch(BranchUpdate::Conflict)) => {
                        // It steps aside while the step's conflict round merges the base in, and
                        // the next ones go on; it gets its place back once ready (#3041).
                        updating.by = UpdateBy::Conflict;
                        pull.conflicted = Some(head);
                        true
                    }
                    // Merged meanwhile (#2805): its turn is over, and it has no note; the step
                    // ends once its agent sees the merge.
                    Ok(HostUpdate::Ended(PullEnd::Merged)) => {
                        pull.sent.merge_attempts.insert(head, String::new());
                        keep(ctx, &step, &pull.sent);
                        pull.queued = None;
                        self.queue.merged(&step);
                        false
                    }
                    Ok(HostUpdate::Ended(PullEnd::Closed)) => {
                        let applies =
                            ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                        pull.sent
                            .merge_attempts
                            .insert(head, CLOSED_UNMERGED.to_owned());
                        keep(ctx, &step, &pull.sent);
                        pull.queued = None;
                        self.queue.leave(&[step.as_str()]);
                        applies
                    }
                    Ok(HostUpdate::Branch(BranchUpdate::HeadGone)) | Err(_) => {
                        let why = match outcome {
                            Err(why) => why,
                            _ => "its branch doesn't exist there".to_owned(),
                        };
                        let applies =
                            ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                        pull.sent.merge_attempts.insert(
                            head,
                            format!(
                                "the boss left the merge to you: {base} moved since its CI ran, \
                                 and {host} didn't merge it in: {}",
                                super::cut_text(&crate::runs::one_line(&why), 500)
                            ),
                        );
                        keep(ctx, &step, &pull.sent);
                        pull.queued = None;
                        self.queue.leave(&[step.as_str()]);
                        applies
                    }
                }
            }
            AttemptKind::Reran { head, check } => {
                // Not a merge attempt: the boss checks the head again while its job re-runs.
                pull.sent.merge_attempts.remove(&head);
                keep(ctx, &step, &pull.sent);
                let applies = ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                let note = format!("Re-ran CI's `{check}` job: its check was stuck in progress");
                pull.rerun_note = Some((head, note));
                applies
            }
            AttemptKind::LabeledMissing { head, note } => {
                // Not a merge attempt: the boss checks the head again, without waiting for them.
                pull.sent.merge_attempts.remove(&head);
                keep(ctx, &step, &pull.sent);
                let applies = ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                pull.labeled_note = Some((head, note));
                applies
            }
            AttemptKind::Unread { head, note } => {
                // Not a merge attempt: the boss checks the head again, and it keeps its place
                // in its merge queue (#3351).
                pull.sent.merge_attempts.remove(&head);
                keep(ctx, &step, &pull.sent);
                let applies = ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                pull.unread_note = Some((head, note));
                applies
            }
            AttemptKind::Held(head) | AttemptKind::Kept(head) => {
                // Not a merge attempt: the plan holds it while main is failing (#1879), or its
                // owner merges it by a setting that changed meanwhile (#4620).
                pull.sent.merge_attempts.remove(&head);
                keep(ctx, &step, &pull.sent);
                false
            }
            AttemptKind::LeftGithub(head) => {
                let mut shown = pull.github_queue.lock().unwrap();
                if note.is_empty() {
                    *shown = None;
                    self.queue.change("update", |queues, run| {
                        queues.left_github(run, &step, &head);
                    });
                } else {
                    let since = shown
                        .as_ref()
                        .map_or_else(merge_queue::now_ms, |(_, since)| *since);
                    *shown = Some((format!("{STAYS_IN_GITHUB_QUEUE} ({note})"), since));
                }
                false
            }
            AttemptKind::Threads { head, hold } => {
                // Not a merge attempt: held for its review threads (#3363), while it is still
                // ready at this head. Once it isn't, the step's round took the thread already.
                pull.sent.merge_attempts.remove(&head);
                keep(ctx, &step, &pull.sent);
                let applies = ready_in(&states[&step]).is_some_and(|ready| ready.head == head);
                if applies {
                    pull.threads = hold.map(|hold| ThreadsHeld {
                        head,
                        hold,
                        at: Instant::now(),
                    });
                }
                applies
            }
            AttemptKind::NotTurn(head) => {
                // Not a merge attempt: it waits for its turn again, and joins at the end if it
                // left its merge queue meanwhile (#3042). Unless something else made it go
                // alone, it may be tested with others again (#3041).
                pull.sent.merge_attempts.remove(&head);
                keep(ctx, &step, &pull.sent);
                self.queue
                    .change("update", |queues, run| queues.turn_lost(run, &step));
                false
            }
            AttemptKind::BaseChanged(at, base) => {
                // Older workers never send new progress for a retarget. Use the host's
                // observation unless the worker already reported another revision.
                pull.sent.merge_attempts.remove(&at.head);
                keep(ctx, &step, &pull.sent);
                pull.cleared = None;
                if let Some(StepState::Running {
                    progress: Some(progress),
                    ..
                }) = states.get_mut(&step)
                    && let Some(ready) = progress.ready_pull_request.as_mut()
                    && at.matches(ready)
                {
                    ready.base = base.branch;
                    ready.base_commit = base.commit;
                }
                true
            }
            AttemptKind::Paths(at, _)
                if !ready_in(&states[&step]).is_some_and(|r| at.matches(r)) =>
            {
                // A later report superseded this read. Don't drop or clear its approval.
                false
            }
            AttemptKind::MergedMeanwhile(at) => {
                if ready_in(&states[&step]).is_some_and(|r| at.matches(r)) {
                    pull.cleared = Some(at);
                    pull.owner_merge = None;
                }
                false
            }
            AttemptKind::Paths(at, _) if note.is_empty() => {
                // It no longer changes `.proofkin/`: an approval of a change there goes, so a
                // later head that makes it again asks its owner again (#3040).
                if let Some(dropped) = ctx.pauses.drop_owner_merge(&step) {
                    let event = OwnerMergeEvent::Dropped;
                    record_owner_merge(ctx, &step, event, &dropped, pull_url(&states[&step]));
                }
                pull.cleared = Some(at);
                pull.owner_merge = None;
                true
            }
            AttemptKind::Paths(at, mut change) => {
                let approval = ctx.pauses.owner_merge(&step);
                // Its owner approved this very `.proofkin/` change, at this head or an earlier
                // one (#3040): it may merge, through its merge queue.
                if let Some(mut change) = change.clone()
                    && let Some(approval) = approval
                        .as_ref()
                        .filter(|approval| approval.diff_hash == change.diff_hash)
                {
                    change.mark_approved(approval.by.clone());
                    pull.owner_merge = Some(*change);
                    pull.sent.merge_attempts.remove(&at.head);
                    keep(ctx, &step, &pull.sent);
                    pull.cleared = Some(at);
                } else {
                    // What it changes there differs from what its owner approved: the approval
                    // goes, and the owner is asked again.
                    if let Some(change) = change.as_mut()
                        && let Some(dropped) = ctx.pauses.drop_owner_merge(&step)
                    {
                        change.note_dropped_approval(&dropped);
                        let event = OwnerMergeEvent::Dropped;
                        record_owner_merge(ctx, &step, event, &dropped, pull_url(&states[&step]));
                    }
                    pull.owner_merge = change.map(|change| *change);
                    // A head it approved before isn't cleared any more: it is read again.
                    pull.cleared = None;
                    // Left to its owner, as a merge the boss tried: it leaves its merge queue.
                    pull.sent.merge_attempts.insert(at.head, note);
                    keep(ctx, &step, &pull.sent);
                    if pull.queued.take().is_some() {
                        self.queue.leave(&[step.as_str()]);
                    }
                }
                true
            }
            AttemptKind::Told | AttemptKind::Queue => false,
        };
        let Some(StepState::Running {
            progress: Some(progress),
            ..
        }) = states.get_mut(&step)
        else {
            return applies.then_some(step);
        };
        // The card no longer says what an unreadable answer said once it ended (#3351).
        let unread_gone = unread_before.is_some_and(|(_, note)| {
            let shown = format!("; {note}");
            let was = progress.text.contains(&shown);
            progress.text = progress.text.replacen(&shown, "", 1);
            progress.warnings.retain(|said| *said != note);
            was
        });
        if !applies && !unread_gone {
            return None;
        }
        if applies {
            self.show_note(&step, progress);
        }
        Some(step)
    }
}

fn pull_key(pr: &PullRef) -> String {
    pr.url.trim_end_matches('/').to_ascii_lowercase()
}

fn review_batch(
    plan: &Plan,
    step: &Step,
    sent: &SentStep,
    progress: &Progress,
) -> Option<ReviewBatch> {
    if plan.delegate_off
        || step.delegate_off
        || step.comments_off
        || progress.phase != Phase::PullRequest
        || progress.waiting != Some(Waiting::Person)
        || progress.declined_reviews.is_empty()
    {
        return None;
    }
    let pr = progress.pull.as_ref()?;
    let seen = sent.reviewed_declines.get(&pull_key(pr));
    let declines: BTreeMap<_, _> = progress
        .declined_reviews
        .iter()
        .filter(|decline| !seen.is_some_and(|seen| seen.contains_key(&decline.thread_id)))
        .map(|decline| (decline.thread_id.clone(), decline.clone()))
        .collect();
    if declines.is_empty() {
        return None;
    }
    let scope = super::pr_sources(plan, step)
        .iter()
        .map(|source| source.own_text())
        .chain(std::iter::once(step.own_text()))
        .collect::<Vec<_>>()
        .join("\n");
    Some(ReviewBatch {
        pull: pr.clone(),
        declines,
        scope,
    })
}

/// Why the declined comments of `step`'s pull request `pr` stay with the owner, by the settings
/// as saved now (see [`crate::owner_keeps`]); none when the boss answers them.
fn declines_kept(profile: &Profile, plan: &Plan, step: &Step, pr: &PullRef) -> Option<String> {
    let repo = pr
        .repository()
        .map(|(host, slug)| crate::project::StepRepo {
            host: Some(host),
            slug,
        });
    let settings = Settings::read(profile, plan.project.as_deref(), &[repo]);
    let decision = who_signs_off(&settings, plan, step);
    (decision.who == Who::Owner).then_some(decision.why)
}

fn keep(ctx: &RunContext, step: &str, sent: &SentStep) {
    if let Some(journal) = &ctx.journal {
        (journal.0)(step, sent);
    }
}

/// The ready head a merge attempt reserves in the run's record as the boss merges it, once
/// its CI passed, not while the boss waits for that CI (#1800): a restart meanwhile loses
/// nothing, and the boss checks and merges it after the restart. After a stop that cut the
/// merge short, the boss doesn't merge again but leaves it to its owner.
struct Reserve {
    journal: Option<Journal>,
    step: String,
    /// The step's work as the run keeps it.
    sent: SentStep,
    /// Requested once the step ended: its work is no longer the run's to keep.
    stopped: RunCancellation,
    /// Held from the reservation until the run has taken in how the merge went.
    section: Option<RunSection>,
}

impl Reserve {
    /// Holds this agent busy for the merge of `head`, and reserves it, before the boss asks
    /// GitHub to merge it; fails once the step ended, without keeping anything.
    async fn merging(&mut self, agent: &Agent, head: &str) -> Result<()> {
        self.section = Some(agent.run_section().await);
        self.sent
            .merge_attempts
            .insert(head.to_owned(), MERGE_INTERRUPTED.into());
        let (journal, step, sent) = (&self.journal, &self.step, &self.sent);
        self.stopped
            .unless_requested(|| {
                if let Some(journal) = journal {
                    (journal.0)(step, sent);
                }
            })
            .context("the step ended before the boss could merge")
    }
}

/// Audits that step `step`'s merge was held (or with `held` false, released) by `by`, and
/// says so in the activity (#1125).
pub(super) fn report_hold(
    agent: &Agent,
    profile: &Profile,
    ctx: &RunContext,
    step: &str,
    held: bool,
    by: &str,
) {
    agent.report_merge_hold(
        profile,
        &MergeHoldRecord {
            ts_ms: merge_queue::now_ms(),
            merge_hold: if held {
                MergeHoldEvent::Hold
            } else {
                MergeHoldEvent::Release
            },
            by: by.to_owned(),
            from: None,
            run: ctx.run_id.clone(),
            step: Some(step.to_owned()),
            pull: None,
            carried: None,
        },
    );
}

/// What the boss comments on a pull request when its merge is held, and released.
const HOLD_COMMENT: &str =
    "Merge held by the owner: the Proofkin boss doesn't merge it until the hold is released.";
const RELEASE_COMMENT: &str =
    "Hold released: the Proofkin boss merges this pull request once it is ready.";

/// Comments on step `step`'s pull request once per change of its merge hold (#1125): a
/// pull request never held hears nothing. What it was told is kept with the run's pauses,
/// so a restart doesn't comment again; the comment holds this agent busy, so a restart
/// doesn't cut it short either (#1800).
fn tell_hold(
    jobs: &mut JoinSet<Attempt>,
    agent: &Agent,
    ctx: &RunContext,
    profile: &Profile,
    step: &str,
    task: u64,
    progress: &Progress,
) {
    let Some(pr) = progress.pull.clone().or_else(|| {
        ready(progress).map(|ready| PullRef {
            number: ready.number,
            url: ready.url.clone(),
        })
    }) else {
        return;
    };
    let held = ctx.pauses.merge_hold(step).is_some();
    let told = ctx
        .pauses
        .merge_told(step)
        .filter(|told| told.pull == pr.url);
    if told.as_ref().map_or(!held, |told| told.held == held) {
        return;
    }
    ctx.pauses.set_merge_told(
        step,
        HoldTold {
            pull: pr.url.clone(),
            held,
        },
    );
    let Some((host, slug)) = pr.repository() else {
        return;
    };
    let (profile, step) = (profile.clone(), step.to_owned());
    let section = agent.try_run_section();
    jobs.spawn(async move {
        let body = if held { HOLD_COMMENT } else { RELEASE_COMMENT };
        let commented = async {
            let creds = crate::pulls::merge_host(&profile, &host, &slug).await?;
            let Some(github) = creds.github() else {
                return creds.comment(&pr.number.to_string(), body).await;
            };
            let data = reviews::confirmed(github.pull_request_state(&slug, pr.number).await?)?;
            let id = data["repository"]["pullRequest"]["id"]
                .as_str()
                .context("GitHub didn't name the pull request")?
                .to_owned();
            github.comment_on_pull_request(&id, body).await
        }
        .await;
        if let Err(error) = commented {
            eprintln!(
                "could not comment on pull request {} about its merge hold: {}",
                pr.url,
                waiting_reason(&error)
            );
        }
        Attempt {
            step,
            task,
            kind: AttemptKind::Told,
            note: String::new(),
            section,
        }
    });
}

/// Why the step's agent `peer` (its endpoint ID) can't merge the base in when the boss asks
/// ([`Agent::ask_pull_update`]), if it can't: it isn't connected, or runs a release from
/// before [`PULL_UPDATE_SINCE`] that doesn't know the request (#1164).
fn agent_cannot_update(agent: &Agent, peer: Option<&str>) -> Option<String> {
    let id = peer.and_then(|peer| peer.parse::<iroh::EndpointId>().ok());
    let Some(info) = id.and_then(|id| agent.peers().into_iter().find(|info| info.id == id)) else {
        return Some("its agent isn't connected".into());
    };
    match info.version.as_deref() {
        None => Some("its agent doesn't say which release it runs".into()),
        Some(version) if info.older_than(PULL_UPDATE_SINCE) => {
            Some(format!("its agent runs v{version}"))
        }
        Some(_) => None,
    }
}

/// Asks the host of the queued pull request `ready` names, in the repository of its queue
/// entry `entry`, to merge the base branch into its branch as the boss (#1164, #1894): GitHub
/// through its update-branch API, Azure DevOps with a merge commit it makes, each with the
/// account the boss merges with. It holds this agent busy until the run has taken in what the
/// host did (#1800). A pull request merged or closed meanwhile isn't updated: the boss reads
/// its state before it asks, and again when the host refuses (#2805).
fn update_through_host(
    jobs: &mut JoinSet<Attempt>,
    agent: &Agent,
    ctx: &RunContext,
    step: &str,
    task: u64,
    ready: &ReadyPullRequest,
    entry: &Entry,
) {
    let profile = ctx.owner_profile.clone();
    let host = queue_host(entry).to_owned();
    let (slug, step, ready) = (entry.slug.clone(), step.to_owned(), ready.clone());
    let release = entry.release.clone();
    let section = agent.try_run_section();
    jobs.spawn(async move {
        let outcome = async {
            let profile = profile.context("the plan has no boss profile")?.reload()?;
            let creds = crate::pulls::merge_host(&profile, &host, &slug).await?;
            let at = (host.as_str(), slug.as_str());
            update_queued(&profile, creds.as_ref(), at, &ready, release.as_deref()).await
        }
        .await
        .map_err(|error| crate::redact::redact(&format!("{error:#}")).0);
        Attempt {
            step,
            task,
            kind: AttemptKind::Updated {
                head: ready.head,
                outcome,
            },
            note: String::new(),
            section,
        }
    });
}

/// What [`update_through_host`] asks of `creds`, for repository `slug` on `host`. The bump of
/// the release in folder `release` is updated only while its owner lets the boss release there
/// (#4742).
async fn update_queued(
    profile: &Profile,
    creds: &dyn MergeHost,
    (host, slug): (&str, &str),
    ready: &ReadyPullRequest,
    release: Option<&str>,
) -> Result<HostUpdate> {
    if let Some(end) = ended(creds, slug, ready).await {
        return Ok(HostUpdate::Ended(end));
    }
    if release.is_some() {
        permitted(profile, release, Some((host, slug)))?;
    }
    let updated = creds.update_branch(host, slug, ready).await;
    if matches!(updated, Err(_) | Ok(BranchUpdate::HeadGone))
        && let Some(end) = ended(creds, slug, ready).await
    {
        return Ok(HostUpdate::Ended(end));
    }
    if matches!(updated, Ok(BranchUpdate::Updated)) {
        review_wait::carry_update(profile, creds, slug, ready).await;
    }
    updated.map(HostUpdate::Branch)
}

/// The host of the repository of merge queue entry `entry`.
fn queue_host(entry: &Entry) -> &str {
    repo_host(&entry.repo)
}

/// How pull request `ready` of repository `slug` ended, read through `creds`, once it was
/// merged or closed (#2805): none while it is open, or when its host doesn't say. A read that
/// fails for a moment is made again (see [`retry_transient`]).
async fn ended(creds: &dyn MergeHost, slug: &str, ready: &ReadyPullRequest) -> Option<PullEnd> {
    match retry_transient(Repeat::Safe, || creds.pull_state(slug, ready)).await {
        Ok(PullState::Merged { .. }) => Some(PullEnd::Merged),
        Ok(PullState::Closed) => Some(PullEnd::Closed),
        Ok(PullState::Open) | Err(_) => None,
    }
}

/// Takes `pull`, which the boss added to GitHub's merge queue (`on`), out of it while a setting
/// keeps its merge with its owner (#4620) and no merge of the boss's follows it there: a batch
/// added it, or this agent restarted since. While GitHub refuses, it tries again every
/// [`GITHUB_QUEUE_POLL`], and the card says that the queue will still merge it.
fn leave_github_queue(
    jobs: &mut JoinSet<Attempt>,
    agent: &Agent,
    profile: &Profile,
    pull: &mut Pull,
    on: Option<OnGithub>,
) {
    if pull.checking {
        return;
    }
    let Some(on) = on.filter(|_| !pull.boss_merges()) else {
        if pull.github_left_at.take().is_some() {
            *pull.github_queue.lock().unwrap() = None;
        }
        return;
    };
    let wait = merge_retry_wait(GITHUB_QUEUE_POLL);
    if (pull.github_left_at).is_some_and(|at| at.elapsed() < wait) {
        return;
    }
    pull.github_left_at = Some(Instant::now());
    pull.checking = true;
    let (profile, task) = (profile.clone(), pull.sent.task_id);
    let section = agent.try_run_section();
    jobs.spawn(async move {
        let left = async {
            let profile = profile.reload()?;
            let host = repo_host(&on.repo);
            let creds = crate::pulls::merge_host(&profile, host, &on.slug).await?;
            leave_github(creds.as_ref(), &on).await
        };
        let note = match left.await {
            Ok(()) => String::new(),
            Err(error) => waiting_reason(&error),
        };
        Attempt {
            step: on.step,
            task,
            kind: AttemptKind::LeftGithub(on.head),
            note,
            section,
        }
    });
}

/// Takes the pull request the boss added to GitHub's merge queue, `on`, out of it, unless it
/// left it already or has another head there now.
async fn leave_github(creds: &dyn MergeHost, on: &OnGithub) -> Result<()> {
    let ready = ReadyPullRequest {
        url: on.url.clone(),
        number: on.number,
        head: on.head.clone(),
        base: String::new(),
        base_commit: String::new(),
        without_ci: None,
    };
    creds
        .github()
        .context("the pull request is no longer on GitHub")?
        .leave_merge_queue(&on.slug, &ready)
        .await
}

/// Gives pull request `pull`, which `step` of `run` took over from a run stopped before, to that
/// step in the queues at `path`, where the boss added it to GitHub's merge queue for the stopped
/// run (#4620): the resumed one takes it out once a setting keeps its merge with its owner.
fn adopt_on_github(path: &Path, run: &str, step: &str, pull: &ContinuedPull) {
    let Ok(repo) = pull.repository() else {
        return;
    };
    let repo = merge_queue::repo_key(&repo.host, &repo.slug);
    let number = pull.request.pull.number;
    let others = (merge_queue::read_all(path).on_github.iter())
        .any(|on| on.repo == repo && on.number == number && !(on.run == run && on.step == step));
    if !others {
        return;
    }
    let adopted = merge_queue::update_all(path, |queues| {
        queues.adopt_on_github(&repo, number, run, step);
    });
    if let Err(error) = adopted {
        eprintln!("could not update the merge queue: {error:#}");
    }
}

/// The host of the repository of merge queue key `repo` (see [`merge_queue::repo_key`]).
fn repo_host(repo: &str) -> &str {
    repo.split_once('/').map_or("", |(host, _)| host)
}

/// The issues the pull request step's pull request closes (`owner/repo#N`), as its task carries
/// them.
fn closes(sent: &SentStep) -> &[String] {
    match &sent.work {
        SentWork::Task { task, .. } => &task.issues,
        _ => &[],
    }
}

/// What lets a step's pull request merge though its repository's main is failing (#1879, see
/// [`crate::fix_main::hold`]), besides its Closes lines.
#[derive(Default)]
struct ThroughHold {
    /// The issue whose hold its owner released it from (Merge anyway).
    released: Option<u64>,
    /// The issue its plan tracks its run on, as `owner/repo#N` (#3851).
    tracked: Option<String>,
    /// Its plan's run, which Fix main first may follow as an issue's plan (#3851).
    run: Option<String>,
    /// What its plan says about who merges it, which the boss asks again right before it merges
    /// it (#4620).
    asks: MergeAsk,
    /// Its run's controls and its step, whose Merge anyway may end while the boss merges it
    /// (#4620).
    live: Option<(RunPauses, String)>,
    /// It bumps the version of a release, and merges only while its owner lets the boss
    /// release its repository (#4742, see [`RunContext::release`]).
    release: bool,
}

impl ThroughHold {
    fn of(profile: &Profile, ctx: &RunContext, plan: &Plan, step: &Step) -> Self {
        Self {
            released: ctx.pauses.merged_anyway(&step.id),
            tracked: crate::fix_main::hold::tracked(profile, plan, &ctx.repos),
            run: ctx.run_id.clone(),
            asks: MergeAsk::of(plan, step, &ctx.pauses),
            live: Some((ctx.pauses.clone(), step.id.clone())),
            release: ctx.release,
        }
    }

    /// Whether the Merge anyway it started with, made while a setting kept the merge with its
    /// owner, still is for `head` (#4620).
    fn anyway_for(&self, head: &str) -> bool {
        self.asks.anyway
            && (self.live.as_ref())
                .and_then(|(pauses, step)| pauses.merged_anyway_head(step))
                .is_some_and(|clicked| clicked == head)
    }

    /// The open `P0` issue that holds the merge of the pull request of `slug` that closes
    /// `closes`: none when it closes the issue, its plan tracks its run on it, the boss follows
    /// its plan as the issue's, or its owner released it from that issue's hold.
    fn held_by(&self, profile: &Profile, slug: &str, closes: &[String]) -> Option<u64> {
        let fixes: Vec<String> = closes.iter().chain(&self.tracked).cloned().collect();
        crate::fix_main::hold::holding_run(profile, slug, &fixes, self.run.as_deref())
            .filter(|issue| self.released != Some(*issue))
    }

    /// Why a release of `slug` holds the merge of pull request `number`, which closes `closes`,
    /// if it does (#4743, see [`crate::fix_main::hold::release_holding`]).
    fn release(
        &self,
        profile: &Profile,
        slug: &str,
        number: u64,
        closes: &[String],
    ) -> Option<String> {
        let fixes: Vec<String> = closes.iter().chain(&self.tracked).cloned().collect();
        let run = self.run.as_deref();
        crate::fix_main::hold::release_holding(profile, slug, Some(number), &fixes, run)
    }
}

/// Why a release holds the merge of step `step`'s ready pull request `ready`, if it does (see
/// [`ThroughHold::release`]).
fn release_hold(
    profile: &Profile,
    ctx: &RunContext,
    plan: &Plan,
    step: &Step,
    sent: &SentStep,
    ready: &ReadyPullRequest,
) -> Option<String> {
    let pull = PullRef {
        number: ready.number,
        url: ready.url.clone(),
    };
    let (_, slug) = pull.repository()?;
    let through = ThroughHold::of(profile, ctx, plan, step);
    through.release(profile, &slug, ready.number, closes(sent))
}

/// Whether the owner's Merge anyway on step `step`, made while a setting kept its merge with them
/// (#4620), still stands: it is for the head its card showed, but for no other ready head, not
/// even the boss's own update of it, which may hold someone else's push; and for the break of
/// main it named, not for `failing`, another one that holds the pull request now. One that
/// doesn't stand is dropped.
fn anyway_stands(
    pauses: &RunPauses,
    step: &str,
    ready: Option<&str>,
    failing: Option<u64>,
) -> bool {
    let Some(head) = pauses.merged_anyway_head(step) else {
        return false;
    };
    if failing.is_some() || ready.is_some_and(|ready| ready != head) {
        pauses.drop_merge_anyway(step, Some(&head));
        return false;
    }
    true
}

/// The open `P0` issue that holds the merge of step `step`'s ready pull request `ready` while
/// its repository's main is failing (#1879, see [`ThroughHold::held_by`]).
fn main_failing(
    profile: &Profile,
    ctx: &RunContext,
    plan: &Plan,
    step: &Step,
    sent: &SentStep,
    ready: &ReadyPullRequest,
) -> Option<u64> {
    let pull = PullRef {
        number: ready.number,
        url: ready.url.clone(),
    };
    let (_, slug) = pull.repository()?;
    ThroughHold::of(profile, ctx, plan, step).held_by(profile, &slug, closes(sent))
}

/// The step's entry in its repository's merge queue, if its folder's agent names the
/// repository. `release`: it bumps the version of a release (see [`RunContext::release`]).
fn queue_entry(
    agent: &Agent,
    sent: &SentStep,
    ready: &ReadyPullRequest,
    run: &str,
    step: &str,
    release: bool,
) -> Option<Entry> {
    let SentWork::Task { task, .. } = &sent.work else {
        return None;
    };
    let (host, slug) = repository(agent, sent, task).ok()?;
    let mut entry = Entry::new(&host, &slug, ready.number, &ready.url, run, step);
    if release {
        entry = entry.with_release(task.share.as_deref().unwrap_or_default());
    }
    // A pull request it took over may have another branch: it goes alone.
    Some(match task.pull_request.as_deref() {
        Some(ask) if ask.takeover.is_none() => entry.with_head(&ready.head, &ask.branch),
        _ => entry,
    })
}

fn ready_in(state: &StepState) -> Option<&ReadyPullRequest> {
    match state {
        StepState::Running {
            progress: Some(progress),
            ..
        } => ready(progress),
        _ => None,
    }
}

/// The URL of the pull request of a step in state `state`, once it has one.
fn pull_url(state: &StepState) -> Option<String> {
    match state {
        StepState::Running {
            progress: Some(progress),
            ..
        } => progress.pull.as_ref().map(|pull| pull.url.clone()),
        _ => None,
    }
}

/// Audits what became of an owner's approval `approval` of step `step`'s `.proofkin/` change
/// (#3040), with the run and the pull request's URL `pull`.
fn record_owner_merge(
    ctx: &RunContext,
    step: &str,
    event: OwnerMergeEvent,
    approval: &crate::plan::OwnerMergeApproval,
    pull: Option<String>,
) {
    let Some(profile) = &ctx.owner_profile else {
        return;
    };
    AuditLog::new(profile.audit_path()).record_owner_merge(OwnerMergeRecord {
        ts_ms: 0,
        owner_merge: event,
        by: approval.by.clone(),
        run: ctx.run_id.clone().unwrap_or_default(),
        step: step.to_owned(),
        pull,
        head: approval.head.clone(),
        base: approval.base.clone(),
        base_commit: approval.base_commit.clone(),
        files: approval.files.clone(),
        diff_hash: approval.diff_hash.clone(),
    });
}

fn ready(progress: &Progress) -> Option<&ReadyPullRequest> {
    progress
        .ready_pull_request
        .as_ref()
        .filter(|_| progress.phase == Phase::PullRequest)
}

/// Whether the step's pull request waits only for CI on its head (#3041): it isn't ready yet,
/// no round of its agent's merges its base in, and no check failed.
fn ci_runs(progress: &Progress) -> bool {
    progress.phase == Phase::PullRequest
        && !progress.merging
        && ready(progress).is_none()
        && matches!(progress.waiting, None | Some(Waiting::Github))
        && matches!(progress.ci, None | Some(Ci::NotStarted | Ci::Pending))
}

/// Tells the pull requests the boss watches without their peers which of the plan's
/// sign-offs are approved now (see [`watch_without_peer`]). It wakes them only when that
/// changed: a sign-off just approved may let one merge.
pub(super) fn send_approved(
    approvals: &watch::Sender<BTreeSet<String>>,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
) {
    let now = approved_signoffs(plan, states);
    approvals.send_if_modified(|approved| {
        let changed = *approved != now;
        *approved = now;
        changed
    });
}

/// The plan's sign-offs that ended approved, with their signed approvals.
fn approved_signoffs(plan: &Plan, states: &BTreeMap<String, StepState>) -> BTreeSet<String> {
    plan.steps
        .iter()
        .filter(|step| step.approve && is_approved(&states[&step.id]))
        .map(|step| step.id.clone())
        .collect()
}

/// Whether sign-off step `state` ended approved, with its signed approval.
fn is_approved(state: &StepState) -> bool {
    matches!(state, StepState::Done {
        evidence: Some(e), verified: true, ..
    } if e.kind == EvidenceKind::Approval && e.approved == Some(true))
}

/// The plan's sign-offs that pull request step `id`'s merge waits for: those not
/// `approved` yet, but for any that runs after it, directly or through other steps, as that
/// one starts only once the pull request step ended (#1510).
fn holding_signoffs(plan: &Plan, approved: &BTreeSet<String>, id: &str) -> Vec<String> {
    plan.steps
        .iter()
        .filter(|step| step.approve && !approved.contains(&step.id))
        .filter(|step| !super::ancestors(plan, &step.id).contains(id))
        .map(|step| step.id.clone())
        .collect()
}

/// What a ready pull request's card says while sign-offs `ids` hold its merge.
fn signoffs_words(ids: &[String]) -> String {
    let named: Vec<String> = ids.iter().map(|id| format!("`{id}`")).collect();
    let (noun, verb) = if named.len() == 1 {
        ("sign-off", "is")
    } else {
        ("sign-offs", "are")
    };
    let named = match named.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => named.concat(),
    };
    format!("ready to merge once {noun} {named} {verb} approved")
}

/// What a ready pull request's step says while a merge hold by `by` holds it (#2424): when the
/// boss merges it (`boss_merges`), not that it merges it once it's green, but once the hold is
/// released and CI is green; when its owner does, that it's ready for them, held until released.
/// `failing` is the issue of its repository's failing main, if that holds it too.
fn merge_held_words(
    by: &str,
    boss_merges: bool,
    signoffs: &[String],
    failing: Option<u64>,
) -> String {
    if boss_merges && !signoffs.is_empty() {
        // Released now, it still wouldn't merge (#4575).
        format!(
            "{}; merge held by {by} until released",
            signoffs_words(signoffs)
        )
    } else if let Some(issue) = failing.filter(|_| boss_merges) {
        format!(
            "ready to merge; {}; merge held by {by} until released",
            crate::fix_main::hold::held_words(issue)
        )
    } else if boss_merges {
        format!(
            "ready to merge; merge held by {by}: the boss merges it once the hold is released \
             and CI is green"
        )
    } else {
        format!("ready for you to merge; merge held by {by} until released")
    }
}

/// While the boss holds a ready pull request, show why instead of promising a merge on green.
/// Restore the peer's words on release without dropping the link or later progress notes.
fn show_ready_note(pull: &mut Pull, progress: &mut Progress) {
    let shown = pull.ready_shown.take();
    let Some(ready) = ready(progress) else {
        return;
    };
    let Some(at) = ready_note(&progress.text, ready) else {
        return;
    };
    let review = pull.review_of(&ready.head).and_then(Gate::wait_words);
    let mut note = progress.text[at.clone()].to_owned();
    // The text as its card showed it: the folder's agent's note goes back first.
    if let Some((words, before)) = shown
        && words == note
    {
        note = before;
    }
    let words = if let Some(by) = &pull.held_by {
        Some(merge_held_words(
            by,
            pull.boss_merges(),
            &pull.signoffs,
            pull.main_failing,
        ))
    } else if pull.boss_merges() && !pull.signoffs.is_empty() {
        Some(signoffs_words(&pull.signoffs))
    } else if let Some(review) = review {
        Some(review_words(review))
    } else {
        let told = told_boss_merges(&pull.sent);
        let hold = pull
            .main_failing
            .map(crate::fix_main::hold::held_words)
            .or_else(|| pull.release_hold.clone());
        match (pull.boss_merges(), hold) {
            (true, Some(why)) => Some(format!("ready to merge; {why}")),
            (false, Some(why)) => Some(format!("ready for you to merge; {why}")),
            // The settings changed since the peer was told who merges it (#4620).
            (true, None) if !told => Some(said_anew(
                &note,
                "ready to merge: the boss merges it once it's green",
            )),
            (false, None) if told => Some(said_anew(&note, "ready for you to merge")),
            _ => None,
        }
    };
    progress
        .text
        .replace_range(at, words.as_deref().unwrap_or(&note));
    pull.ready_shown = words.map(|words| (words, note));
}

/// What a card says of a pull request that is ready but for a worker's review of its head.
fn review_words(wait: &str) -> String {
    format!("ready but for a review; {wait}")
}

/// Whether the boss would merge the pull request that `step` opens in folder `share` of `peer`,
/// by the settings as saved now (#4620), for what the peer says of it.
pub(super) fn boss_merges_on(
    profile: &Profile,
    ctx: &RunContext,
    plan: &Plan,
    step: &Step,
    peer: &PeerInfo,
    share: Option<&str>,
) -> bool {
    let repo = peer
        .shares
        .iter()
        .find(|shared| Some(shared.name.as_str()) == share)
        .and_then(|shared| shared.repo_parts())
        .map(|(host, slug)| StepRepo {
            host: Some(host.to_owned()),
            slug: slug.to_owned(),
        });
    MergeAsk::of(plan, step, &ctx.pauses)
        .in_repo(repo)
        .boss_may(profile)
}

/// The folder's agent's `note` with who merges it said as `words`: what follows it stays.
fn said_anew(note: &str, words: &str) -> String {
    match note.split_once("; ") {
        Some((_, rest)) => format!("{words}; {rest}"),
        None => words.to_owned(),
    }
}

/// Where the folder's agent's note is in the text of a progress that reports `ready`:
/// between `pull request #N: ` and ` (URL)`.
fn ready_note(text: &str, ready: &ReadyPullRequest) -> Option<std::ops::Range<usize>> {
    let start = format!("pull request #{}: ", ready.number);
    let start = text.find(&start)? + start.len();
    let end = start + text[start..].find(&format!(" ({})", ready.url))?;
    Some(start..end)
}

/// Whether the step told the folder's agent that the boss merges its pull request, as its
/// ready note then says.
fn told_boss_merges(sent: &SentStep) -> bool {
    matches!(&sent.work, SentWork::Task { task, .. }
        if task.pull_request.as_deref().is_some_and(|ask| ask.boss_merges))
}

/// The repository of step `sent`'s pull request, for its setting (#4620): the one the boss added
/// it to GitHub's merge queue in (`on_github`), else the one its ready pull request `ready` names,
/// else the one its folder is linked to now, which may be another since it was opened, else
/// `kept`, as the plan saw it before.
fn pull_repo(
    agent: &Agent,
    sent: &SentStep,
    on_github: Option<&OnGithub>,
    ready: Option<&ReadyPullRequest>,
    kept: Option<&StepRepo>,
) -> Option<StepRepo> {
    let queued = on_github.map(|on| (repo_host(&on.repo).to_owned(), on.slug.clone()));
    let named = || {
        let ready = ready?;
        PullRef {
            number: ready.number,
            url: ready.url.clone(),
        }
        .repository()
    };
    let linked = || match &sent.work {
        SentWork::Task { task, .. } => repository(agent, sent, task).ok(),
        _ => None,
    };
    queued
        .or_else(named)
        .or_else(linked)
        .map(|(host, slug)| StepRepo {
            host: Some(host),
            slug,
        })
        .or_else(|| kept.cloned())
}

/// The repository each of the plan's steps works in, as far as is known now: the one its
/// folder's agent named for a running pull request step, else as its peer, or every
/// connected member of its squad, shares its folder.
fn landing_repos(
    agent: &Agent,
    profile: &Profile,
    plan: &Plan,
    pulls: &HashMap<String, Pull>,
) -> BTreeMap<String, crate::project::StepRepo> {
    let squads = agent.squads(profile);
    let mut repos = crate::project::plan_repos(plan, &agent.peers(), &squads);
    for (id, pull) in pulls {
        if let SentWork::Task { task, .. } = &pull.sent.work
            && let Ok((host, slug)) = repository(agent, &pull.sent, task)
        {
            let host = Some(host);
            repos.insert(id.clone(), crate::project::StepRepo { host, slug });
        }
    }
    repos
}

/// Takes into `kept` the repositories the steps work in `now`. An ended step's pull request is
/// no longer followed, so its squad alone may not tell the host: the one it was on stays.
fn keep_repos(
    kept: &mut BTreeMap<String, crate::project::StepRepo>,
    now: BTreeMap<String, crate::project::StepRepo>,
    states: &BTreeMap<String, StepState>,
) {
    for (id, repo) in now {
        let ended = states.get(&id).is_some_and(StepState::finished);
        if repo.host.is_some() || !ended || !kept.contains_key(&id) {
            kept.insert(id, repo);
        }
    }
}

fn repository(agent: &Agent, sent: &SentStep, task: &LlmTask) -> Result<(String, String)> {
    agent
        .peers()
        .into_iter()
        .find(|peer| {
            sent.peer_id
                .as_ref()
                .is_some_and(|id| *id == peer.id.to_string())
        })
        .and_then(|peer| {
            peer.shares
                .into_iter()
                .find(|share| Some(&share.name) == task.share.as_ref())
        })
        .and_then(|share| {
            share
                .repo_parts()
                .map(|(host, slug)| (host.to_owned(), slug.to_owned()))
        })
        .context("the folder's agent didn't identify its linked GitHub repository")
}

#[allow(clippy::too_many_arguments)]
async fn try_review(
    agent: &Agent,
    profile: &Profile,
    run: Option<&str>,
    plan: &Plan,
    step: &Step,
    sent: &SentStep,
    batch: &ReviewBatch,
    stopped: &RunCancellation,
    cancelled: &RunCancellation,
) -> Result<String> {
    let SentWork::Task { task, .. } = &sent.work else {
        bail!("the step didn't send a pull request task");
    };
    let ask = task
        .pull_request
        .as_deref()
        .context("the step didn't ask for a pull request")?;
    let (host, slug) = repository(agent, sent, task)?;
    let worker = sent
        .peer_id
        .as_deref()
        .context("no worker for this review")?
        .parse::<iroh::EndpointId>()?;
    let workers = ask.workers(worker);
    let pr = &batch.pull;
    ensure!(
        pr.in_repo(&host, &slug),
        "the pull request isn't in the folder's linked repository"
    );
    if let Some(takeover) = &ask.takeover {
        ensure!(
            takeover.pull.number == pr.number && takeover.pull.in_repo(&host, &slug),
            "the folder's agent reported a different pull request from the one it took over"
        );
    }
    // On the repository's host, with the account the boss merges with there (#1894).
    let creds = crate::pulls::merge_host(profile, &host, &slug).await?;
    if let Some(github) = creds.github() {
        ensure!(
            github.host.eq_ignore_ascii_case(&host),
            "the boss isn't signed in to GitHub on {host}"
        );
    }
    let read = || creds.review_pull(&slug, pr.number, &ask.branch);
    let (initial, all_open, answers) = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the pull request step ended"),
        result = async {
            let initial = read().await?;
            let snapshot = creds.decline_threads(&slug, &initial).await?;
            let threads: Vec<_> = snapshot.replied.iter().filter_map(|thread| {
                crate::signoff::Decline::confirmed(
                    thread, batch.declines.get(&thread.id)?, &pr.url, &workers,
                )
            }).collect();
            ensure!(!threads.is_empty(), "the declined threads changed before the boss could review them");
            creds.may_resolve(&slug).await?;
            let diff = creds.pull_diff(&slug, pr.number, &initial).await?;
            ensure!(initial.same_revision(&read().await?),
                "the pull request changed while fetching its diff");
            let verdict = crate::signoff::review_declines(
                profile.clone(), agent.review_executor(), creds.host_name(), &initial.title, &diff,
                &batch.scope, &threads,
            ).await?;
            let run = run.map_or_else(String::new, |run| format!(" of run {run}"));
            verdict.record(
                profile, format!("Delegated review of declines on pull request #{} (step {}{run}): {}", pr.number, step.id, pr.url),
                agent.name(), &agent.id(), sent.task_id,
            );
            let answers = verdict.answers?;
            let current = creds.decline_threads(&slug, &initial).await?;
            ensure!(
                threads.iter().all(|decline| current.replied.contains(decline.thread)),
                "the declined threads changed while the boss was reviewing them"
            );
            ensure!(initial.same_revision(&read().await?),
                "the pull request changed while the boss was reviewing the declines");
            Ok::<_, anyhow::Error>((initial, current.unresolved == answers.len(), answers))
        } => result?,
    };
    if answers.is_empty() {
        // Every decline was refused by policy. The worker already says what it needs.
        return Ok(String::new());
    }
    let fresh = profile.reload()?;
    creds.confirm_account(&fresh, &slug)?;
    let upheld = answers
        .iter()
        .filter(|answer| answer.decision == DeclineDecision::Uphold)
        .count();
    let redone = answers.len() - upheld;
    // Resolve first; a redo can start another worker round and change the head.
    for decision in [DeclineDecision::Uphold, DeclineDecision::Redo] {
        for answer in answers.iter().filter(|answer| answer.decision == decision) {
            ensure!(
                !cancelled.requested() && !stopped.requested() && !agent.standby(),
                "the step stopped before the boss could reply"
            );
            // Asked again before each answer: a setting made meanwhile, even since the last one,
            // keeps the rest with the owner (#4620).
            let fresh = profile.reload()?;
            ensure!(
                fresh.config.delegate_signoffs,
                "delegated sign-offs were turned off during the review"
            );
            if let Some(why) = declines_kept(&fresh, plan, step, pr) {
                bail!(why);
            }
            creds.answer_decline(answer).await?;
        }
    }
    if all_open && redone == 0 {
        // A round with only declines failed the informational `proofkin` status on this
        // head. Clear just that status now that its threads are resolved, not any CI check.
        let current = read().await?;
        if initial.same_revision(&current) && current.decline_status {
            creds
                .clear_decline_status(
                    &slug,
                    &current.head,
                    "The boss reviewed and resolved the declined comments",
                )
                .await?;
        }
    }
    let upheld_text = if upheld == 1 { "comment" } else { "comments" };
    Ok(match (upheld, redone) {
        (0, n) => format!(
            "the boss asked for {n} declined {} to be redone",
            if n == 1 { "comment" } else { "comments" }
        ),
        (n, 0) => format!("the boss upheld {n} declined {upheld_text}"),
        (n, m) => {
            format!("the boss upheld {n} declined {upheld_text} and asked for {m} to be redone")
        }
    })
}

/// Checks the ready pull request and merges it (see [`merge_ready`]). When that fails, the
/// boss reads whether the pull request was merged or closed meanwhile (#2805): an owner's merge
/// isn't a merge the boss left to them.
#[allow(clippy::too_many_arguments)]
async fn try_merge(
    agent: &Agent,
    profile: Result<Profile>,
    run: Option<&str>,
    step: &str,
    sent: &SentStep,
    ready: &ReadyPullRequest,
    wait: ChecksWait,
    limits: &CheckLimits,
    labeled_waited: bool,
    strict: bool,
    turn: Option<QueueTurn>,
    through: ThroughHold,
    stopped: RunCancellation,
    cancelled: RunCancellation,
    reserve: &mut Reserve,
    github_queue: GithubFollow,
) -> Result<MergeOutcome> {
    let profile = profile?;
    let error = match merge_ready(
        agent,
        &profile,
        run,
        step,
        sent,
        ready,
        wait,
        limits,
        labeled_waited,
        strict,
        turn,
        through,
        stopped.clone(),
        cancelled.clone(),
        reserve,
        github_queue,
    )
    .await
    {
        Ok(outcome) => return Ok(outcome),
        Err(error) => error,
    };
    if error.is::<BaseChanged>() || stopped.requested() || cancelled.requested() {
        return Err(error);
    }
    let SentWork::Task { task, .. } = &sent.work else {
        return Err(error);
    };
    let Ok((host, slug)) = repository(agent, sent, task) else {
        return Err(error);
    };
    let Ok(creds) = crate::pulls::merge_host(&profile, &host, &slug).await else {
        return Err(error);
    };
    match ended(creds.as_ref(), &slug, ready).await {
        Some(PullEnd::Merged) => Ok(MergeOutcome::Merged),
        Some(PullEnd::Closed) => Ok(MergeOutcome::Closed),
        // The review the merge waited for opened a thread its worker hasn't seen yet: the step
        // takes it as any other, and its merge isn't left to its owner (#4770).
        None if error.is::<OpenReviewThread>()
            && review_wait::is_on(&profile, &pull_ref(ready)) =>
        {
            Ok(MergeOutcome::Threads(ThreadsHold::unseen(&error)))
        }
        None => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
async fn merge_ready(
    agent: &Agent,
    profile: &Profile,
    run: Option<&str>,
    step: &str,
    sent: &SentStep,
    ready: &ReadyPullRequest,
    wait: ChecksWait,
    limits: &CheckLimits,
    labeled_waited: bool,
    strict: bool,
    turn: Option<QueueTurn>,
    through: ThroughHold,
    stopped: RunCancellation,
    cancelled: RunCancellation,
    reserve: &mut Reserve,
    github_queue: GithubFollow,
) -> Result<MergeOutcome> {
    let started = SystemTime::now();
    let SentWork::Task { task, .. } = &sent.work else {
        bail!("the step didn't send a pull request task");
    };
    let ask = task
        .pull_request
        .as_deref()
        .context("the step didn't ask for a pull request")?;
    if let Some(takeover) = &ask.takeover
        && takeover.pull.number != ready.number
    {
        bail!("the folder's agent reported a different pull request from the one it took over");
    }
    let (host, slug) = repository(agent, sent, task)?;
    let creds = crate::pulls::merge_host(profile, &host, &slug).await?;
    if let Some(takeover) = &ask.takeover
        && !takeover.pull.in_repo(&host, &slug)
    {
        bail!("the folder's agent no longer shares the repository of the adopted pull request");
    }
    let line = repo_line(&host, &slug);
    let seen = line.merges();
    checked_without_ci(agent, sent, task, ready)?;
    // The checks its labels start count too (#1646): checked again later, the head doesn't
    // wait for one that didn't appear.
    let labeled = LabeledChecks {
        labels: ask.labels.clone(),
        waited: labeled_waited,
    };
    let rechecked = LabeledChecks {
        waited: true,
        ..labeled.clone()
    };
    // Waits while the ready head's checks haven't started or finished, and re-runs the job of
    // one stuck in progress once (#1623).
    let checked = tokio::select! {
        biased;
        _ = cancelled.cancelled() => bail!("the plan was cancelled"),
        _ = stopped.cancelled() => bail!("the step ended before the boss could merge"),
        checked = creds.check_ready(
            &host, &slug, &ask.branch, ready, wait, strict, Some(limits), &labeled,
        ) => checked,
    };
    // Its checks were slowed if the token's rate limit ran low: the feed says so (#1212).
    if let Some(github) = creds.github() {
        agent.report_github_rate(&github.host, &github.user);
    }
    let (id, without_ci, target) = match checked? {
        PlanMergeCheck::Ready(id, target) => (id, false, target),
        PlanMergeCheck::WithoutCi(id, target) => (id, true, target),
        PlanMergeCheck::Behind { base } => return Ok(MergeOutcome::Behind { base }),
        PlanMergeCheck::Reran(check) => return Ok(MergeOutcome::Reran { check }),
        PlanMergeCheck::LabeledMissing(note) => return Ok(MergeOutcome::LabeledMissing { note }),
    };
    target.require(ready)?;
    // Its CI passed: the merge holds this agent busy from its reserved head on (#1800).
    reserve.merging(agent, &ready.head).await?;
    let merge = MergeFor {
        agent,
        profile,
        creds: creds.as_ref(),
        run,
        step,
        task_id: sent.task_id,
        task,
        host: &host,
        slug: &slug,
        ready,
        cancelled: &cancelled,
        stopped: Some(&stopped),
        started,
        through,
        github_queue: Some(github_queue),
        turn,
    };
    let recheck = Recheck::Ready {
        host: &host,
        branch: &ask.branch,
        wait,
        strict,
        labeled: &rechecked,
    };
    match merge.merge(id, without_ci, &recheck, &line, seen).await? {
        MergeDone::Behind { base } => Ok(MergeOutcome::Behind { base }),
        MergeDone::Held => Ok(MergeOutcome::Held),
        MergeDone::NotTurn => Ok(MergeOutcome::NotTurn),
        MergeDone::Kept => Ok(MergeOutcome::Kept),
        MergeDone::Threads(hold) => Ok(MergeOutcome::Threads(hold)),
        MergeDone::ByBoss | MergeDone::ByOther => Ok(MergeOutcome::Merged),
    }
}

/// Checks the record of the checks the step's agent ran without CI that `ready` carries, if
/// it carries one (#1153): signed by that agent, for this boss and the step's folder, on the
/// ready head merged with its base, and they all passed.
fn checked_without_ci(
    agent: &Agent,
    sent: &SentStep,
    task: &LlmTask,
    ready: &ReadyPullRequest,
) -> Result<()> {
    let Some(record) = ready.without_ci.as_deref() else {
        return Ok(());
    };
    let doubt = "the record of the checks its agent ran without CI doesn't check out";
    record.verify_record().context(doubt)?;
    let git = record.git.as_ref().context(doubt)?;
    ensure!(
        sent.peer_id.as_deref() == Some(record.signer_id.as_str())
            && record.requester_id == agent.id().to_string()
            && record.share.is_some()
            && record.share == task.share,
        "{doubt}: it isn't from the step's agent, for this boss and the step's folder"
    );
    ensure!(
        git.commit.as_deref() == Some(ready.head.as_str()) && !git.base.is_empty(),
        "{doubt}: its checks didn't run on the ready head merged with its base"
    );
    ensure!(
        !record.checks.is_empty() && record.checks_passed(),
        "not all the checks its agent ran without CI passed"
    );
    Ok(())
}

/// Why the boss leaves to its owner the merge of a pull request that changes `.proofkin/`
/// (#1814, #2300): the skills and plan conventions there tell every later task what to do, so a
/// person merges a change to them, as a person merges the boss's lessons pull requests.
const NEVER_ON_ITS_OWN: &str = "it changes .proofkin/, a change the boss never merges on its own";

/// A merge the boss left to its owner because of `.proofkin/` (see [`proofkin_left`]): its
/// note, and the change its owner may approve with Merge as owner (#3040), none when the boss
/// couldn't read what the pull request changes.
type ProofkinLeft = (String, Option<Box<OwnerMerge>>);

enum ReadStopped {
    Ended(PullEnd),
    BaseChanged(PullBase),
}

/// The note of a merge the boss leaves to its owner (#1814, #2300), for the files its ready
/// pull request changes (`files`, or why the boss couldn't read them): none when none is in
/// `.proofkin/`. With it, the change its owner may approve (#3040).
fn proofkin_left(
    ready: &ReadyPullRequest,
    files: Result<Vec<ChangedFile>>,
) -> Option<ProofkinLeft> {
    let files = match files {
        Ok(files) => files,
        Err(error) => {
            let note = format!(
                "the boss left the merge to you: {}, so it couldn't check whether the pull \
                 request changes .proofkin/",
                waiting_reason(&error)
            );
            return Some((note, None));
        }
    };
    let found: Vec<&String> = files
        .iter()
        .flat_map(|file| std::iter::once(&file.filename).chain(&file.previous_filename))
        .filter(|path| in_proofkin(path))
        .collect();
    let (first, rest) = found.split_first()?;
    let more = match rest.len() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let note = format!("the boss left the merge to you: {NEVER_ON_ITS_OWN} ({first}{more})");
    Some((note, protected_change(ready, &files).map(Box::new)))
}

/// Why the boss leaves the merge of `ready`, the pull request of step work `sent`, to its
/// owner (see [`proofkin_left`]): the files it changes, read on the host of the repository the
/// step's folder is linked to. When the boss can't merge there at all, why, as its merge would
/// say; how it ended when it was merged or closed meanwhile.
async fn files_left(
    agent: &Agent,
    profile: &Profile,
    sent: &SentStep,
    ready: &ReadyPullRequest,
) -> Result<Option<ProofkinLeft>, ReadStopped> {
    let host = async {
        let SentWork::Task { task, .. } = &sent.work else {
            bail!("the step didn't send a pull request task");
        };
        let (host, slug) = repository(agent, sent, task)?;
        let creds = crate::pulls::merge_host(profile, &host, &slug).await?;
        Ok((host, slug, creds))
    };
    match host.await {
        Ok((host, slug, creds)) => paths_left(creds.as_ref(), (&host, &slug), ready).await,
        Err(error) => Ok(Some((
            format!("the boss left the merge to you: {}", waiting_reason(&error)),
            None,
        ))),
    }
}

/// [`files_left`] for the pull request `ready` of repository `slug` on `host`, which the boss
/// watches without its peer (see [`watch_without_peer`]), through `creds`: none when its owner
/// approved that revision's `.proofkin/` change (#3040), else what it read, none there
/// when it changes nothing in `.proofkin/`, and how it ended when it was merged or closed
/// meanwhile.
async fn unattended_left(
    creds: &dyn crate::pulls::MergeHost,
    (host, slug): (&str, &str),
    ready: &ReadyPullRequest,
    change: Option<&OwnerMerge>,
) -> Option<Result<Option<ProofkinLeft>, ReadStopped>> {
    if change.is_some_and(|change| change.approved && change.at(ready)) {
        return None;
    }
    Some(paths_left(creds, (host, slug), ready).await)
}

/// [`proofkin_left`] for the files the ready pull request `ready` of repository `slug` on
/// `host` changes, read through `creds`: a read that fails for a moment is made again (see
/// [`retry_transient`]). A pull request merged or closed meanwhile has no files to read
/// (#2805): how it ended then, not a note that leaves its merge to its owner.
async fn paths_left(
    creds: &dyn crate::pulls::MergeHost,
    (host, slug): (&str, &str),
    ready: &ReadyPullRequest,
) -> Result<Option<ProofkinLeft>, ReadStopped> {
    let read = || creds.changed_files(host, slug, ready);
    let files = retry_transient(Repeat::Safe, read).await;
    if let Err(error) = &files
        && let Some(BaseChanged(base)) = error.downcast_ref()
    {
        return Err(ReadStopped::BaseChanged(base.clone()));
    }
    if files.is_err()
        && let Some(end) = ended(creds, slug, ready).await
    {
        return Err(ReadStopped::Ended(end));
    }
    Ok(proofkin_left(ready, files))
}

/// How long the boss waits before it tries again a merge GitHub refused in a way that
/// passes (#1132): 10 s, then 30 s, then 60 s.
const MERGE_RETRY_WAITS: [Duration; 3] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

/// One of [`MERGE_RETRY_WAITS`] (`PROOFKIN_TEST_MERGE_RETRY_MS` shortens each in tests).
fn merge_retry_wait(wait: Duration) -> Duration {
    std::env::var("PROOFKIN_TEST_MERGE_RETRY_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(wait, Duration::from_millis)
}

/// How often a pull request checked again before its merge looks whether it still has its turn
/// (see [`MergeFor::has_turn`]).
const TURN_POLL: Duration = Duration::from_secs(5);

/// How long an adopted pull request checked again may wait for its host to compute its
/// mergeability or finish its checks before the boss tries its merge again.
const UNATTENDED_RECHECK: Duration = Duration::from_secs(120);

/// The boss's merges into one repository (#1132): they take turns, so they never overlap,
/// and count the merges made, so the next one checks its pull request again against the
/// base branch they moved.
#[derive(Default)]
struct RepoLine {
    turn: tokio::sync::Mutex<()>,
    merged: AtomicU64,
}

impl RepoLine {
    /// How many merges the boss made into the repository.
    fn merges(&self) -> u64 {
        self.merged.load(Ordering::SeqCst)
    }

    /// Waits for the repository's turn: held until dropped, and whether the boss merged into
    /// the repository since it counted `seen` merges.
    async fn turn(&self, seen: u64) -> (tokio::sync::MutexGuard<'_, ()>, bool) {
        let turn = self.turn.lock().await;
        let moved = self.merges() != seen;
        (turn, moved)
    }

    fn merged(&self) {
        self.merged.fetch_add(1, Ordering::SeqCst);
    }
}

/// The line of the boss's merges into repository `slug` on `host`, for every plan here.
fn repo_line(host: &str, slug: &str) -> std::sync::Arc<RepoLine> {
    static LINES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, std::sync::Arc<RepoLine>>>> =
        std::sync::LazyLock::new(Default::default);
    LINES
        .lock()
        .unwrap()
        .entry(merge_queue::repo_key(host, slug))
        .or_default()
        .clone()
}

/// How the boss checks a pull request again before it tries its merge again, or after
/// another of its merges moved the base branch.
enum Recheck<'a> {
    /// A pull request a folder's agent reported ready (see
    /// [`crate::github::GithubCredentials::check_plan_merge`]).
    Ready {
        host: &'a str,
        branch: &'a str,
        wait: ChecksWait,
        strict: bool,
        labeled: &'a LabeledChecks,
    },
    /// An adopted pull request with no peer (see
    /// [`crate::pulls::MergeHost::check_unattended`]). `strict`: under the strict merge queue,
    /// it is behind once its head doesn't contain its base branch's current commit (#3115).
    Unattended {
        host: &'a str,
        pull: &'a PullRef,
        branch: &'a str,
        signed: &'a str,
        strict: bool,
    },
}

/// What [`MergeFor::merge`] found.
enum MergeDone {
    /// The boss merged it, and recorded that once.
    ByBoss,
    /// Someone else merged it meanwhile.
    ByOther,
    /// Checked again, it no longer contains its base branch's current commit.
    Behind { base: String },
    /// Its repository's main started failing meanwhile (#1879), or a worker's review holds it
    /// (#4770): it is held.
    Held,
    /// It no longer has its turn in its merge queue (#3042): it waits for it again.
    NotTurn,
    /// A setting keeps its merge with its owner (#4620): it didn't merge.
    Kept,
    /// Right before it, the boss found a comment on a review thread a round resolved, or
    /// couldn't read the review threads (#3363): it didn't merge.
    Threads(ThreadsHold),
}

/// Where a pull request took its turn alone in its repository's merge queue: the queues' file
/// and its run's key there (see [`merge_queue::Queues::has_turn`]).
struct QueueTurn {
    path: PathBuf,
    run: String,
}

/// A pull request the boss merges for its owner, and where it says so.
struct MergeFor<'a> {
    agent: &'a Agent,
    profile: &'a Profile,
    creds: &'a dyn crate::pulls::MergeHost,
    run: Option<&'a str>,
    step: &'a str,
    task_id: u64,
    task: &'a LlmTask,
    host: &'a str,
    slug: &'a str,
    ready: &'a ReadyPullRequest,
    cancelled: &'a RunCancellation,
    stopped: Option<&'a RunCancellation>,
    started: SystemTime,
    /// What lets it merge though its repository's main is failing.
    through: ThroughHold,
    /// Where it says that it is in GitHub's merge queue, if it may be added there (#2496).
    github_queue: Option<GithubFollow>,
    /// Its turn in its repository's merge queue, if it took one (#3042).
    turn: Option<QueueTurn>,
}

impl MergeFor<'_> {
    /// Merges the pull request once it is the repository's turn (see [`RepoLine`]), checking
    /// it again first if another merge moved the base branch meanwhile. Under the strict merge
    /// queue it checks it again right before each try, the first too (#3042): the line counts
    /// only the boss's own merges, and a person or another boss may have moved the base branch
    /// since its check; and it merges only while it still has its turn in its merge queue,
    /// which a check waiting for CI gives up as soon as its turn passed. One merging off the
    /// queue joins it once the strict merge queue is turned on. When
    /// GitHub's refusal passes, it tries again after each of [`MERGE_RETRY_WAITS`], checking
    /// the pull request again before each try as it did for the first; a try whose answer was
    /// lost may have merged it, and the boss then records that merge once, even if its turn
    /// passed meanwhile, and doesn't merge again; a merge found before its first try isn't the
    /// boss's. Any other refusal, or the last, is an error that says when GitHub refused and
    /// what it said. `without_ci`: the check that let it merge found no CI, and the checks
    /// the step's agent ran without CI decided (#1153).
    async fn merge(
        &self,
        mut id: String,
        mut without_ci: bool,
        recheck: &Recheck<'_>,
        line: &RepoLine,
        seen: u64,
    ) -> Result<MergeDone> {
        let (turn, moved) = tokio::select! {
            biased;
            why = self.until_stopped() => bail!("{why}"),
            turn = line.turn(seen) => turn,
        };
        let strict = matches!(
            recheck,
            Recheck::Ready { strict: true, .. } | Recheck::Unattended { strict: true, .. }
        );
        let off_queue = !strict;
        let (Recheck::Ready { host, .. } | Recheck::Unattended { host, .. }) = recheck;
        let rule = self.through.asks.clone().in_repo(Some(StepRepo {
            host: Some((*host).to_owned()),
            slug: self.slug.to_owned(),
        }));
        let mut tries = 0;
        loop {
            let check = tries > 0 || moved || strict;
            if check {
                // A try whose answer was lost may have merged it: that merge is recorded even if
                // its turn passed meanwhile. Before its first try, a merge isn't the boss's.
                match self.creds.merged(self.slug, self.ready).await? {
                    Some(true) if tries > 0 => {
                        line.merged();
                        self.record(&id, without_ci).await;
                        return Ok(MergeDone::ByBoss);
                    }
                    Some(_) => return Ok(MergeDone::ByOther),
                    None => {}
                }
            }
            if !self.has_turn(off_queue) {
                return Ok(MergeDone::NotTurn);
            }
            if check {
                // The check may wait for CI or the base branch's rules, while the others wait
                // for the repository's turn: it stops once its place passed.
                let checked = tokio::select! {
                    biased;
                    checked = self.recheck(recheck) => checked?,
                    () = self.until_turn_lost(off_queue) => return Ok(MergeDone::NotTurn),
                };
                if !self.has_turn(off_queue) {
                    return Ok(MergeDone::NotTurn);
                }
                match checked {
                    PlanMergeCheck::Ready(again, target) => {
                        target.require(self.ready)?;
                        (id, without_ci) = (again, false);
                    }
                    PlanMergeCheck::WithoutCi(again, target) => {
                        target.require(self.ready)?;
                        (id, without_ci) = (again, true);
                    }
                    PlanMergeCheck::Behind { base } => return Ok(MergeDone::Behind { base }),
                    PlanMergeCheck::Reran(check) => {
                        bail!("CI's `{check}` check was stuck in progress")
                    }
                    PlanMergeCheck::LabeledMissing(note) => bail!("{note}"),
                }
            }
            if self.held()? {
                return Ok(MergeDone::Held);
            }
            if let Some(hold) = self.review_threads(&id).await {
                return Ok(MergeDone::Threads(hold));
            }
            // Its turn may have passed while the boss read them.
            if !self.has_turn(off_queue) {
                return Ok(MergeDone::NotTurn);
            }
            // Whoever started the plan, the settings as saved now decide (#4620).
            if !self.boss_may(&rule) {
                return Ok(MergeDone::Kept);
            }
            self.confirm()?;
            tries += 1;
            // Its host reads more before it merges: it asks once more right before it does,
            // and whether main started failing meanwhile.
            let still_may = || self.boss_may(&rule) && self.held().is_ok_and(|held| !held);
            // Then whether the boss may still make that very write. What it adds to GitHub's
            // merge queue is kept before it does (#4620): an answer it never gets, or a restart,
            // doesn't leave it there unknown.
            let added = || {
                self.keep_on_github(|queues, run| {
                    queues.added_to_github(OnGithub {
                        run: run.to_owned(),
                        step: self.step.to_owned(),
                        repo: merge_queue::repo_key(host, self.slug),
                        slug: self.slug.to_owned(),
                        number: self.ready.number,
                        url: self.ready.url.clone(),
                        head: self.ready.head.clone(),
                        at: merge_queue::now_ms(),
                    });
                })
            };
            let may = |write: MergeWrite| {
                self.confirm()?;
                if write == MergeWrite::Queue {
                    if self.through.release {
                        may_queue(self.profile, self.host, self.slug)?;
                    }
                    added().context(UNKEPT_QUEUE)?;
                }
                Ok(())
            };
            let merge = self
                .creds
                .merge(self.slug, &id, self.ready, &still_may, &may);
            let error = match merge.await {
                Ok(MergeStart::Kept) if self.held()? => return Ok(MergeDone::Held),
                Ok(MergeStart::Kept) => return Ok(MergeDone::Kept),
                Ok(MergeStart::Merged) => {
                    line.merged();
                    self.record(&id, without_ci).await;
                    return Ok(MergeDone::ByBoss);
                }
                Ok(MergeStart::Queued) => {
                    // GitHub's queue merges in its own order: the next pull request's turn
                    // needn't wait for this one's (#2496).
                    drop(turn);
                    // Again: one that was in the queue already wasn't added.
                    if let Err(error) = added() {
                        eprintln!("could not update the merge queue: {error:#}");
                    }
                    return self.follow_queue(&id, without_ci, line, &rule).await;
                }
                Err(error) => error,
            };
            let at = chrono::Local::now();
            let Some(refusal) = error.downcast_ref::<MergeRefusal>() else {
                return Err(error);
            };
            let passes = refusal.passes();
            if passes.is_some() {
                // A lost answer may hide a merge: found at once, it is recorded even if the
                // step ends meanwhile.
                match self.creds.merged(self.slug, self.ready).await {
                    Ok(Some(true)) => {
                        line.merged();
                        self.record(&id, without_ci).await;
                        return Ok(MergeDone::ByBoss);
                    }
                    Ok(Some(false)) => return Ok(MergeDone::ByOther),
                    Ok(None) | Err(_) => {}
                }
            } else {
                self.left_github();
            }
            if passes.is_some()
                && let Some(wait) = MERGE_RETRY_WAITS.get(tries - 1)
            {
                tokio::select! {
                    biased;
                    why = self.until_stopped() => bail!("{why}"),
                    () = tokio::time::sleep(merge_retry_wait(*wait)) => {}
                }
                continue;
            }
            let tried = match tries {
                1 => "tried once".to_owned(),
                n => format!("tried {n} times"),
            };
            let why = passes.map_or_else(|| tried.clone(), |why| format!("{why}; {tried}"));
            bail!(
                "{} refused the merge at {} ({why}): {}",
                self.creds.host_name(),
                at.format("%H:%M"),
                refusal.said
            );
        }
    }

    /// Follows the pull request the boss added to GitHub's merge queue, which its base
    /// branch's rules require (#2496), until the queue merges it or removes it. Its card says
    /// it is in GitHub's merge queue meanwhile. A merge the queue made is recorded once, even
    /// if the step ends meanwhile; the boss doesn't merge it any other way. Once `rule` keeps
    /// the merge with its owner (#4620), or another issue of a failing main holds one that its
    /// owner's Merge anyway put there, or a worker's review does (see [`Self::review_holds`]),
    /// the boss takes it out of the queue; while it can't, it tries again at each look, and the
    /// card says that the queue will still merge it.
    async fn follow_queue(
        &self,
        id: &str,
        without_ci: bool,
        line: &RepoLine,
        rule: &MergeRule,
    ) -> Result<MergeDone> {
        let shown = (self.github_queue.as_ref())
            .map(|follow| follow.shown.clone())
            .unwrap_or_default();
        *shown.lock().unwrap() = Some((IN_GITHUB_QUEUE.to_owned(), merge_queue::now_ms()));
        let result = self
            .follow_queue_until_done(id, without_ci, line, rule, &shown)
            .await;
        *shown.lock().unwrap() = None;
        // Merged, or taken out. One it stopped following may still be there.
        if result.is_ok() {
            self.left_github();
        }
        result
    }

    /// Changes what the queues' file keeps of its pull request in GitHub's merge queue (#4620).
    fn keep_on_github(&self, change: impl FnOnce(&mut merge_queue::Queues, &str)) -> Result<()> {
        if let Some(QueueTurn { path, run }) =
            (self.github_queue.as_ref()).and_then(|follow| follow.queues.as_ref())
        {
            merge_queue::update_all(path, |queues| change(queues, run))?;
        }
        Ok(())
    }

    fn left_github(&self) {
        let left =
            self.keep_on_github(|queues, run| queues.left_github(run, self.step, &self.ready.head));
        if let Err(error) = left {
            eprintln!("could not update the merge queue: {error:#}");
        }
    }

    async fn follow_queue_until_done(
        &self,
        id: &str,
        without_ci: bool,
        line: &RepoLine,
        rule: &MergeRule,
        shown: &GithubQueue,
    ) -> Result<MergeDone> {
        let host = self.creds.host_name();
        let say = |words: String| {
            if let Some((said, _)) = &mut *shown.lock().unwrap() {
                *said = words;
            }
        };
        let started = std::time::Instant::now();
        let mut failed = 0;
        let mut stopped = None;
        let mut taken_out = None;
        loop {
            match self.creds.merge_queue_state(self.slug, self.ready).await {
                Ok(QueueState::Merged { by_boss: true }) => {
                    line.merged();
                    self.record(id, without_ci).await;
                    return Ok(MergeDone::ByBoss);
                }
                Ok(QueueState::Merged { by_boss: false }) => return Ok(MergeDone::ByOther),
                // A queue that just let it go may still list it.
                Ok(_) | Err(_) if taken_out.is_some() => {
                    return Ok(taken_out.unwrap_or(MergeDone::Kept));
                }
                Ok(QueueState::Removed(why)) => {
                    self.left_github();
                    bail!("{host}'s merge queue removed the pull request: {why}")
                }
                Ok(QueueState::Queued) => {
                    failed = 0;
                    // Merge anyway was for the issue it named, not for a later one.
                    let held = self.through.released.is_some() && matches!(self.held(), Ok(true));
                    let kept = held || !self.boss_may(rule);
                    if !kept && !self.review_holds(id).await {
                        say(IN_GITHUB_QUEUE.to_owned());
                    } else {
                        match self.creds.dequeue(self.slug, id, self.ready).await {
                            // The queue may have merged it first: it looks once more.
                            Ok(()) => {
                                taken_out = Some(if kept {
                                    MergeDone::Kept
                                } else {
                                    MergeDone::Held
                                });
                                continue;
                            }
                            Err(error) => {
                                let why = crate::runs::one_line(&format!("{error:#}"));
                                say(format!("{STAYS_IN_GITHUB_QUEUE} ({why})"));
                            }
                        }
                    }
                }
                Err(error) => {
                    failed += 1;
                    if failed >= GITHUB_QUEUE_READS {
                        return Err(error.context(format!(
                            "{host}'s merge queue couldn't be read {failed} times in a row"
                        )));
                    }
                }
            }
            if let Some(why) = stopped {
                bail!("{why}; it is still in {host}'s merge queue");
            }
            if started.elapsed() >= GITHUB_QUEUE_LIMIT {
                bail!(
                    "{host}'s merge queue hadn't merged it in {}; it is left there to its owner",
                    crate::pulls::duration_words(GITHUB_QUEUE_LIMIT)
                );
            }
            // Stopped meanwhile, it looks once more: a merge the queue made is still recorded.
            tokio::select! {
                biased;
                why = self.until_stopped() => stopped = Some(why),
                () = tokio::time::sleep(merge_retry_wait(GITHUB_QUEUE_POLL)) => {}
            }
        }
    }

    /// Resolves once the plan is cancelled or the step ends: why.
    async fn until_stopped(&self) -> &'static str {
        let step = async {
            match self.stopped {
                Some(stopped) => stopped.cancelled().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = self.cancelled.cancelled() => "the plan was cancelled",
            () = step => "the step ended before the boss could merge",
        }
    }

    async fn recheck(&self, how: &Recheck<'_>) -> Result<PlanMergeCheck> {
        let (creds, slug, ready) = (self.creds, self.slug, self.ready);
        let check = async {
            match *how {
                Recheck::Ready {
                    host,
                    branch,
                    wait,
                    strict,
                    labeled,
                } => {
                    creds
                        .check_ready(host, slug, branch, ready, wait, strict, None, labeled)
                        .await
                }
                Recheck::Unattended {
                    host,
                    pull,
                    branch,
                    signed,
                    strict,
                } => {
                    let since = Instant::now();
                    let mut seen = UnattendedSeen {
                        behind_ok: strict,
                        ..UnattendedSeen::default()
                    };
                    loop {
                        match creds
                            .check_unattended(host, slug, pull, branch, signed, &mut seen)
                            .await?
                        {
                            UnattendedPull::Ready { id, ready: now } if now.head == ready.head => {
                                let target = PullBase {
                                    branch: now.base,
                                    commit: now.base_commit,
                                };
                                target.require(ready)?;
                                // Read again right before the try: a person or another boss
                                // may have moved the base branch since its CI ran (#3115).
                                if strict && let Some(base) = creds.behind_base(slug, ready).await?
                                {
                                    return Ok(PlanMergeCheck::Behind { base });
                                }
                                return Ok(PlanMergeCheck::Ready(id, target));
                            }
                            UnattendedPull::Ready { .. } => {
                                bail!("the pull request's head changed on {}", creds.host_name())
                            }
                            UnattendedPull::Waiting(why) => {
                                if since.elapsed() >= UNATTENDED_RECHECK {
                                    bail!("{why}");
                                }
                                let mut every = merge_retry_wait(Duration::from_secs(5));
                                if let Some(github) = creds.github() {
                                    every = rate_limit::pace(&github.host, &github.user, every);
                                    self.agent.report_github_rate(&github.host, &github.user);
                                }
                                tokio::time::sleep(every.min(UNATTENDED_RECHECK)).await;
                            }
                            UnattendedPull::Merged => bail!("the pull request was merged"),
                            UnattendedPull::Closed => bail!("the pull request was closed"),
                        }
                    }
                }
            }
        };
        tokio::select! {
            biased;
            why = self.until_stopped() => bail!("{why}"),
            checked = check => checked,
        }
    }

    /// Whether it still has the turn it took in its merge queue, if it took one (#3042). One
    /// that merges `off_queue` has none once the strict merge queue is turned on: it joins it.
    fn has_turn(&self, off_queue: bool) -> bool {
        match &self.turn {
            Some(turn) => merge_queue::read_all(&turn.path).has_turn(&turn.run, self.step),
            None if off_queue => !self.profile.reload().is_ok_and(|current| {
                current.config.plan_merge == PlanMerge::Auto
                    && current.config.plan_merge_queue == PlanMergeQueue::Strict
            }),
            None => true,
        }
    }

    /// Resolves once it no longer has its turn (see [`Self::has_turn`]), looked at every few
    /// seconds; never when it took none.
    async fn until_turn_lost(&self, off_queue: bool) {
        if self.turn.is_none() && !off_queue {
            return std::future::pending().await;
        }
        loop {
            tokio::time::sleep(merge_retry_wait(TURN_POLL)).await;
            if !self.has_turn(off_queue) {
                return;
            }
        }
    }

    /// Whether the boss may merge it by the settings as saved now (#4620): one they keep with its
    /// owner only while their Merge anyway stands for this head.
    fn boss_may(&self, rule: &MergeRule) -> bool {
        rule.with_anyway(self.through.anyway_for(&self.ready.head))
            .boss_may(self.profile)
    }

    /// Whether its repository's main started failing (#1879, see [`main_failing`]), or a release's
    /// version bump started merging (#4743), while the boss checked it, so the plan holds it; or
    /// it waits for a worker's review of its head, as its repository's owner turned that on
    /// meanwhile (#4770).
    fn held(&self) -> Result<bool> {
        let current = self.profile.reload()?;
        let (through, issues) = (&self.through, &self.task.issues);
        Ok(through.held_by(&current, self.slug, issues).is_some()
            || through
                .release(&current, self.slug, self.ready.number, issues)
                .is_some()
            || self.waits_for_review(&current))
    }

    /// Whether its head waits for a worker's review (#4770), by `current`'s settings.
    fn waits_for_review(&self, current: &Profile) -> bool {
        let (pull, now) = (pull_ref(self.ready), merge_queue::now_ms());
        let known = (self.started.duration_since(SystemTime::UNIX_EPOCH).ok())
            .and_then(|started| u64::try_from(started.as_millis()).ok())
            .unwrap_or(now);
        review_wait::gate(current, &pull, &self.ready.head, known, now).waits()
    }

    /// Whether a worker's review holds pull request `id` while it is in GitHub's merge queue
    /// (#4770): one came that requests a change or opened a thread, or the repository's owner
    /// turned the wait for one on. What the boss can't read now, it reads at its next look.
    async fn review_holds(&self, id: &str) -> bool {
        let Ok(current) = self.profile.reload() else {
            return false;
        };
        let pull = pull_ref(self.ready);
        self.waits_for_review(&current)
            || open_peer_thread(&current, self.creds, &pull, id)
                .await
                .is_ok_and(|open| open.is_some())
    }

    /// Reads the review threads of pull request `id` right before its merge (#3363): one with a
    /// comment after the reply of a round that resolved it holds the merge, and the boss opens
    /// it again for the step's next round; so does one the boss opened again that no round
    /// answered yet. One the boss opened that is resolved again with no new comment was
    /// resolved by a person, and doesn't. Threads it can't read, or one it can't open again,
    /// hold the merge too, until its next pass.
    async fn review_threads(&self, id: &str) -> Option<ThreadsHold> {
        let mut hold = ThreadsHold {
            pull: id.to_owned(),
            opened: BTreeSet::new(),
            reopen_failed: false,
            unseen: false,
            note: String::new(),
            read_error: None,
        };
        let found = match self.creds.reopened_threads(self.slug, id).await {
            Ok(found) => found,
            Err(error) => {
                hold.read_failed(error);
                return Some(hold);
            }
        };
        if found.is_empty() {
            let pull = pull_ref(self.ready);
            match open_peer_thread(self.profile, self.creds, &pull, id).await {
                Ok(None) => {}
                Ok(Some(at)) => {
                    let open = format!("a worker's review thread is open ({at})");
                    return Some(ThreadsHold::unseen(&anyhow::anyhow!(open)));
                }
                Err(error) => {
                    hold.read_failed(error);
                    return Some(hold);
                }
            }
        }
        let (mut named, mut failed) = (Vec::new(), Vec::new());
        let mut redos = Vec::new();
        for thread in found {
            let key = format!("{}:{}", thread.id, thread.latest);
            if thread.resolved {
                if OPENED_AGAIN.lock().unwrap().contains(&key) {
                    continue;
                }
                if let Err(error) = self.creds.unresolve_thread(&thread.id).await {
                    let why = crate::redact::redact(&format!("{error:#}")).0;
                    let failure = format!(
                        "{} ({})",
                        thread.named(),
                        super::cut_text(&crate::runs::one_line(&why), 200)
                    );
                    if thread.boss_redo {
                        hold.reopen_failed = true;
                        redos.push(format!(
                            "the boss asked for {failure} to be redone but couldn't reopen it; \
                             it tries again on its next pass"
                        ));
                    } else {
                        failed.push(failure);
                    }
                    continue;
                }
                OPENED_AGAIN.lock().unwrap().insert(key);
            }
            if thread.boss_redo {
                redos.push(format!(
                    "the boss asked for {} to be redone",
                    thread.named()
                ));
            } else {
                named.push(thread.named());
            }
            hold.opened.insert(thread.id);
        }
        let mut note = match named.as_slice() {
            [] => String::new(),
            _ => format!(
                "the boss held the merge: a comment came on {} after a round resolved it, so the \
                 boss opened it again for the step's next round",
                named.join(", ")
            ),
        };
        // Still resolved, the thread is out of the step's rounds' sight: the boss tries to open
        // it again on its next pass.
        if !failed.is_empty() {
            hold.reopen_failed = true;
            if !note.is_empty() {
                note.push_str("; ");
            }
            note.push_str(&format!(
                "the boss didn't merge: a comment came on {} after a round resolved it, but the \
                 boss couldn't open it again; it tries again on its next pass",
                failed.join(", ")
            ));
        }
        for redo in redos {
            if !note.is_empty() {
                note.push_str("; ");
            }
            note.push_str(&redo);
        }
        if note.is_empty() {
            return None;
        }
        hold.note = crate::redact::redact(&note).0;
        Some(hold)
    }

    /// Whether the boss may still merge for the owner: automatic merges are on, with the
    /// same GitHub account, and the step goes on.
    fn confirm(&self) -> Result<()> {
        let current = self.profile.reload()?;
        if current.config.plan_merge != PlanMerge::Auto {
            bail!("automatic merges were turned off");
        }
        self.creds.confirm_account(&current, self.slug)?;
        self.permitted()?;
        if self.cancelled.requested()
            || self.stopped.is_some_and(RunCancellation::requested)
            || self.agent.standby()
        {
            bail!("the step stopped before the boss could merge");
        }
        Ok(())
    }

    /// Whether the run may still write to its pull request there: a release's bump only while
    /// its owner lets the boss release that repository (#4742).
    fn permitted(&self) -> Result<()> {
        if !self.through.release {
            return Ok(());
        }
        let folder = self.task.share.as_deref();
        permitted(self.profile, folder, Some((self.host, self.slug)))
    }

    /// Asks the host to merge the base branch into the pull request's, while it still may.
    async fn update_branch(&self) -> Result<BranchUpdate> {
        self.permitted()?;
        self.creds
            .update_branch(self.host, self.slug, self.ready)
            .await
    }

    /// Audits the boss's merge, comments on the pull request and says so in the activity.
    /// `without_ci`: the checks the step's agent ran without CI decided, which it names
    /// (#1153).
    async fn record(&self, id: &str, without_ci: bool) {
        let (agent, creds, ready) = (self.agent, self.creds, self.ready);
        let step = self.step;
        let location = self.run.map_or_else(
            || format!("step {step}"),
            |run| format!("step {step} of run {run}"),
        );
        let decided = ready
            .without_ci
            .as_deref()
            .filter(|_| without_ci)
            .map(|record| {
                let who = agent
                    .peers()
                    .into_iter()
                    .find(|peer| peer.id.to_string() == record.signer_id)
                    .map_or_else(|| "the step's agent".to_owned(), |peer| peer.name);
                format!(
                    "This repository has no CI: it merged on {}.",
                    crate::pulls::checks_without_ci(record, &who)
                )
            });
        let mut text = format!(
            "{}{} for its owner ({location}, head {}, {}).",
            crate::audit::MERGE_RECORD,
            ready.url,
            ready.head,
            creds.account_words()
        );
        // Its owner as people read them, if they gave themselves a name (#1890).
        let owner = self
            .profile
            .reload()
            .ok()
            .and_then(|profile| profile.chosen_name())
            .unwrap_or_else(|| "its owner".to_owned());
        let mut said = format!("The Proofkin boss merged this pull request for {owner}.");
        if let Some(decided) = &decided {
            text += &format!(" {decided}");
            said += &format!("\n\n{decided}");
        }
        let mut entry = AuditEntry::from_result(
            agent.name(),
            &agent.id(),
            self.task_id,
            self.task,
            Some(Access::Full),
            Ok(()),
            self.started,
        );
        entry.origin = Some(text.clone());
        entry.automatic_merge = true;
        AuditLog::new(self.profile.audit_path()).record(&entry);
        let comment = creds.comment(id, &said).await;
        agent.report_automatic_merge(match comment {
            Ok(()) => text,
            Err(error) => format!(
                "{text} It couldn't comment on {}: {}",
                creds.host_name(),
                crate::redact::redact(&format!("{error:#}")).0
            ),
        });
    }
}

/// An open review thread of `pull` that a review the boss asked its workers for opened, also one
/// whose answer it still waits for or never got, where its merge waits for one (#4770): the
/// merge's other checks count only the threads of accounts that can write to the repository, and
/// a worker's may not.
async fn open_peer_thread(
    profile: &Profile,
    creds: &dyn MergeHost,
    pull: &PullRef,
    id: &str,
) -> Result<Option<String>> {
    let Some(github) = creds.github().filter(|_| review_wait::is_on(profile, pull)) else {
        return Ok(None);
    };
    let records = ReviewRecords::of(profile);
    let posted: Vec<_> = (records.of_pull(Side::Asked, &pull.url)?.iter())
        .filter_map(ReviewRecord::posted)
        .collect();
    let pending = records.pending(&pull.url)?;
    reviews::open_thread_of(github, id, &posted, &pending).await
}

/// Takes what a batch did with the step's pull request (#1174): the plan records a merge the
/// batch made as it records its own, and a merge it left to its owner says why. It holds this
/// agent busy until the run has taken that in (#1800).
fn spawn_outcome(
    jobs: &mut JoinSet<Attempt>,
    agent: &Agent,
    profile: &Profile,
    run: Option<String>,
    step: &str,
    sent: &SentStep,
    outcome: Outcome,
) {
    let (agent, profile) = (agent.clone(), profile.clone());
    let (step, sent) = (step.to_owned(), sent.clone());
    let section = agent.try_run_section();
    jobs.spawn(async move {
        let note = match &outcome.done {
            Done::Merged => {
                record_batch_merge(&agent, &profile, run.as_deref(), &step, &sent, &outcome).await;
                String::new()
            }
            Done::MergedByOther => String::new(),
            Done::Left(note) => note.clone(),
        };
        Attempt {
            step,
            task: sent.task_id,
            kind: AttemptKind::Merge(outcome.head),
            note,
            section,
        }
    });
}

/// Records a merge a batch made for the step, as [`MergeFor::record`] records the boss's, with
/// the account the boss merges with on the repository's host (#1894).
async fn record_batch_merge(
    agent: &Agent,
    profile: &Profile,
    run: Option<&str>,
    step: &str,
    sent: &SentStep,
    outcome: &Outcome,
) {
    let SentWork::Task { task, .. } = &sent.work else {
        return;
    };
    let host = repo_host(&outcome.repo);
    let creds = match crate::pulls::merge_host(profile, host, &outcome.slug).await {
        Ok(creds) => creds,
        Err(error) => {
            eprintln!("could not record the merge of {}: {error:#}", outcome.url);
            return;
        }
    };
    let ready = ReadyPullRequest {
        url: outcome.url.clone(),
        number: outcome.number,
        head: outcome.head.clone(),
        base: String::new(),
        base_commit: String::new(),
        without_ci: None,
    };
    let cancelled = RunCancellation::default();
    let merge = MergeFor {
        agent,
        profile,
        creds: creds.as_ref(),
        run,
        step,
        task_id: sent.task_id,
        task,
        host,
        slug: &outcome.slug,
        ready: &ready,
        cancelled: &cancelled,
        stopped: None,
        started: SystemTime::now(),
        through: ThroughHold::default(),
        github_queue: None,
        turn: None,
    };
    merge.record(&outcome.id, false).await;
}

/// Finds whether CI runs on the batch branches of repository `slug` (its queue key `repo`),
/// and records it in the queues at `path` (#1174): on GitHub, as its workflows say; on Azure
/// Repos, as its default branch's policies say (#1894). When the boss can't tell, its pull
/// requests go one at a time.
async fn check_batch_trigger(profile: &Profile, path: &Path, repo: &str, slug: &str) {
    let host = repo_host(repo);
    let found = match crate::pulls::merge_host(profile, host, slug).await {
        Ok(creds) => creds.batch_trigger_missing(slug).await,
        Err(error) => Err(error),
    };
    let missing = found.unwrap_or_else(|error| {
        let why = crate::redact::redact(&format!("{error:#}")).0;
        let read = match RepoHost::of_host(host) {
            RepoHost::Github => "workflows",
            RepoHost::AzureRepos => "branch policies",
        };
        Some(format!(
            "the boss couldn't read the repository's {read}: {}",
            super::cut_text(&crate::runs::one_line(&why), 300)
        ))
    });
    if let Err(error) = merge_queue::set_trigger(path, repo, missing) {
        eprintln!("could not update the merge queue: {error:#}");
    }
}

/// A batch a plan made (see [`Turn::Lead`], #1174): the boss builds the batch's branch, waits
/// for CI on it and merges its pull requests in order, each at the head CI tested there, so
/// the base branch ends with the tree CI tested. It does so on the repository's host (see
/// [`MergeHost`]), on GitHub or on Azure Repos (#1894), with the account it merges with there.
struct BatchLead {
    agent: Agent,
    profile: Profile,
    path: PathBuf,
    batch: Batch,
    /// When the plan made it, of its members' heads then.
    made_ms: u64,
    wait: ChecksWait,
    cancelled: RunCancellation,
    /// Requested once the plan ends: the batch is given up.
    stopped: RunCancellation,
}

impl BatchLead {
    /// Leads the batch, then ends it in the queues and deletes its branch: its pull requests
    /// that didn't merge take their turns again, alone after an error. Its merges hold this
    /// agent busy from the first on, and so does its end (#1800).
    async fn run(self) {
        let batch = &self.batch;
        let mut section = None;
        let creds = match self.host() {
            Ok(host) => crate::pulls::merge_host(&self.profile, host, &batch.slug)
                .await
                .map(|creds| (host, creds)),
            Err(error) => Err(error),
        };
        let (led, creds) = match creds {
            Ok((host, creds)) => (
                self.lead(creds.as_ref(), host, &mut section).await,
                Some(creds),
            ),
            Err(error) => (Err(error), None),
        };
        let end = led.unwrap_or_else(|error| {
            if self.cancelled.requested() || self.stopped.requested() {
                return BatchEnd::default();
            }
            eprintln!(
                "the boss gave up batch {} of {}: {error:#}",
                batch.n, batch.slug
            );
            BatchEnd {
                alone: batch.members.clone(),
                ..BatchEnd::default()
            }
        });
        // Its end, a failure that splits it above all, is recorded before its branch is
        // deleted: a member that leaves for its CI fix meanwhile is named as the one that
        // breaks it (#3041).
        if let Err(error) = merge_queue::end_batch(&self.path, batch, &end) {
            eprintln!("could not update the merge queue: {error:#}");
        }
        if section.is_none() {
            section = Some(self.agent.run_section().await);
        }
        if let Some(creds) = &creds {
            let branch = batch.branch();
            if let Err(error) = creds.delete_batch_branch(&batch.slug, &branch).await {
                eprintln!("could not delete {branch}: {error:#}");
            }
        }
        drop(section);
    }

    /// The host of the batch's repository, as its queue key names it.
    fn host(&self) -> Result<&str> {
        let slug = self.batch.slug.to_ascii_lowercase();
        self.batch
            .repo
            .strip_suffix(&format!("/{slug}"))
            .context("unexpected merge queue key")
    }

    /// Leads the batch through `creds`, on `host`: `merging` holds this agent busy from its
    /// first merge on (#1800). A train's first member (#3041) is tested at the head CI runs on
    /// now, and merges once it is ready there.
    async fn lead(
        &self,
        creds: &dyn MergeHost,
        host: &str,
        merging: &mut Option<RunSection>,
    ) -> Result<BatchEnd> {
        let mut batch = self.batch.clone();
        let slug = self.batch.slug.as_str();
        // Each is checked as for a merge of its own, but not against the current base: the
        // batch tests that. A train's first is checked once CI passed on its head.
        let mut base: Option<String> = None;
        let mut ids = Vec::new();
        for (index, member) in self.batch.members.iter().enumerate() {
            // CI still runs on a train's first, whose own plan looks at its review once it passed.
            let waits = !(batch.train && index == 0) && self.waits_for_review(member);
            if waits || !self.boss_may(host, member) {
                return Ok(alone(member));
            }
            // Before the others are built and tested with it.
            if let Err(error) = self.permitted(member) {
                eprintln!("#{} of {slug} goes alone: {error:#}", member.number);
                return Ok(alone(member));
            }
            let checked = if batch.train && index == 0 {
                let of = self.unless_stopped(creds.pull_base(slug, member.number));
                match of.await? {
                    Ok(of) => {
                        base = Some(of.branch);
                        continue;
                    }
                    Err(error) => {
                        eprintln!("the boss gave up train {} of {slug}: {error:#}", batch.n);
                        return Ok(BatchEnd::default());
                    }
                }
            } else {
                self.unless_stopped(self.check(creds, host, member)).await?
            };
            match checked {
                Ok((of, id)) if base.as_ref().is_none_or(|base| *base == of) => {
                    base = Some(of);
                    ids.push(id);
                }
                Ok(_) => return Ok(alone(member)),
                Err(error) => {
                    eprintln!("#{} of {slug} goes alone: {error:#}", member.number);
                    return Ok(alone(member));
                }
            }
            if self.keep(&batch, Stage::Building)?.is_err() {
                return Ok(BatchEnd::default());
            }
        }
        let base = base.context("the batch has no pull requests")?;
        if batch.train {
            // The head CI runs on now: the train tests it, and it merges at that head only.
            let first = &batch.members[0];
            let found = self.unless_stopped(creds.branch_head(slug, &first.branch));
            match found.await? {
                Ok(head) => batch.members[0].head = head,
                Err(error) => {
                    eprintln!("the boss gave up train {} of {slug}: {error:#}", batch.n);
                    return Ok(BatchEnd::default());
                }
            }
            if self.keep(&batch, Stage::Building)?.is_err() {
                return Ok(BatchEnd::default());
            }
        }
        let base_head = self
            .unless_stopped(creds.branch_head(slug, &base))
            .await??;
        let heads: Vec<(u64, &str)> = batch
            .members
            .iter()
            .map(|member| (member.number, member.head.as_str()))
            .collect();
        let branch = batch.branch();
        // Building its branch and starting CI on it hold this agent busy (#1800); waiting for
        // its CI doesn't.
        let building = self.agent.run_section().await;
        // The owner may take a release back at any of these reads and writes.
        let may_write = || {
            batch
                .members
                .iter()
                .try_for_each(|member| self.permitted(member))
        };
        let build = creds.build_batch(slug, &branch, &base_head, &heads, &may_write);
        let head = match self.unless_stopped(build).await? {
            Ok(BatchBuild::Built(head)) => head,
            // It conflicts with the base or those before it: its own turn finds which. A
            // train's first goes alone too, so the same train isn't built again behind it while
            // its CI runs; once ready, its merge checks it against the base as it is then.
            Ok(BatchBuild::Conflict(index)) => return Ok(alone(&batch.members[index])),
            Err(error) => {
                let refused = batch.members.iter().find(|m| self.permitted(m).is_err());
                let Some(member) = refused else {
                    return Err(error);
                };
                eprintln!("#{} of {slug} goes alone: {error:#}", member.number);
                return Ok(alone(member));
            }
        };
        // On GitHub, the branch's push started CI; on Azure Repos, the boss queues it (#1894).
        let start = creds.start_batch_ci(slug, &base, &branch, &head);
        let ci = self.unless_stopped(start).await??;
        if let BatchCi::Missing(missing) = &ci {
            merge_queue::set_trigger(&self.path, &batch.repo, Some(missing.clone()))?;
            return Ok(BatchEnd::default());
        }
        if self.keep(&batch, Stage::Testing)?.is_err() {
            return Ok(BatchEnd::default());
        }
        drop(building);
        let since = Instant::now();
        loop {
            let waited = since.elapsed();
            match self
                .unless_stopped(creds.batch_checks(slug, &branch, &head, &ci))
                .await??
            {
                ChecksVerdict::Passed => break,
                ChecksVerdict::Failed(_) => {
                    return Ok(BatchEnd {
                        failed: true,
                        ..BatchEnd::default()
                    });
                }
                ChecksVerdict::NotStarted if waited >= BATCH_CI_START_WAIT.min(self.wait.up_to) => {
                    let missing = format!(
                        "CI didn't start on the batch branch {} in {}: add a push trigger for \
                         'proofkin/queue/**' to the repository's CI workflow",
                        batch.branch(),
                        crate::pulls::duration_words(waited)
                    );
                    merge_queue::set_trigger(&self.path, &batch.repo, Some(missing))?;
                    return Ok(BatchEnd::default());
                }
                _ if waited >= self.wait.up_to => bail!(
                    "CI on the batch branch didn't finish in {}",
                    crate::pulls::duration_words(self.wait.up_to)
                ),
                _ => {}
            }
            self.unless_stopped(tokio::time::sleep(self.wait.every))
                .await?;
            if self.keep(&batch, Stage::Testing)?.is_err() {
                return Ok(BatchEnd::default());
            }
        }
        if batch.train {
            // CI passed on the train: it waits for its first's own CI at the head it tested,
            // then checks it as for a merge of its own.
            batch.passed = true;
            let since = Instant::now();
            loop {
                if self.keep(&batch, Stage::Testing)?.is_err() {
                    return Ok(BatchEnd::default());
                }
                if merge_queue::train_first_ready(&self.path, &batch) {
                    break;
                }
                if since.elapsed() >= self.wait.up_to {
                    eprintln!(
                        "the boss gave up train {} of {slug}: #{} wasn't ready in {}",
                        batch.n,
                        batch.members[0].number,
                        crate::pulls::duration_words(self.wait.up_to)
                    );
                    return Ok(BatchEnd::default());
                }
                self.unless_stopped(tokio::time::sleep(self.wait.every))
                    .await?;
            }
            let first = &batch.members[0];
            match self.unless_stopped(self.check(creds, host, first)).await? {
                Ok((of, id)) if of == base => ids.insert(0, id),
                Ok((of, _)) => {
                    eprintln!("#{} of {slug} now merges into {of}", first.number);
                    return Ok(BatchEnd::default());
                }
                Err(error) => {
                    eprintln!("#{} of {slug} can't merge: {error:#}", first.number);
                    return Ok(BatchEnd::default());
                }
            }
        }
        *merging = Some(self.agent.run_section().await);
        if self.keep(&batch, Stage::Merging)?.is_err() {
            return Ok(BatchEnd::default());
        }
        let line = repo_line(host, slug);
        let (_turn, _) = self.unless_stopped(line.turn(0)).await?;
        // Where the base branch should be: where the batch was built, then the commit each of
        // its own merges made there, never a read of the base someone else may have moved
        // meanwhile (#3115).
        let mut expected = base_head;
        for (index, (member, id)) in batch.members.iter().zip(&ids).enumerate() {
            if self.keep(&batch, Stage::Merging)?.is_err() || !self.may_merge(creds) {
                return Ok(BatchEnd::default());
            }
            // A setting keeps its merge with its owner since the batch was made (#4620): its own
            // plan takes it out of the queue, and the others are tested without it.
            if !self.boss_may(host, member) {
                return Ok(alone(member));
            }
            if let Err(error) = self.permitted(member) {
                eprintln!("#{} of {slug} goes alone: {error:#}", member.number);
                return Ok(alone(member));
            }
            // A batch may include another run's entry or an entry saved without a base.
            // Only its own run can verify an owner approval, so send protected changes
            // back through the individual check.
            let target = self
                .unless_stopped(creds.pull_base(slug, member.number))
                .await??;
            let ready = member_ready(member, target);
            if ready.base != base
                || !matches!(
                    self.unless_stopped(paths_left(creds, (host, slug), &ready))
                        .await?,
                    Ok(None)
                )
            {
                return Ok(alone(member));
            }
            let merged = self.merge(creds, (host, member), &ready, id, &base, &expected);
            match merged.await? {
                MemberMerge::Done(Done::Merged) => {
                    line.merged();
                    merge_queue::batch_merged(&self.path, &batch, member, id, Done::Merged)?;
                    let made = creds.pull_merge_commit(slug, &ready);
                    let Some(made) = self.unless_stopped(made).await?? else {
                        eprintln!(
                            "{} didn't say which commit #{} of {slug} merged as; batch {} \
                             stops and is made again",
                            creds.host_name(),
                            member.number,
                            batch.n
                        );
                        return Ok(BatchEnd::default());
                    };
                    expected = made;
                }
                // Merged by someone else, maybe at another head: the others are tested again.
                MemberMerge::Done(done) => {
                    merge_queue::batch_merged(&self.path, &batch, member, id, done)?;
                    return Ok(BatchEnd::default());
                }
                MemberMerge::Kept => return Ok(alone(member)),
                // Its host or its release's owner refused it: it and those after it take their
                // turns alone, where the boss checks each again and says why it can't merge one.
                MemberMerge::Refused => {
                    return Ok(BatchEnd {
                        alone: batch.members[index..].to_vec(),
                        ..BatchEnd::default()
                    });
                }
                // Someone else moved the base branch: the batch didn't test what merging the
                // rest would make, so it is made again on the new base.
                MemberMerge::BaseMoved(now) => {
                    eprintln!(
                        "{base} of {slug} moved to {now} outside batch {} before #{} merged; \
                         the batch is made again",
                        batch.n, member.number
                    );
                    return Ok(BatchEnd::default());
                }
            }
        }
        Ok(BatchEnd::default())
    }

    /// Checks a member as [`MergeHost::check_ready`] does for its own merge: its base branch
    /// and pull request ID.
    async fn check(
        &self,
        creds: &dyn MergeHost,
        host: &str,
        member: &Member,
    ) -> Result<(String, String)> {
        let slug = &self.batch.slug;
        let base = creds.pull_base(slug, member.number).await?;
        let wait = ChecksWait {
            every: self.wait.every,
            up_to: self.wait.up_to.min(BATCH_MEMBER_WAIT),
        };
        let ready = member_ready(member, base);
        match creds
            .check_ready(
                host,
                slug,
                &member.branch,
                &ready,
                wait,
                false,
                None,
                &LabeledChecks::default(),
            )
            .await?
        {
            PlanMergeCheck::Ready(id, target) => Ok((target.branch, id)),
            PlanMergeCheck::WithoutCi(..) => bail!("its repository has no CI"),
            PlanMergeCheck::Behind { base } => bail!("it is behind {base}"),
            PlanMergeCheck::Reran(check) => bail!("CI's `{check}` check was stuck in progress"),
            PlanMergeCheck::LabeledMissing(note) => bail!("{note}"),
        }
    }

    /// Merges a member at the head CI tested on the batch, trying again when its host's
    /// refusal passes (as [`MergeFor::merge`] does): what happened. Before each try, the first
    /// and each after a retry's wait, it reads base branch `base` again: once it is no longer
    /// at `expected`, where the batch was built or the commit its own last merge made, someone
    /// else moved it, and the member isn't merged (#3115).
    async fn merge(
        &self,
        creds: &dyn MergeHost,
        (host, member): (&str, &Member),
        ready: &ReadyPullRequest,
        id: &str,
        base: &str,
        expected: &str,
    ) -> Result<MemberMerge> {
        let slug = &self.batch.slug;
        let mut tries = 0;
        loop {
            let now = self.unless_stopped(creds.branch_head(slug, base)).await??;
            if now != expected {
                // A try whose answer was lost may have merged it, and moved the base itself.
                if tries > 0 {
                    match creds.merged(slug, ready).await {
                        Ok(Some(true)) => return Ok(MemberMerge::Done(Done::Merged)),
                        Ok(Some(false)) => return Ok(MemberMerge::Done(Done::MergedByOther)),
                        Ok(None) | Err(_) => {}
                    }
                }
                return Ok(MemberMerge::BaseMoved(now));
            }
            // A comment on a review thread a round resolved, or review threads the boss can't
            // read (#3363): the member goes alone, and its own merge reads them again first.
            let pull = pull_ref(ready);
            let found = async {
                Ok::<_, anyhow::Error>(
                    !creds.reopened_threads(slug, id).await?.is_empty()
                        || open_peer_thread(&self.profile, creds, &pull, id)
                            .await?
                            .is_some(),
                )
            };
            match self.unless_stopped(found).await? {
                Ok(false) => {}
                Ok(true) | Err(_) => {
                    eprintln!(
                        "the boss didn't merge #{} of {slug} with its batch: its review threads \
                         need a look first",
                        ready.number
                    );
                    return Ok(MemberMerge::Refused);
                }
            }
            // The batch or its release may have been stopped, or merges turned off, while it read
            // them.
            if !self.may_merge(creds) || self.permitted(member).is_err() {
                return Ok(MemberMerge::Refused);
            }
            if !self.boss_may(host, member) || self.waits_for_review(member) {
                return Ok(MemberMerge::Kept);
            }
            tries += 1;
            // Its host reads more before it merges: right before it does, it asks once more, and
            // then whether the boss may still make that very write.
            let still_may = || self.boss_may(host, member) && !self.waits_for_review(member);
            // Kept before it adds it to GitHub's merge queue (#4620, as [`MergeFor::merge`] does).
            let added = || {
                merge_queue::update_all(&self.path, |queues| {
                    queues.added_to_github(OnGithub {
                        run: member.run.clone(),
                        step: member.step.clone(),
                        repo: self.batch.repo.clone(),
                        slug: slug.clone(),
                        number: member.number,
                        url: member.url.clone(),
                        head: member.head.clone(),
                        at: merge_queue::now_ms(),
                    });
                })
            };
            let may = |write: MergeWrite| {
                ensure!(
                    self.may_merge(creds),
                    "the boss may no longer merge this batch"
                );
                self.permitted(member)?;
                if write == MergeWrite::Queue {
                    if member.release.is_some() {
                        may_queue(&self.profile, self.host()?, slug)?;
                    }
                    added().context(UNKEPT_QUEUE)?;
                }
                Ok(())
            };
            let error = match creds.merge(slug, id, ready, &still_may, &may).await {
                Ok(MergeStart::Kept) => return Ok(MemberMerge::Kept),
                Ok(MergeStart::Merged) => return Ok(MemberMerge::Done(Done::Merged)),
                // Its rules require GitHub's merge queue (#2496): the member goes alone,
                // and its own merge follows it in the queue, or its plan takes it out if a
                // setting keeps it with its owner by then (#4620).
                Ok(MergeStart::Queued) => {
                    // Again: one that was in the queue already wasn't added.
                    if let Err(error) = added() {
                        eprintln!("could not update the merge queue: {error:#}");
                    }
                    eprintln!(
                        "{} added #{} of {slug} to its merge queue; it is followed alone",
                        creds.host_name(),
                        ready.number
                    );
                    return Ok(MemberMerge::Refused);
                }
                Err(error) => error,
            };
            // A lost answer may hide a merge.
            match creds.merged(slug, ready).await {
                Ok(Some(true)) => return Ok(MemberMerge::Done(Done::Merged)),
                Ok(Some(false)) => return Ok(MemberMerge::Done(Done::MergedByOther)),
                Ok(None) | Err(_) => {}
            }
            let refusal = error.downcast_ref::<MergeRefusal>();
            let passes = refusal.and_then(MergeRefusal::passes);
            if refusal.is_some() && passes.is_none() {
                let left = merge_queue::update_all(&self.path, |queues| {
                    queues.left_github(&member.run, &member.step, &member.head);
                });
                if let Err(error) = left {
                    eprintln!("could not update the merge queue: {error:#}");
                }
            }
            let Some(wait) = MERGE_RETRY_WAITS
                .get(tries - 1)
                .filter(|_| passes.is_some())
            else {
                eprintln!(
                    "{} refused to merge #{} of {slug}: {error:#}",
                    creds.host_name(),
                    ready.number
                );
                return Ok(MemberMerge::Refused);
            };
            let waited = self.unless_stopped(tokio::time::sleep(merge_retry_wait(*wait)));
            if waited.await.is_err() || !self.may_merge(creds) {
                return Ok(MemberMerge::Refused);
            }
        }
    }

    /// Whether the boss may still merge for the owners, as [`MergeFor::confirm`] checks: with
    /// the account it merges with on the repository's host.
    fn may_merge(&self, creds: &dyn MergeHost) -> bool {
        let Ok(current) = self.profile.reload() else {
            return false;
        };
        current.config.plan_merge == PlanMerge::Auto
            && current.config.plan_merge_queue == PlanMergeQueue::Strict
            && current.config.plan_merge_freeze.is_none()
            && creds.confirm_account(&current, &self.batch.slug).is_ok()
            && !self.cancelled.requested()
            && !self.agent.standby()
    }

    /// Whether the boss may merge `member` by itself, by the settings as saved now (#4620):
    /// another plan may have opened it. One queued by an older release doesn't say, so it goes
    /// alone.
    fn boss_may(&self, host: &str, member: &Member) -> bool {
        member.asks.clone().is_some_and(|asks| {
            let repo = StepRepo {
                host: Some(host.to_owned()),
                slug: self.batch.slug.clone(),
            };
            asks.in_repo(Some(repo)).boss_may(&self.profile)
        })
    }

    /// Whether `member`'s head waits for a worker's review (#4770), by the settings and the
    /// reviews as saved now.
    fn waits_for_review(&self, member: &Member) -> bool {
        let pull = PullRef {
            number: member.number,
            url: member.url.clone(),
        };
        let now = merge_queue::now_ms();
        self.profile.reload().map_or(true, |current| {
            review_wait::gate(&current, &pull, &member.head, self.made_ms, now).waits()
        })
    }

    /// Whether `member` may still merge: a release's bump only while its owner lets the boss
    /// release its repository (#4742). Refused, it goes alone, where its own run says why.
    fn permitted(&self, member: &Member) -> Result<()> {
        let Some(folder) = &member.release else {
            return Ok(());
        };
        let target = (self.host()?, self.batch.slug.as_str());
        permitted(&self.profile, Some(folder), Some(target))
    }

    /// Marks `batch`, as its lead found it, seen in `stage`; `Err` says why it can't go on.
    fn keep(&self, batch: &Batch, stage: Stage) -> Result<std::result::Result<Batch, String>> {
        merge_queue::keep_batch(&self.path, batch, stage)
    }

    /// Runs `work` unless the plan is cancelled or ends first.
    async fn unless_stopped<T>(&self, work: impl Future<Output = T>) -> Result<T> {
        tokio::select! {
            biased;
            () = self.cancelled.cancelled() => bail!("the plan was cancelled"),
            () = self.stopped.cancelled() => bail!("the plan ended"),
            done = work => Ok(done),
        }
    }
}

/// How a batch member's merge ended (see [`BatchLead::merge`]).
enum MemberMerge {
    /// It merged: by the boss, or by someone else.
    Done(Done),
    /// Its host refused it or added it to GitHub's merge queue, or its release was stopped.
    Refused,
    /// A setting keeps its merge with its owner (#4620), or it waits for a worker's review
    /// (#4770): the boss didn't merge it.
    Kept,
    /// Someone else moved the base branch, to this commit, before a try.
    BaseMoved(String),
}

/// A batch's end with `member` taking its turns alone from now on.
fn alone(member: &Member) -> BatchEnd {
    BatchEnd {
        alone: vec![member.clone()],
        ..BatchEnd::default()
    }
}

fn member_ready(member: &Member, base: PullBase) -> ReadyPullRequest {
    ReadyPullRequest {
        url: member.url.clone(),
        number: member.number,
        head: member.head.clone(),
        base: base.branch,
        base_commit: base.commit,
        without_ci: None,
    }
}

/// Why no message asks code owners to approve a pull request the boss watches alone (#4783): the
/// boss only looks whether it can merge it, not what it waits for.
const WATCHED_ALONE: &str = "its worker is gone, and the boss only watches it for merging: stop \
                             the run and resume it on a peer that can take it over";

pub(super) fn watch_progress(pull: &ContinuedPull, text: &str, waiting: Waiting) -> Progress {
    let pr = &pull.request.pull;
    Progress {
        pull: Some(pr.clone()),
        waiting: Some(waiting),
        needs: (waiting == Waiting::Person).then(|| PullNeeds::person(text)),
        approval: Some(Box::new(ApprovalReport {
            needed: None,
            unread: Some(WATCHED_ALONE.to_owned()),
            approved: false,
        })),
        ..Progress::new(
            Phase::PullRequest,
            format!("pull request #{}: {text} ({})", pr.number, pr.url),
        )
    }
}

/// The place of a pull request the boss merges without its peer in its repository's merge
/// queue, under the strict merge queue (#3115). It takes its turn alone, as one that can't be
/// tested in a batch does, and merges only then; it leaves the queue once dropped.
struct UnattendedQueue {
    path: PathBuf,
    /// Its run's key in the queues: the run's ID, or a token of its own.
    run: String,
    step: String,
    host: String,
    slug: String,
    number: u64,
    url: String,
    /// What its plan says about who merges it, for another plan that merges it (#4620).
    asks: MergeAsk,
    joined: bool,
    /// Its update: the boss found it behind its base branch and merged that in, and it keeps
    /// its place while CI runs on the merge.
    updating: Option<Updating>,
    /// Since when its host has made it wait, as when it computes its mergeability again once
    /// the base moved: it keeps its place for up to [`HOST_WAIT_GRACE`].
    waiting_since: Option<Instant>,
}

impl UnattendedQueue {
    fn new(
        profile: &Profile,
        ctx: &RunContext,
        step: &str,
        repo: (&str, &str),
        pr: &PullRef,
    ) -> Self {
        let run = ctx.run_id.clone().unwrap_or_else(|| {
            format!(
                "watch-{}-{}-{step}",
                std::process::id(),
                merge_queue::now_ms()
            )
        });
        if let Some(pull) = ctx.resume.pulls.get(step) {
            adopt_on_github(&profile.merge_queue_path(), &run, step, pull);
        }
        Self {
            path: profile.merge_queue_path(),
            run,
            step: step.to_owned(),
            host: repo.0.to_owned(),
            slug: repo.1.to_owned(),
            number: pr.number,
            url: pr.url.clone(),
            asks: MergeAsk::default(),
            joined: false,
            updating: None,
            waiting_since: None,
        }
    }

    /// Joins its repository's queue at the end, or keeps its place there and marks it seen;
    /// `held` while its repository's main is failing (#1879), a release's bump merges (#4743) or
    /// it waits for a worker's review (#4770).
    fn join(&mut self, held: bool) {
        let entry = Entry::new(
            &self.host,
            &self.slug,
            self.number,
            &self.url,
            &self.run,
            &self.step,
        )
        .with_held(held)
        .with_asks(self.asks.clone());
        match merge_queue::join(&self.path, entry) {
            Ok(_) => self.joined = true,
            Err(error) => eprintln!("could not join the merge queue: {error:#}"),
        }
    }

    /// Joins its queue, or keeps its place there: whether it is its turn, which it then takes
    /// alone.
    fn take_turn(&mut self) -> bool {
        self.join(false);
        matches!(
            merge_queue::turn(&self.path, &self.run, &self.step, 1),
            Ok((_, Turn::Alone))
        )
    }

    /// Whether it still has the turn it took (see [`merge_queue::Queues::has_turn`]).
    fn has_turn(&self) -> bool {
        merge_queue::read_all(&self.path).has_turn(&self.run, &self.step)
    }

    /// Its turn, for [`MergeFor`] to check before each try.
    fn turn(&self) -> QueueTurn {
        QueueTurn {
            path: self.path.clone(),
            run: self.run.clone(),
        }
    }

    /// Takes it out of GitHub's merge queue if the boss added it there before this agent
    /// restarted (#4620), however it stands otherwise: what its card says while that fails.
    async fn leave_github(&self, profile: &Profile) -> Option<String> {
        let queues = merge_queue::read_all(&self.path);
        let on = queues.on_github(&self.run, &self.step)?;
        let left = async {
            let current = profile.reload()?;
            let creds = crate::pulls::merge_host(&current, &self.host, &self.slug).await?;
            leave_github(creds.as_ref(), on).await
        };
        if let Err(error) = left.await {
            let why = waiting_reason(&error);
            return Some(format!("{STAYS_IN_GITHUB_QUEUE} ({why})"));
        }
        let left = merge_queue::update_all(&self.path, |queues| {
            queues.left_github(&self.run, &self.step, &on.head);
        });
        if let Err(error) = left {
            eprintln!("could not update the merge queue: {error:#}");
        }
        None
    }

    /// Forgets that it was in GitHub's merge queue, once it merged or closed.
    fn ended_on_github(&self) {
        if merge_queue::read_all(&self.path)
            .on_github(&self.run, &self.step)
            .is_none()
        {
            return;
        }
        let ended = merge_queue::update_all(&self.path, |queues| {
            queues.ended_on_github(&self.run, &self.step);
        });
        if let Err(error) = ended {
            eprintln!("could not update the merge queue: {error:#}");
        }
    }

    /// Its place in its queue, in words, as its card shows it.
    fn place(&self) -> Option<String> {
        merge_queue::read_all(&self.path).shown(&self.run, &self.step, merge_queue::now_ms())
    }

    /// Whether its host has made it wait for less than [`HOST_WAIT_GRACE`] in a row.
    fn brief_wait(&mut self) -> bool {
        self.waiting_since
            .get_or_insert_with(Instant::now)
            .elapsed()
            < HOST_WAIT_GRACE
    }

    fn leave(&mut self) {
        self.updating = None;
        self.waiting_since = None;
        if std::mem::take(&mut self.joined)
            && let Err(error) = merge_queue::leave(&self.path, &self.run, &[&self.step])
        {
            eprintln!("could not leave the merge queue: {error:#}");
        }
    }

    /// Takes it out of its queue once it merged (see [`merge_queue::Queues::merged`]).
    fn merged(&mut self) {
        self.updating = None;
        if std::mem::take(&mut self.joined)
            && let Err(error) = merge_queue::merged(&self.path, &self.run, &self.step)
        {
            eprintln!("could not leave the merge queue: {error:#}");
        }
    }

    /// Marks it seen while it keeps its place, so no reader drops it.
    fn seen(&self) {
        if self.joined
            && let Err(error) = merge_queue::mark_seen(&self.path, &self.run, &[&self.step])
        {
            eprintln!("could not update the merge queue: {error:#}");
        }
    }

    /// Marks it seen every [`SEEN_EVERY`] while the boss merges it, which may take longer
    /// than [`merge_queue::STALE`] with its checks and retries; never resolves.
    async fn keep_seen(&self) -> std::convert::Infallible {
        loop {
            tokio::time::sleep(SEEN_EVERY).await;
            self.seen();
        }
    }

    /// Resolves once it has its turn, when `waiting` for it, looking every
    /// [`merge_queue::POLL`]; meanwhile marks it seen every [`SEEN_EVERY`], so no reader drops
    /// it. Never while it isn't queued.
    async fn until_turn(&self, waiting: bool) {
        if !self.joined {
            return std::future::pending().await;
        }
        let mut seen = Instant::now();
        let tick = if waiting {
            merge_queue::POLL
        } else {
            SEEN_EVERY
        };
        loop {
            tokio::time::sleep(tick).await;
            if waiting && self.has_turn() {
                return;
            }
            if seen.elapsed() >= SEEN_EVERY {
                seen = Instant::now();
                if let Err(error) = merge_queue::mark_seen(&self.path, &self.run, &[&self.step]) {
                    eprintln!("could not update the merge queue: {error:#}");
                }
            }
        }
    }
}

impl Drop for UnattendedQueue {
    fn drop(&mut self) {
        self.leave();
    }
}

/// Has `say` put on its card what `shown` says while a pull request the boss watches alone is in
/// GitHub's merge queue, every [`merge_queue::POLL`]; never resolves.
async fn show_github_queue(
    shown: &GithubQueue,
    mut say: impl FnMut(String),
) -> std::convert::Infallible {
    loop {
        let words = (shown.lock().unwrap().as_ref()).map(|(words, _)| words.clone());
        if let Some(words) = words {
            say(words);
        }
        tokio::time::sleep(merge_queue::POLL).await;
    }
}

/// No clone or worker credentials: only verify readiness and, if allowed, merge it. As for a
/// pull request its folder's agent follows (#1510), the merge waits for the plan's sign-offs
/// that `approved` doesn't have yet, which the run keeps up to date, but for those after it.
/// Under the strict merge queue it merges only in its turn in its repository's queue, and only
/// while its head contains the base branch's current commit, read again right before each try:
/// when it doesn't, the boss merges the base in through the repository's host, and it keeps its
/// place while CI runs on the merge, and for a while when its host makes it wait (#3115).
#[allow(clippy::too_many_arguments)]
pub(super) async fn watch_without_peer(
    agent: &Agent,
    ctx: &RunContext,
    plan: &Plan,
    step: &Step,
    pull: &ContinuedPull,
    mut sent: SentStep,
    mut approved: watch::Receiver<BTreeSet<String>>,
    record_checks: bool,
    mut report: impl FnMut(Progress),
) -> Result<Delivered> {
    let repo = pull.repository()?;
    let (host, slug) = (repo.host.as_str(), repo.slug.as_str());
    let profile = ctx
        .owner_profile
        .as_ref()
        .context("the boss has no profile to watch the pull request")?;
    let pr = &pull.request.pull;
    let git = pull.git();
    let commit = git
        .commit
        .as_deref()
        .context("there is no signed commit for the pull request")?;
    let from = &pull.request.from;
    let mut task = LlmTask::new(
        step.provider,
        format!("Watch pull request #{} for merging", pr.number),
    );
    task.share.clone_from(&step.share);
    // The issues its pull request closes: one that names a failing main's fixes it (#1879).
    task.issues = closes(&sent).to_vec();
    keep(ctx, &step.id, &sent);
    let _receipt = ctx.run_id.as_deref().and_then(|run| {
        let receipt = Watching::keep_for_merge(
            &profile.pull_retries_dir(),
            run,
            &step.id,
            sent.task_id,
            pr,
            PullWork {
                peer: from.clone(),
                branch: git.branch.clone(),
                commit: commit.to_owned(),
                repo: Some(repo.clone()),
                workers: pull.request.workers.clone(),
            },
        );
        match receipt {
            Ok(receipt) => Some(receipt),
            Err(error) => {
                eprintln!(
                    "could not keep the watched pull request for run {run}, step {}: {error:#}",
                    step.id
                );
                None
            }
        }
    });
    // What it last said, how CI stood on the head then, its place in the merge queue, the
    // `.proofkin/` change its card showed, the head whose merge its owner may ask for, and who
    // merges it.
    let mut last = (String::new(), None, None, None, None, None);
    let mut pause_changes = ctx.pauses.subscribe();
    // Only a sign-off approved from now on wakes it: it reads which are once it is ready.
    approved.mark_unchanged();
    // What it last saw of the pull request: the head without CI checks, and since when
    // (#1367), and how CI stands on its head (#1399).
    let mut head_seen = UnattendedSeen::default();
    // The `.proofkin/` change of the ready head whose merge the boss left to its owner, which
    // its card shows for Merge as owner, and whether they approved it (#3040).
    let mut owner_change: Option<OwnerMerge> = None;
    // Its place in its repository's merge queue, under the strict merge queue (#3115).
    let mut queue = UnattendedQueue::new(profile, ctx, &step.id, (host, slug), pr);
    // The ready head it last saw, and since when (#4770).
    let mut ready_seen = (String::new(), 0);
    // The repository skills its merge makes too large (#5014).
    let mut skill_sizes = SkillSizes::default();
    // A merge holds this agent busy from its reserved head on, and once it merged, until the
    // run has taken the step's result in (#1800).
    let (merged, by_boss, creds, _merging) = loop {
        let started = SystemTime::now();
        // Its owner asked the boss to try a merge it left to them again (#1132), of the head
        // its card showed if it named one (#2623).
        if let Some(asked) = ctx.pauses.take_merge_retry(&step.id) {
            let asked_for = |head: &str| {
                asked
                    .as_deref()
                    .is_none_or(|asked| asked.eq_ignore_ascii_case(head))
            };
            sent.merge_attempts
                .retain(|head, note| note.is_empty() || !asked_for(head));
            keep(ctx, &step.id, &sent);
        }
        // Its owner approved the `.proofkin/` change the boss left to them (#3040): the boss
        // merges that head, in its turn. A restart forgets the change behind such a note: the
        // boss reads it again, so its owner may still approve it.
        if let Some(change) = owner_change.as_mut().filter(|change| !change.approved)
            && let Some(approval) = ctx.pauses.owner_merge(&step.id)
            && change.confirmed_by(&approval)
        {
            change.mark_approved(approval.by);
            sent.merge_attempts.remove(&change.head);
            keep(ctx, &step.id, &sent);
        }
        let known = owner_change.as_ref().map(|change| change.head.clone());
        let before = sent.merge_attempts.len();
        sent.merge_attempts
            .retain(|head, note| !note.contains(NEVER_ON_ITS_OWN) || known.as_ref() == Some(head));
        if sent.merge_attempts.len() != before {
            keep(ctx, &step.id, &sent);
        }
        // What its card shows of that change: while its merge is left to its owner, or once
        // they approved it.
        let shown_change = std::sync::Mutex::new(owner_change.clone());
        let line = repo_line(host, slug);
        let seen = line.merges();
        // Who merges it, by the settings as saved now (#4620).
        let its_repo = StepRepo {
            host: Some(host.to_owned()),
            slug: slug.to_owned(),
        };
        let ruling = MergeAsk::settle(plan, step, &ctx.pauses, Some(its_repo.clone()), profile);
        queue.asks = MergeAsk::of(plan, step, &ctx.pauses);
        // A setting keeps one the boss added to GitHub's merge queue before a restart (#4620): it
        // leaves the queue whether or not it is ready now, as GitHub merges it once it is.
        let stays = if ruling.boss_may {
            None
        } else {
            queue.leave_github(profile).await
        };
        let mut release = None;
        head_seen.open = None;
        let checked = async {
            let current = profile.reload()?;
            // On the repository's host, with the account the boss merges with there (#1894).
            let creds = crate::pulls::merge_host(&current, host, slug).await?;
            // Under the strict merge queue, a head behind its base takes its turn to be
            // brought up to date (#3115).
            head_seen.behind_ok =
                ruling.boss_may && current.config.plan_merge_queue == PlanMergeQueue::Strict;
            let state = creds
                .check_unattended(host, slug, pr, &git.branch, commit, &mut head_seen)
                .await?;
            // Held while its repository's main is failing (#1879), unless it fixes it or was
            // released.
            let through = ThroughHold::of(&current, ctx, plan, step);
            let failing = through.held_by(&current, slug, &task.issues);
            // So is it while a release merges its version bump there (#4743).
            release = through
                .release(&current, slug, pr.number, &task.issues)
                .filter(|_| failing.is_none());
            Ok::<_, anyhow::Error>((
                creds,
                state,
                current.config.plan_merge_freeze,
                failing,
                current.config.plan_merge_queue,
            ))
        }
        .await;
        // A Merge anyway for another head, or another break of main, than this one doesn't
        // count: its owner is asked again (#4620).
        if queue.asks.anyway
            && let Ok((_, state, _, failing, _)) = &checked
        {
            let ready = match state {
                UnattendedPull::Ready { ready, .. } => Some(ready.head.as_str()),
                _ => None,
            };
            if !anyway_stands(&ctx.pauses, &step.id, ready, *failing) {
                continue;
            }
        }
        // Under the strict merge queue it merges in its turn, on the latest base (#3115).
        let strict = ruling.boss_may && matches!(checked, Ok((.., PlanMergeQueue::Strict)));
        // Whether its ready head waits for a worker's review, or went on without one (#4770).
        let review = match &checked {
            Ok((_, UnattendedPull::Ready { ready, .. }, ..)) => {
                let now = merge_queue::now_ms();
                if ready_seen.0 != ready.head {
                    ready_seen = (ready.head.clone(), now);
                }
                review_wait::gate(profile, pr, &ready.head, ready_seen.1, now)
            }
            _ => Gate::Off,
        };
        // It keeps its place in the queue only while it waits there, and leaves it otherwise.
        let mut keep_place = false;
        // It waits for its turn: the queue is looked at often, to take it once it comes.
        let mut turn_wait = false;
        // Each progress says how CI stands on the head, as its step's card shows it, and the
        // issue of a failing main that holds it, or its place in the merge queue. A merge left
        // to its owner (`left`) names the head they may ask the boss to merge (#2623).
        let ci = head_seen.ci;
        // Whether its merge would make a repository skill too large (#5014), said while it is
        // open, also while its checks run or fail. A look that couldn't read it, or only its base
        // at the same head, keeps what the last one found.
        if let Some((head, base)) = &head_seen.open {
            let repo = (host, slug);
            Box::pin(skill_sizes.look_here(profile, repo, &git.branch, head, base)).await;
        }
        let no_longer_open = matches!(
            checked,
            Ok((_, UnattendedPull::Merged | UnattendedPull::Closed, ..))
        );
        let sizes = skill_sizes.note.clone().filter(|_| !no_longer_open);
        let sizes_shown = sizes
            .as_ref()
            .is_none_or(|sizes| last.0.contains(sizes.as_str()));
        // Its merge is held while a sign-off still holds it too (#4575).
        let held_unsigned = AtomicBool::new(false);
        // The ready head its card's Merge anyway is for, while a setting keeps the merge with
        // its owner and main is failing (#4620).
        let anyway_ready = std::sync::Mutex::new(None::<ReadyPullRequest>);
        // Whether its card says already who merges it (#4620).
        let decision_shown = last.5.as_ref() == Some(&ruling.decision);
        // Read again while it is in GitHub's merge queue.
        let decision = std::sync::Mutex::new(ruling.decision.clone());
        let mut waiting = |text: String,
                           kind: Waiting,
                           left: Option<&ReadyPullRequest>,
                           owner: bool,
                           held: Option<u64>,
                           place: Option<String>| {
            let text = match review.went_on() {
                Some(note) => format!("{text}; {note}"),
                None => text,
            };
            // Its card shows what it needs and its warnings apart.
            let needs = (kind == Waiting::Person).then(|| PullNeeds::person(&text));
            let text = match &sizes {
                Some(sizes) => format!("{text}; {sizes}"),
                None => text,
            };
            let queue_words = place
                .or_else(|| stays.clone())
                .or_else(|| held.map(crate::fix_main::hold::held_words));
            let decision = decision.lock().unwrap().clone();
            let change = shown_change
                .lock()
                .unwrap()
                .clone()
                .filter(|change| left.is_some() || change.approved);
            let shown_ready = left
                .cloned()
                .or_else(|| anyway_ready.lock().unwrap().clone());
            let left_head = shown_ready.as_ref().map(|ready| ready.head.clone());
            if last.0 != text
                || last.1 != ci
                || last.2 != queue_words
                || last.3 != change
                || last.4 != left_head
                || last.5.as_ref() != Some(&decision)
            {
                let mut progress = watch_progress(pull, &text, kind);
                progress.needs = needs;
                progress.skill_sizes = sizes.as_deref().map(Into::into);
                progress.merge_left = left.is_some();
                progress.ready_pull_request = shown_ready;
                progress.merge_owner = owner;
                progress.merge_by = Some(Box::new(decision.clone()));
                progress.merge_signoff =
                    kind == Waiting::Signoff || held_unsigned.load(Ordering::Relaxed);
                progress.ci = ci;
                progress.main_failing = held.map(Box::new);
                progress.merge_queue = queue_words.clone();
                progress.owner_merge = change.clone().map(Box::new);
                report(progress);
                last = (text, ci, queue_words, change, left_head, Some(decision));
            }
        };
        // A wait of its host's: one in a row keeps its place only for a while.
        let host_wait = matches!(checked, Ok((_, UnattendedPull::Waiting(_), ..)));
        match checked {
            Ok((creds, UnattendedPull::Merged, ..)) => break (true, false, creds, None),
            Ok((creds, UnattendedPull::Closed, ..)) => break (false, false, creds, None),
            Ok((_, UnattendedPull::Waiting(why), freeze, failing, _)) => {
                // Paused, or its merge held: it leaves the queue so those after it go on.
                let held = ctx.pauses.holds(&step.id)
                    || ctx.pauses.merge_hold(&step.id).or(freeze).is_some();
                let queued = strict && !held;
                // CI runs on the boss's update: it keeps its place meanwhile, up to a limit.
                let updating = queue
                    .updating
                    .as_ref()
                    .filter(|updating| queued && !updating.waited_too_long(Instant::now()))
                    .map(|updating| updating.words(KEEPS_PLACE));
                // Else its host computes its mergeability again once the base moved, say: it
                // keeps its place for a while (#3115).
                let brief = queued && queue.joined && updating.is_none() && queue.brief_wait();
                let place = match &updating {
                    Some(words) => queue.place().map(|place| format!("{place}{words}")),
                    None if brief => queue.place(),
                    None => None,
                };
                keep_place = updating.is_some() || brief;
                if keep_place && queue.joined {
                    // Held while its repository's main is failing, so those after it, such as
                    // the fix, go on (#1879), or while a release's bump merges (#4743).
                    queue.join(failing.is_some() || release.is_some());
                }
                waiting(why, Waiting::Github, None, false, None, place)
            }
            Ok((creds, UnattendedPull::Ready { id, ready }, freeze, failing, _)) => {
                if owner_change
                    .as_ref()
                    .is_some_and(|change| !change.at(&ready))
                {
                    if sent
                        .merge_attempts
                        .get(&ready.head)
                        .is_some_and(|note| note.contains(NEVER_ON_ITS_OWN))
                    {
                        sent.merge_attempts.remove(&ready.head);
                        keep(ctx, &step.id, &sent);
                    }
                    owner_change = None;
                    *shown_change.lock().unwrap() = None;
                }
                // The sign-offs that hold its merge as the run knows them now, not as they
                // were before GitHub answered; one approved later wakes it below.
                let holding = holding_signoffs(plan, &approved.borrow_and_update(), &step.id);
                if ctx.pauses.holds(&step.id) {
                    waiting(
                        "ready to merge; paused by the plan's owner until it is resumed".into(),
                        Waiting::Person,
                        None,
                        false,
                        None,
                        None,
                    );
                } else if let Some(hold) = ctx.pauses.merge_hold(&step.id).or(freeze) {
                    let boss = ruling.boss_may;
                    held_unsigned.store(boss && !holding.is_empty(), Ordering::Relaxed);
                    let failing = failing.filter(|_| boss && holding.is_empty());
                    waiting(
                        merge_held_words(&hold.by, boss, &holding, failing),
                        Waiting::Merge,
                        None,
                        !boss,
                        failing,
                        None,
                    );
                } else if let Some(words) = review
                    .wait_words()
                    .filter(|_| !ruling.boss_may || holding.is_empty())
                {
                    // It keeps its place, and those after it take their turns (#4770), unless
                    // the boss's own update made the head a worker reviews.
                    if strict && queue.joined {
                        let ours = queue.updating.as_ref().is_some_and(|updating| {
                            updating.head != ready.head && !updating.waited_too_long(Instant::now())
                        });
                        queue.join(!(ours && review.comes()));
                        keep_place = true;
                    }
                    let kind = match review.needs_person() {
                        Some(_) => Waiting::Person,
                        None => Waiting::Merge,
                    };
                    waiting(review_words(words), kind, None, false, None, None);
                } else if !ruling.boss_may {
                    // Its card still offers Merge anyway while main is failing, which has the
                    // boss merge it when only its project's or its repository's setting keeps it.
                    let failing = failing.filter(|_| ruling.kept_by_place);
                    let mut text = "ready for you to merge".to_owned();
                    if let Some(words) = &stays {
                        text += &format!("; {words}");
                    }
                    if let Some(issue) = failing {
                        text += &format!("; {}", crate::fix_main::hold::held_words(issue));
                        *anyway_ready.lock().unwrap() = Some(ready.clone());
                    }
                    waiting(text, Waiting::Merge, None, true, failing, None);
                } else if !holding.is_empty() {
                    waiting(
                        signoffs_words(&holding),
                        Waiting::Signoff,
                        None,
                        false,
                        None,
                        None,
                    );
                } else if let Some(issue) = failing {
                    // Held, it keeps its place, and those after it take their turns (#1879).
                    if strict && queue.joined {
                        queue.join(true);
                        keep_place = true;
                    }
                    waiting(
                        format!(
                            "ready to merge; {}",
                            crate::fix_main::hold::held_words(issue)
                        ),
                        Waiting::Merge,
                        None,
                        false,
                        Some(issue),
                        None,
                    );
                } else if let Some(why) = &release {
                    if strict && queue.joined {
                        queue.join(true);
                        keep_place = true;
                    }
                    let place = Some(why.clone());
                    let why = format!("ready to merge; {why}");
                    waiting(why, Waiting::Merge, None, false, None, place);
                } else if let Some(note) = sent.merge_attempts.get(&ready.head) {
                    waiting(
                        note.clone(),
                        Waiting::Person,
                        Some(&ready),
                        false,
                        None,
                        None,
                    );
                } else if let Some(left) =
                    unattended_left(creds.as_ref(), (host, slug), &ready, owner_change.as_ref())
                        .await
                        .and_then(|read| match read {
                            // It no longer changes `.proofkin/`: an approval of a change there
                            // goes, so a later head that makes it again asks its owner again,
                            // and its card shows none (#3040).
                            Ok(None) => {
                                if let Some(dropped) = ctx.pauses.drop_owner_merge(&step.id) {
                                    let event = OwnerMergeEvent::Dropped;
                                    let url = Some(pr.url.clone());
                                    record_owner_merge(ctx, &step.id, event, &dropped, url);
                                }
                                owner_change = None;
                                *shown_change.lock().unwrap() = None;
                                None
                            }
                            Ok(Some(left)) => Some(Ok(left)),
                            Err(end) => Some(Err(end)),
                        })
                {
                    match left {
                        Ok((note, mut change)) => {
                            let approval = ctx.pauses.owner_merge(&step.id);
                            let approved = change.as_ref().zip(approval.as_ref()).filter(
                                |(change, approval)| approval.diff_hash == change.diff_hash,
                            );
                            if let Some((change, approval)) = approved {
                                // Its owner approved this very `.proofkin/` change (#3040).
                                let mut change = (**change).clone();
                                change.mark_approved(approval.by.clone());
                                let words = format!(
                                    "ready to merge; {} approved its .proofkin/ change",
                                    approval.by
                                );
                                *shown_change.lock().unwrap() = Some(change.clone());
                                owner_change = Some(change);
                                // It keeps its place in the merge queue, as before its new head.
                                keep_place = strict;
                                waiting(words, Waiting::Merge, None, false, None, None);
                            } else {
                                // It differs from what its owner approved: they are asked again.
                                if let Some(change) = change.as_mut()
                                    && let Some(dropped) = ctx.pauses.drop_owner_merge(&step.id)
                                {
                                    change.note_dropped_approval(&dropped);
                                    let event = OwnerMergeEvent::Dropped;
                                    let url = Some(pr.url.clone());
                                    record_owner_merge(ctx, &step.id, event, &dropped, url);
                                }
                                owner_change = change.map(|change| *change);
                                *shown_change.lock().unwrap() = owner_change.clone();
                                sent.merge_attempts.insert(ready.head.clone(), note.clone());
                                keep(ctx, &step.id, &sent);
                                waiting(note, Waiting::Person, Some(&ready), false, None, None);
                            }
                        }
                        // Its owner merged or closed it meanwhile (#2805).
                        Err(ReadStopped::Ended(PullEnd::Merged)) => {
                            break (true, false, creds, None);
                        }
                        Err(ReadStopped::Ended(PullEnd::Closed)) => {
                            break (false, false, creds, None);
                        }
                        Err(ReadStopped::BaseChanged(_)) => keep_place = strict,
                    }
                } else if let Some(updating) = queue
                    .updating
                    .as_ref()
                    .filter(|updating| strict && updating.head == ready.head)
                {
                    // Its host took the boss's update, but doesn't show the new head yet: it
                    // waits for it, and the boss doesn't ask again (#3115).
                    let host_name = creds.host_name();
                    if updating.waited_too_long(Instant::now()) {
                        let note = format!(
                            "the boss left the merge to you: {} moved since its CI ran, and \
                             {host_name} didn't show the merge the boss asked for in {}",
                            updating.base,
                            crate::pulls::duration_words(UPDATE_CI_WAIT)
                        );
                        sent.merge_attempts.insert(ready.head.clone(), note.clone());
                        keep(ctx, &step.id, &sent);
                        waiting(note, Waiting::Person, Some(&ready), false, None, None);
                    } else {
                        keep_place = true;
                        let place = queue
                            .place()
                            .map(|place| format!("{place}{}", updating.words(KEEPS_PLACE)));
                        waiting(
                            format!(
                                "{} moved since its CI ran: the boss merged it in through \
                                 {host_name}; waiting for CI on the merge",
                                updating.base
                            ),
                            Waiting::Github,
                            None,
                            false,
                            None,
                            place,
                        );
                    }
                } else if strict && !queue.take_turn() {
                    // Not its turn: those before it in its repository's queue merge first.
                    keep_place = true;
                    turn_wait = true;
                    let place = queue.place();
                    let text = match &place {
                        Some(place) => format!("ready to merge; waiting for its turn: {place}"),
                        None => "ready to merge; waiting for its turn in the merge queue".into(),
                    };
                    waiting(text, Waiting::Merge, None, false, None, place);
                } else {
                    if !decision_shown || !sizes_shown {
                        let text = "ready to merge; the boss merges it now".into();
                        waiting(text, Waiting::Merge, None, false, None, None);
                    }
                    let merging = agent.run_section().await;
                    sent.merge_attempts.insert(
                        ready.head.clone(),
                        "the boss's previous merge attempt was interrupted; the merge is left to \
                         you"
                        .into(),
                    );
                    keep(ctx, &step.id, &sent);
                    let github_shown = GithubQueue::default();
                    let merge = MergeFor {
                        agent,
                        profile,
                        creds: creds.as_ref(),
                        run: ctx.run_id.as_deref(),
                        step: &step.id,
                        task_id: sent.task_id,
                        task: &task,
                        host,
                        slug,
                        ready: &ready,
                        cancelled: &ctx.cancellation,
                        stopped: None,
                        started,
                        through: ThroughHold::of(profile, ctx, plan, step),
                        github_queue: Some(GithubFollow {
                            shown: github_shown.clone(),
                            queues: Some(queue.turn()),
                        }),
                        turn: strict.then(|| queue.turn()),
                    };
                    let recheck = Recheck::Unattended {
                        host,
                        pull: pr,
                        branch: &git.branch,
                        signed: commit,
                        strict,
                    };
                    // Its turn came: an earlier update is over, and the check finds whether it
                    // is behind again.
                    queue.updating = None;
                    let done = tokio::select! {
                        done = merge.merge(id, false, &recheck, &line, seen) => done,
                        never = queue.keep_seen() => match never {},
                        never = show_github_queue(&github_shown, |words| {
                            // Who merges it can change while the queue's words don't (#4620).
                            let now = MergeAsk::of(plan, step, &ctx.pauses)
                                .in_repo(Some(its_repo.clone()))
                                .read(profile);
                            let owner = !now.boss_may;
                            *decision.lock().unwrap() = now.decision;
                            let text = format!("ready to merge; {words}");
                            waiting(text, Waiting::Merge, None, owner, None, Some(words));
                        }) => match never {},
                    };
                    match done {
                        Ok(MergeDone::ByBoss) => {
                            queue.merged();
                            break (true, true, creds, Some(merging));
                        }
                        Ok(MergeDone::ByOther) => {
                            queue.merged();
                            break (true, false, creds, Some(merging));
                        }
                        // Main started failing meanwhile, or its turn passed: not a merge
                        // attempt, the next look holds it (#1879) or waits for its turn again.
                        // Or a setting keeps it with its owner since (#4620): it leaves the queue.
                        Ok(done @ (MergeDone::Held | MergeDone::NotTurn | MergeDone::Kept)) => {
                            sent.merge_attempts.remove(&ready.head);
                            keep(ctx, &step.id, &sent);
                            keep_place = strict && !matches!(done, MergeDone::Kept);
                        }
                        // Not a merge attempt: held for its review threads (#3363); the next
                        // look reads them again.
                        Ok(MergeDone::Threads(hold)) => {
                            sent.merge_attempts.remove(&ready.head);
                            keep(ctx, &step.id, &sent);
                            keep_place = strict;
                            waiting(hold.note().clone(), Waiting::Merge, None, false, None, None);
                        }
                        // Not a merge attempt: the boss merges the base in, and it keeps its
                        // place while CI runs on the merge (#3115).
                        Ok(MergeDone::Behind { base }) => {
                            sent.merge_attempts.remove(&ready.head);
                            keep(ctx, &step.id, &sent);
                            let host_name = creds.host_name();
                            let left = |why: &str| {
                                format!(
                                    "the boss left the merge to you: {base} moved since its CI \
                                     ran, and {why}"
                                )
                            };
                            // Ok: whether the host merged it in; Err: why it waits for a person,
                            // and whether the boss left the merge to them.
                            let update = if step.update_off {
                                Err((
                                    left(&format!(
                                        "this step doesn't merge {base} into its branch \
                                         (update=off)"
                                    )),
                                    true,
                                ))
                            } else {
                                match merge.update_branch().await {
                                    Ok(BranchUpdate::Updated) => Ok(true),
                                    Ok(BranchUpdate::HeadMoved) => Ok(false),
                                    Ok(BranchUpdate::Conflict) => Err((
                                        format!(
                                            "merge conflicts need to be resolved; waiting for \
                                             {from}, another peer with the repository, or a \
                                             person"
                                        ),
                                        false,
                                    )),
                                    outcome @ (Ok(BranchUpdate::HeadGone) | Err(_)) => {
                                        // Its owner merged or closed it meanwhile (#2805).
                                        match ended(creds.as_ref(), slug, &ready).await {
                                            Some(PullEnd::Merged) => {
                                                break (true, false, creds, Some(merging));
                                            }
                                            Some(PullEnd::Closed) => {
                                                break (false, false, creds, None);
                                            }
                                            None => {}
                                        }
                                        let why = match outcome {
                                            Err(error) => waiting_reason(&error),
                                            _ => "its branch doesn't exist there".to_owned(),
                                        };
                                        let why = format!("{host_name} didn't merge it in: {why}");
                                        Err((left(&why), true))
                                    }
                                }
                            };
                            match update {
                                Ok(true) => {
                                    let host_of = creds.as_ref();
                                    review_wait::carry_update(profile, host_of, slug, &ready).await;
                                    let updating = Updating::new(
                                        ready.head.clone(),
                                        base.clone(),
                                        RepoHost::of_host(host),
                                        UpdateBy::Host {
                                            why: format!("{from} is gone"),
                                            merged: Some(Instant::now()),
                                        },
                                    );
                                    let place = queue.place().map(|place| {
                                        format!("{place}{}", updating.words(KEEPS_PLACE))
                                    });
                                    queue.updating = Some(updating);
                                    keep_place = true;
                                    waiting(
                                        format!(
                                            "{base} moved since its CI ran: the boss merged it in \
                                             through {host_name}; waiting for CI on the merge"
                                        ),
                                        Waiting::Github,
                                        None,
                                        false,
                                        None,
                                        place,
                                    );
                                }
                                // Its head changed meanwhile: it looks again.
                                Ok(false) => keep_place = true,
                                // A conflict needs a person, as its peer is gone: it leaves the
                                // queue so the next one goes on.
                                Err((text, false)) => {
                                    waiting(text, Waiting::Person, None, false, None, None);
                                }
                                Err((note, true)) => {
                                    sent.merge_attempts.insert(ready.head.clone(), note.clone());
                                    keep(ctx, &step.id, &sent);
                                    waiting(note, Waiting::Person, Some(&ready), false, None, None);
                                }
                            }
                        }
                        Err(error) if error.is::<BaseChanged>() => {
                            sent.merge_attempts.remove(&ready.head);
                            keep(ctx, &step.id, &sent);
                            keep_place = strict;
                        }
                        Err(error) => {
                            // Its owner merged or closed it meanwhile (#2805): not a merge the
                            // boss left to them.
                            match ended(creds.as_ref(), slug, &ready).await {
                                Some(PullEnd::Merged) => {
                                    break (true, false, creds, Some(merging));
                                }
                                Some(PullEnd::Closed) => break (false, false, creds, None),
                                None => {}
                            }
                            let why = waiting_reason(&error);
                            // An answer gh couldn't read: not a merge attempt, the next look
                            // checks it again (#3351).
                            if why.contains(crate::github::UNREADABLE) {
                                sent.merge_attempts.remove(&ready.head);
                                keep(ctx, &step.id, &sent);
                                keep_place = strict;
                                let text = format!("{why}; the boss checks it again");
                                waiting(text, Waiting::Github, None, false, None, None);
                            } else {
                                let note = format!("the boss left the merge to you: {why}");
                                sent.merge_attempts.insert(ready.head.clone(), note.clone());
                                keep(ctx, &step.id, &sent);
                                waiting(note, Waiting::Person, Some(&ready), false, None, None);
                            }
                        }
                    }
                }
            }
            Err(error) => {
                // gh's answer couldn't be read, even after asking again: under the strict merge
                // queue it keeps its place, unless paused or its merge is held (#3351).
                let queued = ruling.boss_may
                    && !ctx.pauses.holds(&step.id)
                    && ctx.pauses.merge_hold(&step.id).is_none()
                    && profile.reload().is_ok_and(|current| {
                        current.config.plan_merge_queue == PlanMergeQueue::Strict
                            && current.config.plan_merge_freeze.is_none()
                    });
                let (text, kind, keep) = unchecked(&error, from, queued);
                keep_place = keep;
                waiting(text, kind, None, false, None, None);
            }
        }
        // It keeps its place while it waits there, marked seen; else the next one goes on, and
        // it joins again at the end once it is ready.
        if !host_wait {
            queue.waiting_since = None;
        }
        if keep_place {
            queue.seen();
        } else {
            queue.leave();
        }
        // Less often while the token's rate limit runs low; the feed says so (#1212).
        let account = profile.reload().ok().and_then(|p| p.github_account());
        let mut every = match account.filter(|_| RepoHost::of_host(host) == RepoHost::Github) {
            Some((gh_host, gh_user)) => {
                agent.report_github_rate(&gh_host, &gh_user);
                rate_limit::pace(&gh_host, &gh_user, ctx.merge_checks.every)
            }
            None => ctx.merge_checks.every,
        };
        // While CI runs on its update, or a wait of its host's keeps its place, it looks as
        // often as a merge check does.
        if queue.updating.is_some() || (queue.joined && queue.waiting_since.is_some()) {
            every = merge_retry_wait(every);
        }
        tokio::select! {
            () = tokio::time::sleep(every) => {}
            Ok(()) = pause_changes.changed() => {}
            Ok(()) = approved.changed() => {}
            () = queue.until_turn(turn_wait) => {}
        }
    };
    // Merged or closed: the next pull request in its queue goes on.
    queue.ended_on_github();
    drop(queue);
    let mut output = if by_boss {
        format!(
            "Pull request #{} merged by the boss: {from} was gone ({})",
            pr.number, pr.url
        )
    } else {
        let ending = if merged {
            "merged"
        } else {
            "closed without being merged"
        };
        format!("Pull request #{} was {ending}: {}", pr.number, pr.url)
    };
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        agent.name(),
        agent.id(),
        agent.id(),
        sent.task_id,
    );
    evidence.repo = Some(format!("{host}/{slug}"));
    evidence.prompt_sha256 = sha256_hex(task.prompt.as_bytes());
    let signed = &pull.request.signed;
    let record_checks = crate::pulls::signs_merged_checks(signed, record_checks);
    // Azure Pipelines' builds aren't recorded in a merged pull request's evidence.
    if merged
        && record_checks
        && let Some(github) = creds.github()
    {
        let api = GhApi::new(github.clone());
        match crate::pulls::ci::merged_checks(&api, slug, pr.number, &git.branch).await {
            Ok(checks) => {
                evidence.pull_request =
                    merged_head_checks(signed, record_checks, checks, &mut output);
            }
            Err(error) => {
                output += &format!(
                    ". Couldn't verify the merged head's checks: {}",
                    waiting_reason(&error)
                )
            }
        }
    }
    Ok(Delivered {
        ok: merged,
        evidence: Some(agent.sign_evidence(evidence, &output)),
        output,
        verified: true,
        ..Delivered::default()
    })
}

fn waiting_reason(error: &anyhow::Error) -> String {
    let why = crate::redact::redact(&format!("{error:#}")).0;
    super::cut_text(&crate::runs::one_line(&why), 500)
}

/// What a pull request watched without its peer `from` says, how it waits, and whether it keeps
/// its place in its merge queue, when the boss couldn't check it (`error`). gh's answer that
/// couldn't be read is a wait of GitHub's: the boss checks it again, and it keeps its place
/// while `queued` (#3351). Anything else waits for a person, out of the queue.
fn unchecked(error: &anyhow::Error, from: &str, queued: bool) -> (String, Waiting, bool) {
    let why = waiting_reason(error);
    if why.contains(crate::github::UNREADABLE) {
        return (
            format!("{why}; the boss checks it again"),
            Waiting::Github,
            queued,
        );
    }
    (
        format!("{why}; waiting for {from}, another peer with the repository, or a person"),
        Waiting::Person,
        false,
    )
}

/// What the pull request step the boss watched for work `signed` adds once its pull request
/// merged, from its merged head's `checks`: what that CI decided for the work's checks that
/// fail without the change too, and for those it left to that CI (appended to `output`);
/// and the checks it signs, when they passed and it signs them (`record`, see
/// [`crate::pulls::signs_merged_checks`]).
fn merged_head_checks(
    signed: &Evidence,
    record: bool,
    checks: crate::pulls::MergedPullRequest,
    output: &mut String,
) -> Option<crate::pulls::MergedPullRequest> {
    let deferred = crate::pulls::deferred_checks(signed);
    if !deferred.is_empty() {
        *output += &format!(". {}", crate::pulls::ci_decided(&deferred, &checks));
    }
    let timed_out = crate::pulls::timed_out_checks(signed);
    if !timed_out.is_empty() {
        let after = if deferred.is_empty() { ". " } else { " " };
        let decided = crate::pulls::ci_decided_timed_out(&timed_out, &checks);
        *output += &format!("{after}{decided}");
    }
    let left = &signed.left_to_ci;
    if !left.is_empty() {
        let after = if deferred.is_empty() && timed_out.is_empty() {
            ". "
        } else {
            " "
        };
        *output += &format!("{after}{}", crate::pulls::ci_left(left, &checks));
    }
    Some(checks).filter(|checks| record && checks.has_passing_checks())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner_keeps::{KeepsChange, MergeKept};
    use crate::project::{Project, ProjectStore};

    /// Issue #2853: a pull request the boss watched without its peer, for work that only
    /// deferred its `test` check because it fails on its worker without the change too,
    /// signs the merged head's passing checks (`pull_request`) though the run asked for no
    /// CI evidence. Its output says what that CI decided as before, and `proofkin runs
    /// verify` accepts the saved record.
    #[test]
    fn a_watched_pull_request_signs_the_merged_heads_checks_for_work_that_only_deferred_checks() {
        use crate::evidence::CheckResult;
        use crate::pulls::{MergedPullRequest, PullRequestCheck};
        use crate::runs::RunRecord;
        let text = "claim: C-1 it works\n\
                    work @w:app verify=test claims=C-1 Do it\n\
                    ship after work pr @w:app";
        let (worker, boss) = (iroh::SecretKey::generate(), iroh::SecretKey::generate());
        let mut signed = Evidence::new(EvidenceKind::Task, "w", worker.public(), boss.public(), 1);
        signed.checks.push(CheckResult {
            name: "test".into(),
            command: "cargo test".into(),
            exit_code: Some(101),
            passed: false,
            fails_without_change: true,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1000,
            output: "boom".into(),
            cost: None,
        });
        let merged = MergedPullRequest {
            number: 7,
            head: "e8bf51e8".into(),
            checks: vec![PullRequestCheck {
                name: "CI / test".into(),
                required: true,
                result: "SUCCESS".into(),
                millis: None,
            }],
        };
        let record = crate::pulls::signs_merged_checks(&signed, false);
        let mut output = "Pull request #7 was merged: https://github.com/o/r/pull/7".to_owned();
        let pull = merged_head_checks(&signed, record, merged.clone(), &mut output);
        assert_eq!(pull.as_ref(), Some(&merged));
        assert_eq!(
            output,
            format!(
                "Pull request #7 was merged: https://github.com/o/r/pull/7. {}",
                crate::pulls::ci_decided(&["test".into()], &merged)
            )
        );

        let mut evidence =
            Evidence::new(EvidenceKind::Task, "boss", boss.public(), boss.public(), 2);
        evidence.pull_request = pull;
        let ship = StepState::Done {
            peer: "boss".into(),
            output: output.clone(),
            evidence: Some(evidence.sign(&output, &boss)),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let plan = Plan::parse(text).unwrap();
        let states = BTreeMap::from([("ship".to_owned(), ship)]);
        let run = RunRecord::new("boss", &boss.public().to_string(), text, &plan, &states, 0);
        let saved: RunRecord = serde_json::from_str(&serde_json::to_string(&run).unwrap()).unwrap();
        let checks = saved.verify(None);
        assert_eq!(checks.len(), 1);
        assert!(checks[0].1.is_ok(), "{:?}", checks[0]);
    }

    /// Issue #1132: two ready pull requests of one repository merge one after the other, never
    /// at the same time, whatever the merge queue: the second waits for the first's turn to
    /// end, then knows the base branch moved, so it checks its pull request again first. A
    /// merge into another repository doesn't wait.
    #[tokio::test]
    async fn the_boss_merges_into_one_repository_one_at_a_time() {
        let merging = std::sync::Arc::new(AtomicU64::new(0));
        let most = std::sync::Arc::new(AtomicU64::new(0));
        let (first_in, first_turn) = tokio::sync::oneshot::channel();
        let merge = |line: std::sync::Arc<RepoLine>, wait: Duration| {
            let (merging, most) = (merging.clone(), most.clone());
            let seen = line.merges();
            async move {
                let (_turn, moved) = line.turn(seen).await;
                let now = merging.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(wait).await;
                line.merged();
                merging.fetch_sub(1, Ordering::SeqCst);
                moved
            }
        };
        let line = repo_line("github.com", "Acme/Turns-Test");
        let first = tokio::spawn({
            let merge = merge(line.clone(), Duration::from_millis(200));
            async move {
                let _ = first_in.send(());
                merge.await
            }
        });
        first_turn.await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let second = tokio::spawn(merge(
            repo_line("github.com", "acme/turns-test"),
            Duration::from_millis(10),
        ));
        let other = repo_line("github.com", "acme/other-turns-test");
        let (_held, _) = other.turn(other.merges()).await;
        assert!(!second.is_finished(), "the second waits for the first");
        assert!(!first.await.unwrap(), "nothing merged before the first");
        assert!(
            second.await.unwrap(),
            "the second checks again: the base moved"
        );
        assert_eq!(most.load(Ordering::SeqCst), 1, "never two at once");
        assert_eq!(line.merges(), 2);
    }

    /// Issues #1814 and #2300: in any run, a pull request whose files include the repository's
    /// `.proofkin/` or a file in it, in any case, has its merge left to its owner, naming the
    /// first and counting the others; so does one whose files its repository's host didn't list.
    /// A `.proofkin` folder deeper down, or one whose name only starts so, doesn't hold it.
    #[test]
    fn a_change_to_proofkin_or_an_unread_list_of_files_leaves_the_merge_to_the_owner() {
        let ready = ready_at("acme/app", 7, "h1").ready_pull_request.unwrap();
        let left = |paths: &[&str]| {
            let files = paths
                .iter()
                .map(|p| ChangedFile {
                    filename: p.to_string(),
                    ..ChangedFile::default()
                })
                .collect();
            proofkin_left(&ready, Ok(files)).map(|(note, _)| note)
        };
        assert_eq!(
            left(&[
                "README.md",
                "docs/.proofkin/notes.md",
                ".proofkin-old/notes.md"
            ]),
            None
        );
        assert_eq!(
            left(&["README.md", ".Proofkin/skills/dev.md", ".proofkin"]).as_deref(),
            Some(
                "the boss left the merge to you: it changes .proofkin/, a change the boss never \
                 merges on its own (.Proofkin/skills/dev.md and 1 more)"
            )
        );
        let unread =
            anyhow::anyhow!("GitHub lists only the first 3,000 files a pull request changes");
        assert_eq!(
            proofkin_left(&ready, Err(unread))
                .map(|(note, _)| note)
                .as_deref(),
            Some(
                "the boss left the merge to you: GitHub lists only the first 3,000 files a pull \
                 request changes, so it couldn't check whether the pull request changes \
                 .proofkin/"
            )
        );
    }

    /// Issue #1510: a pull request step's merge waits for each sign-off that doesn't run after
    /// it, before or alongside it, until that one is approved, and its card names those it
    /// waits for. A sign-off that runs after it, directly or through another one, never holds
    /// it: it starts only once the pull request step ended.
    #[test]
    fn a_merge_waits_for_each_signoff_not_after_its_step_and_names_them() {
        let plan = Plan::parse(
            "work @w:app Do it\n\
             before after work approve @me Before it\n\
             ship after before pr @w:app\n\
             along approve @me Alongside it\n\
             beside after work approve @me Beside it\n\
             ok after ship approve @me After it\n\
             last after ok approve @me After it, through ok",
        )
        .unwrap();
        let key = iroh::SecretKey::generate().public();
        let approved = || {
            let mut evidence = Evidence::new(EvidenceKind::Approval, "boss", key, key, 1);
            evidence.approved = Some(true);
            StepState::Done {
                peer: "you".into(),
                output: "Approved by boss".into(),
                evidence: Some(evidence),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        };
        let mut states: BTreeMap<String, StepState> = plan
            .steps
            .iter()
            .map(|step| (step.id.clone(), StepState::Waiting))
            .collect();
        let held = |states: &BTreeMap<String, StepState>| {
            holding_signoffs(&plan, &approved_signoffs(&plan, states), "ship")
        };
        assert_eq!(held(&states), ["before", "along", "beside"]);
        states.insert("before".into(), approved());
        assert_eq!(
            signoffs_words(&held(&states)),
            "ready to merge once sign-offs `along` and `beside` are approved"
        );
        states.insert("along".into(), approved());
        assert_eq!(
            signoffs_words(&held(&states)),
            "ready to merge once sign-off `beside` is approved"
        );
        states.insert("beside".into(), approved());
        assert!(held(&states).is_empty(), "{:?}", held(&states));
    }

    /// A held ready pull request's card promises the boss's merge only when the boss merges
    /// it: one its owner merges (`merge=owner`, or `plan_merge` not auto) says it's ready for
    /// them, held until released.
    #[test]
    fn a_held_pull_request_its_owner_merges_promises_no_merge_by_the_boss() {
        let owner = merge_held_words("the release freeze", false, &[], None);
        assert_eq!(
            owner,
            "ready for you to merge; merge held by the release freeze until released"
        );
        assert!(merge_held_words("you", true, &[], None).contains("the boss merges it"));
    }

    /// Issue #4575: a held pull request that a sign-off holds too says so, and doesn't say that
    /// releasing the hold merges it. One its owner merges isn't held by a sign-off.
    #[test]
    fn a_held_pull_request_names_the_signoffs_that_hold_its_merge_too() {
        let along = ["along".to_owned()];
        assert_eq!(
            merge_held_words("you", true, &along, None),
            "ready to merge once sign-off `along` is approved; merge held by you until released"
        );
        assert_eq!(
            merge_held_words("you", false, &along, None),
            merge_held_words("you", false, &[], None)
        );
    }

    /// Issue #1517: a pull request the boss watches without its peer is told which sign-offs
    /// are approved, and woken, only when that changes: a sign-off approved lets it merge at
    /// once, and the run's other turns don't make it ask GitHub again.
    #[test]
    fn an_unattended_watch_is_woken_only_when_a_signoff_is_approved() {
        let plan = Plan::parse(
            "work @w:app Do it\n\
             ship after work pr @w:app\n\
             along approve @me Alongside it\n\
             ok after ship approve @me After it",
        )
        .unwrap();
        let mut states: BTreeMap<String, StepState> = plan
            .steps
            .iter()
            .map(|step| (step.id.clone(), StepState::Waiting))
            .collect();
        let (approvals, mut approved) = watch::channel(BTreeSet::new());
        send_approved(&approvals, &plan, &states);
        assert!(!approved.has_changed().unwrap(), "nothing was approved");
        let held = holding_signoffs(&plan, &approved.borrow_and_update(), "ship");
        assert_eq!(held, ["along"]);
        let key = iroh::SecretKey::generate().public();
        let mut evidence = Evidence::new(EvidenceKind::Approval, "boss", key, key, 1);
        evidence.approved = Some(true);
        let approval = StepState::Done {
            peer: "you".into(),
            output: "Approved by boss".into(),
            evidence: Some(evidence),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        states.insert("along".into(), approval);
        send_approved(&approvals, &plan, &states);
        assert!(approved.has_changed().unwrap(), "`along` was approved");
        assert!(holding_signoffs(&plan, &approved.borrow_and_update(), "ship").is_empty());
        send_approved(&approvals, &plan, &states);
        assert!(
            !approved.has_changed().unwrap(),
            "nothing more was approved"
        );
    }

    /// The pull request of step `step`, `number` of repository `slug`, ready at `head`, as its
    /// plan joins it to the merge queue.
    fn queue_entry_of(slug: &str, number: u64, step: &str, head: &str) -> Entry {
        let url = format!("https://github.com/{slug}/pull/{number}");
        Entry::new("github.com", slug, number, &url, "r1", step)
            .with_head(head, &format!("p2p/{step}"))
    }

    /// A plan, run `r1`, whose steps `steps` each have a pull request queued in the merge
    /// queues at `path`.
    fn queued_merges(path: &Path, steps: &[&str]) -> Merges {
        let mut merges = Merges::default();
        merges.queue.path = Some(path.to_owned());
        merges.queue.run = "r1".into();
        for step in steps {
            let sent = SentStep {
                peer: "w".into(),
                peer_id: None,
                task_id: 1,
                pr_note: None,
                skipped: Vec::new(),
                merge_attempts: BTreeMap::new(),
                reviewed_declines: BTreeMap::new(),
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
                work: SentWork::PullWatch,
            };
            let pull = Pull {
                sent,
                stopped: RunCancellation::default(),
                checking: false,
                review_note: None,
                warned: Vec::new(),
                queued: Some(Queued::default()),
                left_shown: None,
                conflicted: None,
                landing: None,
                released: None,
                signoffs: Vec::new(),
                held_by: None,
                ready_shown: None,
                rerun_note: None,
                labeled_note: None,
                unread_note: None,
                cleared: None,
                main_failing: None,
                release_hold: None,
                github_queue: GithubQueue::default(),
                github_shown: None,
                github_left_at: None,
                owner_merge: None,
                threads: None,
                ruling: None,
                review: None,
                review_shown: None,
            };
            merges.pulls.insert((*step).to_owned(), pull);
        }
        merges
    }

    /// The boss found the step's pull request at `head` behind main, merged in `by`.
    fn set_updating(merges: &mut Merges, step: &str, head: &str, by: UpdateBy) {
        let queued = merges.pulls.get_mut(step).unwrap().queued.as_mut().unwrap();
        queued.updating = Some(Updating::new(
            head.into(),
            "main".into(),
            RepoHost::Github,
            by,
        ));
    }

    fn running(progress: Progress) -> StepState {
        StepState::Running {
            peer: "w".into(),
            progress: Some(progress),
        }
    }

    fn ready_at(slug: &str, number: u64, head: &str) -> Progress {
        Progress {
            ready_pull_request: Some(ReadyPullRequest {
                url: format!("https://github.com/{slug}/pull/{number}"),
                number,
                head: head.into(),
                base: "main".into(),
                base_commit: "m1".into(),
                without_ci: None,
            }),
            ..Progress::new(Phase::PullRequest, "ready")
        }
    }

    fn ci_pending() -> Progress {
        Progress {
            ci: Some(Ci::Pending),
            ..Progress::new(Phase::PullRequest, "waiting for CI")
        }
    }

    /// The pull request step of a squad on two hosts merged where its member was: as it ends,
    /// its squad no longer tells which, and it stays there.
    #[test]
    fn an_ended_steps_known_host_outlasts_its_squads_unknown_one() {
        let on = |host: Option<&str>| {
            let repo = crate::project::StepRepo {
                host: host.map(str::to_owned),
                slug: "acme/web".into(),
            };
            BTreeMap::from([("ship".to_owned(), repo)])
        };
        let cancelled = StepState::Cancelled {
            peer: None,
            by: "you".into(),
            why: None,
        };
        let going = running(ci_pending());
        for (state, host) in [(cancelled, Some("corp.ghe.com")), (going, None)] {
            let mut kept = on(Some("corp.ghe.com"));
            let states = BTreeMap::from([("ship".to_owned(), state)]);
            keep_repos(&mut kept, on(None), &states);
            assert_eq!(kept["ship"].host.as_deref(), host);
        }
    }

    fn waits_of(merges: &Merges, step: &str) -> Option<Waits> {
        merges.queue.entry(step).and_then(|entry| entry.waits)
    }

    /// Issue #3041: as its plan sees it, a pull request whose host couldn't merge main in for
    /// a conflict keeps its place but steps aside while its step's conflict round merges main
    /// in, and the next one, ready, takes its turn alone and merges first. Once the round
    /// pushed and CI runs on it, nothing merges on it; ready at its new head, it is done with
    /// its update and takes its turn alone, where its merge checks it against main as it is.
    #[test]
    fn a_conflict_round_steps_aside_for_the_ready_next_then_its_pull_request_goes_once_ready() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let slug = "acme/conflict-round";
        let mut merges = queued_merges(&path, &["a", "b"]);
        merges.queue.join(queue_entry_of(slug, 5, "a", "a0"));
        assert_eq!(merges.queue.turn("a", 4), Turn::Alone);
        merges.queue.join(queue_entry_of(slug, 9, "b", "b0"));
        set_updating(&mut merges, "a", "a0", UpdateBy::Conflict);
        let round = Progress {
            merging: true,
            pull_round: Some(crate::retro::PullRound::conflict(false)),
            ..Progress::new(Phase::Running, "resolving its conflict with main")
        };
        merges.observe("a", &round);
        let mut states = BTreeMap::from([
            ("a".to_owned(), running(round)),
            ("b".to_owned(), running(ready_at(slug, 9, "b0"))),
        ]);
        merges.mark_waits(&states);
        assert!(merges.queue.contains("a"), "it keeps its place");
        assert_eq!(waits_of(&merges, "a"), Some(Waits::Update));
        assert_eq!(merges.queue.turn("a", 4), Turn::Wait);
        assert_eq!(merges.queue.turn("b", 4), Turn::Alone);
        merges.queue.merged("b");
        merges.pulls.remove("b");
        states.remove("b");
        // Its round pushed main merged in: CI runs on it.
        states.insert("a".into(), running(ci_pending()));
        merges.mark_waits(&states);
        assert_eq!(waits_of(&merges, "a"), Some(Waits::Ci));
        assert_eq!(merges.queue.turn("a", 4), Turn::Wait);
        // Ready at its new head: it joins at that head, done with its update.
        states.insert("a".into(), running(ready_at(slug, 5, "a1")));
        merges.mark_waits(&states);
        let queued = merges.pulls["a"].queued.as_ref().unwrap();
        assert!(queued.updating.is_none());
        merges.queue.join(queue_entry_of(slug, 5, "a", "a1"));
        merges.mark_waits(&states);
        assert_eq!(waits_of(&merges, "a"), None);
        assert_eq!(merges.queue.turn("a", 4), Turn::Alone);
    }

    /// Issue #4770: a's review is of the head that its queue's own update made. a keeps its turn
    /// until that review is in, as it does for CI, so b, reviewed and ready, doesn't merge
    /// meanwhile and put a behind main again. A review that isn't on its way keeps it for no one,
    /// nor does one of a head that a pushed itself.
    #[test]
    fn a_pull_request_keeps_its_turn_while_the_queues_own_update_of_it_is_reviewed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let slug = "acme/reviewed-update";
        let mut merges = queued_merges(&path, &["a", "b"]);
        merges.queue.join(queue_entry_of(slug, 5, "a", "a0"));
        merges.queue.join(queue_entry_of(slug, 9, "b", "b0"));
        set_updating(&mut merges, "a", "a0", UpdateBy::Agent);
        let states = BTreeMap::from([
            ("a".to_owned(), running(ready_at(slug, 5, "a1"))),
            ("b".to_owned(), running(ready_at(slug, 9, "b0"))),
        ]);
        let review = |merges: &mut Merges, head: &str, gate: Gate| {
            let pull = merges.pulls.get_mut("a").unwrap();
            pull.review = Some(ReviewLook {
                head: head.into(),
                known_ms: 0,
                gate,
                at: Instant::now(),
            });
            pull.reviews_update(head)
        };
        let waits = |comes: bool| Gate::Wait {
            words: "waiting for ada's review of this head".into(),
            comes,
            person: false,
        };
        merges.mark_waits(&states);
        assert!(review(&mut merges, "a1", waits(true)));
        merges.queue.join(queue_entry_of(slug, 5, "a", "a1"));
        merges.mark_waits(&states);
        assert_eq!(waits_of(&merges, "a"), Some(Waits::Ci));
        assert_eq!(merges.queue.turn("a", 1), Turn::Wait);
        assert_eq!(merges.queue.turn("b", 1), Turn::Wait);

        assert!(!review(&mut merges, "a1", waits(false)), "none is coming");
        assert!(!review(&mut merges, "a2", waits(true)), "a's own push");

        assert!(!review(&mut merges, "a1", Gate::Open(None)));
        merges.mark_waits(&states);
        assert_eq!(waits_of(&merges, "a"), None);
        assert_eq!(merges.queue.turn("a", 1), Turn::Alone);
        assert_eq!(merges.queue.turn("b", 1), Turn::Wait);
    }

    /// Issue #3041: a round of its agent's other than a CI fix keeps the pull request's place,
    /// stepping aside meanwhile: one addressing review comments, from its start to CI on what it
    /// pushed, and one merging main in for a conflict its agent found before the boss asked. A
    /// round fixing its failing CI takes it out of its queue.
    #[test]
    fn a_review_round_or_a_conflict_round_its_agent_starts_keeps_its_place_but_a_ci_fix_leaves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let mut merges = queued_merges(&path, &["a"]);
        merges
            .queue
            .join(queue_entry_of("acme/rounds", 5, "a", "a0"));
        let review = Progress {
            ci: Some(Ci::Passing),
            ..Progress::new(Phase::Running, "addressing review comments")
        };
        let pushed = Progress {
            ci: Some(Ci::Pending),
            waiting: Some(Waiting::Github),
            pull_round: Some(crate::retro::PullRound::review(true)),
            ..Progress::new(Phase::PullRequest, "waiting for CI on its review changes")
        };
        let conflict = Progress {
            ci: Some(Ci::Passing),
            merging: true,
            ..Progress::new(Phase::Running, "resolving its conflict with main")
        };
        for (round, waits) in [
            (review, Waits::Other),
            (pushed, Waits::Ci),
            (conflict, Waits::Other),
        ] {
            merges.observe("a", &round);
            assert!(merges.queue.contains("a"), "{}", round.text);
            merges.mark_waits(&BTreeMap::from([("a".to_owned(), running(round))]));
            assert_eq!(waits_of(&merges, "a"), Some(waits));
        }
        let fixing = Progress {
            ci: Some(Ci::Failing),
            ..Progress::new(Phase::Running, "fixing CI")
        };
        merges.observe("a", &fixing);
        assert!(!merges.queue.contains("a"));
        assert!(merges.pulls["a"].queued.is_none());
    }

    /// Issue #3041: a pull request that steps aside for its conflict round holds no one up, so
    /// however long the round takes, it keeps its place. Only CI on its merge counts against
    /// the hour it may keep its place while it is first.
    #[test]
    fn a_conflict_round_keeps_its_place_however_long_and_only_ci_on_its_merge_is_timed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let slug = "acme/long-round";
        let mut merges = queued_merges(&path, &["a"]);
        merges.queue.join(queue_entry_of(slug, 5, "a", "a0"));
        set_updating(&mut merges, "a", "a0", UpdateBy::Conflict);
        let round = Progress {
            merging: true,
            pull_round: Some(crate::retro::PullRound::conflict(false)),
            ..Progress::new(Phase::Running, "resolving its conflict with main")
        };
        let mut states = BTreeMap::from([("a".to_owned(), running(round))]);
        merges.mark_waits(&states);
        let updating = |merges: &Merges| {
            let queued = merges.pulls["a"].queued.as_ref().unwrap();
            queued.updating.as_ref().unwrap().ci_since
        };
        let long_after = Instant::now() + UPDATE_CI_WAIT * 3;
        let queued = merges.pulls["a"].queued.as_ref().unwrap();
        assert!(
            !queued
                .updating
                .as_ref()
                .unwrap()
                .waited_too_long(long_after)
        );
        assert_eq!(updating(&merges), None);
        // CI runs on its round's merge: the hour starts.
        states.insert("a".into(), running(ci_pending()));
        merges.mark_waits(&states);
        let since = updating(&merges).expect("CI runs on its merge");
        merges.mark_waits(&states);
        assert_eq!(updating(&merges), Some(since), "it starts once");
        let queued = merges.pulls["a"].queued.as_ref().unwrap();
        let update = queued.updating.as_ref().unwrap();
        assert!(!update.waited_too_long(since + UPDATE_CI_WAIT / 2));
        assert!(update.waited_too_long(since + UPDATE_CI_WAIT));
    }

    /// Issue #3041: as its plan sees it, the next ready ones ride a train behind a pull request
    /// whose CI runs on its update. The train fails CI and is split; the first's own CI fails
    /// too, and once its step's CI round starts, it leaves the queue named as the one that
    /// breaks the train. The others are then tested together in a batch of their own.
    #[test]
    fn a_failing_train_names_the_pull_request_whose_ci_round_follows_as_the_one_that_breaks_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge-queue.json");
        let slug = "acme/broken-train";
        let mut merges = queued_merges(&path, &["a", "b", "c"]);
        merges.queue.join(queue_entry_of(slug, 5, "a", "a0"));
        assert_eq!(merges.queue.turn("a", 4), Turn::Alone);
        merges.queue.join(queue_entry_of(slug, 9, "b", "b0"));
        merges.queue.join(queue_entry_of(slug, 7, "c", "c0"));
        let repo = merges.queue.entry("a").unwrap().repo.clone();
        merge_queue::set_trigger(&path, &repo, None).unwrap();
        // Behind main: its agent merges main in, and CI runs on the merge.
        set_updating(&mut merges, "a", "a0", UpdateBy::Agent);
        let mut states = BTreeMap::from([
            ("a".to_owned(), running(ci_pending())),
            ("b".to_owned(), running(ready_at(slug, 9, "b0"))),
            ("c".to_owned(), running(ready_at(slug, 7, "c0"))),
        ]);
        merges.mark_waits(&states);
        assert_eq!(waits_of(&merges, "a"), Some(Waits::Ci));
        let Turn::Lead(train) = merges.queue.turn("b", 4) else {
            panic!("no train");
        };
        assert!(train.train);
        let numbers: Vec<u64> = train.members.iter().map(|m| m.number).collect();
        assert_eq!(numbers, [5, 9, 7]);
        let failed = BatchEnd {
            failed: true,
            ..BatchEnd::default()
        };
        merges.queue.queues = merge_queue::end_batch(&path, &train, &failed).unwrap();
        // #5's own CI fails: it waits for its agent's round, still queued.
        let failing = Progress {
            ci: Some(Ci::Failing),
            ..Progress::new(Phase::PullRequest, "CI failed")
        };
        merges.observe("a", &failing);
        states.insert("a".into(), running(failing));
        merges.mark_waits(&states);
        assert!(merges.queue.contains("a"));
        assert_eq!(merges.queue.queues.broke(&repo), None);
        // Its CI round starts: it leaves, named as the one that broke the train.
        let round = Progress {
            pull_round: Some(crate::retro::PullRound::ci(vec!["test".into()], false)),
            ..Progress::new(Phase::Running, "fixing CI")
        };
        merges.observe("a", &round);
        assert!(!merges.queue.contains("a"));
        assert!(merges.pulls["a"].queued.is_none());
        let broke = merges.queue.queues.broke(&repo).unwrap();
        assert_eq!((broke.number, broke.n, broke.train), (5, train.n, true));
        // Its card names the train it broke.
        let mut card = round.clone();
        merges.show_note("a", &mut card);
        assert_eq!(
            card.merge_queue,
            Some(format!(
                "it broke train proofkin/queue/{} for {slug}: it left the merge queue for its \
                 CI-fix round, and joins it again at the end once ready",
                train.n
            ))
        );
        // Ready again but held for repositories that land first: its card says why.
        let held = "waiting for acme/first to land first".to_owned();
        merges.pulls.get_mut("a").unwrap().landing = Some(held.clone());
        let mut card = ready_at(slug, 5, "a1");
        merges.show_note("a", &mut card);
        assert_eq!(card.merge_queue, Some(held));
        let Turn::Lead(batch) = merges.queue.turn("b", 4) else {
            panic!("no batch");
        };
        assert!(!batch.train);
        let numbers: Vec<u64> = batch.members.iter().map(|m| m.number).collect();
        assert_eq!(numbers, [9, 7]);
    }

    /// Issue #4770: a worker requested a change of the ready head that no review thread holds, so
    /// no round takes it. The step needs a person, in its status and in what needs you, until the
    /// head's wait changes or the step has another head.
    #[test]
    fn a_merge_held_for_a_change_without_a_thread_needs_a_person() {
        let mut merges = queued_merges(Path::new("unused"), &["a"]);
        let look = |gate: Gate| {
            Some(ReviewLook {
                head: "a1".into(),
                known_ms: 0,
                gate,
                at: Instant::now(),
            })
        };
        let words = "waiting for a new head, or for a person to merge";
        let held = Gate::Wait {
            words: words.into(),
            comes: false,
            person: true,
        };
        let sent = |head: &str| Progress {
            waiting: Some(Waiting::Merge),
            ..ready_at("acme/held", 5, head)
        };
        let stuck = |card: &Progress| {
            let status = crate::status::Status::of_progress(card, true);
            let needs_you = status == Some(crate::status::Status::NeedsYou);
            let notified = crate::plan::waits::pull_stuck(Some(card), false, false, None);
            (needs_you, notified)
        };
        merges.pulls.get_mut("a").unwrap().review = look(held);
        let mut card = sent("a1");
        for _ in 0..2 {
            merges.show_note("a", &mut card);
            assert_eq!(card.needs, Some(PullNeeds::person(words)));
            assert_eq!(stuck(&card), (true, Some("The step needs a person")));
        }
        let mut next = sent("a2");
        merges.show_note("a", &mut next);
        assert_eq!((next.waiting, next.needs), (Some(Waiting::Merge), None));

        merges.show_note("a", &mut card);
        merges.pulls.get_mut("a").unwrap().review = look(Gate::Open(None));
        merges.show_note("a", &mut card);
        assert_eq!((card.waiting, card.needs), (Some(Waiting::Merge), None));
    }

    /// Issue #4770: the boss went on without a review of a head at its limit, and its queue then
    /// has GitHub merge main into it. The head that made waits for no review. The boss asks
    /// GitHub for it only then, and a head GitHub doesn't say is that merge waits again.
    #[tokio::test]
    async fn the_hosts_update_of_a_head_the_boss_went_on_with_starts_no_new_wait() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let records = crate::pulls::review_records::ReviewRecords::of(&profile);
        let ready = ready_at("acme/app", 7, "a0").ready_pull_request.unwrap();
        let update = async |updated: &str| {
            let host = TrainHost {
                updated: Some(updated.to_owned()).filter(|head| !head.is_empty()),
                ..TrainHost::default()
            };
            let at = ("github.com", "acme/app");
            let done = update_queued(&profile, &host, at, &ready, None).await;
            assert!(matches!(
                done,
                Ok(HostUpdate::Branch(BranchUpdate::Updated))
            ));
            (host.asked(), records.went_on(&ready.url, "a1").unwrap())
        };
        let asked = |asked: &[&str]| -> Vec<String> {
            asked.iter().map(|what| (*what).to_owned()).collect()
        };
        assert_eq!(update("a1").await, (asked(&["update #7"]), false));
        let note = Some("the boss went on without a worker's review".to_owned());
        records
            .wait(&ready.url, "a0", 1, 1, |wait| wait.went_on = note)
            .unwrap();
        let both = ["update #7", "head #7"];
        assert_eq!(update("").await, (asked(&both), false));
        assert_eq!(update("a1").await, (asked(&both), true));
    }

    /// What happens as the boss reads the review threads of the pull request of an ID.
    type OnThreads = Box<dyn Fn(&str) + Send + Sync>;

    /// A repository's host as a batch's lead finds it (see [`MergeHost`]): main at each head
    /// of `mains` in turn, then at the last; the other branches at `branches`; the batch's
    /// pull request at `conflict` conflicting, if any. A merge of #N leaves main at its merge
    /// commit `m#N`. It notes what the lead asked of it.
    #[derive(Default)]
    struct TrainHost {
        mains: std::sync::Mutex<std::collections::VecDeque<String>>,
        branches: HashMap<String, String>,
        conflict: Option<usize>,
        protected_on: Option<String>,
        /// Runs once the batch's branch is made, before the pull requests are merged into it.
        on_build: Option<Box<dyn Fn() + Send + Sync>>,
        /// The base branch's rules require GitHub's merge queue.
        queues: bool,
        made: std::sync::Mutex<HashMap<u64, String>>,
        asked: std::sync::Mutex<Vec<String>>,
        /// What happens as the merge of a pull request reads its host, before it merges.
        before_merge: Option<Box<dyn Fn(u64) + Send + Sync>>,
        /// What happens as the boss merges a pull request.
        on_merge: Option<Box<dyn Fn() + Send + Sync>>,
        on_threads: Option<OnThreads>,
        /// What happens as the boss looks at a pull request in GitHub's merge queue, where it is
        /// until the boss takes it out.
        on_queue: Option<Box<dyn Fn() + Send + Sync>>,
        /// The head its update of a pull request's branch made, if it says.
        updated: Option<String>,
    }

    impl TrainHost {
        fn new(mains: &[&str], branches: &[(&str, &str)]) -> Self {
            Self {
                mains: std::sync::Mutex::new(mains.iter().map(|m| (*m).to_owned()).collect()),
                branches: branches
                    .iter()
                    .map(|(branch, head)| ((*branch).to_owned(), (*head).to_owned()))
                    .collect(),
                ..Self::default()
            }
        }

        fn ask(&self, what: String) {
            self.asked.lock().unwrap().push(what);
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }

        fn merges(&self) -> Vec<String> {
            let asked = self.asked();
            asked
                .into_iter()
                .filter(|a| a.starts_with("merge"))
                .collect()
        }
    }

    #[async_trait::async_trait]
    impl MergeHost for TrainHost {
        fn host_name(&self) -> &'static str {
            "GitHub"
        }

        fn account_words(&self) -> String {
            "the boss's account".into()
        }

        fn confirm_account(&self, _profile: &Profile, _slug: &str) -> Result<()> {
            Ok(())
        }

        async fn check_ready(
            &self,
            _host: &str,
            _slug: &str,
            _branch: &str,
            ready: &ReadyPullRequest,
            _wait: ChecksWait,
            strict: bool,
            _stuck: Option<&CheckLimits>,
            _labeled: &LabeledChecks,
        ) -> Result<PlanMergeCheck> {
            let strict = if strict { " against main" } else { "" };
            self.ask(format!("check #{} at {}{strict}", ready.number, ready.head));
            Ok(PlanMergeCheck::Ready(
                format!("PR_{}", ready.number),
                self.pull_base(_slug, ready.number).await?,
            ))
        }

        async fn pull_state(&self, _slug: &str, _ready: &ReadyPullRequest) -> Result<PullState> {
            Ok(PullState::Open)
        }

        async fn pull_merge_commit(
            &self,
            _slug: &str,
            ready: &ReadyPullRequest,
        ) -> Result<Option<String>> {
            Ok(self.made.lock().unwrap().get(&ready.number).cloned())
        }

        async fn merge(
            &self,
            _slug: &str,
            _id: &str,
            ready: &ReadyPullRequest,
            still_may: crate::github::StillMay<'_>,
            may: &crate::pulls::MayMerge<'_>,
        ) -> Result<MergeStart> {
            if let Some(before_merge) = &self.before_merge {
                before_merge(ready.number);
            }
            if !still_may() {
                return Ok(MergeStart::Kept);
            }
            may(if self.queues {
                MergeWrite::Queue
            } else {
                MergeWrite::Merge
            })?;
            self.ask(format!("merge #{} at {}", ready.number, ready.head));
            if let Some(on_merge) = &self.on_merge {
                on_merge();
            }
            let made = format!("m#{}", ready.number);
            *self.mains.lock().unwrap() = std::iter::once(made.clone()).collect();
            self.made.lock().unwrap().insert(ready.number, made);
            Ok(MergeStart::Merged)
        }

        async fn merge_queue_state(
            &self,
            _slug: &str,
            ready: &ReadyPullRequest,
        ) -> Result<QueueState> {
            if let Some(on_queue) = &self.on_queue {
                on_queue();
            }
            let out = self.asked().contains(&format!("dequeue #{}", ready.number));
            Ok(if out {
                QueueState::Removed("the boss took it out".into())
            } else {
                QueueState::Queued
            })
        }

        async fn dequeue(&self, _slug: &str, _id: &str, ready: &ReadyPullRequest) -> Result<()> {
            self.ask(format!("dequeue #{}", ready.number));
            Ok(())
        }

        async fn reopened_threads(&self, _slug: &str, id: &str) -> Result<Vec<reviews::Reopened>> {
            if let Some(on_threads) = &self.on_threads {
                on_threads(id);
            }
            Ok(Vec::new())
        }

        async fn changed_paths(
            &self,
            _host: &str,
            _slug: &str,
            ready: &ReadyPullRequest,
        ) -> Result<Vec<String>> {
            if self.protected_on.as_ref() == Some(&ready.base_commit) {
                return Ok(vec![".proofkin/plan-conventions.md".into()]);
            }
            Ok(vec!["README.md".into()])
        }

        async fn comment(&self, _id: &str, _body: &str) -> Result<()> {
            bail!("not asked of a batch")
        }

        async fn update_branch(
            &self,
            _host: &str,
            _slug: &str,
            ready: &ReadyPullRequest,
        ) -> Result<BranchUpdate> {
            self.ask(format!("update #{}", ready.number));
            Ok(BranchUpdate::Updated)
        }

        async fn updated_head(
            &self,
            _profile: &Profile,
            _slug: &str,
            ready: &ReadyPullRequest,
        ) -> Result<Option<String>> {
            self.ask(format!("head #{}", ready.number));
            Ok(self.updated.clone())
        }

        async fn check_unattended(
            &self,
            _host: &str,
            _slug: &str,
            _pull: &PullRef,
            _branch: &str,
            _signed: &str,
            _seen: &mut UnattendedSeen,
        ) -> Result<UnattendedPull> {
            bail!("not asked of a batch")
        }

        async fn behind_base(
            &self,
            _slug: &str,
            _ready: &ReadyPullRequest,
        ) -> Result<Option<String>> {
            bail!("not asked of a batch")
        }

        async fn review_pull(
            &self,
            _slug: &str,
            _number: u64,
            _branch: &str,
        ) -> Result<crate::github::ReviewPull> {
            bail!("not asked of a batch")
        }

        async fn decline_threads(
            &self,
            _slug: &str,
            _pull: &crate::github::ReviewPull,
        ) -> Result<reviews::ReviewThreads> {
            bail!("not asked of a batch")
        }

        async fn may_resolve(&self, _slug: &str) -> Result<()> {
            bail!("not asked of a batch")
        }

        async fn pull_diff(
            &self,
            _slug: &str,
            _number: u64,
            _pull: &crate::github::ReviewPull,
        ) -> Result<String> {
            bail!("not asked of a batch")
        }

        async fn answer_decline(&self, _answer: &reviews::DeclineAnswer) -> Result<()> {
            bail!("not asked of a batch")
        }

        async fn thread_comments(&self, _thread: &str) -> Result<Vec<String>> {
            bail!("not asked of a batch")
        }

        async fn reply_resolving(&self, _thread: &str, _body: &str) -> Result<String> {
            bail!("not asked of a batch")
        }

        async fn resolve_thread(&self, _thread: &str) -> Result<()> {
            bail!("not asked of a batch")
        }

        async fn clear_decline_status(
            &self,
            _slug: &str,
            _head: &str,
            _description: &str,
        ) -> Result<()> {
            bail!("not asked of a batch")
        }

        async fn pull_base(&self, _slug: &str, _number: u64) -> Result<PullBase> {
            Ok(PullBase {
                branch: "main".into(),
                commit: self.mains.lock().unwrap().front().unwrap().clone(),
            })
        }

        async fn branch_head(&self, _slug: &str, branch: &str) -> Result<String> {
            if branch != "main" {
                return self.branches.get(branch).cloned().context("no such branch");
            }
            let mut mains = self.mains.lock().unwrap();
            let main = if mains.len() > 1 {
                mains.pop_front()
            } else {
                mains.front().cloned()
            };
            let main = main.context("no main")?;
            drop(mains);
            self.ask(format!("main at {main}"));
            Ok(main)
        }

        async fn batch_trigger_missing(&self, _slug: &str) -> Result<Option<String>> {
            Ok(None)
        }

        async fn build_batch(
            &self,
            _slug: &str,
            _branch: &str,
            base_head: &str,
            heads: &[(u64, &str)],
            may_write: &crate::pulls::MayWrite<'_>,
        ) -> Result<BatchBuild> {
            may_write()?;
            let heads: Vec<String> = heads
                .iter()
                .map(|(number, head)| format!("#{number} at {head}"))
                .collect();
            self.ask(format!("build on {base_head}: {}", heads.join(", ")));
            if let Some(on_build) = &self.on_build {
                on_build();
            }
            may_write()?;
            Ok(match self.conflict {
                Some(index) => BatchBuild::Conflict(index),
                None => BatchBuild::Built("t1".into()),
            })
        }

        async fn start_batch_ci(
            &self,
            _slug: &str,
            _base: &str,
            _branch: &str,
            head: &str,
        ) -> Result<BatchCi> {
            self.ask(format!("CI on {head}"));
            Ok(BatchCi::Pushed)
        }

        async fn batch_checks(
            &self,
            _slug: &str,
            _branch: &str,
            _head: &str,
            _ci: &BatchCi,
        ) -> Result<ChecksVerdict> {
            Ok(ChecksVerdict::Passed)
        }

        async fn delete_batch_branch(&self, _slug: &str, _branch: &str) -> Result<()> {
            Ok(())
        }
    }

    /// Issue #3351: a merge whose checks got an answer gh couldn't read, even after asking
    /// again, isn't left to a person: its card says gh's answer couldn't be read and that the
    /// boss checks it again, it keeps its place in its merge queue, and no merge attempt is
    /// kept for its head; the note goes once a later check reads its answers. A real refusal
    /// to compare its head to its base is still left to its owner, out of the queue.
    #[tokio::test]
    async fn a_merge_check_whose_gh_answer_couldnt_be_read_is_checked_again_not_left_to_a_person() {
        let dir = tempfile::tempdir().unwrap();
        let (agent, _profile) = merging_boss(dir.path()).await;
        let ctx = RunContext::default();
        let slug = "acme/unreadable";
        let said = "<anonymous_script>:1\nSyntaxError: Expected ',' or '}' after property value \
            in JSON at position 42";
        let refused = anyhow::anyhow!(
            "GitHub couldn't compare the pull request's head to its base branch: Not Found \
             (HTTP 404)"
        );
        for (error, left) in [(crate::github::unreadable(said), false), (refused, true)] {
            let path = dir.path().join(format!("merge-queue-{left}.json"));
            let mut merges = queued_merges(&path, &["a"]);
            merges.queue.join(queue_entry_of(slug, 5, "a", "a0"));
            let mut states = BTreeMap::from([("a".to_owned(), running(ready_at(slug, 5, "a0")))]);
            // A pull request watched without its peer, whose first check failed so, waits as
            // well: for GitHub in its place, or for a person out of the queue.
            let (text, kind, keeps) = unchecked(&error, "worker", true);
            assert_eq!(kind == Waiting::Person, left, "{text}");
            assert_eq!(keeps, !left, "{text}");
            assert_eq!(text.contains("the boss checks it again"), !left, "{text}");
            assert_eq!(text.contains("or a person"), left, "{text}");
            let (kind, note) = merge_attempt(Err(error), "a0".into());
            let attempt = Attempt {
                step: "a".into(),
                task: 1,
                kind,
                note,
                section: None,
            };
            let shown = merges.complete(&agent, &ctx, &mut states, attempt);
            assert_eq!(shown.as_deref(), Some("a"));
            let StepState::Running {
                progress: Some(progress),
                ..
            } = &states["a"]
            else {
                panic!("not running");
            };
            let text = &progress.text;
            let pull = &merges.pulls["a"];
            assert_eq!(
                text.contains("the boss left the merge to you"),
                left,
                "{text}"
            );
            assert_eq!(progress.merge_left, left, "{text}");
            assert_eq!(progress.waiting == Some(Waiting::Person), left, "{text}");
            assert_eq!(pull.sent.merge_attempts.contains_key("a0"), left, "{text}");
            assert_eq!(merges.queue.contains("a"), !left, "{text}");
            assert_eq!(pull.queued.is_some(), !left, "{text}");
            if left {
                assert!(text.contains("GitHub couldn't compare"), "{text}");
                assert!(!text.contains(crate::github::UNREADABLE), "{text}");
            } else {
                assert!(
                    text.contains("gh's answer couldn't be read: <anonymous_script>:1"),
                    "{text}"
                );
                assert!(text.contains("the boss checks it again"), "{text}");
                assert!(!text.contains("GitHub couldn't compare"), "{text}");
                // The next check reads its answers: the note goes from the card, which is shown
                // again.
                let attempt = Attempt {
                    step: "a".into(),
                    task: 1,
                    kind: AttemptKind::NotTurn("a0".into()),
                    note: String::new(),
                    section: None,
                };
                let shown = merges.complete(&agent, &ctx, &mut states, attempt);
                assert_eq!(shown.as_deref(), Some("a"));
                let StepState::Running {
                    progress: Some(progress),
                    ..
                } = &states["a"]
                else {
                    panic!("not running");
                };
                assert_eq!(progress.text, ready_at(slug, 5, "a0").text);
                assert_ne!(progress.waiting, Some(Waiting::Person), "{}", progress.text);
            }
        }
    }

    /// A boss that merges on its own through the strict merge queue, with its profile in
    /// `dir`.
    async fn merging_boss(dir: &Path) -> (Agent, Profile) {
        let mut config = crate::agent::AgentConfig::new("boss", iroh::SecretKey::generate());
        config.network = crate::agent::Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, _events) = Agent::bind(config).await.unwrap();
        std::fs::create_dir_all(dir.join("boss")).unwrap();
        let mut profile = Profile::open_in(dir, "boss").unwrap();
        profile.config.plan_merge = PlanMerge::Auto;
        profile.config.plan_merge_queue = PlanMergeQueue::Strict;
        profile.save().unwrap();
        (agent, profile)
    }

    /// The merge queues in `dir`, of repository `slug`, with #5 (step `a`, at `a0`) taking its
    /// turn alone, then waiting for CI on its update, and #9 (step `b`, at `b0`) ready behind
    /// it: #9's turn leads their train.
    fn train_behind_update(dir: &Path, slug: &str) -> (PathBuf, Batch) {
        train_with(dir, slug, queue_entry_of(slug, 9, "b", "b0"))
    }

    /// The same with `next` as the ready one behind #5, of step `b`.
    fn train_with(dir: &Path, slug: &str, next: Entry) -> (PathBuf, Batch) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("merge-queue.json");
        merge_queue::join(&path, queue_entry_of(slug, 5, "a", "a0")).unwrap();
        assert_eq!(
            merge_queue::turn(&path, "r1", "a", 4).unwrap().1,
            Turn::Alone
        );
        merge_queue::join(&path, next).unwrap();
        let repo = merge_queue::read_all(&path).entries[0].repo.clone();
        merge_queue::set_trigger(&path, &repo, None).unwrap();
        merge_queue::update_all(&path, |queues| {
            queues.set_waits("r1", "a", Some(Waits::Ci));
        })
        .unwrap();
        let Turn::Lead(train) = merge_queue::turn(&path, "r1", "b", 4).unwrap().1 else {
            panic!("no train");
        };
        assert!(train.train);
        (path, train)
    }

    /// The lead of `batch`, of the queues at `path`, for `agent` with `profile`.
    fn lead_of(agent: &Agent, profile: &Profile, path: &Path, batch: Batch) -> BatchLead {
        BatchLead {
            agent: agent.clone(),
            profile: profile.clone(),
            path: path.to_owned(),
            batch,
            made_ms: merge_queue::now_ms(),
            wait: ChecksWait {
                every: Duration::from_millis(10),
                up_to: Duration::from_secs(10),
            },
            cancelled: RunCancellation::default(),
            stopped: RunCancellation::default(),
        }
    }

    /// Once CI passed on the train in the queues at `path`, its first's plan joins it again as
    /// `ready`: what the host was asked until then.
    async fn joins_once_passed(path: &Path, host: &TrainHost, ready: Entry) -> Vec<String> {
        let asked = once_passed(path, host).await;
        merge_queue::join(path, ready).unwrap();
        asked
    }

    /// Waits until CI passed on the train in the queues at `path`: what the host was asked
    /// until then.
    async fn once_passed(path: &Path, host: &TrainHost) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !merge_queue::read_all(path)
            .batches
            .first()
            .is_some_and(|batch| batch.passed)
        {
            assert!(
                Instant::now() < deadline,
                "CI never passed on the train; the host was asked {:?}",
                host.asked()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        host.asked()
    }

    /// Issue #3041: while CI runs on #5's update, #9, ready, rides a train behind it. The boss
    /// tests main with #5 at the head CI runs on and #9 merged in, once. When CI passed on the
    /// train and #5 is ready at that head, the boss checks #5 as for its own merge, finds main
    /// still at the head the train was built on, and merges #5, then #9 right after it once
    /// main is at #5's merge commit, with no check or CI run of #9's own. The queues say the
    /// train merged both.
    #[tokio::test]
    async fn the_next_merges_right_after_its_first_once_their_train_passed_on_main_with_both() {
        let dir = tempfile::tempdir().unwrap();
        let slug = "acme/train-merges";
        let (path, train) = train_behind_update(dir.path(), slug);
        let (agent, profile) = merging_boss(dir.path()).await;
        let host = TrainHost::new(&["m1"], &[("p2p/a", "a1")]);
        let lead = lead_of(&agent, &profile, &path, train);
        let mut section = None;
        let ready = queue_entry_of(slug, 5, "a", "a1");
        let (end, before) = tokio::join!(
            lead.lead(&host, "github.com", &mut section),
            joins_once_passed(&path, &host, ready)
        );
        let end = end.unwrap();
        assert!(!end.failed && end.alone.is_empty() && end.left.is_none());
        assert_eq!(
            before,
            [
                "check #9 at b0",
                "main at m1",
                "build on m1: #5 at a1, #9 at b0",
                "CI on t1"
            ]
        );
        assert_eq!(
            host.asked()[before.len()..],
            [
                "check #5 at a1",
                "main at m1",
                "merge #5 at a1",
                "main at m#5",
                "merge #9 at b0"
            ]
        );
        let queues = merge_queue::read_all(&path);
        assert!(queues.entries.is_empty());
        assert!(queues.has_outcome("r1", "a", "a1"));
        assert!(queues.has_outcome("r1", "b", "b0"));
    }

    /// #4742: a release's bump (#9) merges in a batch only while its owner allows the release,
    /// looked at before the batch is built, while it is, again right before the merge and once
    /// more after the merge's own reads.
    /// Refused, it goes alone from then on, so the same batch isn't made and tested again and
    /// again, and the others merge. A pull request that bumps no release merges either way.
    #[tokio::test]
    async fn a_batch_with_a_protected_releases_bump_merges_only_while_its_owner_allows_it() {
        use crate::repo_lessons::release_flow::tests::{protected_bump, turn_off};

        let both = ["merge #5 at a1", "merge #9 at b0"];
        for (bump, off, merged) in [
            (true, "", &both[..]),
            (true, "before", &both[..0]),
            (true, "building", &both[..0]),
            (true, "passed", &both[..1]),
            (true, "merging", &both[..1]),
            (false, "before", &both[..]),
        ] {
            let case = format!("bump: {bump}, turned off: {off:?}");
            let (dir, _, repo) = protected_bump().await;
            let slug = repo.slug.as_str();
            let mut next = queue_entry_of(slug, 9, "b", "b0");
            if bump {
                next = next.with_release(&repo.name);
            }
            let (path, train) = train_with(dir.path(), slug, next);
            let (agent, profile) = merging_boss(dir.path()).await;
            if off == "before" {
                turn_off(&profile, &repo);
            }
            let mut host = TrainHost::new(&["m1"], &[("p2p/a", "a1")]);
            if off == "building" {
                let (profile, repo) = (profile.clone(), repo.clone());
                host.on_build = Some(Box::new(move || turn_off(&profile, &repo)));
            }
            if off == "merging" {
                let (profile, repo) = (profile.clone(), repo.clone());
                host.before_merge = Some(Box::new(move |number| {
                    if number == 9 {
                        turn_off(&profile, &repo);
                    }
                }));
            }
            let lead = lead_of(&agent, &profile, &path, train.clone());
            let mut section = None;
            let joins = async {
                // Refused before the train is built, or while it is: CI never runs on it.
                if bump && ["before", "building"].contains(&off) {
                    return;
                }
                once_passed(&path, &host).await;
                if off == "passed" {
                    turn_off(&profile, &repo);
                }
                merge_queue::join(&path, queue_entry_of(slug, 5, "a", "a1")).unwrap();
            };
            let (end, ()) = tokio::join!(lead.lead(&host, "github.com", &mut section), joins);
            let end = end.unwrap();
            assert_eq!(host.merges(), merged, "{case}");
            let refused = bump && !off.is_empty();
            let alone: Vec<u64> = end.alone.iter().map(|member| member.number).collect();
            assert_eq!(alone, if refused { vec![9] } else { vec![] }, "{case}");
            if !refused {
                continue;
            }
            let asked = host.asked();
            let built = asked.iter().any(|asked| asked.starts_with("build"));
            assert_eq!(built, off != "before", "{case}");
            let tested = asked.iter().any(|asked| asked.starts_with("CI"));
            let passed = ["passed", "merging"].contains(&off);
            assert_eq!(tested, passed, "{case}");
            merge_queue::end_batch(&path, &train, &end).unwrap();
            let turn = merge_queue::turn(&path, "r1", "b", 4).unwrap().1;
            let waits = if passed { Turn::Alone } else { Turn::Wait };
            assert_eq!(turn, waits, "{case}");
        }
    }

    /// Issue #4770: the repository's owner turns the wait for a worker's review on once #9 is in
    /// a batch: before the batch is built, or as #9's merge reads its host. #9 goes back to its
    /// own plan, which waits for the review, unless one of its head is in.
    #[tokio::test]
    async fn a_batch_merges_no_member_that_waits_for_a_workers_review() {
        use super::review_wait::tests::{review, turn_on};
        use crate::pulls::peer_review::{ReviewAnswer, ReviewOutcome};

        let both = ["merge #5 at a1", "merge #9 at b0"];
        for (slug, before, reviewed, merged) in [
            ("acme/batch-waits", true, false, &both[..0]),
            ("acme/batch-waits-at-last", false, false, &both[..1]),
            ("acme/batch-reviewed", false, true, &both[..]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (path, train) = train_behind_update(dir.path(), slug);
            let (agent, profile) = merging_boss(dir.path()).await;
            if reviewed {
                let mut record = review(ReviewAnswer {
                    outcome: ReviewOutcome::Commented,
                    unthreaded: Some(0),
                    ..ReviewAnswer::default()
                });
                record.pull = train.members[1].url.clone();
                record.answer.head = Some("b0".into());
                ReviewRecords::of(&profile)
                    .add(Side::Asked, record)
                    .unwrap();
            }
            let mut host = TrainHost::new(&["m1"], &[("p2p/a", "a1")]);
            if before {
                turn_on(&profile, slug);
            } else {
                let (profile, slug) = (profile.clone(), slug.to_owned());
                host.before_merge = Some(Box::new(move |number| {
                    if number == 9 {
                        turn_on(&profile, &slug);
                    }
                }));
            }
            let lead = lead_of(&agent, &profile, &path, train);
            let mut section = None;
            let joins = async {
                if !before {
                    joins_once_passed(&path, &host, queue_entry_of(slug, 5, "a", "a1")).await;
                }
            };
            let (end, ()) = tokio::join!(lead.lead(&host, "github.com", &mut section), joins);
            assert_eq!(host.merges(), merged, "{slug}");
            let alone: Vec<_> = end.unwrap().alone.iter().map(|m| m.number).collect();
            let waits = if reviewed { vec![] } else { vec![9] };
            assert_eq!(alone, waits, "{slug}");
            let built = host.asked().iter().any(|asked| asked.starts_with("build"));
            assert_eq!(built, !before, "{slug}");
            agent.shutdown().await;
        }
    }

    /// Issue #4770: the boss added #17 to GitHub's merge queue, then its repository's owner turned
    /// the wait for a worker's review on: the boss takes it out of the queue, which would merge
    /// it unreviewed, and holds it.
    #[tokio::test]
    async fn a_pull_request_that_waits_for_a_review_leaves_githubs_merge_queue() {
        let dir = tempfile::tempdir().unwrap();
        let slug = "acme/queued-waits";
        let (agent, profile) = merging_boss(dir.path()).await;
        let plan = Plan::parse("ship @w:app Ship").unwrap();
        let task = LlmTask::new(crate::llm::Provider::Copilot, "Ship");
        let ready = ready_at(slug, 17, "a0").ready_pull_request.unwrap();
        let cancelled = RunCancellation::default();
        let mut host = TrainHost::new(&["m1"], &[]);
        let owners = profile.clone();
        host.on_queue = Some(Box::new(move || {
            super::review_wait::tests::turn_on(&owners, slug);
        }));
        let merge = MergeFor {
            agent: &agent,
            profile: &profile,
            creds: &host,
            run: Some("r1"),
            step: "ship",
            task_id: 1,
            task: &task,
            host: "github.com",
            slug,
            ready: &ready,
            cancelled: &cancelled,
            stopped: None,
            started: SystemTime::now(),
            through: ThroughHold::of(&profile, &RunContext::default(), &plan, &plan.steps[0]),
            github_queue: None,
            turn: None,
        };
        let line = repo_line("github.com", slug);
        let rule = MergeRule::default();
        let done = merge.follow_queue("PR_17", false, &line, &rule).await;
        assert!(matches!(done, Ok(MergeDone::Held)));
        assert_eq!(host.asked(), ["dequeue #17"]);
        agent.shutdown().await;
    }

    /// #4742: a release's bump merges alone only while its owner allows the release, looked at
    /// right before the merge, also when they took that back after the merge was prepared or
    /// during its own reads, and never through GitHub's merge queue, which would merge it later.
    /// Its branch isn't brought up to date either once they took it back. A run that bumps no
    /// release merges its pull request there either way.
    #[tokio::test]
    async fn a_protected_releases_bump_merges_alone_only_while_its_owner_allows_it() {
        use crate::repo_lessons::release_flow::tests::{protected_bump, turn_off};

        let (dir, _, repo) = protected_bump().await;
        let (agent, profile) = merging_boss(dir.path()).await;
        let plan = Plan::parse("bump @w:app Bump").unwrap();
        let task = LlmTask {
            share: Some(repo.name.clone()),
            ..LlmTask::new(crate::llm::Provider::Copilot, "Bump")
        };
        // The one its release recorded as the bump: any other is held meanwhile (#4743).
        let ready = ready_at(&repo.slug, 17, "a0").ready_pull_request.unwrap();
        let cancelled = RunCancellation::default();
        let line = repo_line(&repo.host, &repo.slug);
        let labeled = LabeledChecks::default();
        let recheck = Recheck::Ready {
            host: &repo.host,
            branch: "p2p/bump",
            wait: ChecksWait {
                every: Duration::from_millis(10),
                up_to: Duration::from_secs(10),
            },
            strict: true,
            labeled: &labeled,
        };
        for (release, off) in [
            (true, ""),
            (true, "queued"),
            (true, "merging"),
            (true, "before"),
            (false, "before"),
        ] {
            let case = format!("release: {release}, turned off: {off:?}");
            let ctx = RunContext {
                release,
                ..Default::default()
            };
            let mut host = TrainHost::new(&["m1"], &[]);
            host.queues = off == "queued";
            if off == "merging" {
                let (profile, repo) = (profile.clone(), repo.clone());
                host.before_merge = Some(Box::new(move |_| turn_off(&profile, &repo)));
            }
            let merge = MergeFor {
                agent: &agent,
                profile: &profile,
                creds: &host,
                run: Some("r1"),
                step: "bump",
                task_id: 1,
                task: &task,
                host: &repo.host,
                slug: &repo.slug,
                ready: &ready,
                cancelled: &cancelled,
                stopped: None,
                started: SystemTime::now(),
                through: ThroughHold::of(&profile, &ctx, &plan, &plan.steps[0]),
                github_queue: None,
                turn: None,
            };
            // The merge started while the release was allowed.
            if release && off == "before" {
                turn_off(&profile, &repo);
            }
            let done = merge.merge("PR_17".into(), false, &recheck, &line, line.merges());
            let done = done.await;
            let checked = host
                .asked()
                .contains(&"check #17 at a0 against main".into());
            assert!(checked, "{case}: {:?}", host.asked());
            if release && !off.is_empty() {
                let why = done.err().expect(&case).to_string();
                let protected = format!("releases of {} are protected", repo.slug);
                assert!(why.contains(&protected), "{why}");
                assert_eq!(why.contains("merge queue"), off == "queued", "{why}");
                assert!(host.merges().is_empty(), "{case}");
            } else {
                assert!(matches!(done, Ok(MergeDone::ByBoss)), "{case}");
                assert_eq!(host.merges(), ["merge #17 at a0"], "{case}");
            }
            let stands = !release || ["", "queued"].contains(&off);
            assert_eq!(merge.update_branch().await.is_ok(), stands, "{case}");
            let at = (repo.host.as_str(), repo.slug.as_str());
            let folder = release.then_some(repo.name.as_str());
            let queued = update_queued(&profile, &host, at, &ready, folder).await;
            assert_eq!(queued.is_ok(), stands, "{case}");
            let updates = host.asked().iter().filter(|a| *a == "update #17").count();
            assert_eq!(updates, if stands { 2 } else { 0 }, "{case}");
        }
    }

    /// #4742: the merge queue knows which pull request bumps a release, and in which folder: its
    /// batches ask that folder's owner before they merge it.
    #[tokio::test]
    async fn a_releases_bump_joins_its_merge_queue_as_one() {
        let peer = r#"{ "name": "w", "trust": { "own": true },
            "hello": { "capabilities": ["copilot"],
                "shares": [{ "name": "app", "repo": "acme/web", "access": "workspace-write" }] },
            "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 1 }] }"#;
        let agent = crate::plan::testing::boss_with(peer).await;
        let task = LlmTask {
            share: Some("app".into()),
            ..LlmTask::new(crate::llm::Provider::Copilot, "Ship")
        };
        let mut merges = queued_merges(Path::new("unused"), &["ship"]);
        let sent = SentStep {
            peer_id: Some(agent.peers()[0].id.to_string()),
            work: SentWork::Task {
                task: Box::new(task),
                origin: None,
                handoff: None,
            },
            ..merges.pulls.remove("ship").unwrap().sent
        };
        let ready = ready_at("acme/web", 5, "a0").ready_pull_request.unwrap();
        for (release, folder) in [(true, Some("app")), (false, None)] {
            let entry = queue_entry(&agent, &sent, &ready, "r1", "ship", release).unwrap();
            assert_eq!(entry.release.as_deref(), folder);
        }
        agent.shutdown().await;
    }

    /// The first merge moves main. The next member now changes `.proofkin/` and only its own
    /// run can check an owner approval, even though CI passed on the whole train (#3366).
    #[tokio::test]
    async fn a_train_sends_a_change_protected_on_the_new_base_back_to_its_own_run() {
        let dir = tempfile::tempdir().unwrap();
        let slug = "acme/train-protected";
        let (path, train) = train_behind_update(dir.path(), slug);
        let (agent, profile) = merging_boss(dir.path()).await;
        let host = TrainHost {
            protected_on: Some("m#5".into()),
            ..TrainHost::new(&["m1"], &[("p2p/a", "a1")])
        };
        let lead = lead_of(&agent, &profile, &path, train);
        let mut section = None;
        let ready = queue_entry_of(slug, 5, "a", "a1");
        let (end, _) = tokio::join!(
            lead.lead(&host, "github.com", &mut section),
            joins_once_passed(&path, &host, ready)
        );
        assert_eq!(host.merges(), ["merge #5 at a1"]);
        let alone: Vec<_> = end.unwrap().alone.iter().map(|m| m.number).collect();
        assert_eq!(alone, [9]);
    }

    /// Issue #4620: project shop, which #9's plan is in, starts to keep merges with its owner
    /// while the boss merges the batch another plan leads: as it merges #5, as it reads #9's
    /// review threads, its last look before #9's merge, or as that merge reads its host first.
    /// The boss merges #5, which is in no project, but not #9, though CI passed on both: #9
    /// goes back to its own plan.
    #[tokio::test]
    async fn a_batch_stops_at_a_member_whose_project_starts_to_keep_merges_with_its_owner() {
        for (slug, when) in [
            ("acme/train-kept", "as #5 merges"),
            ("acme/train-kept-at-last", "at the last look"),
            ("acme/train-kept-in-merge", "in the merge of #9"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (path, mut train) = train_behind_update(dir.path(), slug);
            let (agent, profile) = merging_boss(dir.path()).await;
            let shop = shop_of(&profile, slug);
            shop(MergeKept::Default);
            let asks = MergeAsk {
                project: Some("shop".into()),
                ..MergeAsk::default()
            };
            train.members[1].asks = Some(asks.clone());
            merge_queue::update_all(&path, |queues| {
                queues.batches[0].members[1].asks = Some(asks);
            })
            .unwrap();
            let mut host = TrainHost::new(&["m1"], &[("p2p/a", "a1")]);
            match when {
                "at the last look" => {
                    host.on_threads = Some(Box::new(move |id| {
                        if id == "PR_9" {
                            shop(MergeKept::Owner);
                        }
                    }));
                }
                "in the merge of #9" => {
                    host.before_merge = Some(Box::new(move |number| {
                        if number == 9 {
                            shop(MergeKept::Owner);
                        }
                    }));
                }
                _ => host.on_merge = Some(Box::new(move || shop(MergeKept::Owner))),
            }
            let lead = lead_of(&agent, &profile, &path, train);
            let mut section = None;
            let ready = queue_entry_of(slug, 5, "a", "a1");
            let (end, _) = tokio::join!(
                lead.lead(&host, "github.com", &mut section),
                joins_once_passed(&path, &host, ready)
            );
            assert_eq!(host.merges(), ["merge #5 at a1"], "{when}");
            let alone: Vec<_> = end.unwrap().alone.iter().map(|m| m.number).collect();
            assert_eq!(alone, [9]);
        }
    }

    /// Issue #4620: the queues' file has the pull request before its host is asked to add it to
    /// GitHub's merge queue, so a boss that stops right then still finds it there.
    #[tokio::test]
    async fn a_batch_records_a_pull_request_before_it_adds_it_to_githubs_merge_queue() {
        let dir = tempfile::tempdir().unwrap();
        let slug = "acme/train-recorded";
        let (path, train) = train_behind_update(dir.path(), slug);
        let (agent, profile) = merging_boss(dir.path()).await;
        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut host = TrainHost::new(&["m1"], &[("p2p/a", "a1")]);
        host.queues = true;
        host.on_merge = Some(Box::new({
            let (path, recorded) = (path.clone(), recorded.clone());
            move || {
                let on = merge_queue::read_all(&path).on_github;
                let heads = on.into_iter().map(|on| on.head);
                recorded.lock().unwrap().push(heads.collect::<Vec<_>>());
            }
        }));
        let lead = lead_of(&agent, &profile, &path, train);
        let mut section = None;
        let ready = queue_entry_of(slug, 5, "a", "a1");
        let (end, _) = tokio::join!(
            lead.lead(&host, "github.com", &mut section),
            joins_once_passed(&path, &host, ready)
        );
        end.unwrap();
        assert_eq!(recorded.lock().unwrap()[0], ["a1"]);
    }

    /// Issue #4620: a folder linked to another repository since its pull request was opened
    /// doesn't move the pull request: the setting of the repository it is in decides.
    #[tokio::test]
    async fn a_pull_request_stays_in_its_repository_once_its_folder_is_linked_to_another() {
        let peer = r#"{ "name": "w", "trust": { "own": true },
            "hello": { "capabilities": ["copilot"],
                "shares": [{ "name": "app", "repo": "acme/new", "access": "workspace-write" }] },
            "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 1 }] }"#;
        let agent = crate::plan::testing::boss_with(peer).await;
        let task = LlmTask {
            share: Some("app".into()),
            ..LlmTask::new(crate::llm::Provider::Copilot, "Ship")
        };
        let mut merges = queued_merges(Path::new("unused"), &["ship"]);
        let sent = SentStep {
            peer_id: Some(agent.peers()[0].id.to_string()),
            work: SentWork::Task {
                task: Box::new(task),
                origin: None,
                handoff: None,
            },
            ..merges.pulls.remove("ship").unwrap().sent
        };
        let ready = ready_at("acme/old", 5, "a0").ready_pull_request.unwrap();
        let added = OnGithub {
            run: "r1".into(),
            step: "ship".into(),
            repo: merge_queue::repo_key("github.com", "acme/old"),
            slug: "acme/old".into(),
            number: 5,
            url: ready.url.clone(),
            head: "a0".into(),
            at: 0,
        };
        for (on_github, ready, slug) in [
            (None, Some(&ready), "acme/old"),
            (Some(&added), None, "acme/old"),
            (None, None, "acme/new"),
        ] {
            let repo = pull_repo(&agent, &sent, on_github, ready, None).unwrap();
            assert_eq!(repo.slug, slug);
        }
        agent.shutdown().await;
    }

    /// Saves who merges the pull requests of project shop, of repository `slug`.
    fn shop_of(profile: &Profile, slug: &'static str) -> impl Fn(MergeKept) + Send + Sync + use<> {
        let projects = profile.projects_path();
        move |merge| {
            let shop = Project::new("shop", &[slug.to_owned()], &[], None).unwrap();
            let change = KeepsChange {
                merge: Some(merge),
                delegate: None,
            };
            ProjectStore::update(&projects, |store| Ok(store.replace(shop, change))).unwrap();
        }
    }

    /// Issue #4620: Merge anyway on a kept merge is for the head its card showed alone, also
    /// after a restart between the click and the merge: any other ready head drops it, as does
    /// another break of main. While no head is ready, nothing merges, and it waits.
    #[test]
    fn a_kept_merge_anyway_stands_only_for_the_head_its_card_showed() {
        for restarted in [false, true] {
            let clicked = || {
                let pauses = RunPauses::default();
                assert!(pauses.merge_anyway_of("ship", 3, "a"));
                if !restarted {
                    return pauses;
                }
                let kept = serde_json::to_string(&pauses.now()).unwrap();
                RunPauses::new(serde_json::from_str(&kept).unwrap())
            };
            let pauses = clicked();
            assert!(anyway_stands(&pauses, "ship", None, None));
            assert!(anyway_stands(&pauses, "ship", Some("a"), None));
            assert_eq!(pauses.merged_anyway_head("ship").as_deref(), Some("a"));
            for (ready, failing) in [("b", None), ("a", Some(5))] {
                let pauses = clicked();
                assert!(!anyway_stands(&pauses, "ship", Some(ready), failing));
                assert_eq!(pauses.merged_anyway("ship"), None, "{ready}, {failing:?}");
                assert_eq!(pauses.merged_anyway_head("ship"), None);
            }
        }
    }

    /// Issue #3041: a train merges nothing on CI from a main older than main as it is, nor at a
    /// head of its first that CI didn't test: not when main moved after CI passed on the
    /// train, nor when its first got ready at another head. When its first conflicts with
    /// main, the train isn't built again behind it while its CI runs: its first goes alone,
    /// checked against main as it is once ready, and the next waits behind it.
    #[tokio::test]
    async fn a_train_merges_nothing_unless_ci_tested_its_first_at_its_ready_head_on_main_as_it_is()
    {
        let dir = tempfile::tempdir().unwrap();
        let (agent, profile) = merging_boss(dir.path()).await;
        // Main moved after CI passed on the train.
        let moved = dir.path().join("moved");
        let slug = "acme/train-stops";
        let (path, train) = train_behind_update(&moved, slug);
        let host = TrainHost::new(&["m1", "m2"], &[("p2p/a", "a1")]);
        let lead = lead_of(&agent, &profile, &path, train);
        let ready = queue_entry_of(slug, 5, "a", "a1");
        let mut section = None;
        let (end, _) = tokio::join!(
            lead.lead(&host, "github.com", &mut section),
            joins_once_passed(&path, &host, ready)
        );
        assert!(end.unwrap().alone.is_empty());
        assert_eq!(host.asked().last().unwrap(), "main at m2");
        assert!(host.merges().is_empty(), "{:?}", host.asked());
        // Its first got ready at another head than the one CI tested on the train.
        let other = dir.path().join("other");
        let (path, train) = train_behind_update(&other, slug);
        let host = TrainHost::new(&["m1"], &[("p2p/a", "a1")]);
        let lead = lead_of(&agent, &profile, &path, train);
        let ready = queue_entry_of(slug, 5, "a", "a2");
        let mut section = None;
        let (end, _) = tokio::join!(
            lead.lead(&host, "github.com", &mut section),
            joins_once_passed(&path, &host, ready)
        );
        assert!(end.unwrap().alone.is_empty());
        assert!(host.merges().is_empty(), "{:?}", host.asked());
        assert!(!host.asked().contains(&"check #5 at a2".to_owned()));
        // Its first conflicts with main.
        let conflict = dir.path().join("conflict");
        let (path, train) = train_behind_update(&conflict, slug);
        let host = TrainHost {
            conflict: Some(0),
            ..TrainHost::new(&["m1"], &[("p2p/a", "a1")])
        };
        let lead = lead_of(&agent, &profile, &path, train.clone());
        let mut section = None;
        let end = lead.lead(&host, "github.com", &mut section).await.unwrap();
        assert!(!host.asked().contains(&"CI on t1".to_owned()));
        assert!(host.merges().is_empty());
        let alone: Vec<u64> = end.alone.iter().map(|member| member.number).collect();
        assert_eq!(alone, [5]);
        merge_queue::end_batch(&path, &train, &end).unwrap();
        assert_eq!(
            merge_queue::turn(&path, "r1", "b", 4).unwrap().1,
            Turn::Wait
        );
        merge_queue::join(&path, queue_entry_of(slug, 5, "a", "a1")).unwrap();
        assert_eq!(
            merge_queue::turn(&path, "r1", "a", 4).unwrap().1,
            Turn::Alone
        );
    }

    /// Queued pull requests #5, #9 and #7 of acme/app, in that order, of run `r1`'s steps
    /// `a`, `b` and `c`.
    fn queued_three() -> merge_queue::Queues {
        let entry = |number: u64, step: &str| {
            let url = format!("https://github.com/acme/app/pull/{number}");
            Entry::new("github.com", "acme/app", number, &url, "r1", step)
                .with_head(&format!("h{number}"), &format!("b{number}"))
        };
        merge_queue::Queues {
            entries: vec![entry(5, "a"), entry(9, "b"), entry(7, "c")],
            ..Default::default()
        }
    }

    fn main_update(by: UpdateBy) -> Updating {
        Updating::new("h5".into(), "main".into(), RepoHost::Github, by)
    }

    /// Issue #3041: while #5's CI runs on its merge of main, #9 and #7 ride train
    /// `proofkin/queue/4` on top of it. Each card names the train's branch and its place in
    /// it, and says what it waits for: #5 its own CI, the others CI on the train and #5's CI,
    /// then their merge right after the one before them with no CI run of their own.
    #[test]
    fn a_trains_cards_name_its_branch_their_place_in_it_and_what_each_waits_for() {
        let mut queues = queued_three();
        queues.entries[0].waits = Some(Waits::Ci);
        let now = 100 * 60_000;
        let members = queues
            .entries
            .iter()
            .map(|e| Member {
                run: e.run.clone(),
                step: e.step.clone(),
                number: e.number,
                url: e.url.clone(),
                head: e.head.clone().unwrap(),
                branch: e.branch.clone().unwrap(),
                asks: e.asks.clone(),
                release: None,
            })
            .collect();
        queues.batches.push(Batch {
            repo: queues.entries[0].repo.clone(),
            slug: "acme/app".into(),
            n: 4,
            run: "r1".into(),
            members,
            merged: 0,
            stage: Stage::Testing,
            since: now - 4 * 60_000,
            seen: now,
            train: true,
            passed: false,
        });
        let updating = main_update(UpdateBy::Agent);
        let card = |queues: &merge_queue::Queues, step: &str| {
            let updating = (step == "a").then_some(&updating);
            queue_words(queues, "r1", step, updating, now).unwrap()
        };
        let train = "in train proofkin/queue/4 for acme/app";
        let behind = "with #9 and #7 tested on top of it";
        let why = "GitHub's Ready to merge isn't enough: main moved since its CI ran";
        assert_eq!(
            card(&queues, "a"),
            format!(
                "{train}, 1st of 3, {behind}: waiting for its agent to merge main in, and for \
                 CI on the merge; CI on the train, 4 min so far. {why}"
            )
        );
        assert_eq!(
            card(&queues, "b"),
            format!(
                "{train}, 2nd of 3, on top of #5: waiting for CI on the train, 4 min so far, \
                 and for #5's own CI; then it merges right after #5 with no CI run of its own"
            )
        );
        assert_eq!(
            card(&queues, "c"),
            format!(
                "{train}, 3rd of 3, on top of #5 and #9: waiting for CI on the train, 4 min so \
                 far, and for #5's own CI; then it merges right after #9 with no CI run of its \
                 own"
            )
        );
        // CI passed on the train: it waits for #5's.
        queues.batches[0].passed = true;
        assert_eq!(
            card(&queues, "a"),
            format!(
                "{train}, 1st of 3, {behind}: waiting for its agent to merge main in, and for \
                 CI on the merge; CI passed on the train. {why}"
            )
        );
        assert_eq!(
            card(&queues, "c"),
            format!(
                "{train}, 3rd of 3, on top of #5 and #9: CI passed on the train; waiting for \
                 #5's own CI, then it merges right after #9 with no CI run of its own"
            )
        );
        // #5 passed too: the train merges in order.
        queues.batches[0].stage = Stage::Merging;
        assert_eq!(
            card(&queues, "a"),
            format!(
                "{train}, 1st of 3, {behind}: CI passed on it and on the train; the boss \
                 merges them in order"
            )
        );
        assert_eq!(
            card(&queues, "b"),
            format!(
                "{train}, 2nd of 3, on top of #5: CI passed on the train and on #5; the boss \
                 merges it in order"
            )
        );
        // A first whose update the plan doesn't know of says it waits for CI on its head.
        queues.batches[0].stage = Stage::Building;
        assert_eq!(
            queue_words(&queues, "r1", "a", None, now).unwrap(),
            format!(
                "{train}, 1st of 3, {behind}: waiting for CI on its head; the boss is building the train"
            )
        );
    }

    /// Issue #3041: #5, first in the queue, steps aside while its agent resolves its conflict
    /// with main: its card says it lets #9 go ahead of it and gets its place back once ready,
    /// while #9 is 1st. Once CI runs on its merge, it keeps its place again. With none in line
    /// behind it, it keeps its place.
    #[test]
    fn a_pull_request_that_stepped_aside_says_which_one_it_lets_go_ahead_of_it() {
        let mut queues = queued_three();
        queues.entries[0].waits = Some(Waits::Update);
        let conflict = main_update(UpdateBy::Conflict);
        let why = "GitHub's Ready to merge isn't enough: main moved since its CI ran";
        assert_eq!(
            queue_words(&queues, "r1", "a", Some(&conflict), 0).unwrap(),
            format!(
                "1st in the merge queue for acme/app: waiting for its agent to resolve its \
                 conflict with main, and for CI on the merge; GitHub couldn't merge main in; \
                 it lets #9 go ahead of it, and gets its place back once ready again. {why}"
            )
        );
        assert_eq!(
            queue_words(&queues, "r1", "b", None, 0).as_deref(),
            Some("1st in the merge queue for acme/app")
        );
        assert_eq!(
            queue_words(&queues, "r1", "c", None, 0).as_deref(),
            Some("2nd in the merge queue for acme/app, after #9")
        );
        // Waiting for anything else, such as a round of its agent's.
        queues.entries[0].waits = Some(Waits::Other);
        assert_eq!(
            queue_words(&queues, "r1", "a", None, 0).as_deref(),
            Some(
                "1st in the merge queue for acme/app: waiting for its agent to report it ready \
                 again; it lets #9 go ahead of it, and gets its place back once ready again"
            )
        );
        // CI runs on its merge: back in line, it keeps its place.
        queues.entries[0].waits = Some(Waits::Ci);
        let agent = main_update(UpdateBy::Agent);
        assert_eq!(
            queue_words(&queues, "r1", "a", Some(&agent), 0).unwrap(),
            format!(
                "1st in the merge queue for acme/app: waiting for its agent to merge main in, \
                 and for CI on the merge; it keeps its place. {why}"
            )
        );
        assert_eq!(
            queue_words(&queues, "r1", "a", None, 0).as_deref(),
            Some(
                "1st in the merge queue for acme/app: waiting for CI on its head; it keeps its place"
            )
        );
        assert_eq!(
            queue_words(&queues, "r1", "b", None, 0).as_deref(),
            Some("2nd in the merge queue for acme/app, after #5")
        );
        // None in line behind it: #9 is held while main fails, and #7 stepped aside too.
        queues.entries[0].waits = Some(Waits::Update);
        queues.entries[1].held = true;
        queues.entries[2].waits = Some(Waits::Other);
        assert_eq!(
            queue_words(&queues, "r1", "a", Some(&conflict), 0).unwrap(),
            format!(
                "1st in the merge queue for acme/app: waiting for its agent to resolve its \
                 conflict with main, and for CI on the merge; GitHub couldn't merge main in; \
                 it keeps its place. {why}"
            )
        );
    }
}
