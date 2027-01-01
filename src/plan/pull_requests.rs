//! Pull request steps: the work each opens, where it runs, and who is asked to review and
//! approve it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Result, bail};
use iroh::EndpointId;

use super::away::peer_away;
use super::checking::unable;
use super::merges::boss_merges_on;
use super::placement::PausedSquad;
use super::round_moves::{RoundMember, can_take};
use super::{
    MAX_REVIEWERS, Plan, Recipients, RunContext, SquadStore, Step, StepState, Target, ancestors,
};
use crate::agent::{Agent, ApprovalSteps, Delivered, PeerInfo};
use crate::approval_messages::desk::{Desk, News, Said};
use crate::approval_messages::outbox::Over;
use crate::check_history::CheckHistory;
use crate::llm::Provider;
use crate::model_refusals::Refusal;
use crate::profile::Profile;
use crate::project::StepRepo;
use crate::protocol::Progress;
use crate::pulls::approval_need::ApprovalNeeded;
use crate::pulls::body::Section;
use crate::pulls::peer_approve::Approvers;
use crate::pulls::retry::PullRef;
use crate::repo_account::RepoRef;
use crate::repo_lessons::full_commit;
use crate::signoff::FinishedSteps;
use crate::trust::TrustStore;
use crate::workiq::notice::clean;

/// What a plan's pull request steps tell the boss's desk of the approval each waits for
/// (#4783), which asks for it in Teams when the repository's setting is on. A step with
/// `tell=off` tells nothing.
#[derive(Default)]
pub(super) struct ApprovalNews {
    steps: HashMap<String, Followed>,
}

/// The open pull request a step told of last.
struct Followed {
    desk: Arc<Desk>,
    repo: RepoRef,
    number: u64,
    branch: Option<String>,
    by: String,
}

impl Followed {
    fn tell(&self, said: Said) {
        self.desk.tell(News {
            repo: self.repo.clone(),
            number: self.number,
            branch: self.branch.clone(),
            by: self.by.clone(),
            said,
        });
    }
}

/// How a step is named to the desk, among all the plans of its boss.
fn named_step(run: &str, step: &Step) -> String {
    format!("{run}/{}", step.id)
}

/// Whether no message may ever ask for the approval of `step`'s pull request, as its plan says,
/// whatever its worker reports.
fn never_told(step: &Step) -> bool {
    !step.pr || step.tell_off || step.approvers == Some(Approvers::Nobody)
}

impl ApprovalNews {
    /// Takes in what `peer` reports of `step`'s pull request, which it opens from `branch`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn observe(
        &mut self,
        agent: &Agent,
        ctx: &RunContext,
        plan: &Plan,
        peer: &str,
        step: &Step,
        branch: Option<&str>,
        progress: &Progress,
    ) {
        let Some(profile) = ctx.owner_profile.as_ref() else {
            return;
        };
        if never_told(step) {
            return;
        }
        let peers = agent.peers();
        Desk::of(profile).sees(peers.clone());
        let peer = peers.into_iter().find(|known| known.name == peer);
        let share = step.share.as_deref();
        // One the boss watches alone has no peer: its repository is the one its run recorded.
        let alone = (ctx.resume.pulls.get(&step.id)).filter(|pull| pull.on_boss);
        let linked = match alone {
            Some(pull) => {
                (pull.repository().ok()).map(|repo| (repo.host.as_str(), repo.slug.as_str()))
            }
            None => peer.as_ref().and_then(|peer| {
                let mut folders = peer.shares.iter();
                let folder = folders.find(|f| Some(f.name.as_str()) == share)?;
                folder.repo_parts()
            }),
        };
        let linked = linked.map(|(host, slug)| RepoRef {
            host: host.to_ascii_lowercase(),
            slug: slug.to_owned(),
        });
        let boss_merges = || {
            peer.as_ref()
                .is_some_and(|peer| boss_merges_on(profile, ctx, plan, step, peer, share))
        };
        let run = ctx.run_id.as_deref().unwrap_or("a plan");
        self.take(
            profile,
            run,
            plan,
            step,
            linked,
            branch,
            progress,
            boss_merges,
        );
    }

    /// Takes in `progress` of `step`, whose folder is linked to `linked` and whose pull request
    /// is from `branch`, if its peer says so now. The boss works out itself who merges
    /// (`boss_merges`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn take(
        &mut self,
        profile: &Profile,
        run: &str,
        plan: &Plan,
        step: &Step,
        linked: Option<RepoRef>,
        branch: Option<&str>,
        progress: &Progress,
        boss_merges: impl FnOnce() -> bool,
    ) {
        if never_told(step) {
            return;
        }
        let known = self.steps.get(&step.id);
        if peer_away(progress) {
            if let Some(known) = known {
                known.tell(Said::Away);
            }
            return;
        }
        let Some(pull) = &progress.pull else {
            return;
        };
        let Some(repo) = linked.or_else(|| known.map(|known| known.repo.clone())) else {
            return;
        };
        if known.is_none_or(|known| known.number != pull.number || known.repo != repo) {
            let followed = Followed {
                desk: Desk::of(profile),
                repo: repo.clone(),
                number: pull.number,
                branch: branch.map(str::to_owned),
                by: named_step(run, step),
            };
            if let Some(before) = self.steps.insert(step.id.clone(), followed) {
                before.tell(Said::Ended(None));
            }
        }
        let said = if progress.approval_unreported() {
            Said::Unreported
        } else {
            let report = progress.approval.as_deref();
            let needed = report.and_then(|report| report.needed.as_ref());
            let unread = report.and_then(|report| report.unread.as_ref());
            match (needed, unread) {
                (Some(needed), _) => {
                    let named = PullRef {
                        number: needed.number,
                        url: needed.url.clone(),
                    };
                    let own = |pull: &PullRef| pull.in_repo(&repo.host, &repo.slug);
                    // A worker's link is asked for only when it is this pull request's.
                    if named.number != pull.number || !own(&named) || !own(pull) {
                        Said::Unread(format!(
                            "its worker linked to something other than pull request #{} of {repo}",
                            pull.number
                        ))
                    } else if !full_commit(&needed.head) {
                        Said::Unread("its worker didn't say which commit needs it".to_owned())
                    } else {
                        Said::Needed {
                            needed: Box::new(ApprovalNeeded {
                                boss_merges: boss_merges(),
                                ..needed.clone().bounded()
                            }),
                            builds_on: self.builds_on(plan, step),
                            holds: held_by(run, plan, step),
                        }
                    }
                }
                (None, Some(why)) => Said::Unread(clean(why)),
                (None, None) => Said::NotNeeded {
                    approved: report.is_some_and(|report| report.approved)
                        || progress.approvals.as_ref().is_some_and(|a| a.given()),
                },
            }
        };
        self.steps[&step.id].tell(said);
    }

    /// The open pull request of another step in the same folder that `step`'s branch has the
    /// work of: the nearest, as that one waits for those before it.
    fn builds_on(&self, plan: &Plan, step: &Step) -> Option<u64> {
        let on = |pr: &Step, below: &Step| {
            let below = pr_branch_sources(plan, below);
            pr_branch_sources(plan, pr)
                .iter()
                .any(|source| below.iter().any(|below| applies(plan, source, &below.id)))
        };
        let below: Vec<&Step> = (plan.steps.iter())
            .filter(|other| {
                other.id != step.id
                    && self.steps.contains_key(&other.id)
                    && same_pr_folder(step, other)
                    && on(step, other)
            })
            .collect();
        let nearest = below
            .iter()
            .find(|candidate| !below.iter().any(|other| on(other, candidate)))?;
        self.steps.get(&nearest.id).map(|followed| followed.number)
    }

    /// The step ended with `result`, or goes on elsewhere (none): what waits of its pull
    /// request is dropped.
    pub(super) fn ended(&mut self, step: &str, result: Option<&Result<Delivered>>) {
        const CLOSED: &str = "was closed without being merged";
        let Some(followed) = self.steps.remove(step) else {
            return;
        };
        followed.tell(Said::Ended(match result {
            Some(Ok(delivered)) if delivered.ok => Some(Over::Merged),
            Some(Ok(delivered)) if delivered.output.contains(CLOSED) => Some(Over::Closed),
            Some(Err(error)) if format!("{error:#}").contains(CLOSED) => Some(Over::Closed),
            _ => None,
        }));
    }

    /// The run ended.
    pub(super) fn finish(&mut self) {
        for (_, followed) in self.steps.drain() {
            followed.tell(Said::Ended(None));
        }
    }
}

/// A run that is dropped before it ended follows its pull requests no longer either.
impl Drop for ApprovalNews {
    fn drop(&mut self) {
        self.finish();
    }
}

/// The other pull request steps of `plan` that wait for `step`, as the desk names them.
fn held_by(run: &str, plan: &Plan, step: &Step) -> Vec<String> {
    (plan.steps.iter())
        .filter(|later| later.pr && ancestors(plan, &later.id).contains(&step.id))
        .map(|later| named_step(run, later))
        .collect()
}

/// Earlier results and the work the approval was asked about, in plan order.
pub(super) fn signoff_steps(
    plan: &Plan,
    earlier: &std::collections::BTreeSet<String>,
    states: &BTreeMap<String, StepState>,
) -> ApprovalSteps {
    plan.steps
        .iter()
        .filter(|s| earlier.contains(&s.id))
        .filter_map(|s| match &states[&s.id] {
            state @ StepState::Done { .. } => Some((s.id.clone(), state.clone())),
            _ => None,
        })
        .collect()
}

/// Keeps `finished` to the steps of `plan` that are done in `states`.
pub(super) fn note_finished(
    finished: &FinishedSteps,
    plan: &Plan,
    states: &BTreeMap<String, StepState>,
) {
    let done = || {
        (plan.steps.iter()).filter_map(|step| match states.get(&step.id) {
            Some(state @ StepState::Done { .. }) => Some((&step.id, state)),
            _ => None,
        })
    };
    let mut finished = finished.lock().unwrap();
    if !done()
        .map(|(id, _)| id)
        .eq(finished.iter().map(|(id, _)| id))
    {
        *finished = done()
            .map(|(id, state)| (id.clone(), state.clone()))
            .collect();
    }
}

/// Whether sign-off `step` is one the boss's model may answer when the owner's profile
/// delegates theirs: `approve @me`, unless the step or its plan keeps it for the owner, or it
/// signs off Microsoft 365 changes. `earlier` is the steps before it (see [`ancestors`]).
pub(crate) fn delegable(
    plan: &Plan,
    step: &Step,
    earlier: &std::collections::BTreeSet<String>,
) -> bool {
    !plan.delegate_off
        && !step.delegate_off
        && step.approve
        && matches!(&step.target, Target::Peer(name) if name == "me")
        && !plan.steps.iter().any(|maker| {
            let signoff = &step.id;
            maker.applies_changes().is_some_and(|proposer| {
                earlier.contains(&maker.id)
                    || (earlier.contains(proposer) && ancestors(plan, &maker.id).contains(signoff))
            })
        })
}

/// Keeps the review criteria for every eligible sign-off, even when delegation is
/// off: the boss can take it up later while the same approval request is open. `sent_back`
/// is what earlier sign-offs of the step were sent back for (see
/// [`crate::signoff::Review::sent_back`]), and `finished` the run's finished steps (see
/// [`note_finished`]).
pub(super) fn delegated_review(
    plan: &Plan,
    step: &Step,
    earlier: &std::collections::BTreeSet<String>,
    ctx: &RunContext,
    sent_back: &[String],
    finished: &FinishedSteps,
) -> Option<crate::signoff::Review> {
    let profile = ctx.owner_profile.as_ref()?;
    if !delegable(plan, step, earlier) {
        return None;
    }
    let origin = match &ctx.run_id {
        Some(run) => format!("Delegated sign-off {} of run {run}", step.id),
        None => format!("Delegated sign-off {}", step.id),
    };
    let pull_request_ci = plan
        .steps
        .iter()
        .any(|pr| pr.pr && ancestors(plan, &pr.id).contains(&step.id));
    Some(crate::signoff::Review {
        profile: profile.clone(),
        plan: plan.clone(),
        step: step.clone(),
        finished: finished.clone(),
        release_bump: ctx
            .release_bump
            .as_ref()
            .filter(|bump| ctx.chain.is_empty() && bump.signoff == step.id)
            .cloned(),
        origin,
        criteria: step.own_text().to_owned(),
        interrupted: false,
        pull_request_ci,
        sent_back: sent_back.to_vec(),
        earlier: plan
            .steps
            .iter()
            .filter(|s| earlier.contains(&s.id))
            .map(|s| crate::signoff::ReviewStep {
                id: s.id.clone(),
                description: s.own_text().to_owned(),
                checks: s.runs_model().then(|| s.checks.clone()),
            })
            .collect(),
    })
}

/// A squad's member may be the peer that holds this folder.
pub(super) fn same_pr_folder(left: &Step, right: &Step) -> bool {
    left.share == right.share
        && (left.target == right.target
            || matches!(left.target, Target::Squad(_))
            || matches!(right.target, Target::Squad(_)))
}

/// Where a run's checks that a folder's pull request CI also runs go: as the plan's
/// `checks:` says, else as its owner's profile does for `folder` (its own setting, else
/// `proofkin plan checks`), else on the worker.
pub(super) fn plan_checks(
    plan: &Plan,
    ctx: &RunContext,
    folder: Option<&str>,
) -> crate::profile::PlanChecks {
    plan.checks.unwrap_or_else(|| {
        ctx.owner_profile
            .as_ref()
            .and_then(|profile| profile.reload().ok())
            .map(|profile| profile.config.plan_checks_in(folder))
            .unwrap_or_default()
    })
}

/// The checks of `step`, whose work goes to a pull request, that the boss leaves to that
/// pull request's CI in `mode`: those `peer`'s folder says its pull requests' CI also runs,
/// where the mode (for `auto`, the checks' recorded times) puts them (see
/// [`crate::check_history::place`]).
pub(super) fn left_to_ci(
    mode: crate::profile::PlanChecks,
    peer: &PeerInfo,
    step: &Step,
    history: &CheckHistory,
) -> Vec<String> {
    let Some(folder) = step.share.as_deref() else {
        return Vec::new();
    };
    let Some(share) = peer.shares.iter().find(|s| s.name == folder) else {
        return Vec::new();
    };
    step.checks
        .iter()
        .filter(|name| share.ci_checks.contains(name))
        .filter(|name| {
            history.place(mode, &peer.name, folder, name).0 == crate::check_history::Place::Ci
        })
        .cloned()
        .collect()
}

pub(super) fn previous_prs<'a>(
    plan: &'a Plan,
    pr: &Step,
    before: &std::collections::BTreeSet<String>,
) -> impl Iterator<Item = &'a Step> {
    plan.steps
        .iter()
        .filter(move |s| s.pr && before.contains(&s.id) && same_pr_folder(s, pr))
}

/// The model work this pull request waits for in its folder, minus work already covered
/// by an earlier pull request it waits for in that folder, and a diagnosis whose result a later
/// step of that work takes (#2615, see [`diagnosis`]).
pub(crate) fn pr_sources<'a>(plan: &'a Plan, pr: &Step) -> Vec<&'a Step> {
    let before = ancestors(plan, &pr.id);
    let covered: Vec<_> = previous_prs(plan, pr, &before)
        .map(|earlier| (earlier, ancestors(plan, &earlier.id)))
        .collect();
    let sources: Vec<&Step> = plan
        .steps
        .iter()
        .filter(|s| before.contains(&s.id) && s.runs_model() && same_pr_folder(s, pr))
        .filter(|s| {
            !covered
                .iter()
                .any(|(earlier, work)| work.contains(&s.id) && same_pr_folder(s, earlier))
        })
        .collect();
    sources
        .iter()
        .copied()
        .filter(|s| !diagnosis(plan, s, &sources))
        .collect()
}

/// Whether pull request step `pr` must sign its merged head's checks because some of the
/// work it ships, as its sources' signed records in `states` say, left checks to its CI or
/// deferred to it a check that fails without the change too (#2853). The worker sees only
/// the record of the step whose branch it opens, so the boss asks for the others: a review
/// step whose check fails without the change and that commits nothing still needs that CI
/// to prove its claims.
pub(super) fn sources_rely_on_ci(
    plan: &Plan,
    pr: &Step,
    states: &BTreeMap<String, StepState>,
) -> bool {
    pr_sources(plan, pr).iter().any(|s| {
        matches!(
            states.get(&s.id),
            Some(StepState::Done { evidence: Some(e), .. })
                if crate::pulls::signs_merged_checks(e, false)
        )
    })
}

/// Whether `step`, among a pull request's `sources`, is a diagnosis (#2615): it only reports
/// (see [`super::reports_only`]), no step applies its work, and another of `sources` runs after
/// it, taking its result and making the work. It commits nothing for the pull request, so its
/// branch is never the one opened. A plan with such a step used to fail its check, the
/// diagnosis's branch apart from the work's, so this changes no plan that passed it.
fn diagnosis(plan: &Plan, step: &Step, sources: &[&Step]) -> bool {
    super::reports_only(step)
        && !plan.steps.iter().any(|s| s.apply.contains(&step.id))
        && sources
            .iter()
            .any(|s| s.id != step.id && ancestors(plan, &s.id).contains(&step.id))
}

/// Whether the work of `step` starts from that of step `id`: its `apply=` steps, theirs and so
/// on reach it (all of them, for a fan-in that applies several, #2309).
pub(crate) fn applies(plan: &Plan, step: &Step, id: &str) -> bool {
    let mut seen = HashSet::new();
    let mut todo: Vec<&str> = step.apply.iter().map(String::as_str).collect();
    while let Some(applied) = todo.pop() {
        if applied == id {
            return true;
        }
        if !seen.insert(applied) {
            continue;
        }
        if let Some(earlier) = plan.steps.iter().find(|s| s.id == applied) {
            todo.extend(earlier.apply.iter().map(String::as_str));
        }
    }
    false
}

/// Those of `steps` whose work none of the others starts from: one means its branch has
/// the work of all of them (they are on its `apply=` chain, or a fan-in's chains).
pub(super) fn chain_ends<'a>(plan: &Plan, steps: &[&'a Step]) -> Vec<&'a Step> {
    steps
        .iter()
        .copied()
        .filter(|s| {
            !steps
                .iter()
                .any(|other| other.id != s.id && applies(plan, other, &s.id))
        })
        .collect()
}

/// The candidate steps whose branch a pull request step opens.
pub(crate) fn pr_branch_sources<'a>(plan: &'a Plan, pr: &Step) -> Vec<&'a Step> {
    chain_ends(plan, &pr_sources(plan, pr))
}

/// A squad's pull request needs the peer that made its signed branch. Route the
/// step making the branch to a member that can also take the pull request. One pinned to a
/// peer makes it there, or on a member of the squad it goes to while that peer is away
/// (#2063).
pub(super) struct PullRequestRoutes<'a> {
    squads: &'a SquadStore,
    sources: Vec<(&'a Step, &'a Step)>,
    /// The squad each step making a branch that is pinned to a peer goes to while its peer is
    /// away, by step: its `or #squad`, else the one it follows (#1943).
    away: HashMap<String, String>,
}

impl<'a> PullRequestRoutes<'a> {
    pub(super) fn new(plan: &'a Plan, squads: &'a SquadStore) -> Self {
        let sources: Vec<(&Step, &Step)> = plan
            .steps
            .iter()
            .filter(|step| step.pr && matches!(step.target, Target::Squad(_)))
            .filter_map(|pr| match pr_branch_sources(plan, pr).as_slice() {
                [source] => Some((pr, *source)),
                _ => None,
            })
            .collect();
        // Where a run moves each (see [`super::away::fallbacks`]). Its pull request step runs on
        // a squad in its folder, so the squad a step making a branch follows is one the plan's
        // steps use there, never its folder's plan conventions' squad: those aren't needed.
        let follows = super::away::fallbacks(plan, |_| None);
        let away = sources
            .iter()
            .filter_map(|(_, source)| {
                let fallback = source.fallback.as_ref().or(follows.get(&source.id))?;
                Some((source.id.clone(), fallback.squad.clone()))
            })
            .collect();
        Self {
            squads,
            sources,
            away,
        }
    }

    /// Whether `peer` may run `step`: it is the peer the step is pinned to, or a member of its
    /// squad, or of the squad a step making a branch goes to while its peer is away.
    pub(super) fn includes(&self, step: &Step, peer: &PeerInfo) -> bool {
        self.includes_name(step, &peer.name)
    }

    /// [`Self::includes`] for the peer named `peer`, connected or not.
    fn includes_name(&self, step: &Step, peer: &str) -> bool {
        let member = |squad: &str| {
            self.squads.is_any(squad)
                || self
                    .squads
                    .get(squad)
                    .is_some_and(|squad| squad.members.iter().any(|member| member == peer))
        };
        match &step.target {
            Target::Peer(name) => {
                name == peer || self.away.get(&step.id).is_some_and(|squad| member(squad))
            }
            Target::Squad(name) => member(name),
            Target::Workiq => false,
        }
    }

    /// The allowlisted peer in `trust`, not among the connected `peers`, that could both make
    /// the branch and open its pull request once it connects, for squad step `step` that no
    /// connected member can take. Only when the branch is what stands in the way: the branch is
    /// pinned to that peer, or a connected member could do `step` but for its branch (`able`).
    pub(super) fn offline_holder<'t>(
        &self,
        step: &Step,
        trust: &'t TrustStore,
        peers: &[PeerInfo],
        able: bool,
    ) -> Option<&'t str> {
        if !matches!(step.target, Target::Squad(_)) {
            return None;
        }
        let pairs: Vec<_> = self
            .sources
            .iter()
            .filter(|(pr, source)| pr.id == step.id || source.id == step.id)
            .collect();
        if pairs.is_empty() {
            return None;
        }
        trust
            .peers
            .iter()
            .map(|peer| peer.name.as_str())
            .filter(|name| !peers.iter().any(|peer| peer.name == *name))
            .find(|name| {
                pairs.iter().all(|(pr, source)| {
                    let pinned = matches!(&source.target, Target::Peer(peer) if peer == name);
                    (able || pinned)
                        && self.includes_name(pr, name)
                        && self.includes_name(source, name)
                })
            })
    }

    pub(super) fn refusal(
        &self,
        step: &Step,
        peer: &PeerInfo,
        states: Option<&BTreeMap<String, StepState>>,
    ) -> Option<String> {
        for &(pr, source) in &self.sources {
            if pr.id == step.id {
                if let Some(states) = states {
                    if pr_commit(states.get(&source.id), &peer.name).is_none() {
                        return Some(format!(
                            "{} has no committed branch from step {}",
                            peer.name, source.id
                        ));
                    }
                } else if !self.includes(source, peer) || unable(source, peer).is_some() {
                    return Some(format!(
                        "{} can't make the branch in step {}",
                        peer.name, source.id
                    ));
                }
            } else if source.id == step.id
                && (matches!(step.target, Target::Squad(_))
                    || (states.is_none() && self.away.contains_key(&source.id)))
            {
                // One pinned to a peer runs there while that peer is connected: as its pull
                // request step counts the members of the squad it goes to while that peer is
                // away (see [`Self::includes`]), the plan check refuses the peer itself when it
                // can't take the pull request (#2063). A run sends it to its peer as before.
                if !self.includes(pr, peer) {
                    return Some(format!(
                        "{} isn't in {} for pull request step {}",
                        peer.name, pr.target, pr.id
                    ));
                }
                if let Some(why) = unable(pr, peer) {
                    return Some(format!("for pull request step {} ({why})", pr.id));
                }
            }
        }
        None
    }

    /// The member that committed the work pull request step `step` opens its pull request
    /// from, as `states` says.
    fn holder<'s>(&self, step: &Step, states: &'s BTreeMap<String, StepState>) -> Option<&'s str> {
        let (_, source) = self.sources.iter().find(|(pr, _)| pr.id == step.id)?;
        let state = states.get(&source.id);
        let Some(StepState::Done { peer, .. }) = state else {
            return None;
        };
        pr_commit(state, peer).map(|_| peer.as_str())
    }
}

/// The member that holds the branch of pull request step `step`, which takes the step even
/// while it drains to upgrade (#1249): the one whose open pull request it follows again
/// (`pull`), else the one that committed the work it opens one from.
pub(super) fn branch_holder<'a>(
    routes: &PullRequestRoutes,
    pull: Option<&'a crate::resume::ContinuedPull>,
    step: &Step,
    states: &'a BTreeMap<String, StepState>,
) -> Option<&'a str> {
    if !step.pr {
        return None;
    }
    match pull {
        Some(pull) => Some(&pull.request.from),
        None => routes.holder(step, states),
    }
}

/// The member that holds the committed branch pull request step `step` opens its pull request
/// from, and the step that made it, as `states` says (#2111): the one step whose branch has
/// all of its work, done there with a commit.
pub(super) fn committed_branch<'p, 's>(
    plan: &'p Plan,
    step: &Step,
    states: &'s BTreeMap<String, StepState>,
) -> Option<(&'s str, &'p str)> {
    let sources = pr_branch_sources(plan, step);
    let [source] = sources.as_slice() else {
        return None;
    };
    let state = states.get(&source.id);
    let Some(StepState::Done { peer, .. }) = state else {
        return None;
    };
    pr_commit(state, peer).map(|_| (peer.as_str(), source.id.as_str()))
}

/// The provider that runs the rounds of pull request step `step`, which goes on with `pull`, on
/// a member that serves it: that of the work it carries.
pub(super) fn round_provider(pull: &crate::resume::ContinuedPull, step: &Step) -> Provider {
    pull.request.signed.provider.unwrap_or(step.provider)
}

/// Pull request step `step` with the provider its rounds run on, for placement to judge what they
/// need where it goes (#4895): that of the work `pull` carries, else of the work it opens its pull
/// request from, as `states` says once that is done. Another step stays as it is.
pub(crate) fn with_round_provider<'a>(
    plan: &Plan,
    pull: Option<&crate::resume::ContinuedPull>,
    step: &'a Step,
    states: &BTreeMap<String, StepState>,
) -> Cow<'a, Step> {
    if !step.pr {
        return Cow::Borrowed(step);
    }
    let provider = match pull {
        Some(pull) => round_provider(pull, step),
        None => match pr_branch_sources(plan, step).as_slice() {
            [source] => match states.get(&source.id) {
                Some(StepState::Done {
                    evidence: Some(evidence),
                    ..
                }) => evidence.provider.unwrap_or(source.provider),
                _ => source.provider,
            },
            _ => step.provider,
        },
    };
    Cow::Owned(Step {
        provider,
        ..step.clone()
    })
}

/// The failed sign-in on `member` that would stop a round there (#4476), `provider` running it
/// where it is served, else the first one `member` serves.
pub(super) fn round_signed_out(provider: Provider, member: &PeerInfo) -> Option<&Refusal> {
    let runs = crate::pulls::rounds_run_on(Some(provider), &member.capabilities)?;
    member.refusals.iter().find(|refusal| refusal.stops(runs))
}

/// The members pull request step `step`, whose round moved to `member` for a failed sign-in,
/// goes to none of as it is placed (#4476), whether to `member` or to another member of its
/// squad: those online among `peers` whose sign-in would fail it again. None for a step not
/// moved so, or while no other member can take `pull` over: it then goes back where its round's
/// work is, and waits there.
pub(super) fn signed_out_members(
    member: &RoundMember,
    step: &Step,
    pull: &crate::resume::ContinuedPull,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<String> {
    if member.sign_in.is_none() {
        return Vec::new();
    }
    let provider = round_provider(pull, step);
    let online = squads.online(&member.squad, peers).unwrap_or_default();
    let (failed, signed_in): (Vec<&PeerInfo>, Vec<&PeerInfo>) = online
        .into_iter()
        .partition(|peer| round_signed_out(provider, peer).is_some());
    if !signed_in
        .iter()
        .any(|peer| can_take(step, peer) && pull.accepts_peer(step, peer))
    {
        return Vec::new();
    }
    failed.into_iter().map(|peer| peer.name.clone()).collect()
}

/// The wait of pull request step `step` while nobody can take `pull` over but members online
/// among `peers` whose release would drop what its round had changed (#4476): it goes to none of
/// them, and waits here for another, or for one of them to upgrade.
pub(super) fn changes_wait(
    pull: &crate::resume::ContinuedPull,
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Option<PausedSquad> {
    let members: Vec<&PeerInfo> = match &step.target {
        Target::Peer(name) => peers.iter().filter(|peer| &peer.name == name).collect(),
        Target::Squad(squad) => squads.online(squad, peers)?,
        Target::Workiq => return None,
    };
    let why: Vec<String> = members
        .into_iter()
        .filter(|peer| can_take(step, peer))
        .filter_map(|peer| pull.drops_changes(peer))
        .collect();
    (!why.is_empty()).then(|| PausedSquad(format!("waiting: {}", why.join("; "))))
}

/// The branch pull request step `step` follows, as `states` says (#2205): that of the open pull
/// request it takes over (`pull`), else that of the committed work it opens one from. A member
/// counts the step's rounds once on that branch only.
pub(super) fn pr_branch<'a>(
    plan: &Plan,
    pull: Option<&'a crate::resume::ContinuedPull>,
    step: &Step,
    states: &'a BTreeMap<String, StepState>,
) -> Option<&'a str> {
    if !step.pr {
        return None;
    }
    let git = match pull {
        Some(pull) => pull.request.signed.git.as_ref(),
        None => {
            let (peer, source) = committed_branch(plan, step, states)?;
            pr_commit(states.get(source), peer)
        }
    };
    git.map(|git| git.branch.as_str())
}

pub(super) fn pr_commit<'a>(
    state: Option<&'a StepState>,
    peer: &str,
) -> Option<&'a crate::evidence::GitCommit> {
    match state? {
        StepState::Done {
            peer: by,
            evidence: Some(evidence),
            ..
        } if by == peer => evidence.git.as_ref().filter(|git| git.commit.is_some()),
        _ => None,
    }
}

/// What pull request step `step` asks its peer for: to open it from the branch of the work
/// before it in its folder there (that of the step whose branch has all of it), titled
/// with the step's own words, else that step's.
/// Use the step as defined in `plan` to find its sources, and `peer` to find their commits.
pub(crate) fn pr_ask(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    peer: &str,
) -> Result<crate::pulls::PullRequestAsk> {
    let folder = step.share.as_deref().unwrap_or_default();
    let made: Vec<(&Step, &crate::evidence::GitCommit)> = pr_sources(plan, step)
        .into_iter()
        .filter_map(|s| pr_commit(states.get(&s.id), peer).map(|git| (s, git)))
        .collect();
    let steps: Vec<&Step> = made.iter().map(|(s, _)| *s).collect();
    let ends = chain_ends(plan, &steps);
    let tip = match ends.as_slice() {
        [] => bail!(
            "no step before it committed work to '{folder}' on {peer}: there is nothing to open a pull request with"
        ),
        [tip] => *tip,
        many => bail!(
            "steps {} committed to '{folder}' on {peer} on separate branches: a step has others' work only with apply=, as one that applies all of theirs (apply={})",
            many.iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(" and "),
            many.iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(",")
        ),
    };
    let git = made
        .iter()
        .find(|(s, _)| s.id == tip.id)
        .map(|(_, g)| *g)
        .expect("a step with a commit");
    // Without words of its own, the title is that of the step that started the work (a
    // fan-in's starts from the first step it applies).
    let first = std::iter::successors(Some(tip), |s| {
        s.apply
            .first()
            .and_then(|a| plan.steps.iter().find(|x| &x.id == a))
    })
    .take(plan.steps.len())
    .last()
    .unwrap_or(tip);
    let words = if step.own_text().trim().is_empty() {
        first.own_text()
    } else {
        step.own_text()
    };
    // The sign-offs before it, as their approvers signed them: the pull request lists them.
    let before = ancestors(plan, &step.id);
    let signoffs = plan
        .steps
        .iter()
        .filter(|s| s.approve && before.contains(&s.id))
        .filter_map(|s| match &states[&s.id] {
            StepState::Done {
                output,
                evidence: Some(evidence),
                verified: true,
                ..
            } if evidence.kind == crate::evidence::EvidenceKind::Approval
                && evidence.approved == Some(true) =>
            {
                Some(crate::pulls::SignOff {
                    step: s.id.clone(),
                    output: output.clone(),
                    evidence: evidence.clone(),
                })
            }
            _ => None,
        })
        .collect();
    Ok(crate::pulls::PullRequestAsk {
        branch: git.branch.clone(),
        commit: git.commit.clone().unwrap_or_default(),
        title: crate::llm::title_of(words),
        signoffs,
        reviewers: Vec::new(),
        update_off: step.update_off,
        comments_off: step.comments_off,
        ci_off: step.ci_off,
        ci_cancel_off: false,
        draft: step.draft,
        labels: step.labels.clone(),
        retry_profile: None,
        takeover: None,
        boss_merges: false,
        people: crate::pulls::approvals::PeopleAsk::Now,
        requester_github: None,
        copilot_review: false,
        work_item: None,
        // Named in its description; the boss closes those still open once it merges (#2529).
        supersedes: plan.supersedes.iter().map(ToString::to_string).collect(),
        lessons: None,
        // The run sets it: it knows the pull request's repository ([`pr_description`]).
        description: None,
    })
}

/// A step a model ran, its state, and the description it wrote.
type Ran<'a> = (&'a Step, &'a StepState, Option<Section>);

/// Those of `steps` that none of them comes after.
fn last<'a>(plan: &Plan, steps: &[Ran<'a>]) -> Vec<Ran<'a>> {
    let earlier: HashSet<String> =
        (steps.iter().flat_map(|(s, ..)| ancestors(plan, &s.id))).collect();
    (steps
        .iter()
        .filter(|(s, ..)| !earlier.contains(&s.id))
        .cloned())
    .collect()
}

/// The description of pull request step `step`'s pull request that the last step a model ran
/// before it in `repo`, the pull request's repository, wrote (see
/// [`crate::pulls::body::written`]), if it wrote one; of several last ones, side by side, the
/// last in the plan that did, and an empty one only when no other is there. A step that worked
/// in another repository (see [`StepState::repo`]), or in one that isn't known, may have written
/// about code this pull request's readers can't see, so its description doesn't count. An error
/// says why the description stays off the pull request: it may hold Microsoft 365 content, or a
/// step whose repository isn't known is the last one, and may have made an earlier one's untrue.
pub(super) fn pr_description(
    plan: &Plan,
    step: &Step,
    states: &BTreeMap<String, StepState>,
    repo: Option<&StepRepo>,
) -> Result<Option<Section>, String> {
    let Some(repo) = repo else {
        return Ok(None);
    };
    let before = ancestors(plan, &step.id);
    let (mut known, mut ran) = (Vec::new(), Vec::new());
    for s in &plan.steps {
        // One with no folder worked in no repository.
        if !before.contains(&s.id) || !(s.runs_model() || s.team.is_some()) || s.share.is_none() {
            continue;
        }
        let Some(state @ StepState::Done { output, .. }) = states.get(&s.id) else {
            continue;
        };
        let its = state.repo();
        if its.is_some_and(|its| !its.same(repo)) {
            continue;
        }
        let step = (s, state, crate::pulls::body::written(output));
        if its.is_some() {
            known.push(step.clone());
        }
        ran.push(step);
    }
    let filled = |(_, _, wrote): &&Ran| wrote.as_ref().is_some_and(|w| !w.text.is_empty());
    let (unknown, ends): (Vec<Ran>, Vec<Ran>) =
        (last(plan, &ran).into_iter()).partition(|(_, state, _)| state.repo().is_none());
    let wrote = (ends.iter().rev().find(filled))
        .or_else(|| ends.iter().rev().find(|(_, _, wrote)| wrote.is_some()));
    if !wrote.is_some_and(|wrote| filled(&wrote))
        && let Some((by, ..)) = (unknown.iter().rev().find(filled)).or(unknown.last())
        && (unknown.iter().chain(&last(plan, &known))).any(|ran| filled(&ran))
    {
        return Err(format!(
            "its pull request won't have a description its plan wrote: it isn't known which \
             repository step {} worked in, so its description may be about other code, and an \
             earlier step's may no longer be true",
            by.id
        ));
    }
    let Some((writer, state, Some(section))) = wrote.cloned() else {
        return Ok(None);
    };
    if section.text.is_empty() {
        return Ok(Some(section));
    }
    let held: HashSet<String> = states
        .iter()
        .filter(|(_, state)| super::m365::result_labels(state).is_some())
        .map(|(id, _)| id.clone())
        .collect();
    if crate::tracker::holds_m365(plan, writer, state, &held) {
        return Err(format!(
            "its pull request won't have the description step {} wrote: it may hold Microsoft \
             365 content",
            writer.id
        ));
    }
    Ok(Some(section))
}

/// The reviewers a pull request asks (see [`Step::reviewers`]): GitHub accounts and Azure
/// DevOps users (see [`crate::pulls::azure_reviewer`]) `names` says, else the GitHub accounts
/// of the people whose sign-offs it carries (`signoffs`), as this
/// agent (`own`) knows them and its peers proved them (see [`Recipients::peer_login`]). A
/// name without a known account is left out; the plan check warned about it.
pub(super) fn reviewers_for(
    names: Option<&[String]>,
    signoffs: &[crate::pulls::SignOff],
    own: &EndpointId,
    recipients: &Recipients,
) -> Vec<String> {
    let account_of = |id: &EndpointId| {
        if id == own {
            recipients.github.clone()
        } else {
            recipients.peer_login(id)
        }
    };
    let found: Vec<Option<String>> = match names {
        Some(names) => names
            .iter()
            .map(|name| {
                if name == "me" {
                    recipients.github.clone()
                } else if let Some(peer) = recipients.trust.get_by_name(name) {
                    recipients.peer_login(&peer.id)
                } else {
                    Some(name.clone()).filter(|n| {
                        crate::github::login_ok(n) || crate::pulls::azure_reviewer(n).is_some()
                    })
                }
            })
            .collect(),
        None => signoffs
            .iter()
            .map(|s| {
                s.evidence
                    .signer_id
                    .parse::<EndpointId>()
                    .ok()
                    .and_then(|id| account_of(&id))
            })
            .collect(),
    };
    let mut logins: Vec<String> = Vec::new();
    for login in found.into_iter().flatten() {
        crate::pulls::add_reviewer(&mut logins, &login);
    }
    logins.truncate(MAX_REVIEWERS);
    logins
}

/// What the plan check says about who pull request step `step` asks to review, each with
/// whether it is an error: a name in its `reviewers=` (or a person signing off before it,
/// when it names none) whose GitHub account isn't known isn't asked; a name that can't be
/// anyone is an error. It says nothing of the accounts of the peers named in `said`, of whose
/// reviews the plan check says what matters itself.
pub(super) fn reviewer_problems(
    plan: &Plan,
    step: &Step,
    recipients: &Recipients,
    said: &[String],
) -> Vec<(bool, String)> {
    let profile = recipients
        .profile
        .as_ref()
        .map(|p| format!(" --profile {p}"))
        .unwrap_or_default();
    let not_signed_in = |what: &str| {
        format!(
            "{what}, but this profile isn't signed in to GitHub, so you aren't asked to review the pull request; sign in with: proofkin github login --gh-user <login>{profile}"
        )
    };
    let no_account = |what: &str, peer: &str| {
        format!(
            "{what}, but {peer} hasn't proven a GitHub account to this agent, so {peer} isn't asked to review the pull request; it proves one when it connects, or check with: proofkin peers verify {peer}{profile}"
        )
    };
    let mut problems = Vec::new();
    match &step.reviewers {
        Some(names) => {
            for name in names {
                if name.starts_with('#') {
                    // A squad: its members that review pull requests are asked (#1127).
                    continue;
                }
                if crate::pulls::azure_reviewer(name).is_some() {
                    // An Azure DevOps user: see [`azure_reviewers_warning`].
                    continue;
                }
                if name == "me" {
                    if recipients.github.is_none() {
                        problems.push((false, not_signed_in("reviewers= names me")));
                    }
                } else if let Some(peer) = recipients.trust.get_by_name(name) {
                    if recipients.peer_login(&peer.id).is_none() && !said.contains(name) {
                        let what = format!("reviewers= names {name}");
                        problems.push((false, no_account(&what, name)));
                    }
                } else if !crate::github::login_ok(name) {
                    problems.push((
                        true,
                        format!(
                            "reviewers= names {name:?}, who isn't on the allowlist and can't be a GitHub login"
                        ),
                    ));
                }
            }
        }
        None => {
            let before = ancestors(plan, &step.id);
            for s in plan
                .steps
                .iter()
                .filter(|s| s.approve && before.contains(&s.id))
            {
                let Target::Peer(name) = &s.target else {
                    continue;
                };
                let message = if name == "me" {
                    if recipients.github.is_some() {
                        continue;
                    }
                    not_signed_in(&format!("you sign off in step '{}'", s.id))
                } else if recipients
                    .trust
                    .get_by_name(name)
                    .is_some_and(|p| recipients.peer_login(&p.id).is_none())
                {
                    no_account(&format!("{name} signs off in step '{}'", s.id), name)
                } else {
                    continue;
                };
                problems.push((
                    false,
                    format!("{message}; or ask no one with reviewers=none"),
                ));
            }
        }
    }
    problems
}

/// What the plan check says when pull request step `step` names Azure DevOps users in
/// `reviewers=` and its folder's repository, as the peers that can open its pull request
/// (`able`) share it, is on GitHub: they aren't asked to review it there.
pub(super) fn azure_reviewers_warning(step: &Step, able: &[&PeerInfo]) -> Option<String> {
    let users: Vec<&str> = step
        .reviewers
        .iter()
        .flatten()
        .filter_map(|name| crate::pulls::azure_reviewer(name).map(|(user, _)| user))
        .collect();
    let folder = step.share.as_deref()?;
    let hosts: Vec<&str> = able
        .iter()
        .filter_map(|peer| {
            let share = peer.shares.iter().find(|share| share.name == folder)?;
            share.repo_parts().map(|(host, _)| host)
        })
        .collect();
    let on_azure = |host: &&str| {
        crate::repo_account::RepoHost::of_host(host) == crate::repo_account::RepoHost::AzureRepos
    };
    if users.is_empty() || hosts.is_empty() || hosts.iter().any(on_azure) {
        return None;
    }
    Some(format!(
        "reviewers= names the Azure DevOps user{} {}, but {folder}'s repository is on GitHub: \
         only GitHub logins are asked to review its pull requests",
        if users.len() == 1 { "" } else { "s" },
        users.join(", "),
    ))
}

#[cfg(test)]
mod approval_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Evidence;
    use crate::llm::{Access, Provider};
    use crate::plan::parse_reviewers;
    use crate::plan::testing::any_peer;
    use crate::shares::ShareInfo;
    use crate::trust::{GithubAccount, TrustStore};

    #[test]
    fn pull_request_steps_cover_only_the_work_since_the_previous_pull_request() {
        let plan = Plan::parse(concat!(
            "add-pause @belton-devbox:proofkin Add pause\n",
            "review after add-pause approve @me Sign off on pause\n",
            "open-pr after review pr @belton-devbox:proofkin\n",
            "control after open-pr @belton-devbox:proofkin Add control\n",
            "review-control after control approve @me Sign off on control\n",
            "open-pr-control after review-control pr @belton-devbox:proofkin",
        ))
        .unwrap();
        for (pr, source) in [("open-pr", "add-pause"), ("open-pr-control", "control")] {
            let step = plan.steps.iter().find(|step| step.id == pr).unwrap();
            let sources = pr_sources(&plan, step);
            assert_eq!(sources.len(), 1, "{pr}: {sources:?}");
            assert_eq!(sources[0].id, source);
        }
    }

    #[test]
    fn pull_request_steps_open_the_work_before_them_in_their_folder() {
        let text = "impl @bob:app Write the parser\n\
                    check after impl @bob:app apply=impl verify=test Check it\n\
                    ok after check approve @me Ship it?\n\
                    ship after ok pr @bob:app";
        let plan = Plan::parse(text).unwrap();
        let pr = &plan.steps[3];
        assert!(pr.pr && !pr.approve && pr.team.is_none(), "{pr:?}");
        assert_eq!((pr.share.as_deref(), pr.prompt.as_str()), (Some("app"), ""));
        let titled = Plan::parse("a @bob:app do\np after a pr @bob:app Add the parser").unwrap();
        assert_eq!(titled.steps[1].prompt, "Add the parser");
        // After who runs it, "pr" is a word of the task.
        assert!(!Plan::parse("x @bob pr review").unwrap().steps[0].pr);

        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        for (text, why) in [
            ("a @bob:app do\np after a pr @bob Go", "needs @peer:folder"),
            (
                "a #devs:app do\np after a pr #devs Go",
                "needs @peer:folder",
            ),
            (
                "a @bob:app do\np after a pr @me:app Go",
                "needs @peer:folder",
            ),
            (
                "a @bob:app do\np after a pr @bob:app verify=test Go",
                "can't have verify=",
            ),
            (
                "a @bob:app do\np after a pr @bob:app model=x Go",
                "can't have model=",
            ),
            (
                "a @bob:app do\np after a pr @bob:app using claude Go",
                "can't have using",
            ),
            (
                "a @bob:app do\np after a pr @bob:app apply=a Go",
                "can't have apply=",
            ),
            (
                "a @bob:other do\np after a pr @bob:app Go",
                "comes after no step that works in @bob:app",
            ),
            (
                "a @alice:app do\np after a pr @bob:app Go",
                "comes after no step",
            ),
            (
                "a @bob:app do\nok after a approve @me Fine?\np pr @bob:app Go",
                "comes after no step",
            ),
            (
                "a @bob:app do\nb @bob:app do\np after a,b pr @bob:app Go",
                "steps a and b that work in @bob:app on separate branches",
            ),
            (
                "a @bob:app do\nb after a @bob:app do\np after b pr @bob:app Go",
                "separate branches",
            ),
        ] {
            assert!(err(text).contains(why), "{text}: {}", err(text));
        }
        // A squad's member may be its peer: the squad's work counts.
        Plan::parse("a #devs:app do\np after a pr @bob:app Go").unwrap();

        // Its peer must take pull request steps in the folder, with edit access for you.
        let bob = |pull_requests: bool, access: Access| PeerInfo {
            name: "bob".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: Vec::new(),
            shares: vec![ShareInfo {
                name: "app".into(),
                access,
                worktrees: true,
                pull_requests,
                ..Default::default()
            }],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        };
        assert!(
            unable(pr, &bob(false, Access::Full))
                .unwrap()
                .contains("doesn't take pull request steps")
        );
        assert!(
            unable(pr, &bob(true, Access::ReadOnly))
                .unwrap()
                .contains("needs edit access")
        );
        // It runs no model: bob needn't serve a provider.
        assert_eq!(unable(pr, &bob(true, Access::WorkspaceWrite)), None);

        // It opens the branch that has all the work (check's: it applied impl's), titled
        // with the words of the step that started it.
        let key = iroh::SecretKey::generate();
        let done = |peer: &str, branch: &str, commit: Option<&str>| {
            let mut evidence = Evidence::new(
                crate::evidence::EvidenceKind::Task,
                peer,
                key.public(),
                key.public(),
                1,
            );
            evidence.git = Some(crate::evidence::GitCommit {
                branch: branch.into(),
                base: "base".into(),
                commit: commit.map(Into::into),
                files: vec!["parser.rs".into()],
                patch_sha256: None,
                merged: None,
                left_out: Vec::new(),
            });
            StepState::Done {
                peer: peer.into(),
                output: "did it".into(),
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
        let mut states: BTreeMap<String, StepState> = [
            ("impl", done("bob", "p2p/boss/1-1", Some("c1"))),
            ("check", done("bob", "p2p/boss/2-2", Some("c2"))),
            ("ok", StepState::Waiting),
            ("ship", StepState::Waiting),
        ]
        .into_iter()
        .map(|(id, s)| (id.to_owned(), s))
        .collect();
        let ask = pr_ask(&plan, pr, &states, "bob").unwrap();
        assert_eq!(
            (ask.branch.as_str(), ask.commit.as_str(), ask.title.as_str()),
            ("p2p/boss/2-2", "c2", "Write the parser")
        );
        let ask = pr_ask(
            &titled,
            &titled.steps[1],
            &{
                let mut s = BTreeMap::new();
                s.insert("a".to_owned(), done("bob", "p2p/boss/3-3", Some("c3")));
                s
            },
            "bob",
        )
        .unwrap();
        assert_eq!(ask.title, "Add the parser");
        // Work that ran elsewhere, or committed nothing, isn't there to open.
        states.insert("check".into(), done("alice", "p2p/boss/2-2", Some("c2")));
        assert_eq!(
            pr_ask(&plan, pr, &states, "bob").unwrap().branch,
            "p2p/boss/1-1"
        );
        states.insert("impl".into(), done("bob", "p2p/boss/1-1", None));
        assert!(
            pr_ask(&plan, pr, &states, "bob")
                .unwrap_err()
                .to_string()
                .contains("no step before it committed work to 'app' on bob"),
        );
    }

    /// Issue #4643: a pull request's description is the one the last step a model ran before it
    /// wrote, past the sign-offs, and never an earlier step's; what may hold Microsoft 365
    /// content stays off it, and the reason says so.
    #[test]
    fn a_pull_requests_description_is_the_last_model_steps_unless_it_may_hold_microsoft_365() {
        let app = || StepRepo {
            host: Some("github.com".into()),
            slug: "acme/app".into(),
        };
        let done = |output: &str| StepState::Done {
            peer: "bob".into(),
            output: output.into(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: Some(app()),
            handed_on_by: Vec::new(),
        };
        let wrote = |text: &str| done(&format!("Did it.\n\n## Pull request description\n\n{text}"));
        let described = |plan: &str, states: &[(&str, StepState)]| {
            let plan = Plan::parse(plan).unwrap();
            let states: BTreeMap<String, StepState> = (states.iter())
                .map(|(id, state)| ((*id).to_owned(), state.clone()))
                .collect();
            let ship = plan.steps.last().unwrap();
            pr_description(&plan, ship, &states, Some(&app()))
                .map(|section| section.map(|section| section.text))
        };
        let plan = "a @bob:app do\nb after a @bob:app apply=a check\nok after b approve @carol \
                    Fine?\np after ok pr @bob:app Go";
        let ok = || ("ok", wrote("A sign-off's"));
        assert_eq!(
            described(plan, &[("a", wrote("First")), ("b", wrote("Last")), ok()]),
            Ok(Some("Last".to_owned()))
        );
        // The last step wrote none: an earlier one's may no longer be true.
        assert_eq!(
            described(
                plan,
                &[("a", wrote("First")), ("b", done("Checked.")), ok()]
            ),
            Ok(None)
        );
        // It has the heading with nothing under it: the record can say so.
        let states = [("a", wrote("First")), ("b", wrote("# Log\n\nx")), ok()];
        assert_eq!(described(plan, &states), Ok(Some(String::new())));
        let m365 = plan.replace("a @bob:app do", "a @bob:app mcp=workiq do");
        let refused = described(&m365, &[("a", done("x")), ("b", wrote("Last")), ok()]);
        assert_eq!(
            refused,
            Err(
                "its pull request won't have the description step b wrote: it may hold Microsoft \
                 365 content"
                    .to_owned()
            )
        );
    }

    /// Issue #4643: a step's description goes only on a pull request in the repository the step
    /// worked in, on the same host: a public pull request never gets the text a step wrote about
    /// a private one.
    #[test]
    fn a_pull_request_never_gets_the_description_a_step_wrote_for_another_repository() {
        let plan = Plan::parse(
            "api @w:api Add the endpoint\nweb after api @w:web Use it\n\
             check after web @v:copy Review the endpoint\n\
             ship-api after check pr @w:api\nship-web after check pr @w:web",
        )
        .unwrap();
        let repo = |host: &str, slug: &str| StepRepo {
            host: Some(host.into()),
            slug: slug.into(),
        };
        let (api, web_repo) = (
            repo("github.com", "acme/api"),
            repo("github.com", "acme/web"),
        );
        // What `ship` gets when `web` and `check` wrote those, with `check` in repository `copy`.
        let described = |ship: &str, web: Option<&str>, check: Option<&str>, copy: &StepRepo| {
            let states = BTreeMap::from([
                wrote_in("api", Some("The endpoint"), Some(&api)),
                wrote_in("web", web, Some(&web_repo)),
                wrote_in("check", check, Some(copy)),
            ]);
            let own = if ship == "ship-api" { &api } else { &web_repo };
            let ship = plan.steps.iter().find(|s| s.id == ship).unwrap();
            pr_description(&plan, ship, &states, Some(own))
                .unwrap()
                .map(|section| section.text)
        };
        let (web, check) = (Some("Private"), Some("Reviewed"));
        // A review on another peer's copy of the same repository counts.
        let copy = repo("GitHub.com", "Acme/API");
        assert_eq!(described("ship-api", web, check, &copy).as_deref(), check);
        assert_eq!(described("ship-web", web, check, &copy).as_deref(), web);
        // The same name on another host is another repository.
        let other = repo("ghe.example.com", "acme/api");
        for web in [web, None] {
            assert_eq!(
                described("ship-api", web, check, &other).as_deref(),
                Some("The endpoint")
            );
            assert_eq!(described("ship-web", web, check, &other).as_deref(), web);
        }
        let ship = plan.steps.iter().find(|s| s.id == "ship-api").unwrap();
        let states = BTreeMap::from([wrote_in("api", Some("The endpoint"), Some(&api))]);
        assert_eq!(pr_description(&plan, ship, &states, None), Ok(None));
    }

    /// Step `id`, done in `repo`, with `text` as the pull request description it wrote.
    fn wrote_in(id: &str, text: Option<&str>, repo: Option<&StepRepo>) -> (String, StepState) {
        let state = StepState::Done {
            peer: "bob".into(),
            output: text.map_or("Did it.".into(), |text| {
                format!("Did it.\n\n## Pull request description\n\n{text}")
            }),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: repo.cloned(),
            handed_on_by: Vec::new(),
        };
        (id.to_owned(), state)
    }

    /// Issue #4643: when it isn't known which repository a later model step worked in, no
    /// earlier description is used, nor that step's own, and the reason says so; one side by
    /// side with a step in the pull request's repository doesn't stop that step's.
    #[test]
    fn a_later_step_in_an_unknown_repository_keeps_earlier_descriptions_off() {
        let shop = StepRepo {
            host: Some("github.com".into()),
            slug: "acme/shop".into(),
        };
        let row = "feature @alice:shop Add it\nreview after feature @bob:shop Review it\n\
                   ship after review pr @alice:shop";
        let beside = "feature @alice:shop Add it\nreview @bob:shop Review main\n\
                      ship after feature,review pr @alice:shop";
        let folderless = row.replace("@bob:shop", "@bob");
        let described = |plan: &str, feature: Option<&str>, review: Option<&str>| {
            let plan = Plan::parse(plan).unwrap();
            let states = BTreeMap::from([
                wrote_in("feature", feature, Some(&shop)),
                wrote_in("review", review, None),
            ]);
            let ship = plan.steps.last().unwrap();
            pr_description(&plan, ship, &states, Some(&shop))
                .map(|section| section.map(|section| section.text))
        };
        let unknown = Err(
            "its pull request won't have a description its plan wrote: it isn't known which \
             repository step review worked in, so its description may be about other code, and \
             an earlier step's may no longer be true"
                .to_owned(),
        );
        let (old, new) = (Some("Old"), Some("New"));
        assert_eq!(described(row, old, new), unknown);
        assert_eq!(described(row, old, None), unknown);
        assert_eq!(described(row, None, new), unknown);
        assert_eq!(described(beside, None, new), unknown);
        // Nothing was left out.
        assert_eq!(described(row, None, None), Ok(None));
        let used = Ok(Some("Old".to_owned()));
        assert_eq!(described(beside, old, new), used);
        // A step with no folder worked in no repository.
        assert_eq!(described(&folderless, old, new), used);
    }

    /// Issue #4643: the repository a step worked in is kept with its state and with a step sent
    /// to a peer, so a run that goes on after a restart knows it; one kept before says none.
    #[test]
    fn the_repository_a_step_worked_in_is_kept_with_the_run() {
        let shop = StepRepo {
            host: Some("github.com".into()),
            slug: "acme/shop".into(),
        };
        let (_, state) = wrote_in("feature", None, Some(&shop));
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<StepState>(&json).unwrap(), state);
        let sent = r#"{"peer":"bob","task_id":1,"kind":"pull_watch"}"#;
        let mut sent: super::super::SentStep = serde_json::from_str(sent).unwrap();
        assert_eq!(sent.repo, None);
        sent.repo = Some(shop);
        let json = serde_json::to_string(&sent).unwrap();
        let back: super::super::SentStep = serde_json::from_str(&json).unwrap();
        assert_eq!(back, sent);
        let old = r#"{"status":"done","peer":"bob","output":"Did it."}"#;
        let old: StepState = serde_json::from_str(old).unwrap();
        assert_eq!(old.repo(), None);
    }

    #[test]
    fn pull_request_steps_ask_who_signed_off_or_the_reviewers_they_name() {
        let pr = |options: &str| {
            Plan::parse(&format!(
                "a @bob:app do\nok after a approve @carol Fine?\nme-ok after a approve @me Fine?\np after ok,me-ok pr @bob:app {options} Go"
            ))
            .unwrap()
        };
        assert_eq!(pr("").steps[3].reviewers, None);
        assert_eq!(
            pr("reviewers=me,carol reviewer=octocat,carol").steps[3].reviewers,
            Some(vec!["me".into(), "carol".into(), "octocat".into()])
        );
        assert_eq!(pr("reviewers=None").steps[3].reviewers, Some(Vec::new()));
        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        for (text, why) in [
            (
                "a @bob:app reviewers=me do",
                "reviewers= is for pull request steps",
            ),
            (
                "a @bob:app do\np after a pr @bob:app reviewers=none,me Go",
                "reviewers=none asks no one",
            ),
            (
                "a @bob:app do\np after a pr @bob:app reviewers=a/b Go",
                "needs GitHub logins, Azure DevOps users by email, peer names, me or none, got \"a/b\"",
            ),
            (
                "a @bob:app do\np after a pr @bob:app reviewers=, Go",
                "reviewers= needs GitHub logins",
            ),
            (
                "a @bob:app do\np after a pr @bob:app reviewers=a,b,c,d,e,f,g,h,i,j,k Go",
                "at most 10 reviewers",
            ),
        ] {
            assert!(err(text).contains(why), "{text}: {}", err(text));
        }

        // You are me-gh on GitHub; carol proved her account, dave proved none (the one typed
        // for him isn't used).
        let key = || iroh::SecretKey::generate().public();
        let (own, carol, dave) = (key(), key(), key());
        let mut trust = TrustStore::default();
        for (name, id, github) in [("carol", carol, None), ("dave", dave, Some("dave-gh"))] {
            trust.allow(crate::trust::TrustedPeer {
                name: name.into(),
                id,
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 5,
                access: Access::ReadOnly,
                shares: Vec::new(),
                m365: None,
                own: false,
                github: github.map(Into::into),
                agents: Vec::new(),
            });
        }
        trust.prove(&carol, &GithubAccount::parse("carol-gh").unwrap(), 1);
        let mut recipients = Recipients::new(trust, Vec::new());
        recipients.profile = Some("boss".into());
        recipients.github = Some("me-gh".into());
        let signed = |by: EndpointId| crate::pulls::SignOff {
            step: "ok".into(),
            output: "Approved".into(),
            evidence: Evidence::new(crate::evidence::EvidenceKind::Approval, "x", by, own, 1),
        };
        // Naming no one, it asks those who signed off whose accounts are known, each once.
        let signoffs = [signed(carol), signed(own), signed(dave), signed(carol)];
        let asks = |plan: &Plan| {
            reviewers_for(
                plan.steps[3].reviewers.as_deref(),
                &signoffs,
                &own,
                &recipients,
            )
        };
        assert_eq!(asks(&pr("")), ["carol-gh", "me-gh"]);
        assert_eq!(
            asks(&pr("reviewers=me,carol,dave,octocat,ME-GH")),
            ["me-gh", "carol-gh", "octocat"]
        );
        assert!(asks(&pr("reviewers=none")).is_empty());
        assert_eq!(
            parse_reviewers("@me, carol octocat").unwrap(),
            ["me", "carol", "octocat"]
        );
        assert!(parse_reviewers(" none ").unwrap().is_empty());
        assert!(parse_reviewers("me,none").is_err() && parse_reviewers("a/b").is_err());

        // The plan check says who isn't asked, and why.
        let check = |text: &str, recipients: &Recipients| {
            let plan = Plan::parse(text).unwrap();
            let step = plan.steps.iter().find(|s| s.pr).unwrap().clone();
            reviewer_problems(&plan, &step, recipients, &[])
        };
        let three = "a @bob:app do\nok after a approve @carol Fine?\nd-ok after a approve @dave Fine?\nme-ok after a approve @me Fine?\np after ok,d-ok,me-ok pr @bob:app";
        assert_eq!(
            check(three, &recipients),
            [(
                false,
                "dave signs off in step 'd-ok', but dave hasn't proven a GitHub account to this agent, so dave isn't asked to review the pull request; it proves one when it connects, or check with: proofkin peers verify dave --profile boss; or ask no one with reviewers=none".to_owned()
            )]
        );
        let mut signed_out = recipients.clone();
        signed_out.github = None;
        let found = check(three, &signed_out);
        assert!(
            found.len() == 2
                && found[1].1.starts_with(
                    "you sign off in step 'me-ok', but this profile isn't signed in to GitHub, so you aren't asked to review the pull request; sign in with: proofkin github login --gh-user <login> --profile boss"
                ),
            "{found:?}"
        );
        assert!(check(&format!("{three} reviewers=none"), &signed_out).is_empty());
        let found = check(
            "a @bob:app do\np after a pr @bob:app reviewers=me,carol,dave,octocat,x.y Go",
            &signed_out,
        );
        let errors: Vec<bool> = found.iter().map(|(error, _)| *error).collect();
        assert_eq!(errors, [false, false, true], "{found:?}");
        assert!(
            found[0]
                .1
                .starts_with("reviewers= names me, but this profile isn't signed in")
        );
        assert!(found[1].1.starts_with(
            "reviewers= names dave, but dave hasn't proven a GitHub account to this agent"
        ));
        assert_eq!(
            found[2].1,
            "reviewers= names \"x.y\", who isn't on the allowlist and can't be a GitHub login"
        );
    }

    /// Issue #1894: a pull request step's `reviewers=` names Azure DevOps users by email, an
    /// optional reviewer, or a required one with a `!` after the email, beside GitHub logins
    /// and peers; each once, required if named so once. `!` makes no one else required. The
    /// plan check warns when the step's folder's repository is on GitHub, where they aren't
    /// asked, and says nothing of them on Azure Repos.
    #[test]
    fn a_pull_request_steps_reviewers_take_azure_devops_users_optional_or_required_by_a_bang() {
        let pr = |options: &str| {
            Plan::parse(&format!(
                "a @bob:app do\np after a pr @bob:app {options} Go"
            ))
        };
        let named = pr("reviewers=ada@example.com,octocat,bo@example.com reviewer=BO@example.com!")
            .unwrap();
        assert_eq!(
            named.steps[1].reviewers.as_deref().unwrap(),
            ["ada@example.com", "octocat", "BO@example.com!"]
        );
        for (options, why) in [
            (
                "reviewers=octocat!",
                "reviewers= makes only Azure DevOps users required, by email with a '!' after it",
            ),
            (
                "reviewers=ada@example",
                "needs GitHub logins, Azure DevOps users by email, peer names, me or none, got \"ada@example\"",
            ),
            ("reviewers=ada@example.com!!", "got \"ada@example.com!!\""),
        ] {
            let error = format!("{:#}", pr(options).unwrap_err());
            assert!(error.contains(why), "{options}: {error}");
        }
        assert_eq!(
            parse_reviewers("@ada@example.com, bo@example.com!").unwrap(),
            ["ada@example.com", "bo@example.com!"]
        );

        let own = iroh::SecretKey::generate().public();
        let mut recipients = Recipients::new(TrustStore::default(), Vec::new());
        recipients.github = Some("me-gh".into());
        assert_eq!(
            reviewers_for(named.steps[1].reviewers.as_deref(), &[], &own, &recipients),
            ["ada@example.com", "octocat", "BO@example.com!"]
        );
        let step = named.steps[1].clone();
        assert!(reviewer_problems(&named, &step, &recipients, &[]).is_empty());

        // Where its folder is a repository on GitHub, the check warns; on Azure Repos, or where
        // its peers don't say, it doesn't.
        let shared = |repo: Option<&str>| {
            let mut peer = any_peer("bob", vec![Provider::Copilot], &["app"]);
            peer.shares[0].repo = repo.map(Into::into);
            peer
        };
        let github = shared(Some("github.com/acme/app"));
        assert_eq!(
            azure_reviewers_warning(&step, &[&github]).as_deref(),
            Some(
                "reviewers= names the Azure DevOps users ada@example.com, BO@example.com, but \
                 app's repository is on GitHub: only GitHub logins are asked to review its pull \
                 requests"
            )
        );
        let azure = shared(Some("dev.azure.com/acme/app/app"));
        assert_eq!(azure_reviewers_warning(&step, &[&azure]), None);
        assert_eq!(azure_reviewers_warning(&step, &[&shared(None)]), None);
        let logins = pr("reviewers=octocat").unwrap().steps.remove(1);
        assert_eq!(azure_reviewers_warning(&logins, &[&github]), None);
    }

    #[test]
    fn a_typed_github_that_disagrees_with_the_proof_is_flagged_and_not_asked_to_review() {
        let key = || iroh::SecretKey::generate().public();
        let (own, carol, dave, erin) = (key(), key(), key(), key());
        let mut trust = TrustStore::default();
        // The owner typed mallory-gh for carol, who proved carol-gh; dave proved dave-gh on an
        // Enterprise Server; erin has only a typed account.
        for (name, id, typed) in [
            ("carol", carol, "mallory-gh"),
            ("dave", dave, "ghe.example.com/dave-gh"),
            ("erin", erin, "erin-gh"),
        ] {
            trust.allow(crate::trust::TrustedPeer {
                name: name.into(),
                id,
                addrs: Default::default(),
                can_delegate: false,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 5,
                access: Access::ReadOnly,
                shares: Vec::new(),
                m365: None,
                own: false,
                github: Some(typed.into()),
                agents: Vec::new(),
            });
        }
        trust.prove(&carol, &GithubAccount::parse("carol-gh").unwrap(), 1);
        let ghe = GithubAccount::parse("ghe.example.com/dave-gh").unwrap();
        trust.prove(&dave, &ghe, 1);
        assert!(trust.typed_disagrees(&carol));
        assert!(!trust.typed_disagrees(&dave) && !trust.typed_disagrees(&erin));

        let recipients = Recipients::new(trust, Vec::new());
        let signed = |by: EndpointId| crate::pulls::SignOff {
            step: "ok".into(),
            output: "Approved".into(),
            evidence: Evidence::new(crate::evidence::EvidenceKind::Approval, "x", by, own, 1),
        };
        let signoffs = [signed(carol), signed(dave), signed(erin)];
        let asks = |names: Option<&[String]>, recipients: &Recipients| {
            reviewers_for(names, &signoffs, &own, recipients)
        };
        assert_eq!(asks(None, &recipients), ["carol-gh", "dave-gh"]);
        let named = ["carol".to_owned(), "erin".to_owned()];
        assert_eq!(asks(Some(&named), &recipients), ["carol-gh"]);
        // A profile signed in to github.com asks only accounts proven there.
        let mut on_github = recipients.clone();
        on_github.github_host = Some("github.com".into());
        assert_eq!(asks(None, &on_github), ["carol-gh"]);

        // The plan check says carol is asked with the account she proved, and erin isn't.
        let plan = Plan::parse(
            "a @bob:app do\nok after a approve @carol Fine?\ne-ok after a approve @erin Fine?\np after ok,e-ok pr @bob:app",
        )
        .unwrap();
        let step = plan.steps.iter().find(|s| s.pr).unwrap().clone();
        let found = reviewer_problems(&plan, &step, &recipients, &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0]
                .1
                .starts_with("erin signs off in step 'e-ok', but erin hasn't proven"),
            "{found:?}"
        );
    }

    /// Issue #1049: a plan's `checks:` line says where the checks a folder's pull request CI
    /// also runs go, once, as local, ci or auto. A step whose work goes to a pull request
    /// leaves to that CI those of its checks the peer's folder names (`share checks --ci`):
    /// none in `local`, all in `ci`, and in `auto` those its recorded times put there, all
    /// while a time is unknown.
    #[test]
    fn the_checks_mode_leaves_a_folders_ci_checks_to_ci_or_runs_them_on_the_worker() {
        use crate::check_history::testing::{merged, run, step as ran};
        use crate::profile::PlanChecks;
        assert_eq!(Plan::parse("a @x Do it").unwrap().checks, None);
        assert_eq!(
            Plan::parse("checks: Auto\na @x Do it").unwrap().checks,
            Some(PlanChecks::Auto)
        );
        for bad in [
            "checks: sometimes\na @x Do it",
            "checks: ci\nchecks: local\na @x Do it",
        ] {
            assert!(Plan::parse(bad).is_err(), "{bad}");
        }

        let step = Plan::parse("a @w1:app verify=fmt,claims Do it")
            .unwrap()
            .steps
            .remove(0);
        let mut peer = any_peer("w1", vec![Provider::Copilot], &["app"]);
        let unknown = CheckHistory::default();
        assert!(left_to_ci(PlanChecks::Ci, &peer, &step, &unknown).is_empty());
        peer.shares[0].ci_checks = vec!["claims".into(), "test".into()];
        assert!(left_to_ci(PlanChecks::Local, &peer, &step, &unknown).is_empty());
        assert_eq!(
            left_to_ci(PlanChecks::Ci, &peer, &step, &unknown),
            ["claims"]
        );
        assert_eq!(
            left_to_ci(PlanChecks::Auto, &peer, &step, &unknown),
            ["claims"]
        );
        let elsewhere = Plan::parse("a @w1:web verify=claims Do it")
            .unwrap()
            .steps
            .remove(0);
        assert!(left_to_ci(PlanChecks::Ci, &peer, &elsewhere, &unknown).is_empty());

        let now = crate::runs::unix_now();
        let times = |worker: u64| {
            CheckHistory::of_runs(
                &[run(vec![
                    ran("w1", "app", now - 60, &[("claims", worker, Some(0))]),
                    merged("w1", "app", now - 60, &[("test", 600)]),
                ])],
                now,
            )
        };
        assert!(left_to_ci(PlanChecks::Auto, &peer, &step, &times(300)).is_empty());
        assert_eq!(
            left_to_ci(PlanChecks::Auto, &peer, &step, &times(1200)),
            ["claims"]
        );
    }

    #[test]
    fn delegated_review_uses_verify_checks_and_only_prs_waiting_for_the_signoff() {
        let home = tempfile::tempdir().unwrap();
        let ctx = RunContext {
            owner_profile: Some(crate::profile::Profile::open_in(home.path(), "boss").unwrap()),
            ..RunContext::default()
        };
        let work = "build @worker:app verify=fmt,clippy Build it\n\
                    inspect after build @worker:app apply=build Inspect it\n\
                    ok after inspect approve @me Review it\n\
                    final after ok approve @me Sign it";
        for (pr, expected) in [("ship after final", true), ("ship after inspect", false)] {
            let plan = Plan::parse(&format!("{work}\n{pr} pr @worker:app")).unwrap();
            let earlier = ancestors(&plan, "ok");
            let review = delegated_review(
                &plan,
                &plan.steps[2],
                &earlier,
                &ctx,
                &[],
                &FinishedSteps::default(),
            )
            .unwrap();
            assert_eq!(review.pull_request_ci, expected);
            assert_eq!(review.earlier.len(), 2);
            let build = &review.earlier[0];
            assert_eq!(build.id, "build");
            assert_eq!(build.description, "Build it");
            assert_eq!(build.checks.as_deref().unwrap(), ["fmt", "clippy"]);
            assert_eq!(review.earlier[1].checks.as_deref(), Some([].as_slice()));
        }
    }

    /// #2853: the boss asks a pull request step to sign its merged head's checks when any of
    /// the work it ships deferred a check that fails without the change too, or left checks
    /// to its CI, not only the step whose branch it opens: here `review`, which committed
    /// nothing, so the pull request opens `work`'s branch. A check that failed only with the
    /// change, or work in another folder, asks for nothing.
    #[test]
    fn a_pull_request_signs_its_ci_when_any_work_it_ships_deferred_a_check() {
        use crate::evidence::{CheckResult, EvidenceKind};
        let plan = Plan::parse(
            "work @w:app verify=fmt Do it\n\
             review after work @w:app apply=work verify=test Review it\n\
             other @w:docs verify=test Write it\n\
             ship after review,other pr @w:app",
        )
        .unwrap();
        let key = iroh::SecretKey::generate();
        let done = |anyway: bool, left: &[&str]| {
            let mut e = Evidence::new(EvidenceKind::Task, "w", key.public(), key.public(), 1);
            e.checks.push(CheckResult {
                name: "test".into(),
                command: "cargo test".into(),
                exit_code: Some(101),
                passed: false,
                fails_without_change: anyway,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1000,
                output: "boom".into(),
                cost: None,
            });
            e.left_to_ci = left.iter().map(|s| (*s).to_owned()).collect();
            StepState::Done {
                peer: "w".into(),
                output: "did it".into(),
                evidence: Some(e),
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
        let ship = &plan.steps[3];
        let states = |review: StepState, other: StepState| {
            BTreeMap::from([
                ("work".to_owned(), StepState::Waiting),
                ("review".to_owned(), review),
                ("other".to_owned(), other),
            ])
        };
        assert!(sources_rely_on_ci(
            &plan,
            ship,
            &states(done(true, &[]), done(false, &[]))
        ));
        assert!(sources_rely_on_ci(
            &plan,
            ship,
            &states(done(false, &["fmt"]), done(false, &[]))
        ));
        assert!(!sources_rely_on_ci(
            &plan,
            ship,
            &states(done(false, &[]), done(true, &["test"]))
        ));
        assert!(!sources_rely_on_ci(
            &plan,
            ship,
            &states(StepState::Waiting, done(true, &[]))
        ));
    }
}
