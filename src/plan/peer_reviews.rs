//! A plan's pull requests reviewed by peers that offer it (#1127): once a pull request step's
//! pull request is open, the boss picks reviewers among the connected peers that review its
//! repository for it, has GitHub request their accounts' reviews, and asks each to review the
//! head. After a maintenance round pushes, it asks them again, once per round, within the
//! review rounds' limit.
//!
//! A peer whose account opened the pull request (#4770) is only asked itself: GitHub takes no
//! review request for the author. The boss records each review a peer posts, whatever its account,
//! and tells the step's worker, whose rounds then act on its comments as on another reviewer's.
//!
//! A peer that reviewed the pull request checks the fixes of its own findings (#4770): it is
//! asked about each new head once, for what changed since the head it reviewed, and resolves its
//! threads itself. The boss remembers what each reviewed ([`ReviewRecords`]), so that it goes on
//! with the same reviewers after a restart, and waits for one that is away: up to
//! [`AWAY_LIMIT`], and only while it is on the allowlist. After that its threads are as any
//! other's. Its threads may be on GitHub before its answer is here, so the step's worker is also
//! told of the review that runs ([`PendingReview`]).
//!
//! Where a repository's merges wait for a worker's review of the head
//! ([`super::review_wait`]), the boss also asks for the review of a head no round pushed, looks
//! for reviewers again while it has none, and says who may still review it, or why no one can
//! ([`PeerReviews::look`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use iroh::EndpointId;
use tokio::task::JoinSet;

use super::boss_hub::{BossHub, boss_hub};
use super::finished_runs::base_makers;
use super::{Maker, Plan, Resume, RunContext, SquadStore, Step, StepState, ancestors};
use crate::agent::{Agent, JudgedOffers};
use crate::github::{Repeat, retry_transient};
use crate::profile::Profile;
use crate::protocol::Progress;
use crate::pulls::approvals::{self, Hub, Reviewer};
use crate::pulls::peer_review::{
    Candidate, FixCheck, FixChecker, PeerReviewLine, PeerReviewState, PendingReview, PostedReview,
    REVIEW_WAIT, ReviewAnswer, ReviewAsk, ReviewOutcome, ReviewerInfo, choose_reviewers, now_ms,
};
use crate::pulls::retry::PullRef;
use crate::pulls::review_records::{HeadWait, ReviewRecord, ReviewRecords, Side};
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
/// How long the boss waits for a reviewer that is away.
const AWAY_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The most files named of those a reviewer didn't read, and the longest name.
const MAX_UNREAD_NAMED: usize = 3;
const MAX_UNREAD_NAME: usize = 80;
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
    /// What each reviewer that checks its findings' fixes was last asked to review, by its name.
    asked: Arc<Mutex<HashMap<String, PendingReview>>>,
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
    /// Those the boss waits for no longer, until they connect again.
    given_up: HashSet<EndpointId>,
    /// How long it waits for one.
    away_limit: Duration,
    /// The agents that did work of the pull request: their reviews open no merge.
    workers: Vec<String>,
    /// Those of them whose endpoint IDs the boss knows, and whether it keeps them all with the
    /// pull request's reviews: a move of the step or a restart forgets who ran it before.
    worker_ids: Vec<EndpointId>,
    workers_kept: bool,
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
            asked: Arc::default(),
            records,
            preparing: true,
            picked: Instant::now(),
            unpicked: None,
            awaited: Vec::new(),
            ended: Vec::new(),
            waited_for: HashSet::new(),
            given_up: HashSet::new(),
            away_limit: AWAY_LIMIT,
            workers: Vec::new(),
            worker_ids: Vec::new(),
            workers_kept: false,
            followed: Arc::new(()),
        }
    }

    /// Whether `check` won't come, or came: that peer reviewed that head, or asked Copilot to and
    /// offers nothing else.
    fn is_over(&self, check: &FixCheck) -> bool {
        let asks_copilot = (self.prepared.iter().flat_map(|p| &p.reviewers))
            .find(|chosen| chosen.name == check.peer)
            .is_none_or(|chosen| chosen.info.asks_copilot());
        self.ended.contains(check)
            || (self.records.iter())
                .any(|r| r.name == check.peer && r.settles(&check.head, asks_copilot))
    }

    /// Takes in what reviews the pull request at each connected reviewer now: its owner may have
    /// changed that since the boss picked it.
    fn refresh_engines(&mut self, agent: &Agent) {
        let Some((host, slug)) = self.pull.repository() else {
            return;
        };
        let offers = agent.review_offers();
        for chosen in self.prepared.iter_mut().flat_map(|p| &mut p.reviewers) {
            let offered = (offers.iter().find(|(id, ..)| *id == chosen.id))
                .and_then(|(.., infos)| infos.iter().find(|info| info.covers(&host, &slug)));
            if let Some(offered) = offered {
                chosen.info.engine.clone_from(&offered.engine);
                chosen.info.model.clone_from(&offered.model);
            }
        }
    }

    /// Whether to ask for `check` now: it isn't over, nor is its peer away, which is asked once
    /// it is back.
    fn is_owed(&self, check: &FixCheck) -> bool {
        !self.is_over(check) && !self.waited_for.contains(&check.peer)
    }

    /// The reviews its peers posted on GitHub, whatever their accounts may do there.
    fn posted(&self) -> Vec<PostedReview> {
        (self.records.iter())
            .filter_map(ReviewRecord::posted)
            .collect()
    }

    /// The peers that check the fixes of their own findings, those whose first review runs among
    /// them.
    fn checkers(&self) -> Vec<FixChecker> {
        let mut checkers: Vec<FixChecker> = Vec::new();
        for record in self.records.iter().filter(|r| r.answer.checks_fixes) {
            let checker = self.checker(&mut checkers, &record.name);
            checker.reviews.extend(record.posted());
        }
        let asked = self.asked.lock().unwrap();
        let reviewing = |l: &&PeerReviewLine| l.state == PeerReviewState::Reviewing;
        for line in self.lines.iter().filter(reviewing) {
            if let Some(pending) = asked.get(&line.peer) {
                self.checker(&mut checkers, &line.peer).pending = Some(pending.clone());
            }
        }
        checkers
    }

    /// The one of `checkers` for `peer`, added unless it is there, with the heads it owes no
    /// check.
    fn checker<'a>(&self, checkers: &'a mut Vec<FixChecker>, peer: &str) -> &'a mut FixChecker {
        let at = checkers.iter().position(|c| c.peer == peer);
        let at = at.unwrap_or_else(|| {
            let ended = self.ended.iter().filter(|end| end.peer == peer);
            let mut ended: Vec<String> = ended.map(|end| end.head.clone()).collect();
            let of_peer = self.records.iter().filter(|record| record.name == peer);
            for head in of_peer.filter_map(|record| record.answer.head.clone()) {
                let check = FixCheck {
                    peer: peer.to_owned(),
                    head,
                };
                if !ended.contains(&check.head) && self.is_over(&check) {
                    ended.push(check.head);
                }
            }
            checkers.push(FixChecker {
                peer: peer.to_owned(),
                reviews: Vec::new(),
                ended,
                pending: None,
            });
            checkers.len() - 1
        });
        &mut checkers[at]
    }

    /// The reviewers that were asked and may still answer, and those of them that aren't
    /// connected and never said that they took the request, as `wait` says: these don't hold up
    /// its limit.
    fn still_asked(&self, agent: &Agent, wait: &HeadWait) -> (Vec<String>, Vec<String>) {
        let is_gone = |name: &String| {
            let took = wait.taken.as_ref().is_some_and(|taken| taken.peer == *name);
            let chosen = (self.prepared.iter().flat_map(|p| &p.reviewers))
                .find(|chosen| chosen.name == *name);
            !took && chosen.is_some_and(|chosen| !agent.reaches(&chosen.id))
        };
        let (gone, pending) = (self.lines.iter())
            .filter(|line| line.state == PeerReviewState::Reviewing && !self.is_worker(&line.peer))
            .map(|line| line.peer.clone())
            .partition(is_gone);
        (pending, gone)
    }

    /// Whether `peer` did work of the pull request.
    fn is_worker(&self, peer: &str) -> bool {
        self.workers.iter().any(|w| w.eq_ignore_ascii_case(peer))
    }

    /// Takes in that `makers` did work of the pull request, as well as those the boss kept
    /// before.
    fn worked(&mut self, agent: &Agent, profile: &Profile, makers: Vec<Maker>) {
        let trust = agent.trusted();
        for Maker { peer: name, id } in makers {
            let id = id.or_else(|| trust.get_by_name(&name).map(|peer| peer.id));
            if let Some(id) = id.filter(|id| !self.worker_ids.contains(id)) {
                self.worker_ids.push(id);
                self.workers_kept = false;
            }
            if !self.is_worker(&name) {
                self.workers.push(name);
            }
        }
        if !self.workers_kept {
            match ReviewRecords::of(profile).worked(&self.pull.url, &self.worker_ids) {
                Ok(all) => {
                    self.worker_ids = all;
                    self.workers_kept = true;
                }
                // It tries again at the step's next progress.
                Err(error) => eprintln!(
                    "could not remember who did the work of {}: {}",
                    self.pull.url,
                    crate::redact::redact(&format!("{error:#}")).0
                ),
            }
        }
        // By the names the boss knows them by now.
        for id in &self.worker_ids {
            if let Some(peer) = trust.get(id)
                && !self
                    .workers
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case(&peer.name))
            {
                self.workers.push(peer.name.clone());
            }
        }
    }

    /// Why `peer`'s review of `head` doesn't count: it read only a part of the diff, and what it
    /// leaves out, or its version doesn't say whether it did.
    fn not_whole(&self, peer: &str, head: &str) -> Option<String> {
        let of_head = |r: &&ReviewRecord| r.name == peer && r.is_of(head);
        let record = self.records.iter().rfind(of_head)?;
        if record.is_by_old_version() {
            return Some(format!(
                "{peer}'s Proofkin version is too old for its review to count: it doesn't say \
                 whether it read the whole diff"
            ));
        }
        let unread = &record.answer.unread;
        if unread.is_empty() {
            return None;
        }
        // The names come from the peer.
        let mut named: Vec<String> = (unread.iter().take(MAX_UNREAD_NAMED))
            .map(|file| {
                let shown: String = file.chars().filter(|c| !c.is_control()).collect();
                crate::team::clip(&crate::team::one_line(&shown), MAX_UNREAD_NAME)
            })
            .collect();
        if unread.len() > MAX_UNREAD_NAMED {
            named.push(format!("{} more", unread.len() - MAX_UNREAD_NAMED));
        }
        Some(format!(
            "{peer} read only a part of its diff, which is too long (not read: {})",
            named.join(", ")
        ))
    }

    /// Why no peer's review of `head` lets the pull request merge, once none is asked but those
    /// that are `gone`.
    fn no_reviewer(&self, head: &str, gone: &[String]) -> Option<String> {
        let mut why: Vec<String> = Vec::new();
        let (own, others): (Vec<&PeerReviewLine>, Vec<&PeerReviewLine>) = (self.lines.iter())
            .partition(|l| l.state != PeerReviewState::Skipped && self.is_worker(&l.peer));
        for line in others {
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
                PeerReviewState::Commented | PeerReviewState::ChangesRequested => {
                    why.extend(self.not_whole(peer, head));
                }
                PeerReviewState::Reviewing if gone.contains(peer) => {
                    why.push(format!("{peer} isn't connected"));
                }
                PeerReviewState::Reviewing => {}
            }
        }
        if !own.is_empty() {
            why.push("only the agent that did the work can review it".to_owned());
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
    /// it, where it asks another only while it is connected. Not for one it waited for too long,
    /// or that is no longer on the allowlist.
    fn is_away(&self, agent: &Agent, id: &EndpointId) -> bool {
        self.of(id).last().is_some_and(|r| r.answer.checks_fixes)
            && !agent.reaches(id)
            && !self.given_up.contains(id)
            && agent.trusted().get(id).is_some()
    }

    /// Whether an agent that did none of the work, and that the boss would ask, offers to review
    /// the pull request's repository.
    fn has_other_offers(&self, agent: &Agent) -> bool {
        let Some((host, slug)) = self.pull.repository() else {
            return false;
        };
        (agent.review_peers().iter()).any(|(id, name, offers)| {
            !self.worker_ids.contains(id)
                && !self.is_worker(name)
                && offers.iter().any(|offer| offer.covers(&host, &slug))
        })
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
        let record = ReviewRecord {
            pull: self.pull.url.clone(),
            by_worker: self.worker_ids.contains(&chosen.id) || self.is_worker(&chosen.name),
            peer: chosen.id,
            name: chosen.name,
            answer: ReviewAnswer {
                login: Some(chosen.info.login.clone()),
                ..answer
            },
            offer: Some(chosen.info),
        };
        if let (ReviewOutcome::Refused, Some(head)) = (record.answer.outcome, &record.answer.head)
            && let Err(error) = ReviewRecords::of(profile).refused(&record.pull, &record.peer, head)
        {
            unkept(&self.pull, &error);
        }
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
        /// Whether the boss couldn't read the head, and so asked for nothing: it may ask again
        /// about one it is told of.
        unread: bool,
        /// What the reviewer offered as it was asked. None when it wasn't.
        offer: Option<Box<ReviewerInfo>>,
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
    /// The agents whose kept work each step of the run went on from, by step: one that stopped
    /// before the pull request opened did work of it too.
    handed_on_by: HashMap<String, Vec<Maker>>,
}

impl PeerReviews {
    /// Those of a run that goes on as `resume` says.
    pub(super) fn of(resume: &Resume) -> Self {
        let sent = resume.sent.iter();
        Self {
            handed_on_by: sent
                .map(|(step, sent)| (step.clone(), sent.handed_on_by.clone()))
                .collect(),
            ..Self::default()
        }
    }

    /// Step `step` goes on from kept work that `makers` did. They stay its makers however it
    /// runs again.
    pub(super) fn goes_on_from(&mut self, step: &str, makers: Vec<Maker>) {
        let known = self.handed_on_by.entry(step.to_owned()).or_default();
        for maker in makers {
            if !known.contains(&maker) {
                known.push(maker);
            }
        }
    }

    /// The agents whose kept work step `step` went on from.
    pub(super) fn handed_on_by(&self, step: &str) -> Vec<Maker> {
        self.handed_on_by.get(step).cloned().unwrap_or_default()
    }

    /// Tells `worker`, which runs step `step` as task `task`, which reviews its peers posted, and
    /// which of them check the fixes of their findings: once that changes or it is a new worker,
    /// and again after a while.
    pub(super) fn tell(&mut self, agent: &Agent, step: &str, worker: &str, task: u64) {
        let Some(reviews) = self.steps.get_mut(step) else {
            return;
        };
        let (posted, checkers) = (reviews.posted(), reviews.checkers());
        // Once its reviewers are picked it is told of none too: it may still know of a review that
        // ran and failed, also from before the boss restarted.
        if posted.is_empty() && checkers.is_empty() && reviews.preparing {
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
        if let Some(profile) = ctx.owner_profile.as_ref().filter(|_| step.pr) {
            super::review_wait::carry_round(profile, progress);
        }
        if !step.pr || step.reviewers.as_ref().is_some_and(Vec::is_empty) {
            return;
        }
        let Some(profile) = ctx.owner_profile.clone() else {
            return;
        };
        let mut makers = workers_of(plan, states, &step.id);
        makers.extend(self.handed_on_by(&step.id));
        if let Some(reviews) = self.steps.get_mut(&step.id) {
            reviews.worked(agent, &profile, makers);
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
        } else if let Some(pull) = (progress.pull.clone()).filter(|p| p.repository().is_some()) {
            let records = known_reviews(agent, &profile, &pull);
            let mut reviews = StepReviews::new(pull, records);
            makers.extend(earlier_makers(ctx, &profile, plan, &step.id));
            reviews.worked(agent, &profile, makers);
            if pick(
                &mut self.jobs,
                agent,
                &profile,
                plan,
                states,
                step,
                &reviews,
            ) {
                self.steps.insert(step.id.clone(), reviews);
            }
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
            reviews.refresh_engines(agent);
            let picked = (reviews.prepared.as_ref()).filter(|p| p.ask.is_some());
            let reviewers: Vec<String> = picked
                .map(|p| p.reviewers.iter().map(|c| c.name.clone()).collect())
                .unwrap_or_default();
            // Its own workers' reviews don't open the merge: another that offers one by now does.
            let finds = reviewers.is_empty()
                || reviewers.iter().all(|name| reviews.is_worker(name))
                    && reviews.has_other_offers(agent);
            if finds
                && reviews.picked.elapsed() >= PICK_AGAIN
                && let Some(step) = plan.steps.iter().find(|step| step.id == *id)
            {
                reviews.picked = Instant::now();
                reviews.preparing =
                    pick(&mut self.jobs, agent, &profile, plan, states, step, reviews);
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
            let (pending, gone) = reviews.still_asked(agent, &wait);
            let why = (pending.is_empty())
                .then(|| reviews.no_reviewer(head, &gone))
                .flatten();
            if wait.reviewers == pending && wait.why == why {
                continue;
            }
            let changed = kept.wait(&wait.pull, head, wait.asked_ms, now_ms(), |wait| {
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
                        // Those asked before stay, as they check the fixes of their findings.
                        let mut prepared = prepared;
                        let mut new = prepared.reviewers.clone();
                        if let Some(mut before) = reviews.prepared.take() {
                            new.retain(|new| !before.reviewers.iter().any(|c| c.id == new.id));
                            before.reviewers.extend(new.iter().cloned());
                            prepared.reviewers = before.reviewers;
                            prepared.ask = prepared.ask.or(before.ask);
                        }
                        reviews.prepared = Some(prepared);
                        for chosen in new {
                            ask_one(
                                &mut self.jobs,
                                agent,
                                &profile,
                                &step,
                                reviews,
                                chosen,
                                None,
                                0,
                            );
                        }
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
                        let gone = (reviews.prepared.iter().flat_map(|p| &p.reviewers))
                            .find(|c| c.name == reviewer && !agent.reaches(&c.id));
                        reviews.given_up.extend(gone.map(|c| c.id));
                        reviews.track.asking(1);
                        let answer = Job::Answered {
                            step,
                            reviewer,
                            round,
                            head: None,
                            unread: false,
                            offer: None,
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
                unread,
                offer,
                mut answer,
            } => {
                let reviews = self.steps.get_mut(&step)?;
                let was_asked = offer.is_some();
                let of_it = (reviews.prepared.iter_mut())
                    .flat_map(|p| &mut p.reviewers)
                    .find(|c| c.name == reviewer);
                if let (Some(chosen), Some(offer)) = (of_it, offer) {
                    chosen.info = *offer;
                }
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
                // Its account changed after the boss checked the one it offered.
                if let (Some(chosen), true, Ok(given)) = (&chosen, was_asked, &answer)
                    && let Some(login) = &given.login
                    && !login.eq_ignore_ascii_case(&chosen.info.login)
                {
                    answer = Err(format!(
                        "it reviewed as {}, not as {}, the account it offered",
                        crate::team::clip(&crate::team::one_line(login), MAX_UNREAD_NAME),
                        chosen.info.login
                    ));
                }
                if let (Some(chosen), true, Ok(answer)) = (chosen, was_asked, &answer) {
                    reviews.remember(&profile, chosen, answer.clone());
                }
                let unknown = head.is_none() && !unread;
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

    /// Step `step`'s pull request merged: nothing waits for its reviews any more.
    pub(super) fn landed(&self, ctx: &RunContext, step: &str) {
        if let (Some(profile), Some(reviews)) = (&ctx.owner_profile, self.steps.get(step))
            && let Err(error) = ReviewRecords::of(profile).landed(&reviews.pull.url)
        {
            unkept(&reviews.pull, &error);
        }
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

/// The agents whose work the pull request of step `id` holds: those of the steps before it, with
/// those whose kept work they went on from, and the one that runs it.
fn workers_of(plan: &Plan, states: &BTreeMap<String, StepState>, id: &str) -> Vec<Maker> {
    let mut workers: Vec<Maker> = ancestors(plan, id)
        .iter()
        .filter_map(|id| states.get(id))
        .flat_map(StepState::makers)
        .collect();
    if let Some(StepState::Running { peer, .. }) = states.get(id) {
        workers.push(Maker::of(peer, None, false));
    }
    workers
}

/// The agents that did the work of earlier runs the steps before step `id` start from (`base=`).
fn earlier_makers(ctx: &RunContext, profile: &Profile, plan: &Plan, id: &str) -> Vec<Maker> {
    let runs_dir = (ctx.recipients.runs_dir.clone()).unwrap_or_else(|| profile.runs_dir());
    let before = ancestors(plan, id);
    let steps = (plan.steps.iter()).filter(|step| step.id == id || before.contains(&step.id));
    let mut makers = Vec::new();
    for base in steps.filter_map(|step| step.base.as_deref()) {
        match base_makers(&runs_dir, base) {
            Ok(of_base) => makers.extend(of_base),
            Err(error) => eprintln!(
                "could not read who did the work of base={base}: {}",
                crate::redact::redact(&format!("{error:#}")).0
            ),
        }
    }
    makers
}

/// Starts to pick who reviews `step`'s pull request, that of `reviews`: false when its address
/// names no repository.
fn pick(
    jobs: &mut JoinSet<Job>,
    agent: &Agent,
    profile: &Profile,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
    step: &Step,
    reviews: &StepReviews,
) -> bool {
    let Some((host, slug)) = reviews.pull.repository() else {
        return false;
    };
    let job = PrepareJob {
        agent: agent.clone(),
        profile: profile.clone(),
        host,
        slug,
        pull: reviews.pull.clone(),
        names: step.reviewers.clone(),
        squads: agent.squads(profile),
        workers: reviews.workers.clone(),
        evidence: evidence_summary(plan, &step.id, states),
        records: reviews.records.clone(),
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
    reviews.refresh_engines(agent);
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
    reviews.refresh_engines(agent);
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

/// The review of `head` that a peer with this `offer` is asked for, when it checks the fixes of
/// its findings: an older agent, or one that only asks Copilot, doesn't.
fn pending_review(offer: &ReviewerInfo, head: &str) -> Option<PendingReview> {
    (offer.says_taken && !offer.asks_copilot()).then(|| PendingReview {
        login: offer.login.clone(),
        head: head.to_owned(),
    })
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
    if agent.reaches(&chosen.id) {
        reviews.given_up.remove(&chosen.id);
    }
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
        let (followed, limit) = (Arc::downgrade(&reviews.followed), reviews.away_limit);
        jobs.spawn(async move {
            Job::Back {
                offer: until_back(&agent, followed, &chosen, &ask.host, &ask.repo, limit).await,
                step,
                reviewer: chosen.name,
            }
        });
        return;
    }
    reviews.track.asking(1);
    let by_worker = reviews.is_worker(&chosen.name);
    let before = reviews.of(&chosen.id);
    let pull = reviews.pull.clone();
    let reads_head = checked.is_none() && (round > 0 || waited);
    if checked.is_some() {
        ask.head = checked;
    }
    let asked = reviews.asked.clone();
    {
        let known = ask.head.as_deref().filter(|_| !reads_head);
        let now = known.and_then(|head| pending_review(&chosen.info, head));
        let mut asked = asked.lock().unwrap();
        asked.remove(&chosen.name);
        asked.extend(now.map(|now| (chosen.name.clone(), now)));
    }
    ask.round = round;
    ask.deadline_ms = now_ms() + REVIEW_WAIT.as_millis() as u64;
    jobs.spawn(async move {
        let unasked = |head: Option<String>, answer| Job::Answered {
            step: step.clone(),
            reviewer: chosen.name.clone(),
            round,
            head,
            unread: false,
            offer: None,
            answer,
        };
        // A newer head's wait may start while this one is asked about.
        let known_ms = now_ms();
        if reads_head {
            // The round pushed: the review is of its new head.
            let read = match boss_hub(&profile, &ask.host, &ask.repo).await {
                Ok(BossHub::Account(hub)) => {
                    let read = || pull_head(&hub, &ask.repo, ask.number);
                    retry_transient(Repeat::Safe, read).await
                }
                Ok(BossHub::NoAccount(why)) => return unasked(None, Err(why)),
                Err(error) => Err(error),
            };
            ask.head = match read {
                Ok(pull) => Some(pull.head),
                Err(error) => {
                    let why = crate::redact::redact(&format!("{error:#}")).0;
                    return Job::Answered {
                        step,
                        reviewer: chosen.name,
                        round,
                        head: None,
                        unread: true,
                        offer: None,
                        answer: Err(format!(
                            "the boss couldn't read the pull request's head: {why}"
                        )),
                    };
                }
            };
        }
        let head = ask.head.clone();
        let known = |asks_copilot: bool| {
            let head = head.as_deref()?;
            let record = before.iter().rfind(|old| old.settles(head, asks_copilot))?;
            Some(record.answer.clone())
        };
        if let Some(answer) = known(false) {
            return unasked(head.clone(), Ok(answer));
        }
        let offer = match agent.can_review(&chosen.id, &ask.host, &ask.repo) {
            Ok(can) => can.offer,
            // Since it was picked, its account was paused, say, or its owner stopped its reviews.
            Err(cant) => return unasked(head.clone(), Err(cant.sentence())),
        };
        if offer.asks_copilot()
            && let Some(answer) = known(true)
        {
            return unasked(head.clone(), Ok(answer));
        }
        if let Some(now) = (head.as_deref()).and_then(|head| pending_review(&offer, head)) {
            asked.lock().unwrap().insert(chosen.name.clone(), now);
        }
        // Its threads may be on GitHub though its answer never comes.
        if let Some(head) = (head.clone()).filter(|_| !offer.asks_copilot()) {
            let login = offer.login.clone();
            let review = PendingReview { login, head };
            if let Err(error) = ReviewRecords::of(&profile).asks(&pull.url, chosen.id, review) {
                unkept(&pull, &error);
            }
        }
        // What an earlier one left out is reviewed with the rest.
        let last = before.iter().rfind(|record| record.is_whole());
        ask.since = last.and_then(|record| record.answer.head.clone());
        // Kept whether or not the merge waits for it: its owner may turn that on later. No merge
        // waits for the review of the agent that did the work.
        let keeps = head.clone().filter(|_| !by_worker).map(|head| {
            let name = chosen.name.clone();
            let kept = ReviewRecords::of(&profile);
            let asked = kept.wait(&pull.url, &head, known_ms, now_ms(), |wait| {
                wait.why = None;
                if !wait.reviewers.contains(&name) {
                    wait.reviewers.push(name.clone());
                }
                // An older one never says that it took it.
                if !offer.says_taken {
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
        let answer = agent
            .request_review(chosen.id, ask, REVIEW_WAIT + Duration::from_secs(60), taken)
            .await
            .map_err(|e| format!("{e:#}"));
        Job::Answered {
            step,
            reviewer: chosen.name,
            round,
            head,
            unread: false,
            offer: Some(Box::new(offer)),
            answer,
        }
    });
}

/// Waits until `reviewer` is back and can review `host`/`slug` again: what it offers, or why it
/// can't though it is connected, is no longer on the allowlist or was away for `limit`. None
/// once the step is no longer followed.
async fn until_back(
    agent: &Agent,
    followed: Weak<()>,
    reviewer: &Chosen,
    host: &str,
    slug: &str,
    limit: Duration,
) -> Option<Result<Box<ReviewerInfo>, String>> {
    let (peer, name) = (&reviewer.id, &reviewer.name);
    let mut away = Instant::now();
    let mut back: Option<Instant> = None;
    while followed.strong_count() > 0 {
        if agent.trusted().get(peer).is_none() {
            return Some(Err(format!("{name} is no longer on the allowlist")));
        }
        if agent.reaches(peer) {
            away = Instant::now();
        } else if away.elapsed() >= limit {
            return Some(Err(format!(
                "{name} wasn't connected for {}",
                crate::pulls::duration_words(limit)
            )));
        }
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
            let reviewed = |old: &ReviewRecord| {
                old.peer == chosen.id && old.settles(&head, chosen.info.asks_copilot())
            };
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

    /// Posts a review of each head it is asked for, and keeps those heads, and the one each is to
    /// build on.
    #[derive(Default)]
    struct Reviews(Mutex<Vec<String>>, Mutex<Vec<Option<String>>>);

    #[async_trait::async_trait]
    impl PeerReviewer for Reviews {
        fn account(&self) -> Option<(String, String)> {
            Some(("github.com".into(), "octocat".into()))
        }

        async fn review(&self, _: &ResolvedOffer, ask: &ReviewAsk) -> ReviewAnswer {
            self.0.lock().unwrap().push(ask.head.clone().unwrap());
            self.1.lock().unwrap().push(ask.since.clone());
            ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                url: Some(format!("{}#pullrequestreview-1", ask.url)),
                checks_fixes: true,
                unthreaded: Some(0),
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
        let reviewed = [
            reviewed(&ada, "ada", "first"),
            reviewed(&carol, "carol", "first"),
        ];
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

    /// Issue #5074: each reviewer builds on the last head it reviewed whole itself, not on one
    /// another reviewed, nor on one where its review failed or read only a part of the diff.
    #[tokio::test]
    async fn each_reviewer_is_asked_for_the_change_since_the_last_head_it_reviewed_whole() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, adas), (carol, carols)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&ada, &carol]).await;
        let mut reviews = picked([&ada, &carol], Vec::new());
        let [of_ada, of_carol] =
            [0, 1].map(|at| reviews.prepared.as_ref().unwrap().reviewers[at].clone());
        let answer = |agent: &Agent, head: &str| reviewed(agent, "", head).answer;
        let mut part = answer(&ada, "second");
        part.unread = vec!["src/last.rs".into()];
        let mut failed = answer(&ada, "third");
        failed.outcome = ReviewOutcome::Failed;
        for (chosen, answer) in [
            (&of_ada, answer(&ada, "first")),
            (&of_ada, part),
            (&of_carol, answer(&carol, "second")),
            (&of_ada, failed),
        ] {
            reviews.remember(&profile, chosen.clone(), answer);
        }
        let (mut jobs, owed) = (JoinSet::new(), checks("fourth"));
        let only = Some(owed.as_slice());
        ask_all(&mut jobs, &boss, &profile, "ship", &mut reviews, 1, only);
        while let Some(job) = jobs.join_next().await {
            assert!(matches!(job.unwrap(), Job::Answered { answer: Ok(_), .. }));
        }
        assert_eq!(*adas.0.lock().unwrap(), ["fourth"]);
        assert_eq!(*adas.1.lock().unwrap(), [Some("first".to_owned())]);
        assert_eq!(*carols.1.lock().unwrap(), [Some("second".to_owned())]);
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// A review of `head` by `agent`, called `name`, that left threads to check.
    fn reviewed(agent: &Agent, name: &str, head: &str) -> ReviewRecord {
        ReviewRecord {
            pull: "https://github.com/acme/app/pull/7".into(),
            peer: agent.id(),
            name: name.into(),
            offer: None,
            by_worker: false,
            answer: ReviewAnswer {
                outcome: ReviewOutcome::Commented,
                head: Some(head.into()),
                checks_fixes: true,
                unthreaded: Some(0),
                ..ReviewAnswer::default()
            },
        }
    }

    /// Issue #4770: a round pushed, and the boss couldn't read the new head, so it asked ada for
    /// nothing. The step's worker waits for her check of that head: the boss asks her for it then,
    /// and knows of the review it asked for until it has her answer.
    #[tokio::test]
    async fn a_head_the_boss_couldnt_read_ends_no_check_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, adas), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&ada]).await;
        let mut all = PeerReviews::default();
        let mut reviews = picked([&ada, &carol], vec![reviewed(&ada, "ada", "first")]);
        let [check, _] = checks("second");
        reviews.awaited = vec![check.clone()];
        reviews.track.asking(1);
        reviews.lines = vec![line_of("ada", PeerReviewState::Reviewing)];
        let url = reviews.pull.url.clone();
        all.steps.insert("ship".into(), reviews);
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        let unread = Job::Answered {
            step: "ship".into(),
            reviewer: "ada".into(),
            round: 0,
            head: None,
            unread: true,
            offer: None,
            answer: Err("the boss couldn't read the pull request's head".into()),
        };
        all.complete(&boss, &ctx, &mut BTreeMap::new(), unread);
        assert!(!all.steps["ship"].is_over(&check));
        let answered = tokio::time::timeout(Duration::from_secs(20), all.jobs.join_next());
        let job = answered.await.expect("her check").unwrap().unwrap();
        let pending = || ReviewRecords::of(&profile).pending(&url).unwrap();
        let asked = PendingReview {
            login: "octocat".into(),
            head: "second".into(),
        };
        assert_eq!(pending(), [asked]);
        all.complete(&boss, &ctx, &mut BTreeMap::new(), job);
        assert_eq!(*adas.0.lock().unwrap(), ["second"]);
        assert!(all.steps["ship"].is_over(&check));
        assert!(pending().is_empty());
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// How the review of the peer called `peer` stands, as the step's card shows it.
    fn line_of(peer: &str, state: PeerReviewState) -> PeerReviewLine {
        PeerReviewLine {
            peer: peer.into(),
            state,
            engine: String::new(),
            model: None,
            since_ms: 0,
            url: None,
            round: 0,
            error: None,
            findings: 0,
        }
    }

    /// The boss hears from `worker`, which runs the pull request step `ship` of `plan`. It asks
    /// GitHub nothing: a test says whom the boss picked.
    fn hears(all: &mut PeerReviews, boss: &Agent, ctx: &RunContext, plan: &Plan, worker: &str) {
        hears_after(all, boss, ctx, plan, worker, BTreeMap::new());
    }

    /// [`hears`], once the steps before it ended as `states` says.
    fn hears_after(
        all: &mut PeerReviews,
        boss: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        worker: &str,
        mut states: BTreeMap<String, StepState>,
    ) {
        let step = plan.steps.iter().find(|step| step.id == "ship").unwrap();
        let running = StepState::Running {
            peer: worker.into(),
            progress: None,
        };
        states.insert("ship".to_owned(), running);
        let mut progress = Progress {
            pull: Some(PullRef {
                number: 7,
                url: "https://github.com/acme/app/pull/7".into(),
            }),
            ..Progress::new(crate::protocol::Phase::PullRequest, "ready")
        };
        all.observe(boss, ctx, plan, &states, step, &mut progress);
        all.jobs.abort_all();
    }

    /// Ends the boss's wait for ada, who isn't connected and owes the check of a fix on a new
    /// head: after `limit`, or as she is taken off the allowlist when there is none. Why it
    /// ended, as the card says, once the check won't come: the step's worker then leaves ada's
    /// thread to a person.
    async fn ends_the_wait(limit: Option<Duration>) -> String {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, adas), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        let mut all = PeerReviews::default();
        let mut reviews = picked([&ada, &carol], vec![reviewed(&ada, "ada", "first")]);
        let [check, _] = checks("second");
        reviews.awaited = vec![check.clone()];
        reviews.away_limit = limit.unwrap_or(AWAY_LIMIT);
        ask_awaited(&mut all.jobs, &boss, &profile, "ship", &mut reviews);
        let away = reviews.lines[0].state == PeerReviewState::Away;
        assert!(away && !reviews.is_over(&check), "it waits for her first");
        all.steps.insert("ship".into(), reviews);
        let ctx = RunContext {
            owner_profile: Some(profile),
            ..RunContext::default()
        };
        if limit.is_none() {
            let still = tokio::time::timeout(Duration::from_secs(3), all.jobs.join_next());
            assert!(still.await.is_err(), "it goes on waiting");
            boss.remove_trusted("ada");
        }
        while !all.steps["ship"].is_over(&check) {
            let ended = tokio::time::timeout(Duration::from_secs(20), all.jobs.join_next());
            let job = ended.await.expect("the wait ends").unwrap().unwrap();
            all.complete(&boss, &ctx, &mut BTreeMap::new(), job);
        }
        let reviews = &all.steps["ship"];
        let line = reviews.lines.iter().find(|line| line.peer == "ada");
        let line = line.unwrap().clone();
        assert_eq!(line.state, PeerReviewState::Failed);
        let ended = &reviews.checkers()[0].ended;
        assert!(ended.contains(&"second".to_owned()), "its worker is told");
        assert!(adas.0.lock().unwrap().is_empty());
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
        line.error.unwrap()
    }

    /// Issue #4770: a reviewer taken off the allowlist while the boss waits for it to check a fix
    /// is waited for no longer, so its step doesn't wait for good.
    #[tokio::test]
    async fn the_wait_for_a_reviewer_ends_once_it_is_off_the_allowlist() {
        assert_eq!(
            ends_the_wait(None).await,
            "ada is no longer on the allowlist"
        );
    }

    /// Issue #4770: a reviewer that stays away is waited for only so long.
    #[tokio::test]
    async fn the_wait_for_a_reviewer_that_stays_away_has_a_limit() {
        let why = ends_the_wait(Some(Duration::from_secs(1))).await;
        assert!(why.starts_with("ada wasn't connected for "), "{why}");
    }

    /// Issue #4770: ada did the work, and no one else reviews it. Her review is posted, but the
    /// merge goes on waiting for another's, and the card says why.
    #[tokio::test]
    async fn the_review_of_the_agent_that_did_the_work_doesnt_end_the_wait() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, adas), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&ada]).await;
        let mut all = PeerReviews::default();
        let mut reviews = picked([&ada, &carol], Vec::new());
        reviews.workers = vec!["ada".into()];
        let (owed, url) = (checks("abc123"), reviews.pull.url.clone());
        ask_all(
            &mut all.jobs,
            &boss,
            &profile,
            "ship",
            &mut reviews,
            0,
            Some(&owed[..1]),
        );
        all.steps.insert("ship".into(), reviews);
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        let answered = tokio::time::timeout(Duration::from_secs(20), all.jobs.join_next());
        let job = answered.await.expect("her review").unwrap().unwrap();
        all.complete(&boss, &ctx, &mut BTreeMap::new(), job);
        assert_eq!(*adas.0.lock().unwrap(), ["abc123"]);
        let records = ReviewRecords::of(&profile);
        let kept = records.of_pull(Side::Asked, &url).unwrap();
        assert!(kept[0].by_worker && !kept[0].reviewed("abc123"));
        assert_eq!(
            records.current_wait(&url).unwrap(),
            None,
            "the limit doesn't count from her taking it"
        );
        assert_eq!(
            all.steps["ship"].no_reviewer("abc123", &[]).as_deref(),
            Some("only the agent that did the work can review it")
        );
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada ran the pull request step, which then moved to bob, and the boss
    /// restarted. Her review still opens no merge, where carol's, who did none of the work, does.
    #[tokio::test]
    async fn an_agent_that_did_the_work_stays_its_worker_after_a_move_and_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        let plan = Plan::parse("work @w:app Do it\nship after work pr @w:app").unwrap();
        let mut all = PeerReviews::default();
        hears(&mut all, &boss, &ctx, &plan, "ada");
        all.stop("ship");
        hears(&mut all, &boss, &ctx, &plan, "bob");
        assert!(all.steps["ship"].is_worker("ada"), "after the move");

        all.finish().await;
        let mut all = PeerReviews::default();
        hears(&mut all, &boss, &ctx, &plan, "bob");
        assert!(all.steps["ship"].is_worker("ada"), "after the restart");
        let prepared = picked([&ada, &carol], Vec::new()).prepared.unwrap();
        let offer = prepared.reviewers[0].info.clone();
        let reviews = all.steps.get_mut("ship").unwrap();
        reviews.preparing = false;
        reviews.prepared = Some(prepared);
        reviews.track.asking(2);
        for name in ["ada", "carol"] {
            let reviews = all.steps.get_mut("ship").unwrap();
            let line = line_of(name, PeerReviewState::Reviewing);
            reviews.lines.push(line);
            let answered = Job::Answered {
                step: "ship".into(),
                reviewer: name.into(),
                round: 0,
                head: Some("first".into()),
                unread: false,
                offer: Some(Box::new(offer.clone())),
                answer: Ok(ReviewAnswer {
                    outcome: ReviewOutcome::Commented,
                    unthreaded: Some(0),
                    ..ReviewAnswer::default()
                }),
            };
            all.complete(&boss, &ctx, &mut BTreeMap::new(), answered);
        }
        let kept = ReviewRecords::of(&profile)
            .of_pull(Side::Asked, "https://github.com/acme/app/pull/7")
            .unwrap();
        let opens: Vec<(&str, bool)> = (kept.iter())
            .map(|record| (record.name.as_str(), record.reviewed("first")))
            .collect();
        assert_eq!(opens, [("ada", false), ("carol", true)]);
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada stopped before there was a pull request, and bob went on from her kept
    /// work: on the pull request step itself, also after the boss restarted, or on the step
    /// before it. Her review opens no merge.
    #[tokio::test]
    async fn an_agent_whose_work_was_handed_on_before_the_pull_request_opened_did_work_of_it() {
        fn kept<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
            serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
        }
        let plan = Plan::parse("work #any:app Do it\nship after work pr #any:app").unwrap();
        for handed_on in ["ship", "ship, restarted", "work"] {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
            let ctx = RunContext {
                owner_profile: Some(profile),
                ..RunContext::default()
            };
            let by_ada = vec![Maker {
                peer: "ada".into(),
                id: Some(ada.id()),
            }];
            let mut all = PeerReviews::default();
            let mut before = Vec::new();
            if handed_on == "work" {
                before = by_ada;
            } else {
                all.goes_on_from("ship", by_ada);
            }
            if handed_on == "ship, restarted" {
                let sent = crate::plan::SentStep {
                    handed_on_by: all.handed_on_by("ship"),
                    ..serde_json::from_str(r#"{"peer":"bob","task_id":1,"kind":"changes"}"#)
                        .unwrap()
                };
                all = PeerReviews::of(&Resume {
                    sent: BTreeMap::from([("ship".to_owned(), kept(&sent))]),
                    ..Resume::default()
                });
            }
            let done = StepState::Done {
                peer: "dan".into(),
                output: "did it".into(),
                evidence: None,
                verified: false,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: before,
            };
            let states = BTreeMap::from([("work".to_owned(), kept(&done))]);
            hears_after(&mut all, &boss, &ctx, &plan, "bob", states);
            let reviews = &all.steps["ship"];
            assert!(reviews.is_worker("ada"), "{handed_on}");
            assert!(reviews.worker_ids.contains(&ada.id()), "{handed_on}");
            assert!(!reviews.is_worker("carol"), "{handed_on}");
            all.finish().await;
            for agent in [ada, carol, boss] {
                agent.shutdown().await;
            }
        }
    }

    /// Issue #4770: the pull request starts from an earlier run's work (`base=`), which starts
    /// from that of another: whoever did a part of either that it holds did work of it too, known
    /// by the endpoint ID that signed the record, also where another finished it from its kept
    /// work. A step of that run it doesn't hold isn't.
    #[tokio::test]
    async fn the_agents_of_the_earlier_runs_it_starts_from_did_work_of_it() {
        use crate::evidence::{Evidence, EvidenceKind, GitCommit, sha256_hex};
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        let keys = ["dan", "eve", "fay", "gus"].map(|name| (name, SecretKey::generate()));
        let hal = Maker {
            peer: "hal".into(),
            id: Some(SecretKey::generate().public()),
        };
        let patch = "diff --git a/x b/x\n";
        let keep = |id: &str, text: &str, made: &[(&str, usize)]| {
            let states: BTreeMap<String, StepState> = (made.iter())
                .map(|(step, by)| {
                    let (name, key) = &keys[*by];
                    let task = EvidenceKind::Task;
                    let mut evidence = Evidence::new(task, name, key.public(), boss.id(), 1);
                    evidence.share = Some("app".into());
                    evidence.git = Some(GitCommit {
                        branch: format!("p2p/{step}"),
                        base: "base".into(),
                        commit: Some("c1".into()),
                        files: vec!["x".into()],
                        patch_sha256: Some(sha256_hex(patch.as_bytes())),
                        merged: None,
                        left_out: Vec::new(),
                    });
                    let done = StepState::Done {
                        peer: (*name).into(),
                        output: "did it".into(),
                        evidence: Some(evidence.sign("did it", key)),
                        verified: true,
                        patch: Some(patch.into()),
                        model: None,
                        note: None,
                        pull: None,
                        built_on: None,
                        repo: None,
                        handed_on_by: (*step == "impl").then(|| hal.clone()).into_iter().collect(),
                    };
                    ((*step).to_owned(), done)
                })
                .collect();
            let plan = Plan::parse(text).unwrap();
            let own = boss.id().to_string();
            let mut run = crate::runs::RunRecord::new("boss", &own, "", &plan, &states, 0);
            run.id = id.into();
            run.save(&profile.runs_dir()).unwrap();
        };
        keep(
            "run-1",
            "first @dan:app Do it\nimpl after first @eve:app apply=first Do it\n\
             other @gus:app Do something else",
            &[("first", 0), ("impl", 1), ("other", 3)],
        );
        keep(
            "run-2",
            "next @fay:app base=run-1:impl Do it",
            &[("next", 2)],
        );
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        let text = "work @w:app base=run-2:next Do it\nship after work pr @w:app";
        let plan = Plan::parse(text).unwrap();
        let mut all = PeerReviews::default();
        hears(&mut all, &boss, &ctx, &plan, "w");
        let workers: HashSet<EndpointId> = all.steps["ship"].worker_ids.iter().copied().collect();
        let held = keys[..3].iter().map(|(_, key)| key.public());
        let held: HashSet<EndpointId> = held.chain(hal.id).collect();
        assert_eq!(workers, held);
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada did the work and carol, who offers reviews too, is paused. The boss can't
    /// ask carol, so it doesn't look for a reviewer again and again; it does once it can.
    #[tokio::test]
    async fn an_offer_the_boss_cant_use_starts_no_search_for_another_reviewer() {
        for paused in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let hold = |trust: &mut TrustStore, [_, carol]: [EndpointId; 2]| {
                assert!(!paused || trust.hold(&carol, "it is suspended", 1));
            };
            let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), hold).await;
            connect(&boss, &[&ada, &carol]).await;
            let mut reviews = picked([&ada, &carol], Vec::new());
            reviews.workers = vec!["ada".into()];
            assert_eq!(boss.review_offers().len(), 2);
            assert_eq!(reviews.has_other_offers(&boss), !paused);
            for agent in [ada, carol, boss] {
                agent.shutdown().await;
            }
        }
    }

    /// Issue #4770: an older reviewer doesn't say whether it read the whole diff, so its review
    /// doesn't count, and the card says that its version is too old.
    #[tokio::test]
    async fn the_card_says_that_a_reviewers_version_is_too_old_to_count() {
        let dir = tempfile::tempdir().unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        let mut old = reviewed(&ada, "ada", "first");
        old.answer.unthreaded = None;
        let mut reviews = picked([&ada, &carol], vec![old]);
        reviews.lines = vec![line_of("ada", PeerReviewState::Commented)];
        assert_eq!(
            reviews.no_reviewer("first", &[]).as_deref(),
            Some(
                "ada's Proofkin version is too old for its review to count: it doesn't say \
                 whether it read the whole diff"
            )
        );
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: while ada's first review runs, the step's worker is told of it, as its
    /// threads may be on GitHub before the boss has the answer. One that fails is told of no more.
    #[tokio::test]
    async fn the_worker_is_told_of_a_first_review_while_it_runs_and_not_once_it_failed() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&ada, &carol]).await;
        let mut all = PeerReviews::default();
        let mut reviews = picked([&ada, &carol], Vec::new());
        let owed = checks("first");
        let only = Some(&owed[..1]);
        ask_all(
            &mut all.jobs,
            &boss,
            &profile,
            "ship",
            &mut reviews,
            0,
            only,
        );
        let offer = reviews.prepared.as_ref().unwrap().reviewers[0].info.clone();
        all.steps.insert("ship".into(), reviews);
        let told = |all: &mut PeerReviews| {
            all.tell(&boss, "ship", "carol", 1);
            all.steps["ship"].told.as_ref().unwrap().checkers.clone()
        };
        let running = told(&mut all);
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].peer, "ada");
        assert!(running[0].reviews.is_empty());
        let pending = PendingReview {
            login: "octocat".into(),
            head: "first".into(),
        };
        assert_eq!(running[0].pending, Some(pending));

        let ctx = RunContext {
            owner_profile: Some(profile),
            ..RunContext::default()
        };
        let failed = Job::Answered {
            step: "ship".into(),
            reviewer: "ada".into(),
            round: 0,
            head: Some("first".into()),
            unread: false,
            offer: Some(Box::new(offer)),
            answer: Err("its engine stopped".into()),
        };
        all.complete(&boss, &ctx, &mut BTreeMap::new(), failed);
        assert_eq!(told(&mut all), Vec::new());
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada's account didn't open the pull request, and may not be able to write to
    /// the repository. The step's worker is told of her review all the same: without it, no round
    /// would act on its threads, which hold the merge.
    #[tokio::test]
    async fn the_worker_is_told_of_a_review_by_an_account_that_isnt_the_authors() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&ada, &carol]).await;
        let mut all = PeerReviews::default();
        let mut reviews = picked([&ada, &carol], Vec::new());
        let chosen = reviews.prepared.as_ref().unwrap().reviewers[0].clone();
        let answer = ReviewAnswer {
            outcome: ReviewOutcome::Commented,
            url: Some(format!("{}#pullrequestreview-5", reviews.pull.url)),
            head: Some("first".into()),
            findings: 1,
            unthreaded: Some(0),
            ..ReviewAnswer::default()
        };
        reviews.remember(&profile, chosen, answer);
        all.steps.insert("ship".into(), reviews);
        all.tell(&boss, "ship", "carol", 1);
        let posted = PostedReview {
            id: 5,
            login: "octocat".into(),
        };
        let told = all.steps["ship"].told.as_ref().unwrap();
        assert_eq!(told.reviews, [posted]);
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada's account changed after the boss checked the one she offered. A review
    /// with another one isn't kept, so it opens no merge, and the card says why. One with the
    /// account she offered as she was asked is, whichever she offered when she was picked.
    #[tokio::test]
    async fn a_review_with_another_account_than_the_reviewer_offered_doesnt_count() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        let ctx = RunContext {
            owner_profile: Some(profile.clone()),
            ..RunContext::default()
        };
        for (offered, by, counts) in [
            ("octocat", "mallory", false),
            ("mallory", "octocat", false),
            ("ada-bot", "Ada-Bot", true),
        ] {
            let mut all = PeerReviews::default();
            let mut reviews = picked([&ada, &carol], Vec::new());
            let chosen = &reviews.prepared.as_ref().unwrap().reviewers[0];
            let mut offer = chosen.info.clone();
            offer.login = offered.into();
            reviews.track.asking(1);
            reviews.lines.push(PeerReviewLine {
                peer: "ada".into(),
                state: PeerReviewState::Reviewing,
                engine: String::new(),
                model: None,
                since_ms: 0,
                url: None,
                round: 0,
                error: None,
                findings: 0,
            });
            all.steps.insert("ship".into(), reviews);
            let answered = Job::Answered {
                step: "ship".into(),
                reviewer: "ada".into(),
                round: 0,
                head: Some("first".into()),
                unread: false,
                offer: Some(Box::new(offer)),
                answer: Ok(ReviewAnswer {
                    outcome: ReviewOutcome::Commented,
                    login: Some(by.into()),
                    unthreaded: Some(0),
                    ..ReviewAnswer::default()
                }),
            };
            all.complete(&boss, &ctx, &mut BTreeMap::new(), answered);
            let reviews = &all.steps["ship"];
            let reviewed = reviews.records.iter().any(|r| r.reviewed("first"));
            assert_eq!(reviewed, counts, "offered {offered}, reviewed as {by}");
            let why = (!counts)
                .then(|| format!("it reviewed as {by}, not as {offered}, the account it offered"));
            assert_eq!(reviews.lines[0].error, why);
            all.finish().await;
        }
        let kept = ReviewRecords::of(&profile)
            .of_pull(Side::Asked, "https://github.com/acme/app/pull/7")
            .unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada only asked Copilot for a review of a head, and reviews with a skill since.
    /// She is asked about that head again, and carol, who reviewed it, isn't.
    #[tokio::test]
    async fn a_reviewer_that_changed_from_copilot_to_a_skill_is_asked_about_the_head_again() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (boss, [(ada, adas), (carol, carols)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&ada, &carol]).await;
        let mut requested = reviewed(&ada, "ada", "first");
        requested.answer.outcome = ReviewOutcome::CopilotRequested;
        requested.answer.checks_fixes = false;
        let records = vec![requested, reviewed(&carol, "carol", "first")];
        let mut all = PeerReviews::default();
        let mut reviews = picked([&ada, &carol], records);
        reviews.prepared.as_mut().unwrap().reviewers[0].info.engine = "copilot-review".into();
        reviews.awaited = checks("first").into();
        let [of_ada, _] = checks("first");
        assert!(reviews.is_over(&of_ada), "while she only asks Copilot");
        ask_awaited(&mut all.jobs, &boss, &profile, "ship", &mut reviews);
        all.steps.insert("ship".into(), reviews);
        let ctx = RunContext {
            owner_profile: Some(profile),
            ..RunContext::default()
        };
        let answered = tokio::time::timeout(Duration::from_secs(20), all.jobs.join_next());
        let job = answered.await.expect("her review").unwrap().unwrap();
        all.complete(&boss, &ctx, &mut BTreeMap::new(), job);
        assert_eq!(*adas.0.lock().unwrap(), ["first"]);
        assert!(carols.0.lock().unwrap().is_empty());
        let mut of_ada = all.steps["ship"].of(&ada.id()).into_iter();
        assert!(of_ada.any(|record| record.reviewed("first")));
        assert!(all.jobs.is_empty(), "she is asked once");
        all.finish().await;
        for agent in [ada, carol, boss] {
            agent.shutdown().await;
        }
    }

    /// Issue #4770: ada was asked and her connection dropped before she took the request. She
    /// isn't among those that may still review the head, so the limit counts from the ask, and
    /// the card says that she isn't connected. One that took it, or is connected, still may.
    #[tokio::test]
    async fn a_reviewer_gone_before_it_took_the_request_doesnt_hold_up_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (boss, [(ada, _), (carol, _)]) = reviewers(dir.path(), |_, _| ()).await;
        connect(&boss, &[&carol]).await;
        let mut reviews = picked([&ada, &carol], Vec::new());
        let line = |peer: &str| PeerReviewLine {
            peer: peer.into(),
            state: PeerReviewState::Reviewing,
            engine: String::new(),
            model: None,
            since_ms: 0,
            url: None,
            round: 0,
            error: None,
            findings: 0,
        };
        reviews.lines = vec![line("ada")];
        let mut wait: HeadWait = serde_json::from_value(serde_json::json!({
            "pull": reviews.pull.url, "head": "first", "asked_ms": 1,
        }))
        .unwrap();
        let ada_only = vec!["ada".to_owned()];
        let (pending, gone) = reviews.still_asked(&boss, &wait);
        assert_eq!((pending, &gone), (Vec::new(), &ada_only));
        assert_eq!(
            reviews.no_reviewer("first", &gone).as_deref(),
            Some("ada isn't connected")
        );
        wait.take("ada", 2);
        assert_eq!(reviews.still_asked(&boss, &wait), (ada_only, Vec::new()));
        wait.taken = None;
        reviews.lines = vec![line("ada"), line("carol")];
        let (pending, gone) = reviews.still_asked(&boss, &wait);
        assert_eq!((pending, gone), (vec!["carol".into()], vec!["ada".into()]));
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
