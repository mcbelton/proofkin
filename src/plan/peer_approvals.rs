//! A plan's pull requests approved by peers that offer it (#1128): while a pull request
//! step's pull request lacks approvals, the boss asks one peer at a time for the first
//! approval missing, code-owned paths first (see [`choose_approver`]), once the head's
//! checks passed. On a decline, or no answer within [`APPROVE_WAIT`], it asks the next;
//! when new commits make the approvals stale, it asks again once the new head is green.
//! People are asked by the step itself, after the peers had their turn
//! ([`approvals::PeopleAsk`]).

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use iroh::EndpointId;
use tokio::task::JoinSet;

use super::boss_hub::{BossHub, boss_hub};
use super::{Plan, RunContext, Step, StepState, ancestors, pr_sources};
use crate::agent::Agent;
use crate::evidence::EvidenceKind;
use crate::profile::Profile;
use crate::protocol::Progress;
use crate::pulls::SignOff;
use crate::pulls::approvals::{self, Approvals, Hub, PeopleAsk, Reviewer};
use crate::pulls::peer_approve::{
    APPROVE_WAIT, ApproveAnswer, ApproveAsk, ApproveMode, ApproveOutcome, ApproverCandidate,
    Approvers, HEAD_QUERY, Need, PeerApprovalLine, PeerApprovalState, SignedWork, checks_hold,
    choose_approver, head_variables, needs_of, parse_head,
};
use crate::pulls::peer_review::{ReviewerInfo, now_ms};
use crate::pulls::retry::PullRef;

/// How long the boss waits before it looks again at a head whose checks haven't passed, or
/// that no peer could approve.
const LOOK_AGAIN: Duration = Duration::from_secs(2 * 60);

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Whether `approvers` asks a peer that approves with `mode`.
fn asks_mode(approvers: Approvers, mode: ApproveMode) -> bool {
    match approvers {
        Approvers::Auto => mode != ApproveMode::Off,
        Approvers::Ask => mode == ApproveMode::Ask,
        Approvers::People | Approvers::Nobody => false,
    }
}

/// When a pull request step asks people for the approvals it lacks: never with
/// `approvers=none`, after the peers when a connected peer approves (`modes`) as `approvers`
/// asks, else right away.
pub(super) fn people_ask(approvers: Option<Approvers>, modes: &[ApproveMode]) -> PeopleAsk {
    let approvers = approvers.unwrap_or_default();
    match approvers {
        Approvers::Nobody => PeopleAsk::Never,
        _ if modes.iter().any(|mode| asks_mode(approvers, *mode)) => PeopleAsk::AfterPeers,
        _ => PeopleAsk::Now,
    }
}

/// Whom a step's pull request asks next: no one before the head's checks passed (`green`),
/// then the peer [`choose_approver`] picks for the first approval missing.
pub(super) fn next_choice(
    green: &Result<String, String>,
    needs: &[Need],
    candidates: &[ApproverCandidate],
    approvers: Approvers,
    excluded: &[String],
    workers: &[String],
    tried: &[String],
) -> Choice {
    if let Err(why) = green {
        return Choice::NotGreen(why.clone());
    }
    match choose_approver(needs, candidates, approvers, excluded, workers, tried) {
        Some((need, candidate)) => Choice::Ask { need, candidate },
        None => Choice::Nobody,
    }
}

/// What the boss decided to do about a head's missing approvals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    /// Ask `candidate` for `need`.
    Ask {
        need: Need,
        candidate: ApproverCandidate,
    },
    /// Its checks haven't passed: why.
    NotGreen(String),
    /// Nothing a peer can approve is missing, or no peer is left to ask.
    Nobody,
}

/// Whom a step asked on which head, so that it asks one peer at a time and never the same
/// peer twice for a head, and starts over on a new head.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ApprovalTrack {
    /// The head the asks are for.
    head: Option<String>,
    /// Peers that declined, failed or didn't answer for it.
    tried: Vec<String>,
    /// Logins peers approved it with.
    approved: Vec<String>,
    /// It chooses, or a peer was asked and hasn't answered.
    busy: bool,
    /// It looks again no sooner (Unix milliseconds).
    next_ms: u64,
}

impl ApprovalTrack {
    /// Whether it may choose whom to ask at `now_ms`.
    pub(super) fn may_choose(&self, now_ms: u64) -> bool {
        !self.busy && now_ms >= self.next_ms
    }

    pub(super) fn choosing(&mut self) {
        self.busy = true;
    }

    /// The pull request's head is `head`: on a new one, whose commits made the approvals
    /// stale, no peer was asked or approved yet. Whether it is new.
    pub(super) fn at_head(&mut self, head: &str) -> bool {
        if self.head.as_deref().is_some_and(|h| same(h, head)) {
            return false;
        }
        self.head = Some(head.to_owned());
        self.tried.clear();
        self.approved.clear();
        true
    }

    /// Nobody was asked: it looks again at `next_ms`.
    pub(super) fn idle_until(&mut self, next_ms: u64) {
        self.busy = false;
        self.next_ms = next_ms;
    }

    /// `peer` answered for `head`, approving as `approved_as` if it did. Whether the
    /// answer is for the head it is at (else the head moved on meanwhile).
    pub(super) fn answered(&mut self, peer: &str, head: &str, approved_as: Option<&str>) -> bool {
        self.busy = false;
        if !self.head.as_deref().is_some_and(|h| same(h, head)) {
            return false;
        }
        match approved_as {
            Some(login) => self.approved.push(login.to_owned()),
            None => self.tried.push(peer.to_owned()),
        }
        true
    }

    pub(super) fn tried(&self) -> &[String] {
        &self.tried
    }

    pub(super) fn approved(&self) -> &[String] {
        &self.approved
    }
}

/// The plan's signed work in step `step`'s pull request and the sign-offs before it, as the
/// approver verifies them.
fn signed_work(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
) -> (Vec<SignedWork>, Vec<SignOff>) {
    let work = pr_sources(plan, step)
        .into_iter()
        .filter_map(|s| match states.get(&s.id) {
            Some(StepState::Done {
                output,
                evidence: Some(evidence),
                verified: true,
                ..
            }) if evidence.kind == EvidenceKind::Task
                && evidence.git.as_ref().is_some_and(|g| g.commit.is_some()) =>
            {
                Some(SignedWork {
                    step: s.id.clone(),
                    output: output.clone(),
                    evidence: evidence.clone(),
                })
            }
            _ => None,
        })
        .collect();
    let before = ancestors(plan, &step.id);
    let signoffs = plan
        .steps
        .iter()
        .filter(|s| s.approve && before.contains(&s.id))
        .filter_map(|s| match states.get(&s.id) {
            Some(StepState::Done {
                output,
                evidence: Some(evidence),
                verified: true,
                ..
            }) if evidence.kind == EvidenceKind::Approval && evidence.approved == Some(true) => {
                Some(SignOff {
                    step: s.id.clone(),
                    output: output.clone(),
                    evidence: evidence.clone(),
                })
            }
            _ => None,
        })
        .collect();
    (work, signoffs)
}

/// A step's pull request, approved by peers.
struct StepApprovals {
    pull: PullRef,
    host: String,
    slug: String,
    approvers: Approvers,
    /// What it lacks, as the step last said.
    approvals: Approvals,
    workers: Vec<String>,
    work: Vec<SignedWork>,
    signoffs: Vec<SignOff>,
    run: Option<String>,
    track: ApprovalTrack,
    /// One per peer asked on the head, for the step's card.
    lines: Vec<PeerApprovalLine>,
}

/// A peer chosen, and the request to send it.
pub(super) struct Asking {
    id: EndpointId,
    need: Need,
    candidate: ApproverCandidate,
    ask: Box<ApproveAsk>,
}

/// What choosing found on a head: the peer to ask, or why none is asked yet, and the peers it
/// leaves out, with why (#2311).
pub(super) struct Chosen {
    /// None when the boss has no account on the pull request's host to read it with (#4424), or
    /// no peer it may ask reviews there.
    head: Option<String>,
    asking: Option<Asking>,
    why: Option<String>,
    skipped: Vec<(ApproverCandidate, String)>,
}

/// The approvers among `offering` that a pull request may ask, and each `kept_off` leaves out,
/// with why (#2311, see [`super::managed::reviewer_refusal`]).
#[allow(clippy::type_complexity)]
pub(super) fn approvers_around(
    offering: Vec<(EndpointId, ApproverCandidate)>,
    kept_off: impl Fn(&EndpointId) -> Option<String>,
) -> (
    Vec<(EndpointId, ApproverCandidate)>,
    Vec<(ApproverCandidate, String)>,
) {
    let mut skipped = Vec::new();
    let kept = offering
        .into_iter()
        .filter_map(|(id, candidate)| match kept_off(&id) {
            Some(why) => {
                skipped.push((candidate, why));
                None
            }
            None => Some((id, candidate)),
        })
        .collect();
    (kept, skipped)
}

/// A finished job of [`PeerApprovals`].
pub(super) enum Job {
    Chose {
        step: String,
        chose: Result<Chosen, String>,
    },
    Answered {
        step: String,
        peer: String,
        head: String,
        answer: Result<ApproveAnswer, String>,
    },
}

/// The boss's approvals asked of peers for a plan's pull requests.
#[derive(Default)]
pub(super) struct PeerApprovals {
    steps: HashMap<String, StepApprovals>,
    pub(super) jobs: JoinSet<Job>,
}

impl PeerApprovals {
    /// Takes in a pull request step's progress: while its pull request lacks approvals a peer
    /// can give, it asks one. The progress then shows how its approvals stand.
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
        progress.peer_approvals = self
            .steps
            .get(&step.id)
            .map(|s| s.lines.clone())
            .unwrap_or_default();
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
        let approvers = step.approvers.unwrap_or_default();
        if !step.pr || !approvers.asks_peers() || ctx.owner_profile.is_none() {
            return;
        }
        let (Some(pull), Some(approvals)) = (&progress.pull, &progress.approvals) else {
            return;
        };
        if let Some(followed) = self.steps.get_mut(&step.id) {
            followed.approvals = (**approvals).clone();
        } else {
            let Some((host, slug)) = pull.repository() else {
                return;
            };
            // Also a peer that hasn't proven its account: without an account on the host the
            // boss can't check it, and the card says so.
            let offered = agent.review_offers().iter().any(|(_, _, infos)| {
                infos
                    .iter()
                    .any(|i| i.covers(&host, &slug) && i.approve_mode() != ApproveMode::Off)
            });
            if !offered {
                return;
            }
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
            let (work, signoffs) = signed_work(plan, step, states);
            self.steps.insert(
                step.id.clone(),
                StepApprovals {
                    pull: pull.clone(),
                    host,
                    slug,
                    approvers,
                    approvals: (**approvals).clone(),
                    workers,
                    work,
                    signoffs,
                    run: ctx.run_id.clone(),
                    track: ApprovalTrack::default(),
                    lines: Vec::new(),
                },
            );
        }
        self.choose(agent, ctx, &step.id);
    }

    /// Starts choosing whom step `step` asks next, unless it waits.
    fn choose(&mut self, agent: &Agent, ctx: &RunContext, step: &str) {
        let Some(profile) = ctx.owner_profile.clone() else {
            return;
        };
        let Some(followed) = self.steps.get_mut(step) else {
            return;
        };
        if followed.approvals.ready || !followed.track.may_choose(now_ms()) {
            return;
        }
        followed.track.choosing();
        let job = ChooseJob {
            agent: agent.clone(),
            profile,
            host: followed.host.clone(),
            slug: followed.slug.clone(),
            pull: followed.pull.clone(),
            approvers: followed.approvers,
            approvals: followed.approvals.clone(),
            workers: followed.workers.clone(),
            work: followed.work.clone(),
            signoffs: followed.signoffs.clone(),
            run: followed.run.clone(),
            track: followed.track.clone(),
        };
        let step = step.to_owned();
        self.jobs.spawn(async move {
            Job::Chose {
                chose: job.run().await.map_err(|e| format!("{e:#}")),
                step,
            }
        });
    }

    /// A job finished: the step whose card changed, if any.
    pub(super) fn complete(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        states: &mut BTreeMap<String, StepState>,
        job: Job,
    ) -> Option<String> {
        let step = match job {
            Job::Chose { step, chose } => {
                let followed = self.steps.get_mut(&step)?;
                match chose {
                    Ok(Chosen {
                        head,
                        asking,
                        why,
                        skipped,
                    }) => {
                        if head.is_some_and(|head| followed.track.at_head(&head)) {
                            followed.lines.clear();
                        }
                        // The card names each peer left out now, and why (#2311).
                        followed
                            .lines
                            .retain(|line| line.state != PeerApprovalState::Skipped);
                        for (candidate, why) in skipped {
                            followed.lines.push(PeerApprovalLine {
                                what: "approvals".into(),
                                peer: candidate.name,
                                mode: candidate.mode,
                                state: PeerApprovalState::Skipped,
                                since_ms: now_ms(),
                                reason: Some(why),
                                url: None,
                                comment_only: candidate.comment_only,
                            });
                        }
                        match asking {
                            Some(asking) => {
                                followed.lines.push(PeerApprovalLine {
                                    what: asking.need.what.clone(),
                                    peer: asking.candidate.name.clone(),
                                    mode: asking.candidate.mode,
                                    state: match asking.candidate.mode {
                                        ApproveMode::Ask => PeerApprovalState::WaitingOwner,
                                        _ => PeerApprovalState::Reviewing,
                                    },
                                    since_ms: now_ms(),
                                    reason: None,
                                    url: None,
                                    comment_only: asking.candidate.comment_only,
                                });
                                let (agent, step) = (agent.clone(), step.clone());
                                let head = asking.ask.head.clone();
                                self.jobs.spawn(async move {
                                    let answer = agent
                                        .request_pull_approval(
                                            asking.id,
                                            *asking.ask,
                                            APPROVE_WAIT + Duration::from_secs(30),
                                        )
                                        .await
                                        .map_err(|e| format!("{e:#}"));
                                    Job::Answered {
                                        step,
                                        peer: asking.candidate.name,
                                        head,
                                        answer,
                                    }
                                });
                            }
                            None => {
                                if let Some(why) = why {
                                    eprintln!(
                                        "not asking peers to approve {} yet: {why}",
                                        followed.pull.url
                                    );
                                }
                                followed
                                    .track
                                    .idle_until(now_ms() + LOOK_AGAIN.as_millis() as u64);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!(
                            "could not ask peers to approve {}: {}",
                            followed.pull.url,
                            crate::redact::redact(&error).0
                        );
                        followed
                            .track
                            .idle_until(now_ms() + LOOK_AGAIN.as_millis() as u64);
                        return None;
                    }
                }
                step
            }
            Job::Answered {
                step,
                peer,
                head,
                answer,
            } => {
                let followed = self.steps.get_mut(&step)?;
                let approved_as = match &answer {
                    Ok(a) if a.outcome == ApproveOutcome::Approved => {
                        Some(a.login.clone().unwrap_or_default())
                    }
                    _ => None,
                };
                if let Some(line) = followed
                    .lines
                    .iter_mut()
                    .rev()
                    .find(|line| line.peer == peer)
                {
                    line.since_ms = now_ms();
                    match answer {
                        Ok(answer) => {
                            line.state = match answer.outcome {
                                ApproveOutcome::Approved => PeerApprovalState::Approved,
                                ApproveOutcome::Declined => PeerApprovalState::Declined,
                                ApproveOutcome::Failed => PeerApprovalState::Failed,
                            };
                            line.reason = answer.reason;
                            line.url = answer.url;
                            // Its comment counts toward no required review (#1209).
                            line.comment_only |= answer.commented;
                        }
                        Err(error) => {
                            line.state = if error.contains("isn't connected") {
                                PeerApprovalState::Failed
                            } else {
                                PeerApprovalState::TimedOut
                            };
                            line.reason = Some(error);
                        }
                    }
                }
                followed
                    .track
                    .answered(&peer, &head, approved_as.as_deref());
                // A decline or a timeout asks the next peer; an approval asks for what else
                // is missing.
                self.choose(agent, ctx, &step);
                step
            }
        };
        if let Some(StepState::Running {
            progress: Some(progress),
            ..
        }) = states.get_mut(&step)
        {
            progress.peer_approvals = self
                .steps
                .get(&step)
                .map(|s| s.lines.clone())
                .unwrap_or_default();
            return Some(step);
        }
        None
    }

    /// The step ended: its approvals are no longer followed.
    pub(super) fn stop(&mut self, step: &str) {
        self.steps.remove(step);
    }

    /// The plan ended: stops waiting for answers.
    pub(super) async fn finish(&mut self) {
        self.steps.clear();
        self.jobs.shutdown().await;
    }
}

/// Chooses whom a step's pull request asks next, on its current head.
struct ChooseJob {
    agent: Agent,
    profile: Profile,
    host: String,
    slug: String,
    pull: PullRef,
    approvers: Approvers,
    approvals: Approvals,
    workers: Vec<String>,
    work: Vec<SignedWork>,
    signoffs: Vec<SignOff>,
    run: Option<String>,
    track: ApprovalTrack,
}

impl ChooseJob {
    /// Those of `peers` that review the pull request's repository for the boss.
    fn covering(
        &self,
        peers: Vec<(EndpointId, String, Vec<ReviewerInfo>)>,
    ) -> Vec<(EndpointId, ApproverCandidate)> {
        peers
            .into_iter()
            .filter_map(|(id, name, infos)| {
                let info = infos
                    .into_iter()
                    .find(|i| i.covers(&self.host, &self.slug))?;
                let candidate = ApproverCandidate {
                    name,
                    login: info.login.clone(),
                    mode: info.approve_mode(),
                    comment_only: info.comment_only,
                };
                Some((id, candidate))
            })
            .collect()
    }

    /// The head, the peer to ask if any, and why none is asked yet.
    async fn run(self) -> anyhow::Result<Chosen> {
        let hub = match boss_hub(&self.profile, &self.host, &self.slug).await? {
            BossHub::Account(hub) => *hub,
            // The card names each peer that approves there, proven or not, and why it asks none.
            BossHub::NoAccount(why) => {
                return Ok(Chosen {
                    head: None,
                    asking: None,
                    why: None,
                    skipped: self
                        .covering(self.agent.review_offers())
                        .into_iter()
                        .filter(|(_, candidate)| asks_mode(self.approvers, candidate.mode))
                        .map(|(_, candidate)| (candidate, why.clone()))
                        .collect(),
                });
            }
        };
        // A work repository's pull request goes to no peer whose machine isn't company-managed
        // (#2311): the card names each that approves there, and why it isn't asked.
        let work = crate::work_guard::WorkAccounts::or_strict(&self.profile);
        let trust = self.agent.trusted();
        let kept_off = |id: &EndpointId| {
            super::managed::reviewer_refusal(&work, &trust, &self.host, &self.slug, id)
        };
        let mut offering = self.covering(self.agent.review_peers());
        // Those aren't among the peers that can review.
        let mut left_out = self.covering(self.agent.review_offers());
        left_out.retain(|(id, candidate)| {
            asks_mode(self.approvers, candidate.mode)
                && offering.iter().all(|(of, _)| of != id)
                && kept_off(id).is_some()
        });
        offering.extend(left_out);
        if offering.is_empty() {
            return Ok(Chosen {
                head: None,
                asking: None,
                why: None,
                skipped: Vec::new(),
            });
        }
        let number = self.pull.number;
        let pull = Hub::get(&hub, &format!("repos/{}/pulls/{number}", self.slug)).await?;
        let head = pull["head"]["sha"].as_str().unwrap_or_default().to_owned();
        let base = pull["base"]["ref"].as_str().unwrap_or_default().to_owned();
        anyhow::ensure!(
            !head.is_empty() && !base.is_empty(),
            "GitHub didn't say the pull request's head and base"
        );
        // A new head starts over: its commits made the approvals asked for stale.
        let mut track = self.track.clone();
        track.at_head(&head);
        let reply =
            crate::tracker::Api::graphql(&hub, HEAD_QUERY, head_variables(&self.slug, number))
                .await?;
        let data = crate::pulls::reviews::confirmed(reply)?;
        let green = parse_head(&data, &head)
            .0
            .and_then(|checks| checks_hold(&checks));
        let reviews = approvals::read_reviews(&hub, &self.slug, number).await?;
        let mut approved: Vec<String> = track.approved().to_vec();
        approved.extend(
            reviews
                .reviews
                .iter()
                .filter(|r| r.state == "APPROVED")
                .filter(|r| r.commit.as_deref().is_some_and(|c| same(c, &head)))
                .map(|r| r.login.clone()),
        );
        let mut members = BTreeMap::new();
        for path in &self.approvals.paths {
            for owner in &path.owners {
                let Some((org, team)) = owner.split_once('/') else {
                    continue;
                };
                let key = owner.to_ascii_lowercase();
                if !members.contains_key(&key)
                    && let Ok(logins) = approvals::team_members(&hub, org, team).await
                {
                    members.insert(key, logins);
                }
            }
        }
        let needs = needs_of(&self.approvals, &approved, &members);
        let (offering, skipped) = approvers_around(offering, kept_off);
        let candidates: Vec<ApproverCandidate> = offering.iter().map(|(_, c)| c.clone()).collect();
        // GitHub counts no approval by the author or the last pusher, nor a second one.
        let mut excluded: Vec<String> = [
            reviews.author.clone(),
            reviews.head_committer.clone(),
            self.approvals.last_push.as_ref().map(|p| p.pusher.clone()),
        ]
        .into_iter()
        .flatten()
        .collect();
        excluded.extend(self.approvals.approved.iter().cloned());
        excluded.extend(approved.iter().cloned());
        let choice = next_choice(
            &green,
            &needs,
            &candidates,
            self.approvers,
            &excluded,
            &self.workers,
            track.tried(),
        );
        let (need, candidate) = match choice {
            Choice::Ask { need, candidate } => (need, candidate),
            Choice::NotGreen(why) => {
                return Ok(Chosen {
                    head: Some(head),
                    asking: None,
                    why: Some(why),
                    skipped,
                });
            }
            Choice::Nobody => {
                return Ok(Chosen {
                    head: Some(head),
                    asking: None,
                    why: None,
                    skipped,
                });
            }
        };
        let id = offering
            .iter()
            .find(|(_, c)| c.name == candidate.name)
            .map(|(id, _)| *id)
            .expect("a candidate offered");
        let (paths, owners) = approvals::changed_paths_and_owners(&hub, &self.slug, number, &base)
            .await
            .unwrap_or_default();
        // GitHub shows the review as requested from its account.
        let reviewer = Reviewer::User(candidate.login.clone());
        if let Err(e) = approvals::request(&hub, &self.slug, number, &reviewer).await {
            eprintln!(
                "could not request {}'s review of {}: {e:#}",
                candidate.login, self.pull.url
            );
        }
        let ask = ApproveAsk {
            url: self.pull.url.clone(),
            host: self.host,
            repo: self.slug,
            number,
            base,
            head: head.clone(),
            paths,
            owners,
            what: need.what.clone(),
            work: self.work,
            signoffs: self.signoffs,
            run: self.run,
            deadline_ms: now_ms() + APPROVE_WAIT.as_millis() as u64,
        };
        Ok(Chosen {
            head: Some(head),
            asking: Some(Asking {
                id,
                need,
                candidate,
                ask: Box::new(ask),
            }),
            why: None,
            skipped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::approvals::{PathApproval, Watch};
    use crate::pulls::peer_approve::tests::names;

    fn candidate(name: &str, login: &str, mode: ApproveMode) -> ApproverCandidate {
        ApproverCandidate {
            name: name.into(),
            login: login.into(),
            mode,
            comment_only: false,
        }
    }

    /// A pull request whose `src/` code owners haven't approved.
    fn lacking() -> Approvals {
        Approvals {
            required: 1,
            decision: Some("REVIEW_REQUIRED".into()),
            paths: vec![PathApproval {
                pattern: "src/".into(),
                owners: names(&["ada-gh", "bob-gh"]),
                ..PathApproval::default()
            }],
            ..Approvals::default()
        }
    }

    /// A member that approves a work repository's pull requests isn't asked while its machine
    /// isn't company-managed, as its hello told (#2311), though it owns the code and comes first:
    /// the managed one is asked, and the card names the one left out, and why. Without a managed
    /// one, no peer is asked. A personal repository's pull request asks it as before.
    #[test]
    fn a_personal_member_approving_a_work_repository_isnt_asked() {
        use crate::device::Management;
        let (trust, ids) = crate::plan::testing::told_machines(&[
            ("ada", Management::Personal),
            ("bob", Management::Managed),
        ]);
        let offering = vec![
            (ids[0], candidate("ada", "ada-gh", ApproveMode::Auto)),
            (ids[1], candidate("bob", "bob-gh", ApproveMode::Auto)),
        ];
        let work = crate::work_guard::WorkAccounts::default();
        let asked = |host: &str, offering: Vec<(EndpointId, ApproverCandidate)>| {
            let (kept, skipped) = approvers_around(offering, |id| {
                crate::plan::managed::reviewer_refusal(&work, &trust, host, "acme/app", id)
            });
            let peers: Vec<ApproverCandidate> = kept.into_iter().map(|(_, c)| c).collect();
            let needs = needs_of(&lacking(), &[], &BTreeMap::new());
            let asked = match next_choice(
                &Ok(String::new()),
                &needs,
                &peers,
                Approvers::Auto,
                &[],
                &[],
                &[],
            ) {
                Choice::Ask { candidate, .. } => Some(candidate.name),
                _ => None,
            };
            let skipped: Vec<(String, String)> =
                skipped.into_iter().map(|(c, why)| (c.name, why)).collect();
            (asked, skipped)
        };
        let ada = vec![(
            "ada".to_owned(),
            "a personal machine; work repositories stay on managed machines".to_owned(),
        )];
        assert_eq!(
            asked("contoso.ghe.com", offering.clone()),
            (Some("bob".to_owned()), ada.clone())
        );
        assert_eq!(
            asked("contoso.ghe.com", offering[..1].to_vec()),
            (None, ada)
        );
        assert_eq!(
            asked("github.com", offering),
            (Some("ada".to_owned()), Vec::new())
        );
    }

    #[test]
    fn a_new_head_asks_again_once_green_after_stale_approvals() {
        let peers = [
            candidate("ada", "ada-gh", ApproveMode::Auto),
            candidate("bob", "bob-gh", ApproveMode::Auto),
        ];
        let choose = |track: &ApprovalTrack, green: Result<String, String>| {
            let needs = needs_of(&lacking(), track.approved(), &BTreeMap::new());
            next_choice(
                &green,
                &needs,
                &peers,
                Approvers::Auto,
                &[],
                &[],
                track.tried(),
            )
        };
        let green = || Ok("1 required check passed".to_owned());
        let mut track = ApprovalTrack::default();
        assert!(track.at_head("aaa111"));
        assert!(track.may_choose(now_ms()));
        track.choosing();
        assert!(!track.may_choose(now_ms()), "one peer at a time");
        let Choice::Ask { need, candidate } = choose(&track, green()) else {
            panic!("ada is asked");
        };
        assert_eq!(
            (need.what.as_str(), candidate.name.as_str()),
            ("src/", "ada")
        );
        // ada approves: nothing is left to ask on this head.
        assert!(track.answered("ada", "aaa111", Some("ada-gh")));
        assert_eq!(choose(&track, green()), Choice::Nobody);
        assert!(!track.at_head("AAA111"), "the same head");

        // New commits make ada's approval stale: the new head asks again, once it's green.
        assert!(track.at_head("bbb222"));
        assert!(track.approved().is_empty() && track.tried().is_empty());
        let pending = Err("test haven't finished".to_owned());
        assert_eq!(
            choose(&track, pending),
            Choice::NotGreen("test haven't finished".into())
        );
        track.idle_until(now_ms() + 60_000);
        assert!(!track.may_choose(now_ms()), "it looks again later");
        track.idle_until(0);
        let Choice::Ask { candidate, .. } = choose(&track, green()) else {
            panic!("asked again on the new head");
        };
        assert_eq!(candidate.name, "ada");
        // An answer for a head it moved on from changes nothing.
        track.choosing();
        assert!(!track.answered("ada", "aaa111", Some("ada-gh")));
        assert!(track.approved().is_empty() && track.may_choose(now_ms()));
    }

    #[test]
    fn after_a_decline_or_a_timeout_the_next_peer_is_asked() {
        let peers = [
            candidate("ada", "ada-gh", ApproveMode::Auto),
            candidate("bob", "bob-gh", ApproveMode::Ask),
            candidate("cy", "cy-gh", ApproveMode::Auto),
        ];
        let mut track = ApprovalTrack::default();
        track.at_head("aaa111");
        let choose = |track: &ApprovalTrack| {
            let needs = needs_of(&lacking(), track.approved(), &BTreeMap::new());
            match next_choice(
                &Ok(String::new()),
                &needs,
                &peers,
                Approvers::Auto,
                &[],
                &[],
                track.tried(),
            ) {
                Choice::Ask { need, candidate } => Some((need.what, candidate.name)),
                _ => None,
            }
        };
        let asks = |what: &str, peer: &str| Some((what.to_owned(), peer.to_owned()));
        // Code owners that approve automatically first, then those that ask their owners;
        // cy owns nothing under src/, so it isn't asked for it.
        assert_eq!(choose(&track), asks("src/", "ada"));
        // ada declines: bob is asked.
        track.choosing();
        assert!(track.answered("ada", "aaa111", None));
        assert_eq!(choose(&track), asks("src/", "bob"));
        // bob's owner doesn't answer in time: no one else can approve src/, and cy is asked
        // for the approval the base branch counts.
        track.choosing();
        assert!(track.answered("bob", "aaa111", None));
        assert_eq!(choose(&track), asks("approvals", "cy"));
        assert_eq!(track.tried(), names(&["ada", "bob"]));
        track.choosing();
        assert!(track.answered("cy", "aaa111", None));
        assert_eq!(choose(&track), None, "no peer is left to ask");
    }

    #[test]
    fn people_wait_for_peers_or_are_never_asked_with_approvers_none() {
        use ApproveMode::{Ask, Auto, Off};
        assert_eq!(people_ask(None, &[Auto]), PeopleAsk::AfterPeers);
        assert_eq!(people_ask(None, &[Off]), PeopleAsk::Now);
        assert_eq!(people_ask(None, &[]), PeopleAsk::Now);
        assert_eq!(people_ask(Some(Approvers::Ask), &[Auto]), PeopleAsk::Now);
        assert_eq!(
            people_ask(Some(Approvers::Ask), &[Ask]),
            PeopleAsk::AfterPeers
        );
        assert_eq!(people_ask(Some(Approvers::People), &[Auto]), PeopleAsk::Now);
        assert_eq!(people_ask(Some(Approvers::Nobody), &[]), PeopleAsk::Never);
        // approvers=people and approvers=none ask no peer.
        for approvers in [Approvers::People, Approvers::Nobody] {
            let peers = [candidate("ada", "ada-gh", Auto)];
            let needs = needs_of(&lacking(), &[], &BTreeMap::new());
            let choice = next_choice(&Ok(String::new()), &needs, &peers, approvers, &[], &[], &[]);
            assert_eq!(choice, Choice::Nobody);
        }

        let wait = APPROVE_WAIT.as_millis() as u64;
        let mut watch = Watch::new("aaa111", &[], 0);
        assert!(watch.people_now("aaa111", 0), "people are asked at once");
        watch.ask_people(PeopleAsk::AfterPeers);
        assert!(!watch.people_now("aaa111", 1_000));
        assert!(watch.people_now("aaa111", wait));
        // A new head gives the peers their turn again.
        assert!(!watch.people_now("bbb222", wait + 1));
        assert!(watch.people_now("bbb222", 2 * wait + 1));
        watch.ask_people(PeopleAsk::Never);
        assert!(!watch.people_now("bbb222", u64::MAX));
    }
}
