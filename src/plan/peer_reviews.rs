//! A plan's pull requests reviewed by peers that offer it (#1127): once a pull request step's
//! pull request is open, the boss picks reviewers among the connected peers that review its
//! repository for it, has GitHub request their accounts' reviews, and asks each to review the
//! head. After a maintenance round pushes, it asks them again, once per round, within the
//! review rounds' limit.
//!
//! A peer whose account opened the pull request (#4770) is only asked itself: GitHub takes no
//! review request for the author. The boss records each review such a peer posts, and tells the
//! step's worker, whose rounds then act on its comments as on another reviewer's.
//!
//! A peer that reviewed the pull request checks the fixes of its own findings (#4770): it is
//! asked about each new head once, for what changed since the head it reviewed, and resolves its
//! threads itself. The boss remembers what each reviewed ([`ReviewRecords`]), so that it goes on
//! with the same reviewers after a restart, and waits for one that is away.
//!
//! Where a repository's merges wait for a worker's review of the head
//! ([`super::review_wait`]), the boss also asks for the review of a head no round pushed, looks
//! for reviewers again while it has none, and says who may still review it, or why no one can
//! ([`PeerReviews::look`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use iroh::EndpointId;
use tokio::task::JoinSet;

use super::boss_hub::{BossHub, boss_hub};
use super::{Plan, RunContext, SquadStore, Step, StepState, ancestors};
use crate::agent::{Agent, JudgedOffers};
use crate::profile::Profile;
use crate::protocol::Progress;
use crate::pulls::approvals::{self, Hub, Reviewer};
use crate::pulls::peer_review::{
    Candidate, FixCheck, FixChecker, PeerReviewLine, PeerReviewState, PostedReview, REVIEW_WAIT,
    ReviewAnswer, ReviewAsk, ReviewerInfo, choose_reviewers, now_ms,
};
use crate::pulls::retry::PullRef;
use crate::pulls::review_records::{ReviewRecord, ReviewRecords, Side};
use crate::retro::RoundKind;
use crate::tracker::GhApi;
use crate::trust::TrustStore;

/// Re-reviews after rounds that push, at most as many as a step's review rounds.
pub(super) const MAX_REREVIEWS: u32 = crate::pulls::reviews::MAX_ROUNDS as u32;
/// The most checks of fixes the boss asks for because the step's worker says that it waits for
/// them, besides those its rounds' pushes ask for: a peer's worker could name head after head.
const MAX_AWAITED: u32 = 20;
/// The longest evidence summary sent with a review request.
const MAX_EVIDENCE: usize = 2_000;
/// How long until a step's worker is told of its recorded reviews again, as its agent may have
/// restarted since.
const TELL_AGAIN: Duration = Duration::from_secs(30);
/// How often the boss looks whether a reviewer that is away came back.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How often the boss looks at the reviews its merges wait for.
const LOOK_AT_WAITS: Duration = Duration::from_secs(1);
/// How long until the boss looks for reviewers again, while a merge waits and it has none.
const PICK_AGAIN: Duration = Duration::from_secs(30);
/// How long a reviewer that is back has to say that it reviews, and to prove its account.
const OFFER_WAIT: Duration = Duration::from_secs(60);

/// When a step's reviewers are asked again: once per round that pushes a new head, at most
/// [`MAX_REREVIEWS`] times, and never while they still review the last head (a round that
/// pushes meanwhile is asked for once they answer). A head that needs a review all the same, as
/// a merge or the check of a fix waits for it, is asked about past that limit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ReviewTrack {
    /// The re-reviews asked so far.
    asked: u32,
    /// Those of them asked because a round pushed.
    pushes: u32,
    /// Those of them asked because the step's worker waits for a check.
    checks: u32,
    /// Reviews not answered yet.
    running: usize,
    /// A round pushed while reviews ran.
    again: bool,
}

impl ReviewTrack {
    /// `count` reviews were asked.
    pub(super) fn asking(&mut self, count: usize) {
        self.running += count;
    }

    /// A round pushed a new head: the re-review to ask for now (1 for the first), if any.
    pub(super) fn pushed(&mut self) -> Option<u32> {
        if self.pushes + u32::from(self.again) >= MAX_REREVIEWS {
            return None;
        }
        if self.running > 0 {
            self.again = true;
            return None;
        }
        self.pushes += 1;
        Some(self.needed())
    }

    /// The re-review to ask for now of a head that needs one.
    pub(super) fn needed(&mut self) -> u32 {
        self.asked += 1;
        self.asked
    }

    /// [`Self::needed`], of a head the step's worker says it waits for a check of, if any.
    fn awaited(&mut self) -> Option<u32> {
        if self.checks >= MAX_AWAITED {
            return None;
        }
        self.checks += 1;
        Some(self.needed())
    }

    /// A review was answered: the re-review to ask for now, if a round pushed while the
    /// reviews ran and none is left to answer.
    pub(super) fn answered(&mut self) -> Option<u32> {
        self.running = self.running.saturating_sub(1);
        if self.running > 0 || !self.again {
            return None;
        }
        self.again = false;
        self.pushes += 1;
        Some(self.needed())
    }

    /// Whether reviews are asked, or will be once those running are answered.
    fn is_busy(&self) -> bool {
        self.running > 0 || self.again
    }
}

/// The names a step's `reviewers=` gives peers by, its squads expanded to their members
/// (`#any` to every peer that reviews): `None` when it names no one, so one reviewer is
/// picked. `me` is the boss itself, never a peer.
pub(super) fn named_reviewers(
    names: Option<&[String]>,
    squads: &SquadStore,
    candidates: &[Candidate],
) -> Option<Vec<String>> {
    let names = names?;
    let mut named = Vec::new();
    for name in names {
        match name.strip_prefix('#') {
            Some(squad) if squads.is_any(squad) => {
                named.extend(candidates.iter().map(|c| c.name.clone()));
            }
            Some(squad) => {
                if let Some(squad) = squads.get(squad) {
                    named.extend(squad.members.iter().cloned());
                }
            }
            None if name == "me" => {}
            None => named.push(name.clone()),
        }
    }
    Some(named)
}

/// What the plan's signed evidence says of the work before step `id`, in a few lines.
fn evidence_summary(plan: &Plan, id: &str, states: &BTreeMap<String, StepState>) -> Option<String> {
    let mut text = String::new();
    for before in ancestors(plan, id) {
        let Some(StepState::Done {
            peer,
            evidence: Some(evidence),
            verified,
            ..
        }) = states.get(&before)
        else {
            continue;
        };
        let failed: Vec<&str> = evidence
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| c.name.as_str())
            .collect();
        let checks = if evidence.checks.is_empty() && !evidence.not_affected.is_empty() {
            "no checks: its change touches none of their files".to_owned()
        } else if evidence.checks.is_empty() {
            "no checks".to_owned()
        } else if failed.is_empty() {
            format!("{} checks passed", evidence.checks.len())
        } else {
            format!("checks failed: {}", failed.join(", "))
        };
        let line = format!(
            "- {before} by {peer}: {checks}, {} attempt{}{}\n",
            evidence.attempts,
            if evidence.attempts == 1 { "" } else { "s" },
            if *verified {
                ", signature verified"
            } else {
                ""
            }
        );
        if text.len() + line.len() > MAX_EVIDENCE {
            break;
        }
        text += &line;
    }
    (!text.is_empty()).then_some(text)
}

/// A peer asked to review a step's pull request.
#[derive(Debug, Clone)]
struct Chosen {
    id: EndpointId,
    name: String,
    info: ReviewerInfo,
}

/// What the boss found before asking: the request, who to ask, and who it would have asked but
/// doesn't, with why (#2311).
pub(super) struct Prepared {
    /// None when it asks no one, for what `skipped` says of each it would have asked, such as
    /// that the boss has no account on the pull request's host (#4424).
    ask: Option<ReviewAsk>,
    reviewers: Vec<Chosen>,
    skipped: Vec<(String, String)>,
    /// The login that opened the pull request, where GitHub says it.
    author: Option<String>,
}

/// Whether `login` is the pull request's `author`.
fn is_author(author: Option<&str>, login: &str) -> bool {
    author.is_some_and(|author| author.eq_ignore_ascii_case(login))
}

/// The reviewers to ask among `candidates`, as [`choose_reviewers`] picks them by `named`,
/// `owners` and `workers`, never one `kept_off` says doesn't get the pull request (#2311): with
/// each it would have asked otherwise, and why it doesn't.
pub(super) fn reviewers_around(
    named: Option<&[String]>,
    candidates: &[Candidate],
    owners: &[String],
    workers: &[String],
    kept_off: impl Fn(&str) -> Option<String>,
) -> (Vec<String>, Vec<(String, String)>) {
    let allowed: Vec<Candidate> = candidates
        .iter()
        .filter(|c| kept_off(&c.name).is_none())
        .cloned()
        .collect();
    let skipped = choose_reviewers(named, candidates, owners, workers)
        .into_iter()
        .filter_map(|name| {
            let why = kept_off(&name)?;
            Some((name, why))
        })
        .collect();
    (choose_reviewers(named, &allowed, owners, workers), skipped)
}

/// A step's pull request, reviewed by peers.
struct StepReviews {
    pull: PullRef,
    /// None while the boss picks reviewers.
    prepared: Option<Prepared>,
    track: ReviewTrack,
    /// One per reviewer, for the step's card.
    lines: Vec<PeerReviewLine>,
    told: Option<Told>,
    /// The reviews its peers posted, oldest first, those before a restart among them.
    records: Vec<ReviewRecord>,
    /// Whether the boss still picks the reviewers.
    preparing: bool,
    /// When it last started to, and why it found none then.
    picked: Instant,
    unpicked: Option<String>,
    /// The checks its worker waits for, as it last said.
    awaited: Vec<FixCheck>,
    /// The checks that won't come: the peer failed or refused, or isn't asked.
    ended: Vec<FixCheck>,
    /// The reviewers that are away, each with a job that waits until it is back.
    waited_for: HashSet<String>,
    /// Gone once the step is no longer followed: then no one waits for a peer to come back.
    followed: Arc<()>,
}

/// What a step's worker was last told of its reviews ([`PeerReviews::tell`]), and when.
struct Told {
    worker: String,
    task: u64,
    reviews: Vec<PostedReview>,
    checkers: Vec<FixChecker>,
    at: Instant,
}

impl StepReviews {
    /// Those of `pull`, which `records` say was reviewed before, while the boss picks reviewers.
    fn new(pull: PullRef, records: Vec<ReviewRecord>) -> Self {
        Self {
            pull,
            prepared: None,
            track: ReviewTrack::default(),
            lines: Vec::new(),
            told: None,
            records,
            preparing: true,
            picked: Instant::now(),
            unpicked: None,
            awaited: Vec::new(),
            ended: Vec::new(),
            waited_for: HashSet::new(),
            followed: Arc::new(()),
        }
    }

    /// Whether `check` won't come, or came: that peer reviewed that head.
    fn is_over(&self, check: &FixCheck) -> bool {
        self.ended.contains(check)
            || (self.records.iter()).any(|r| r.name == check.peer && r.is_of(&check.head))
    }

    /// Whether to ask for `check` now: it isn't over, nor is its peer away, which is asked once
    /// it is back.
    fn is_owed(&self, check: &FixCheck) -> bool {
        !self.is_over(check) && !self.waited_for.contains(&check.peer)
    }

    /// The reviews posted with the pull request author's account.
    fn by_author(&self) -> Vec<PostedReview> {
        (self.records.iter())
            .filter(|record| record.by_author)
            .filter_map(ReviewRecord::posted)
            .collect()
    }

    /// The peers that check the fixes of their own findings.
    fn checkers(&self) -> Vec<FixChecker> {
        let mut checkers: Vec<FixChecker> = Vec::new();
        for record in self.records.iter().filter(|r| r.answer.checks_fixes) {
            let at = checkers.iter().position(|c| c.peer == record.name);
            let at = at.unwrap_or_else(|| {
                let ended = self.ended.iter().filter(|end| end.peer == record.name);
                checkers.push(FixChecker {
                    peer: record.name.clone(),
                    reviews: Vec::new(),
                    ended: ended.map(|end| end.head.clone()).collect(),
                });
                checkers.len() - 1
            });
            checkers[at].reviews.extend(record.posted());
            checkers[at].ended.extend(record.answer.head.clone());
        }
        checkers
    }

    /// Why no peer reviews the pull request's head, once none is asked.
    fn no_reviewer(&self) -> Option<String> {
        let mut why: Vec<String> = Vec::new();
        for line in &self.lines {
            let peer = &line.peer;
            match line.state {
                PeerReviewState::Away => why.push(format!("{peer} isn't connected")),
                PeerReviewState::CopilotRequested => {
                    why.push(format!("{peer} asked for Copilot's review instead"));
                }
                PeerReviewState::Skipped | PeerReviewState::Refused | PeerReviewState::Failed => {
                    let what = match line.state {
                        PeerReviewState::Skipped => "wasn't asked",
                        PeerReviewState::Refused => "refused",
                        _ => "couldn't review it",
                    };
                    let error = line.error.as_deref().unwrap_or("it gave no reason");
                    why.push(format!("{peer} {what} ({})", error.trim()));
                }
                PeerReviewState::Reviewing
                | PeerReviewState::Commented
                | PeerReviewState::ChangesRequested => {}
            }
        }
        if !why.is_empty() {
            return Some(why.join(", "));
        }
        self.unpicked.clone()
    }

    /// The reviews peer `id` posted, oldest first.
    fn of(&self, id: &EndpointId) -> Vec<ReviewRecord> {
        let of = self.records.iter().filter(|record| record.peer == *id);
        of.cloned().collect()
    }

    /// Whether reviewer `id` checks its findings' fixes but isn't connected: the boss waits for
    /// it, where it asks another only while it is connected.
    fn is_away(&self, agent: &Agent, id: &EndpointId) -> bool {
        self.of(id).last().is_some_and(|r| r.answer.checks_fixes) && !agent.reaches(id)
    }

    /// Whether no reviewer is left to ask about a new head now: each is away, and is asked about
    /// the head as it is once it is back.
    fn all_away(&self) -> bool {
        (self
            .prepared
            .iter()
            .flat_map(|prepared| &prepared.reviewers))
        .all(|chosen| self.waited_for.contains(&chosen.name))
    }

    /// Remembers `answer` to `chosen`'s ask, if it posted a review.
    fn remember(&mut self, profile: &Profile, chosen: Chosen, answer: ReviewAnswer) {
        let author = self.prepared.as_ref().and_then(|p| p.author.as_deref());
        let record = ReviewRecord {
            pull: self.pull.url.clone(),
            by_author: is_author(author, &chosen.info.login),
            peer: chosen.id,
            name: chosen.name,
            answer: ReviewAnswer {
                login: Some(chosen.info.login.clone()),
                ..answer
            },
            offer: Some(chosen.info),
        };
        if !record.is_posted() || self.records.contains(&record) {
            return;
        }
        // Without it, a boss that restarts only asks for that review again.
        if let Err(error) = ReviewRecords::of(profile).add(Side::Asked, record.clone()) {
            eprintln!(
                "could not remember a review of {}: {}",
                self.pull.url,
                crate::redact::redact(&format!("{error:#}")).0
            );
        }
        self.records.push(record);
    }
}

/// Why the boss asks no peer to review a step's pull request.
pub(super) enum Unpicked {
    /// None that it would ask reviews it, and why.
    NoOne(String),
    /// It couldn't find out whom to ask.
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for Unpicked {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

/// A finished job of [`PeerReviews`].
pub(super) enum Job {
    Prepared {
        step: String,
        prepared: Result<Prepared, Unpicked>,
    },
    Answered {
        step: String,
        reviewer: String,
        round: u32,
        /// The head asked about, when GitHub said it.
        head: Option<String>,
        answer: Result<ReviewAnswer, String>,
    },
    /// A reviewer that was away is back, with what it offers now, or why it can't review. None:
    /// the step ended meanwhile.
    Back {
        step: String,
        reviewer: String,
        offer: Option<Result<Box<ReviewerInfo>, String>>,
    },
}

/// The boss's peer reviews of a plan's pull requests.
#[derive(Default)]
pub(super) struct PeerReviews {
    steps: HashMap<String, StepReviews>,
    pub(super) jobs: JoinSet<Job>,
    /// When it last looked at the reviews its merges wait for, and whether one still does.
    looked: Option<Instant>,
    waits: bool,
}

impl PeerReviews {
    /// Tells `worker`, which runs step `step` as task `task`, which reviews were posted with
    /// its pull request author's account, and which peers check the fixes of their findings:
    /// once that changes or it is a new worker, and again after a while.
    pub(super) fn tell(&mut self, agent: &Agent, step: &str, worker: &str, task: u64) {
        let Some(reviews) = self.steps.get_mut(step) else {
            return;
        };
        let (posted, checkers) = (reviews.by_author(), reviews.checkers());
        if posted.is_empty() && checkers.is_empty() {
            return;
        }
        let told = reviews.told.as_ref().is_some_and(|told| {
            told.worker == worker
                && told.task == task
                && told.reviews == posted
                && told.checkers == checkers
                && told.at.elapsed() < TELL_AGAIN
        });
        if !told {
            reviews.told = agent
                .say_peer_reviews(worker, task, posted.clone(), checkers.clone())
                .then(|| Told {
                    worker: worker.to_owned(),
                    task,
                    reviews: posted,
                    checkers,
                    at: Instant::now(),
                });
        }
    }

    /// Takes in a pull request step's progress: the first that names its pull request starts
    /// its reviews, and a round that pushed asks for a re-review. The progress then shows how
    /// its reviews stand.
    pub(super) fn observe(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &BTreeMap<String, StepState>,
        step: &Step,
        progress: &mut Progress,
    ) {
        self.follow(agent, ctx, plan, states, step, progress);
        self.show(&step.id, progress);
    }

    fn follow(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &BTreeMap<String, StepState>,
        step: &Step,
        progress: &Progress,
    ) {
        if !step.pr || step.reviewers.as_ref().is_some_and(Vec::is_empty) {
            return;
        }
        let Some(profile) = ctx.owner_profile.clone() else {
            return;
        };
        if let Some(reviews) = self.steps.get_mut(&step.id) {
            let pushed = progress.pull_round.as_ref().is_some_and(|round| {
                round.pushed && !matches!(round.kind, RoundKind::Conflict | RoundKind::Update)
            });
            if pushed
                && reviews.prepared.is_some()
                && !reviews.all_away()
                && let Some(round) = reviews.track.pushed()
            {
                ask_all(
                    &mut self.jobs,
                    agent,
                    &profile,
                    &step.id,
                    reviews,
                    round,
                    None,
                );
            }
            if progress.waiting.is_some() {
                reviews.awaited.clone_from(&progress.fix_checks);
            }
            ask_awaited(&mut self.jobs, agent, &profile, &step.id, reviews);
        } else if let Some(pull) = progress.pull.clone() {
            let records = known_reviews(agent, &profile, &pull);
            let found = records.clone();
            let picking = pick(
                &mut self.jobs,
                agent,
                &profile,
                plan,
                states,
                step,
                &pull,
                found,
            );
            if !picking {
                return;
            }
            let reviews = StepReviews::new(pull, records);
            self.steps.insert(step.id.clone(), reviews);
        }
    }

    /// Whether to [`look`](Self::look) again soon.
    pub(super) fn polls(&self) -> bool {
        self.waits
    }

    /// Looks at each pull request whose merge waits for a worker's review of its head: asks for
    /// it if no round's push did, looks for reviewers again while there are none, and keeps who
    /// may still review it, or why no one can, with the wait. The steps whose cards changed.
    pub(super) fn look(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        states: &mut BTreeMap<String, StepState>,
    ) -> Vec<String> {
        let Some(profile) = ctx.owner_profile.clone() else {
            return Vec::new();
        };
        if (self.looked).is_some_and(|looked| looked.elapsed() < LOOK_AT_WAITS) {
            return Vec::new();
        }
        self.looked = Some(Instant::now());
        self.waits = false;
        let kept = ReviewRecords::of(&profile);
        let mut asked = Vec::new();
        for (id, reviews) in &mut self.steps {
            if !super::review_wait::is_on(&profile, &reviews.pull) {
                continue;
            }
            let Ok(Some(wait)) = kept.current_wait(&reviews.pull.url) else {
                continue;
            };
            let head = wait.head.as_str();
            if wait.went_on.is_some() || reviews.records.iter().any(|r| r.reviewed(head)) {
                continue;
            }
            self.waits = true;
            if reviews.preparing {
                continue;
            }
            let picked = (reviews.prepared.as_ref()).filter(|p| p.ask.is_some());
            let reviewers: Vec<String> = picked
                .map(|p| p.reviewers.iter().map(|c| c.name.clone()).collect())
                .unwrap_or_default();
            if reviewers.is_empty()
                && reviews.picked.elapsed() >= PICK_AGAIN
                && let Some(step) = plan.steps.iter().find(|step| step.id == *id)
            {
                let (pull, records) = (reviews.pull.clone(), reviews.records.clone());
                reviews.picked = Instant::now();
                reviews.preparing = pick(
                    &mut self.jobs,
                    agent,
                    &profile,
                    plan,
                    states,
                    step,
                    &pull,
                    records,
                );
                continue;
            }
            let mut owed: Vec<FixCheck> = (reviewers.into_iter())
                .map(|peer| FixCheck {
                    peer,
                    head: head.to_owned(),
                })
                .collect();
            owed.retain(|check| reviews.is_owed(check));
            if !owed.is_empty() && !reviews.track.is_busy() {
                let round = reviews.track.needed();
                let only = Some(owed.as_slice());
                ask_all(&mut self.jobs, agent, &profile, id, reviews, round, only);
                asked.push(id.clone());
            }
            let pending: Vec<String> = (reviews.lines.iter())
                .filter(|line| line.state == PeerReviewState::Reviewing)
                .map(|line| line.peer.clone())
                .collect();
            let why = (pending.is_empty())
                .then(|| reviews.no_reviewer())
                .flatten();
            if wait.reviewers == pending && wait.why == why {
                continue;
            }
            let changed = kept.wait(&wait.pull, head, now_ms(), |wait| {
                wait.reviewers = pending;
                wait.why = why;
            });
            if let Err(error) = changed {
                unkept(&reviews.pull, &error);
            }
        }
        asked.retain(|id| self.shown(id, states).is_some());
        asked
    }

    /// Puts how step `step`'s reviews stand on its progress.
    fn show(&self, step: &str, progress: &mut Progress) {
        progress.peer_reviews = self
            .steps
            .get(step)
            .map(|reviews| reviews.lines.clone())
            .unwrap_or_default();
    }

    /// A job finished: the step whose card changed, if any.
    pub(super) fn complete(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        states: &mut BTreeMap<String, StepState>,
        job: Job,
    ) -> Option<String> {
        let profile = ctx.owner_profile.clone()?;
        let step = match job {
            Job::Prepared { step, prepared } => {
                let reviews = self.steps.get_mut(&step)?;
                reviews.preparing = false;
                match prepared {
                    Ok(prepared) => {
                        reviews.unpicked = None;
                        // The card names each member left out, and why (#2311).
                        let before = std::mem::take(&mut reviews.lines);
                        let (left_out, asked) = before
                            .into_iter()
                            .partition::<Vec<_>, _>(|l| l.state == PeerReviewState::Skipped);
                        reviews.lines = asked;
                        for (peer, why) in &prepared.skipped {
                            reviews.lines.retain(|l| &l.peer != peer);
                            let since = (left_out.iter())
                                .find(|l| l.peer == *peer && l.error.as_ref() == Some(why));
                            reviews.lines.push(PeerReviewLine {
                                peer: peer.clone(),
                                state: PeerReviewState::Skipped,
                                engine: String::new(),
                                model: None,
                                since_ms: since.map_or_else(now_ms, |line| line.since_ms),
                                url: None,
                                round: 0,
                                error: Some(why.clone()),
                                findings: 0,
                            });
                        }
                        reviews.prepared = Some(prepared);
                        ask_all(&mut self.jobs, agent, &profile, &step, reviews, 0, None);
                    }
                    Err(unpicked) => {
                        reviews.unpicked = Some(match unpicked {
                            Unpicked::NoOne(why) => {
                                // Those it left out before no longer offer it.
                                (reviews.lines).retain(|l| l.state != PeerReviewState::Skipped);
                                why
                            }
                            Unpicked::Failed(error) => {
                                let why = crate::redact::redact(&format!("{error:#}")).0;
                                eprintln!(
                                    "could not ask peers to review {}: {why}",
                                    reviews.pull.url
                                );
                                format!("the boss couldn't pick a reviewer: {why}")
                            }
                        });
                        if reviews.awaited.is_empty() {
                            return None;
                        }
                    }
                }
                ask_awaited(&mut self.jobs, agent, &profile, &step, reviews);
                step
            }
            Job::Back {
                step,
                reviewer,
                offer,
            } => {
                let offer = offer?;
                let reviews = self.steps.get_mut(&step)?;
                reviews.waited_for.remove(&reviewer);
                // None when it was asked about a newer head meanwhile.
                let round = (reviews.lines.iter())
                    .find(|line| line.peer == reviewer && line.state == PeerReviewState::Away)?
                    .round;
                match offer {
                    Ok(info) => {
                        let prepared = reviews.prepared.as_mut()?;
                        let back = prepared.reviewers.iter_mut().find(|c| c.name == reviewer)?;
                        back.info = *info;
                        let back = back.clone();
                        ask_one(
                            &mut self.jobs,
                            agent,
                            &profile,
                            &step,
                            reviews,
                            back,
                            None,
                            round,
                        );
                        step
                    }
                    Err(why) => {
                        reviews.track.asking(1);
                        let answer = Job::Answered {
                            step,
                            reviewer,
                            round,
                            head: None,
                            answer: Err(why),
                        };
                        return self.complete(agent, ctx, states, answer);
                    }
                }
            }
            Job::Answered {
                step,
                reviewer,
                round,
                head,
                mut answer,
            } => {
                let reviews = self.steps.get_mut(&step)?;
                let chosen = (reviews.prepared.as_ref())
                    .and_then(|p| p.reviewers.iter().find(|c| c.name == reviewer))
                    .cloned();
                // It left before it answered: it is asked again once it is back.
                if let Some(chosen) = &chosen
                    && answer.is_err()
                    && reviews.is_away(agent, &chosen.id)
                {
                    let away = chosen.clone();
                    ask_one(
                        &mut self.jobs,
                        agent,
                        &profile,
                        &step,
                        reviews,
                        away,
                        None,
                        round,
                    );
                    if let Some(again) = reviews.track.answered() {
                        ask_all(&mut self.jobs, agent, &profile, &step, reviews, again, None);
                    }
                    ask_awaited(&mut self.jobs, agent, &profile, &step, reviews);
                    return self.shown(&step, states);
                }
                if let Ok(answer) = &mut answer
                    && head.is_some()
                {
                    answer.head.clone_from(&head);
                }
                if let (Some(chosen), Ok(answer)) = (chosen, &answer) {
                    reviews.remember(&profile, chosen, answer.clone());
                }
                let unknown = head.is_none();
                let awaited = (reviews.awaited.iter())
                    .filter(|check| check.peer == reviewer && unknown)
                    .cloned();
                let asked = head.map(|head| FixCheck {
                    peer: reviewer.clone(),
                    head,
                });
                let over: Vec<FixCheck> = awaited.chain(asked).collect();
                for check in over {
                    if !reviews.is_over(&check) {
                        reviews.ended.push(check);
                    }
                }
                if let Some(line) = reviews
                    .lines
                    .iter_mut()
                    .find(|line| line.peer == reviewer && line.round == round)
                {
                    line.since_ms = now_ms();
                    match answer {
                        Ok(answer) => {
                            line.state = PeerReviewState::from(answer.outcome);
                            line.url = answer.url;
                            line.findings = answer.findings;
                            line.error = answer.error;
                            if !answer.engine.is_empty() && line.engine.is_empty() {
                                line.engine = answer.engine;
                            }
                            if answer.model.is_some() {
                                line.model = answer.model;
                            }
                        }
                        Err(error) => {
                            line.state = PeerReviewState::Failed;
                            line.error = Some(error);
                        }
                    }
                }
                if let Some(again) = reviews.track.answered() {
                    ask_all(&mut self.jobs, agent, &profile, &step, reviews, again, None);
                }
                ask_awaited(&mut self.jobs, agent, &profile, &step, reviews);
                step
            }
        };
        self.shown(&step, states)
    }

    /// Puts how step `step`'s reviews stand on its card: the step, while it runs.
    fn shown(&self, step: &str, states: &mut BTreeMap<String, StepState>) -> Option<String> {
        if let Some(StepState::Running {
            progress: Some(progress),
            ..
        }) = states.get_mut(step)
        {
            self.show(step, progress);
            return Some(step.to_owned());
        }
        None
    }

    /// The step ended: its reviews are no longer followed.
    pub(super) fn stop(&mut self, step: &str) {
        self.steps.remove(step);
    }

    /// The plan ended: stops waiting for answers.
    pub(super) async fn finish(&mut self) {
        self.steps.clear();
        self.jobs.shutdown().await;
    }
}

/// Starts to pick who reviews `step`'s pull request `pull`, which `records` say was reviewed
/// before: false when its address names no repository.
#[allow(clippy::too_many_arguments)]
fn pick(
    jobs: &mut JoinSet<Job>,
    agent: &Agent,
    profile: &Profile,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    step: &Step,
    pull: &PullRef,
    records: Vec<ReviewRecord>,
) -> bool {
    let Some((host, slug)) = pull.repository() else {
        return false;
    };
    let mut workers: Vec<String> = ancestors(plan, &step.id)
        .iter()
        .filter_map(|id| match states.get(id) {
            Some(StepState::Done { peer, .. }) => Some(peer.clone()),
            _ => None,
        })
        .collect();
    if let Some(StepState::Running { peer, .. }) = states.get(&step.id) {
        workers.push(peer.clone());
    }
    let job = PrepareJob {
        agent: agent.clone(),
        profile: profile.clone(),
        host,
        slug,
        pull: pull.clone(),
        names: step.reviewers.clone(),
        squads: agent.squads(profile),
        workers,
        evidence: evidence_summary(plan, &step.id, states),
        records,
    };
    let id = step.id.clone();
    jobs.spawn(async move {
        Job::Prepared {
            prepared: job.run().await,
            step: id,
        }
    });
    true
}

/// Says that the wait of `pull`'s head for a review couldn't be kept: `error`.
fn unkept(pull: &PullRef, error: &anyhow::Error) {
    eprintln!(
        "could not keep the wait for a review of {}: {}",
        pull.url,
        crate::redact::redact(&format!("{error:#}")).0
    );
}

/// The reviews of `pull` its peers posted before this boss restarted, under the names it knows
/// the peers by now.
fn known_reviews(agent: &Agent, profile: &Profile, pull: &PullRef) -> Vec<ReviewRecord> {
    let mut records = ReviewRecords::of(profile)
        .of_pull(Side::Asked, &pull.url)
        .unwrap_or_else(|error| {
            // Its reviewers are then asked for the whole pull request again.
            eprintln!(
                "could not read the earlier reviews of {}: {}",
                pull.url,
                crate::redact::redact(&format!("{error:#}")).0
            );
            Vec::new()
        });
    let trust = agent.trusted();
    for record in &mut records {
        if let Some(peer) = trust.get(&record.peer) {
            record.name.clone_from(&peer.name);
        }
    }
    records
}

/// Asks every reviewer of `reviews`, or those named in `only`, to review its pull request, for
/// re-review `round` (0 for the first review).
fn ask_all(
    jobs: &mut JoinSet<Job>,
    agent: &Agent,
    profile: &Profile,
    step: &str,
    reviews: &mut StepReviews,
    round: u32,
    only: Option<&[FixCheck]>,
) {
    let Some(prepared) = &reviews.prepared else {
        return;
    };
    if prepared.ask.is_none() {
        return;
    }
    let check = |c: &Chosen| only.and_then(|only| only.iter().find(|check| check.peer == c.name));
    let mut chosen = prepared.reviewers.clone();
    chosen.retain(|c| only.is_none() || check(c).is_some());
    for chosen in chosen {
        let head = check(&chosen).map(|check| check.head.clone());
        ask_one(jobs, agent, profile, step, reviews, chosen, head, round);
    }
}

/// Asks for the checks of fixes that the step's worker waits for and no push of a round asked
/// for, as when the base branch was merged in. Those it can't ask for won't come: the worker then
/// leaves those threads to a person.
fn ask_awaited(
    jobs: &mut JoinSet<Job>,
    agent: &Agent,
    profile: &Profile,
    step: &str,
    reviews: &mut StepReviews,
) {
    if reviews.preparing || reviews.track.is_busy() {
        return;
    }
    let owed: Vec<FixCheck> = (reviews.awaited.iter())
        .filter(|check| reviews.is_owed(check))
        .cloned()
        .collect();
    let asks = |check: &FixCheck| {
        reviews.prepared.as_ref().is_some_and(|prepared| {
            prepared.ask.is_some() && prepared.reviewers.iter().any(|c| c.name == check.peer)
        })
    };
    let (ask, mut wont): (Vec<FixCheck>, Vec<FixCheck>) = owed.into_iter().partition(asks);
    if !ask.is_empty() {
        match reviews.track.awaited() {
            Some(round) => {
                ask_all(jobs, agent, profile, step, reviews, round, Some(&ask));
            }
            None => wont.extend(ask),
        }
    }
    reviews.ended.extend(wont);
}

/// Asks `chosen` for its review in `round`, or waits for it first while it is away: of `head`
/// when the worker named the one to check, else of the pull request's head now. It reviews what
/// changed since the head it reviewed last, and a head it reviewed isn't asked for again. One
/// that is away doesn't count among the reviews that run, so the others are asked meanwhile.
#[allow(clippy::too_many_arguments)]
fn ask_one(
    jobs: &mut JoinSet<Job>,
    agent: &Agent,
    profile: &Profile,
    step: &str,
    reviews: &mut StepReviews,
    chosen: Chosen,
    checked: Option<String>,
    round: u32,
) {
    let Some(mut ask) = reviews.prepared.as_ref().and_then(|p| p.ask.clone()) else {
        return;
    };
    let away = reviews.is_away(agent, &chosen.id);
    // The head the boss read when it picked the reviewers is old once one was away.
    let waited =
        (reviews.lines.iter()).any(|l| l.peer == chosen.name && l.state == PeerReviewState::Away);
    if away && waited && reviews.waited_for.contains(&chosen.name) {
        return;
    }
    let line = PeerReviewLine {
        peer: chosen.name.clone(),
        state: if away {
            PeerReviewState::Away
        } else {
            PeerReviewState::Reviewing
        },
        engine: chosen.info.engine_label(),
        model: chosen.info.model.clone(),
        since_ms: now_ms(),
        url: None,
        round,
        error: None,
        findings: 0,
    };
    reviews.lines.retain(|l| l.peer != chosen.name);
    reviews.lines.push(line);
    let (agent, profile, step) = (agent.clone(), profile.clone(), step.to_owned());
    if away {
        if !reviews.waited_for.insert(chosen.name.clone()) {
            return;
        }
        let followed = Arc::downgrade(&reviews.followed);
        jobs.spawn(async move {
            Job::Back {
                offer: until_back(&agent, followed, &chosen.id, &ask.host, &ask.repo).await,
                step,
                reviewer: chosen.name,
            }
        });
        return;
    }
    reviews.track.asking(1);
    let before = reviews.of(&chosen.id);
    let pull = reviews.pull.clone();
    ask.round = round;
    ask.deadline_ms = now_ms() + REVIEW_WAIT.as_millis() as u64;
    jobs.spawn(async move {
        if checked.is_some() {
            ask.head = checked;
        } else if round > 0 || waited {
            // The round pushed: the review is of its new head.
            ask.head = match boss_hub(&profile, &ask.host, &ask.repo).await {
                Ok(BossHub::Account(hub)) => pull_head(&hub, &ask.repo, ask.number)
                    .await
                    .ok()
                    .map(|pull| pull.head),
                Ok(BossHub::NoAccount(why)) => {
                    return Job::Answered {
                        step,
                        reviewer: chosen.name,
                        round,
                        head: None,
                        answer: Err(why),
                    };
                }
                Err(_) => None,
            };
        }
        let head = ask.head.clone();
        let known = (head.as_deref()).and_then(|head| before.iter().rfind(|old| old.is_of(head)));
        let answer = if let Some(record) = known {
            Ok(record.answer.clone())
        } else if let Err(cant) = agent.can_review(&chosen.id, &ask.host, &ask.repo) {
            // Since it was picked, its account was paused, say, or its owner stopped its reviews.
            Err(cant.sentence())
        } else {
            ask.since = before.last().and_then(|record| record.answer.head.clone());
            // Kept whether or not the merge waits for it: its owner may turn that on later.
            let keeps = head.clone().map(|head| {
                let (name, says_taken) = (chosen.name.clone(), chosen.info.says_taken);
                let kept = ReviewRecords::of(&profile);
                let asked = kept.wait(&pull.url, &head, now_ms(), |wait| {
                    wait.why = None;
                    if !wait.reviewers.contains(&name) {
                        wait.reviewers.push(name.clone());
                    }
                    // An older one never says that it took it.
                    if !says_taken {
                        wait.take(&name, now_ms());
                    }
                });
                if let Err(error) = asked {
                    unkept(&pull, &error);
                }
                (kept, pull, head, name)
            });
            let taken = Box::new(move || {
                let Some((kept, pull, head, name)) = keeps else {
                    return;
                };
                let took = kept.took(&pull.url, &head, &name, now_ms());
                if let Err(error) = took {
                    unkept(&pull, &error);
                }
            });
            agent
                .request_review(chosen.id, ask, REVIEW_WAIT + Duration::from_secs(60), taken)
                .await
                .map_err(|e| format!("{e:#}"))
        };
        Job::Answered {
            step,
            reviewer: chosen.name,
            round,
            head,
            answer,
        }
    });
}

/// Waits until `peer` is back and can review `host`/`slug` again: what it offers, or why it
/// can't though it is connected. None once the step is no longer followed.
async fn until_back(
    agent: &Agent,
    followed: Weak<()>,
    peer: &EndpointId,
    host: &str,
    slug: &str,
) -> Option<Result<Box<ReviewerInfo>, String>> {
    let mut back: Option<Instant> = None;
    while followed.strong_count() > 0 {
        match agent.can_review(peer, host, slug) {
            Ok(can) => return Some(Ok(Box::new(can.offer))),
            Err(_) if !agent.reaches(peer) => back = None,
            Err(cant) => {
                if back.get_or_insert_with(Instant::now).elapsed() >= OFFER_WAIT {
                    return Some(Err(cant.sentence()));
                }
            }
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
    None
}

/// A pull request as the boss reads it.
struct OpenPull {
    head: String,
    base: String,
    author: Option<String>,
}

/// Pull request `number`'s head commit, base branch and author.
async fn pull_head(hub: &GhApi, slug: &str, number: u64) -> anyhow::Result<OpenPull> {
    let pull = Hub::get(hub, &format!("repos/{slug}/pulls/{number}")).await?;
    let head = pull["head"]["sha"].as_str().unwrap_or_default().to_owned();
    let base = pull["base"]["ref"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(
        !head.is_empty() && !base.is_empty(),
        "GitHub didn't say the pull request's head and base"
    );
    Ok(OpenPull {
        head,
        base,
        author: pull["user"]["login"].as_str().map(str::to_owned),
    })
}

/// Picks a step's reviewers once its pull request is open.
struct PrepareJob {
    agent: Agent,
    profile: Profile,
    host: String,
    slug: String,
    pull: PullRef,
    names: Option<Vec<String>>,
    squads: SquadStore,
    workers: Vec<String>,
    evidence: Option<String>,
    /// The reviews of the pull request its peers posted before.
    records: Vec<ReviewRecord>,
}

/// The reviewers among `offering`, as a step's `reviewers=` names them.
fn candidates_of(offering: &[(EndpointId, String, ReviewerInfo)]) -> Vec<Candidate> {
    offering
        .iter()
        .map(|(_, name, info)| Candidate {
            name: name.clone(),
            login: info.login.clone(),
        })
        .collect()
}

impl PrepareJob {
    /// Those of `peers` that review the pull request's repository.
    fn covering(
        &self,
        peers: Vec<(EndpointId, String, Vec<ReviewerInfo>)>,
    ) -> Vec<(EndpointId, String, ReviewerInfo)> {
        peers
            .into_iter()
            .filter_map(|(id, name, infos)| {
                let info = infos
                    .into_iter()
                    .find(|info| info.covers(&self.host, &self.slug))?;
                Some((id, name, info))
            })
            .collect()
    }

    /// Those that reviewed the pull request before and check their findings' fixes (#4770) but
    /// aren't connected now, with what they offered.
    fn away(&self) -> Vec<(EndpointId, String, ReviewerInfo)> {
        let trust = self.agent.trusted();
        let mut away: Vec<(EndpointId, String, ReviewerInfo)> = Vec::new();
        for record in self.records.iter().rev() {
            if let Some(info) = &record.offer
                && record.answer.checks_fixes
                && trust.get(&record.peer).is_some()
                && !self.agent.reaches(&record.peer)
                && !away.iter().any(|(id, ..)| *id == record.peer)
            {
                away.push((record.peer, record.name.clone(), info.clone()));
            }
        }
        away
    }

    /// The names of the reviewers to ask among `candidates`, as [`named_reviewers`] says. With
    /// none named, those that reviewed the pull request before stay its reviewers.
    fn named(&self, candidates: &[Candidate]) -> Option<Vec<String>> {
        named_reviewers(self.names.as_deref(), &self.squads, candidates).or_else(|| {
            let mut before: Vec<String> = self.records.iter().map(|r| r.name.clone()).collect();
            before.retain(|name| candidates.iter().any(|c| c.name == *name));
            (!before.is_empty()).then_some(before)
        })
    }

    async fn run(self) -> Result<Prepared, Unpicked> {
        let mut away = self.away();
        let mut offers = self.covering(self.agent.review_offers());
        // One that came back meanwhile is listed once.
        away.retain(|(id, ..)| !offers.iter().any(|(of, ..)| of == id));
        offers.extend(away.iter().cloned());
        if offers.is_empty() {
            return Err(self.no_one());
        }
        let hub = match boss_hub(&self.profile, &self.host, &self.slug).await? {
            BossHub::Account(hub) => *hub,
            // The card names each it would have asked, and why it asks none: also one that
            // hasn't proven its account, which the boss can't check without its own there.
            BossHub::NoAccount(why) => {
                let candidates = candidates_of(&offers);
                let named = self.named(&candidates);
                let (_, skipped) =
                    reviewers_around(named.as_deref(), &candidates, &[], &self.workers, |_| {
                        Some(why.clone())
                    });
                return self.asks_no_one(skipped);
            }
        };
        // Each that can't review for this agent, with why: a work repository's pull request goes
        // to no member whose machine isn't company-managed (#2311), and one with no proven
        // account, say, misses a step (#4770). The card names each it would have asked.
        let work = crate::work_guard::WorkAccounts::or_strict(&self.profile);
        let trust = self.agent.trusted();
        let mut refused = HashMap::new();
        let mut offering = offers;
        for (id, name, info) in &mut offering {
            let kept_off =
                super::managed::reviewer_refusal(&work, &trust, &self.host, &self.slug, id);
            let is_away = away.iter().any(|(of, ..)| of == id);
            let why = match (self.agent.can_review(id, &self.host, &self.slug), kept_off) {
                // As its card in Peers and the plan check say it, with the step that is missing.
                (Err(cant), _) if !is_away => cant.sentence(),
                (_, Some(why)) => why,
                (Ok(can), None) => {
                    *info = can.offer;
                    continue;
                }
                // It is judged once it is back.
                (Err(_), None) => continue,
            };
            refused.insert(name.clone(), why);
        }
        let candidates = candidates_of(&offering);
        let named = self.named(&candidates);
        let why_not = |name: &str| refused.get(name).cloned();
        if refused.len() == offering.len() {
            let (_, skipped) =
                reviewers_around(named.as_deref(), &candidates, &[], &self.workers, why_not);
            return self.asks_no_one(skipped);
        }
        let OpenPull { head, base, author } = pull_head(&hub, &self.slug, self.pull.number).await?;
        let (paths, owners) =
            approvals::changed_paths_and_owners(&hub, &self.slug, self.pull.number, &base)
                .await
                .unwrap_or_default();
        let (chosen, skipped) = reviewers_around(
            named.as_deref(),
            &candidates,
            &owners,
            &self.workers,
            why_not,
        );
        let reviewers: Vec<Chosen> = offering
            .into_iter()
            .filter(|(_, name, _)| chosen.contains(name))
            .map(|(id, name, info)| Chosen { id, name, info })
            .collect();
        if reviewers.is_empty() {
            return self.asks_no_one(skipped);
        }
        for chosen in &reviewers {
            // GitHub shows the review as requested from its account; the peer's review
            // comes either way. It takes no request for the pull request's author, and one for a
            // head the peer reviewed, as after a restart, would ask for that review again.
            let reviewed = |old: &ReviewRecord| old.peer == chosen.id && old.is_of(&head);
            if is_author(author.as_deref(), &chosen.info.login) || self.records.iter().any(reviewed)
            {
                continue;
            }
            let reviewer = Reviewer::User(chosen.info.login.clone());
            if let Err(e) = approvals::request(&hub, &self.slug, self.pull.number, &reviewer).await
            {
                eprintln!(
                    "could not request {}'s review of {}: {e:#}",
                    chosen.info.login, self.pull.url
                );
            }
        }
        Ok(Prepared {
            ask: Some(ReviewAsk {
                url: self.pull.url.clone(),
                host: self.host,
                repo: self.slug,
                number: self.pull.number,
                base,
                head: Some(head),
                since: None,
                paths,
                owners,
                evidence: self.evidence,
                deadline_ms: 0,
                round: 0,
            }),
            reviewers,
            skipped,
            author,
        })
    }

    /// Asks no peer, for what `skipped` says of each it would have asked, if it says so of any.
    fn asks_no_one(&self, skipped: Vec<(String, String)>) -> Result<Prepared, Unpicked> {
        if skipped.is_empty() {
            return Err(self.no_one());
        }
        Ok(Prepared {
            ask: None,
            reviewers: Vec::new(),
            skipped,
            author: None,
        })
    }

    fn no_one(&self) -> Unpicked {
        let (names, trust) = (self.names.as_deref(), self.agent.trusted());
        let judged = self.agent.judged_offers();
        Unpicked::NoOne(no_one(names, &trust, &judged, &self.host, &self.slug))
    }
}

/// Why none of the peers that a step would ask reviews `host`/`slug`'s pull requests: what each
/// that its `reviewers=` (`names`) names misses, as the plan check says it (#4770).
fn no_one(
    names: Option<&[String]>,
    trust: &TrustStore,
    judged: &JudgedOffers,
    host: &str,
    slug: &str,
) -> String {
    let Some(names) = names else {
        return "no connected peer reviews its repository for the boss".to_owned();
    };
    let missing: Vec<String> = names
        .iter()
        .filter_map(|name| {
            let peer = trust.get_by_name(name)?;
            let cant = judged.can_review(&peer.id, name, host, slug).err()?;
            Some(format!("{name} wasn't asked ({})", cant.sentence()))
        })
        .collect();
    if missing.is_empty() {
        "its reviewers= names no connected peer that reviews its repository for the boss".to_owned()
    } else {
        missing.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use iroh::SecretKey;

    use super::*;
    use crate::agent::{AgentConfig, Network};
    use crate::pulls::peer_review::{PeerReviewer, ResolvedOffer, ReviewOutcome};
    use crate::shares::ShareStore;
    use crate::trust::TrustedPeer;

    fn candidates(list: &[(&str, &str)]) -> Vec<Candidate> {
        list.iter()
            .map(|(name, login)| Candidate {
                name: (*name).to_owned(),
                login: (*login).to_owned(),
            })
            .collect()
    }

    /// A member offering reviews of a work repository's pull requests isn't asked while its
    /// machine isn't company-managed, as its hello told (#2311): the reviewer picked by itself,
    /// here first by name, is the managed member instead, and one named in `reviewers=` isn't
    /// asked at all; the card names each left out, and why. A personal repository's pull
    /// request goes to it as before.
    #[test]
    fn a_personal_member_offering_reviews_of_a_work_repository_isnt_asked() {
        use crate::device::Management;
        let (trust, ids) = crate::plan::testing::told_machines(&[
            ("belton-devbox-ai", Management::Personal),
            ("devbox2", Management::Managed),
        ]);
        let offered = candidates(&[("belton-devbox-ai", "ai-gh"), ("devbox2", "box-gh")]);
        let work = crate::work_guard::WorkAccounts::default();
        let pick = |host: &str, named: Option<&[String]>| {
            reviewers_around(named, &offered, &[], &[], |name| {
                let at = offered.iter().position(|c| c.name == name)?;
                crate::plan::managed::reviewer_refusal(&work, &trust, host, "acme/app", &ids[at])
            })
        };
        let named = ["belton-devbox-ai".to_owned()];
        let skipped = vec![(
            "belton-devbox-ai".to_owned(),
            "a personal machine; work repositories stay on managed machines".to_owned(),
        )];
        assert_eq!(
            pick("contoso.ghe.com", None),
            (vec!["devbox2".to_owned()], skipped.clone())
        );
        assert_eq!(pick("contoso.ghe.com", Some(&named)), (Vec::new(), skipped));
        for named in [None, Some(&named[..])] {
            assert_eq!(
                pick("github.com", named),
                (vec!["belton-devbox-ai".to_owned()], Vec::new())
            );
        }
    }

    #[test]
    fn rereview_after_a_rounds_push_once_per_round() {
        let mut track = ReviewTrack::default();
        // The first review, by two peers.
        track.asking(2);
        // A round pushes while they review: they are asked again once both answer.
        assert_eq!(track.pushed(), None);
        assert_eq!(track.pushed(), None, "two pushes meanwhile ask once");
        assert_eq!(track.answered(), None);
        assert_eq!(track.answered(), Some(1));
        track.asking(2);
        track.answered();
        track.answered();
        // Each later round that pushes asks once more, up to the review rounds' limit.
        for round in 2..=MAX_REREVIEWS {
            assert_eq!(track.pushed(), Some(round));
            track.asking(1);
            assert_eq!(track.answered(), None);
        }
        assert_eq!(
            track.pushed(),
            None,
            "no more than {MAX_REREVIEWS} re-reviews"
        );
        assert_eq!(track.answered(), None);
    }

    /// Issue #4770: a head whose merge waits for a review, or whose fixes wait for a check, is
    /// asked about past the rounds' limit and uses none of it up. What the step's worker says
    /// that it waits for has a limit of its own.
    #[test]
    fn a_head_that_needs_a_review_is_asked_about_past_the_rounds_limit() {
        let mut track = ReviewTrack::default();
        assert_eq!((track.needed(), track.awaited()), (1, Some(2)));
        for push in 1..=MAX_REREVIEWS {
            assert_eq!(track.pushed(), Some(2 + push));
        }
        assert_eq!(track.pushed(), None);
        assert_eq!(track.needed(), 3 + MAX_REREVIEWS);
        assert!((1..MAX_AWAITED).all(|_| track.awaited().is_some()));
        assert_eq!(track.awaited(), None);
        assert_eq!(track.needed(), 3 + MAX_REREVIEWS + MAX_AWAITED);
    }

    /// Issue #4770: where no peer that a step would ask offers to review its pull request, its
    /// card says of each that `reviewers=` names what it misses, as the plan check does.
    #[test]
    fn the_card_says_what_each_named_peer_misses_when_none_offers_a_review() {
        use crate::device::Management;
        let managed = Management::Managed;
        let (trust, ids) =
            crate::plan::testing::told_machines(&[("ada", managed), ("away", managed)]);
        let connected = vec![(ids[0], "ada".to_owned(), Vec::new())];
        let records = crate::account_proof::OwnersRecords::default();
        let judged = JudgedOffers::for_test("boss", &trust, records, connected);
        let why = |names: Option<&[&str]>| {
            let names: Option<Vec<String>> =
                names.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
            no_one(names.as_deref(), &trust, &judged, "github.com", "acme/app")
        };
        assert_eq!(
            why(Some(&["away", "octocat"])),
            "away wasn't asked (away isn't connected; start away's agent, so that it connects)"
        );
        let both = why(Some(&["ada", "away"]));
        assert!(
            both.starts_with("ada wasn't asked (ada doesn't offer to review github.com/acme/app's")
                && both.contains("), away wasn't asked ("),
            "{both}"
        );
        assert_eq!(
            why(Some(&["octocat"])),
            "its reviewers= names no connected peer that reviews its repository for the boss"
        );
        assert_eq!(
            why(None),
            "no connected peer reviews its repository for the boss"
        );
    }

    /// Posts a review of each head it is asked for, and keeps those heads.
    #[derive(Default)]
    struct Reviews(Mutex<Vec<String>>);

    #[async_trait::async_trait]
    impl PeerReviewer for Reviews {
        fn account(&self) -> Option<(String, String)> {
            Some(("github.com".into(), "octocat".into()))
        }

        async fn review(&self, _: &ResolvedOffer, ask: &ReviewAsk) -> ReviewAnswer {
            self.0.lock().unwrap().push(ask.head.clone().unwrap());
            ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                url: Some(format!("{}#pullrequestreview-1", ask.url)),
                checks_fixes: true,
                ..ReviewAnswer::default()
            }
        }
    }

    /// A boss whose allowlist `change` changes, and its peers ada and carol, not connected yet,
    /// who review acme/app's pull requests for it.
    async fn reviewers(
        dir: &std::path::Path,
        change: impl FnOnce(&mut TrustStore, [EndpointId; 2]),
    ) -> (Agent, [(Agent, Arc<Reviews>); 2]) {
        let [boss_key, ada_key, carol_key] = [(); 3].map(|()| SecretKey::generate());
        let local = |name: &str, key: &SecretKey| {
            let mut config = AgentConfig::new(name, key.clone());
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config
        };
        let entry = |name: &str, key: &SecretKey| -> TrustedPeer {
            serde_json::from_value(serde_json::json!({ "name": name, "id": key.public() })).unwrap()
        };
        let mut boss = local("boss", &boss_key);
        boss.trust.allow(entry("ada", &ada_key));
        boss.trust.allow(entry("carol", &carol_key));
        change(&mut boss.trust, [ada_key.public(), carol_key.public()]);
        let (boss, _) = Agent::bind(boss).await.unwrap();
        let mut agents = Vec::new();
        for (name, key) in [("ada", &ada_key), ("carol", &carol_key)] {
            let mut config = local(name, key);
            config.trust.allow(entry("boss", &boss_key));
            config.shares = ShareStore::with_data(dir.join(name));
            let requesters = ["boss".to_owned()];
            config
                .shares
                .set_reviews("acme/app", true, &requesters, None, None)
                .unwrap();
            let reviews = Arc::new(Reviews::default());
            config.reviewer = Some(reviews.clone());
            let (agent, _) = Agent::bind(config).await.unwrap();
            agents.push((agent, reviews));
        }
        (boss, agents.try_into().ok().unwrap())
    }

    /// Connects each of `agents` to `boss`, which hears what it reviews.
    async fn connect(boss: &Agent, agents: &[&Agent]) {
        for agent in agents {
            agent.connect(boss.addr()).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            while boss.review_offers().len() < agents.len() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("each one's offer");
    }

    /// acme/app#7, once the boss picked `agents`, ada and carol, to review it.
    fn picked(agents: [&Agent; 2], records: Vec<ReviewRecord>) -> StepReviews {
        let url = "https://github.com/acme/app/pull/7".to_owned();
        let mut reviews = StepReviews::new(
            PullRef {
                number: 7,
                url: url.clone(),
            },
            records,
        );
        let info: ReviewerInfo = serde_json::from_value(serde_json::json!({
            "host": "github.com", "repo": "acme/app", "engine": "skill:code-review",
            "login": "octocat", "says_taken": true,
        }))
        .unwrap();
        let chosen = |(agent, name): (&Agent, &str)| Chosen {
            id: agent.id(),
            name: name.to_owned(),
            info: info.clone(),
        };
        reviews.preparing = false;
        reviews.prepared = Some(Prepared {
            ask: Some(ReviewAsk {
                url,
                host: "github.com".into(),
                repo: "acme/app".into(),
                number: 7,
                base: "main".into(),
                head: None,
                since: None,
                paths: Vec::new(),
                owners: Vec::new(),
                evidence: None,
                deadline_ms: 0,
                round: 0,
            }),
            reviewers: agents
                .into_iter()
                .zip(["ada", "carol"])
                .map(chosen)
                .collect(),
            skipped: Vec::new(),
            author: None,
        });
        reviews
    }

    /// The check of `head` by each of ada and carol.
    fn checks(head: &str) -> [FixCheck; 2] {
        ["ada", "carol"].map(|peer| FixCheck {
            peer: peer.into(),
            head: head.into(),
        })
    }

    /// Issue #4770: a reviewer paused for its account since the boss picked it is asked for no
    /// review, which could let a merge go on, and the card says that it is paused. One that
    /// isn't paused is asked.
    #[tokio::test]
    async fn a_reviewer_paused_since_it_was_picked_isnt_asked_for_another_head() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let hold = |trust: &mut TrustStore, [_, carol]: [EndpointId; 2]| {
            assert!(trust.hold(&carol, "it is suspended", 1));
        };
        let (boss, [(ada, adas), (carol, carols)]) = reviewers(dir.path(), hold).await;
        connect(&boss, &[&ada, &carol]).await;

        let mut reviews = picked([&ada, &carol], Vec::new());
        let (mut jobs, owed) = (JoinSet::new(), checks("abc123"));
        ask_all(
            &mut jobs,
            &boss,
            &profile,
            "ship",
            &mut reviews,
            1,
            Some(&owed),
        );
        let mut answers = BTreeMap::new();
        while let Some(job) = jobs.join_next().await {
            let Job::Answered {
                reviewer, answer, ..
            } = job.unwrap()
            else {
                panic!("neither is away");
            };
            answers.insert(reviewer, answer);
        }
        assert_eq!(
            answers["ada"].as_ref().unwrap().outcome,
            ReviewOutcome::Commented
        );
        let why = answers["carol"].as_ref().unwrap_err();
        assert!(
            why.starts_with("carol is paused until it proves its GitHub account again: it is"),
            "{why}"
        );
        assert_eq!(*adas.0.lock().unwrap(), ["abc123"]);
        assert!(carols.0.lock().unwrap().is_empty());
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada, who reviewed the pull request too, isn't connected. The boss waits for
    /// her once, and meanwhile asks carol to check the fix of her finding on each new head: else
    /// the step would wait for carol's check, which no one asked for, until ada is back.
    #[tokio::test]
    async fn a_reviewer_that_is_away_holds_up_no_other_reviewers_checks() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, adas), (carol, carols)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&carol]).await;
        let reviewed = [(&ada, "ada"), (&carol, "carol")].map(|(agent, name)| ReviewRecord {
            pull: "https://github.com/acme/app/pull/7".into(),
            peer: agent.id(),
            name: name.into(),
            offer: None,
            by_author: false,
            answer: ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                head: Some("first".into()),
                checks_fixes: true,
                ..ReviewAnswer::default()
            },
        });
        let mut all = PeerReviews::default();
        let reviews = picked([&ada, &carol], reviewed.into());
        all.steps.insert("ship".into(), reviews);
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        for head in ["second", "third"] {
            let reviews = all.steps.get_mut("ship").unwrap();
            reviews.awaited = checks(head).into();
            ask_awaited(&mut all.jobs, &boss, &profile, "ship", reviews);
            let answered = tokio::time::timeout(Duration::from_secs(20), all.jobs.join_next());
            let job = answered
                .await
                .unwrap_or_else(|_| panic!("no check of {head}"));
            all.complete(&boss, &ctx, &mut BTreeMap::new(), job.unwrap().unwrap());
        }
        assert_eq!(*carols.0.lock().unwrap(), ["second", "third"]);
        assert!(adas.0.lock().unwrap().is_empty());
        assert_eq!(all.jobs.len(), 1, "one job waits for ada");
        let of_ada = (all.steps["ship"].lines.iter()).find(|line| line.peer == "ada");
        assert_eq!(of_ada.unwrap().state, PeerReviewState::Away);
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    #[test]
    fn reviewers_take_squads_expanded_to_their_members() {
        let plan =
            Plan::parse("a @bob:app do\np after a pr @bob:app reviewers=#reviewers,octocat,me Go")
                .unwrap();
        let names = plan.steps[1].reviewers.clone();
        assert_eq!(
            names,
            Some(vec!["#reviewers".into(), "octocat".into(), "me".into()])
        );
        let mut squads = SquadStore::default();
        squads
            .set("reviewers", vec!["carol".into(), "dave".into()])
            .unwrap();
        let peers = candidates(&[("carol", "carol-gh"), ("erin", "erin-gh")]);
        let named = named_reviewers(names.as_deref(), &squads, &peers).unwrap();
        assert_eq!(named, ["carol", "dave", "octocat"]);
        // Of those, the peers that review the repository are asked: carol.
        assert_eq!(
            choose_reviewers(Some(named.as_slice()), &peers, &[], &["bob".into()]),
            ["carol"]
        );
        // `#any` is every peer that reviews; no reviewers= picks one.
        let any = named_reviewers(Some(&["#any".to_owned()][..]), &squads, &peers).unwrap();
        assert_eq!(any, ["carol", "erin"]);
        assert_eq!(named_reviewers(None, &squads, &peers), None);
    }
}
