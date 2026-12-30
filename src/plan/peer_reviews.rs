//! A plan's pull requests reviewed by peers that offer it (#1127): once a pull request step's
//! pull request is open, the boss picks reviewers among the connected peers that review its
//! repository for it, has GitHub request their accounts' reviews, and asks each to review the
//! head. After a maintenance round pushes, it asks them again, once per round, within the
//! review rounds' limit.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use iroh::EndpointId;
use tokio::task::JoinSet;

use super::boss_hub::{BossHub, boss_hub};
use super::{Plan, RunContext, SquadStore, Step, StepState, ancestors};
use crate::agent::Agent;
use crate::profile::Profile;
use crate::protocol::Progress;
use crate::pulls::approvals::{self, Hub, Reviewer};
use crate::pulls::peer_review::{
    Candidate, PeerReviewLine, PeerReviewState, REVIEW_WAIT, ReviewAnswer, ReviewAsk, ReviewerInfo,
    choose_reviewers, now_ms,
};
use crate::pulls::retry::PullRef;
use crate::retro::RoundKind;
use crate::tracker::GhApi;

/// Re-reviews after rounds that push, at most as many as a step's review rounds.
pub(super) const MAX_REREVIEWS: u32 = crate::pulls::reviews::MAX_ROUNDS as u32;
/// The longest evidence summary sent with a review request.
const MAX_EVIDENCE: usize = 2_000;

/// When a step's reviewers are asked again: once per round that pushes a new head, at most
/// [`MAX_REREVIEWS`] times, and never while they still review the last head (a round that
/// pushes meanwhile is asked for once they answer).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ReviewTrack {
    /// The re-reviews asked so far.
    asked: u32,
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
        if self.asked + u32::from(self.again) >= MAX_REREVIEWS {
            return None;
        }
        if self.running > 0 {
            self.again = true;
            return None;
        }
        self.asked += 1;
        Some(self.asked)
    }

    /// A review was answered: the re-review to ask for now, if a round pushed while the
    /// reviews ran and none is left to answer.
    pub(super) fn answered(&mut self) -> Option<u32> {
        self.running = self.running.saturating_sub(1);
        if self.running > 0 || !self.again {
            return None;
        }
        self.again = false;
        self.asked += 1;
        Some(self.asked)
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
    /// None when the boss has no account on the pull request's host: it asks no one (#4424).
    ask: Option<ReviewAsk>,
    reviewers: Vec<Chosen>,
    skipped: Vec<(String, String)>,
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
}

/// A finished job of [`PeerReviews`].
pub(super) enum Job {
    Prepared {
        step: String,
        /// None when no peer reviews the pull request.
        prepared: Result<Option<Prepared>, String>,
    },
    Answered {
        step: String,
        reviewer: String,
        round: u32,
        answer: Result<ReviewAnswer, String>,
    },
}

/// The boss's peer reviews of a plan's pull requests.
#[derive(Default)]
pub(super) struct PeerReviews {
    steps: HashMap<String, StepReviews>,
    pub(super) jobs: JoinSet<Job>,
}

impl PeerReviews {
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
                && let Some(round) = reviews.track.pushed()
            {
                ask_all(&mut self.jobs, agent, &profile, &step.id, reviews, round);
            }
        } else if let Some(pull) = progress.pull.clone() {
            let Some((host, slug)) = pull.repository() else {
                return;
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
            let squads = SquadStore::load(&profile.squads_path()).unwrap_or_default();
            let job = PrepareJob {
                agent: agent.clone(),
                profile,
                host,
                slug,
                pull: pull.clone(),
                names: step.reviewers.clone(),
                squads,
                workers,
                evidence: evidence_summary(plan, &step.id, states),
            };
            let id = step.id.clone();
            self.jobs.spawn(async move {
                Job::Prepared {
                    prepared: job.run().await.map_err(|e| format!("{e:#}")),
                    step: id,
                }
            });
            self.steps.insert(
                step.id.clone(),
                StepReviews {
                    pull,
                    prepared: None,
                    track: ReviewTrack::default(),
                    lines: Vec::new(),
                },
            );
        }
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
                match prepared {
                    Ok(Some(prepared)) => {
                        // The card names each member left out, and why (#2311).
                        for (peer, why) in &prepared.skipped {
                            reviews.lines.retain(|l| &l.peer != peer);
                            reviews.lines.push(PeerReviewLine {
                                peer: peer.clone(),
                                state: PeerReviewState::Skipped,
                                engine: String::new(),
                                model: None,
                                since_ms: now_ms(),
                                url: None,
                                round: 0,
                                error: Some(why.clone()),
                                findings: 0,
                            });
                        }
                        reviews.prepared = Some(prepared);
                        ask_all(&mut self.jobs, agent, &profile, &step, reviews, 0);
                    }
                    Ok(None) => return None,
                    Err(error) => {
                        eprintln!(
                            "could not ask peers to review {}: {}",
                            reviews.pull.url,
                            crate::redact::redact(&error).0
                        );
                        return None;
                    }
                }
                step
            }
            Job::Answered {
                step,
                reviewer,
                round,
                answer,
            } => {
                let reviews = self.steps.get_mut(&step)?;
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
                    ask_all(&mut self.jobs, agent, &profile, &step, reviews, again);
                }
                step
            }
        };
        if let Some(StepState::Running {
            progress: Some(progress),
            ..
        }) = states.get_mut(&step)
        {
            self.show(&step, progress);
            return Some(step);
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

/// Asks every reviewer of `reviews` to review its pull request, for re-review `round` (0 for
/// the first review).
fn ask_all(
    jobs: &mut JoinSet<Job>,
    agent: &Agent,
    profile: &Profile,
    step: &str,
    reviews: &mut StepReviews,
    round: u32,
) {
    let Some(prepared) = &reviews.prepared else {
        return;
    };
    let Some(request) = &prepared.ask else {
        return;
    };
    reviews.track.asking(prepared.reviewers.len());
    for chosen in &prepared.reviewers {
        let line = PeerReviewLine {
            peer: chosen.name.clone(),
            state: PeerReviewState::Reviewing,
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
        let mut ask = request.clone();
        ask.round = round;
        ask.deadline_ms = now_ms() + REVIEW_WAIT.as_millis() as u64;
        let (agent, profile, chosen) = (agent.clone(), profile.clone(), chosen.clone());
        let step = step.to_owned();
        jobs.spawn(async move {
            if round > 0 {
                // The round pushed: the review is of its new head.
                ask.head = match boss_hub(&profile, &ask.host, &ask.repo).await {
                    Ok(BossHub::Account(hub)) => pull_head(&hub, &ask.repo, ask.number)
                        .await
                        .ok()
                        .map(|(head, _)| head),
                    Ok(BossHub::NoAccount(why)) => {
                        return Job::Answered {
                            step,
                            reviewer: chosen.name,
                            round,
                            answer: Err(why),
                        };
                    }
                    Err(_) => None,
                };
            }
            let answer = agent
                .request_review(chosen.id, ask, REVIEW_WAIT + Duration::from_secs(60))
                .await
                .map_err(|e| format!("{e:#}"));
            Job::Answered {
                step,
                reviewer: chosen.name,
                round,
                answer,
            }
        });
    }
}

/// Pull request `number`'s head commit and base branch, as the boss reads them.
async fn pull_head(hub: &GhApi, slug: &str, number: u64) -> anyhow::Result<(String, String)> {
    let pull = Hub::get(hub, &format!("repos/{slug}/pulls/{number}")).await?;
    let head = pull["head"]["sha"].as_str().unwrap_or_default().to_owned();
    let base = pull["base"]["ref"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(
        !head.is_empty() && !base.is_empty(),
        "GitHub didn't say the pull request's head and base"
    );
    Ok((head, base))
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

    async fn run(self) -> anyhow::Result<Option<Prepared>> {
        let offers = self.covering(self.agent.review_offers());
        if offers.is_empty() {
            return Ok(None);
        }
        let hub = match boss_hub(&self.profile, &self.host, &self.slug).await? {
            BossHub::Account(hub) => *hub,
            // The card names each it would have asked, and why it asks none: also one that
            // hasn't proven its account, which the boss can't check without its own there.
            BossHub::NoAccount(why) => {
                let candidates = candidates_of(&offers);
                let named = named_reviewers(self.names.as_deref(), &self.squads, &candidates);
                let (_, skipped) =
                    reviewers_around(named.as_deref(), &candidates, &[], &self.workers, |_| {
                        Some(why.clone())
                    });
                return Ok((!skipped.is_empty()).then_some(Prepared {
                    ask: None,
                    reviewers: Vec::new(),
                    skipped,
                }));
            }
        };
        let offering = self.covering(self.agent.review_peers());
        if offering.is_empty() {
            return Ok(None);
        }
        let candidates = candidates_of(&offering);
        let named = named_reviewers(self.names.as_deref(), &self.squads, &candidates);
        let (head, base) = pull_head(&hub, &self.slug, self.pull.number).await?;
        let (paths, owners) =
            approvals::changed_paths_and_owners(&hub, &self.slug, self.pull.number, &base)
                .await
                .unwrap_or_default();
        // A work repository's pull request goes to no member whose machine isn't
        // company-managed (#2311): the card names each it would have asked, and why not.
        let work = crate::work_guard::WorkAccounts::or_strict(&self.profile);
        let trust = self.agent.trusted();
        let (chosen, skipped) = reviewers_around(
            named.as_deref(),
            &candidates,
            &owners,
            &self.workers,
            |name| {
                let (id, ..) = offering.iter().find(|(_, n, _)| n == name)?;
                super::managed::reviewer_refusal(&work, &trust, &self.host, &self.slug, id)
            },
        );
        let reviewers: Vec<Chosen> = offering
            .into_iter()
            .filter(|(_, name, _)| chosen.contains(name))
            .map(|(id, name, info)| Chosen { id, name, info })
            .collect();
        if reviewers.is_empty() && skipped.is_empty() {
            return Ok(None);
        }
        for chosen in &reviewers {
            // GitHub shows the review as requested from its account; the peer's review
            // comes either way.
            let reviewer = Reviewer::User(chosen.info.login.clone());
            if let Err(e) = approvals::request(&hub, &self.slug, self.pull.number, &reviewer).await
            {
                eprintln!(
                    "could not request {}'s review of {}: {e:#}",
                    chosen.info.login, self.pull.url
                );
            }
        }
        Ok(Some(Prepared {
            ask: Some(ReviewAsk {
                url: self.pull.url.clone(),
                host: self.host,
                repo: self.slug,
                number: self.pull.number,
                base,
                head: Some(head),
                paths,
                owners,
                evidence: self.evidence,
                deadline_ms: 0,
                round: 0,
            }),
            reviewers,
            skipped,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
