//! Reading plan text: its headers, claims and step lines, and the checks that a plan holds
//! together (see [`Plan::parse`] and [`Plan::validate`]).

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, anyhow, bail};

use super::checking::free_id;
use super::priority::parse_line as parse_priority;
use super::pull_requests::{chain_ends, pr_sources, previous_prs, same_pr_folder};
use super::{
    ANY_SQUAD, AvailabilityStep, ClaimDef, Fallback, IssueKey, Kind, MAX_CHANGE_ROUNDS,
    MAX_LABEL_CHARS, MAX_LABELS, MAX_MOVE_AFTER, MAX_REVIEWERS, MAX_WORKIQ_AGENT_ID, NamedIssue,
    NamedWorkItem, Pin, Plan, SquadStore, Step, Target, Track, WORKIQ_SOURCES, WORKIQ_TARGET,
    ancestors, label_ok, valid_workiq_agent_id, waits,
};
use crate::llm::Provider;
use crate::profile::validate_name;
use crate::protocol::ControlState;
use crate::skills::Skills;

/// The longest title of a new issue (GitHub's limit).
const MAX_ISSUE_TITLE: usize = 256;

/// An issue number written `12` or `#12`.
pub fn issue_number(text: &str) -> Option<u64> {
    text.strip_prefix('#')
        .unwrap_or(text)
        .parse()
        .ok()
        .filter(|n| *n > 0)
}

/// A GitHub repository `tracker:` names, `owner/repo` or `host/owner/repo`, split into its host
/// (if it names one) and `owner/repo`.
pub(crate) fn split_tracker_host(tracker: &str) -> (Option<&str>, &str) {
    match tracker.split_once('/') {
        Some((host, rest)) if rest.contains('/') => (Some(host), rest),
        _ => (None, tracker),
    }
}

/// Whether `tracker:` names a GitHub repository: `owner/repo`, or `host/owner/repo` on a host
/// such as a GHE.com one.
pub(crate) fn valid_tracker_repo(tracker: &str) -> bool {
    let (host, repo) = split_tracker_host(tracker);
    let host_ok = host.is_none_or(|host| {
        host.contains('.')
            && !host.starts_with(['.', '-'])
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
    });
    host_ok && crate::github::valid_repo_slug(repo)
}

/// The tracker `text` names, as `tracker:` takes it: `owner/repo`, `host/owner/repo` or
/// `ado:<organization>/<project>`. Its error follows the name of what `text` was given for.
pub(crate) fn parse_tracker(text: &str) -> Result<String> {
    if crate::tracker::names_boards(text) {
        return Ok(crate::tracker::BoardsProject::parse(text)?.to_string());
    }
    if !valid_tracker_repo(text) {
        bail!(
            "needs owner/repo or host/owner/repo (or ado:<organization>/<project> for Azure \
             Boards), got {text:?}"
        );
    }
    Ok(text.to_owned())
}

fn parse_track(rest: &str) -> Result<Track> {
    let rest = rest.trim();
    if rest.is_empty() {
        bail!(
            "track: needs #<issue number>, owner/repo#N, host/owner/repo#N or the issue's \
             address, a work item as ado:<organization>/<project>#N, a title for a new issue, \
             or off"
        );
    }
    if rest.eq_ignore_ascii_case("off") {
        return Ok(Track::Off);
    }
    if let Some(item) = NamedWorkItem::parse(rest) {
        return item
            .map(Track::WorkItem)
            .map_err(|e| anyhow!("track: {e:#}"));
    }
    if let Some(issue) =
        crate::tracker::parse_issue_ref(rest).map_err(|e| anyhow!("track: {e:#}"))?
    {
        return Ok(Track::Issue(issue));
    }
    if rest.starts_with('#') {
        bail!("track: #N needs an issue number, got {rest:?}");
    }
    if rest.chars().count() > MAX_ISSUE_TITLE {
        bail!("track: an issue's title has at most {MAX_ISSUE_TITLE} characters");
    }
    Ok(Track::New(rest.to_owned()))
}

fn parse_kind(rest: &str) -> Result<Kind> {
    let rest = rest.trim();
    Kind::ALL
        .into_iter()
        .find(|k| k.name().eq_ignore_ascii_case(rest))
        .ok_or_else(|| anyhow!("kind: needs one of bug, feature, enhancement, docs, task"))
}

/// The longest description a plan may have (`about:` and the lines indented under it).
pub const MAX_ABOUT: usize = 6_000;

/// The plan's description: the `about:` line's text, then the lines indented under it.
fn parse_about(first: &str, continuation: &str) -> Result<String> {
    let first = first.trim();
    let about = if first.is_empty() {
        continuation.trim_start_matches('\n').to_owned()
    } else if continuation.is_empty() {
        first.to_owned()
    } else {
        format!("{first}\n{continuation}")
    };
    if about.trim().is_empty() {
        bail!("about: needs the plan's description: about: <what the plan is for>");
    }
    let chars = about.chars().count();
    if chars > MAX_ABOUT {
        bail!("about: a plan's description has at most 6,000 characters (this one has {chars})");
    }
    Ok(about)
}

impl Plan {
    /// Parses and validates plan text (see the module docs). Reports every problem
    /// with its line number.
    pub fn parse(text: &str) -> Result<Self> {
        Self::parse_with_untracked(text).0
    }

    /// Also reads whether `track: off` is set, even if other lines have problems.
    pub(crate) fn parse_with_untracked(text: &str) -> (Result<Self>, bool) {
        let (plan, errors) = Self::parse_lines(text);
        let untracked = plan.track == Some(Track::Off);
        if !errors.is_empty() {
            return (Err(anyhow!("{}", errors.join("\n"))), untracked);
        }
        (plan.validate().map(|()| plan), untracked)
    }

    /// Readable parts and line errors, for comparing drafts even when a missing step or
    /// claim leaves a dangling reference. Not validated: use `parse` for a runnable plan.
    pub(crate) fn parse_lines(text: &str) -> (Self, Vec<String>) {
        let mut steps = Vec::new();
        let mut claims = Vec::new();
        let mut track = None;
        let mut tracker = None;
        let mut project = None;
        let mut retro_off = false;
        let mut resume_off = false;
        let mut delegate_off = false;
        let mut model = None;
        let mut effort = None;
        let mut context_window = None;
        let mut kind = None;
        let mut about = None;
        let mut checks = None;
        let mut waits = Vec::new();
        let mut wait_off = false;
        let mut supersedes = Vec::new();
        let mut priority = None;
        let mut errors = Vec::new();
        let lines: Vec<&str> = text.lines().collect();
        let mut n = 0;
        while n < lines.len() {
            let raw = lines[n];
            let line = raw.trim();
            let at = n;
            n += 1;
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let parsed = if let Some(rest) = line.strip_prefix("claim:") {
                parse_claim(rest).map(|c| claims.push(c))
            } else if let Some(rest) = line.strip_prefix("tracker:") {
                if tracker.is_some() {
                    Err(anyhow!("tracker: is given twice; a plan has one"))
                } else {
                    parse_tracker(rest.trim())
                        .map(|named| tracker = Some(named))
                        .map_err(|e| anyhow!("tracker: {e:#}"))
                }
            } else if let Some(rest) = line.strip_prefix("track:") {
                if track.is_some() {
                    Err(anyhow!("track: is given twice; a plan has one"))
                } else {
                    parse_track(rest).map(|t| track = Some(t))
                }
            } else if let Some(rest) = line.strip_prefix("project:") {
                let name = rest.trim();
                if project.is_some() {
                    Err(anyhow!("project: is given twice; a plan has one"))
                } else if !crate::profile::name_ok(name) {
                    Err(anyhow!(
                        "project: needs a project's name (letters, digits, '-', '_' or '.'), \
                         got {name:?}"
                    ))
                } else {
                    project = Some(name.to_owned());
                    Ok(())
                }
            } else if let Some(rest) = line.strip_prefix("retro:") {
                crate::retro::parse_setting(rest, &mut retro_off)
            } else if let Some(rest) = line.strip_prefix("delegate:") {
                if delegate_off {
                    Err(anyhow!("delegate: is given twice; a plan has one"))
                } else if !rest.trim().eq_ignore_ascii_case("off") {
                    Err(anyhow!(
                        "delegate: only takes 'off'; leave it out to use the profile setting"
                    ))
                } else {
                    delegate_off = true;
                    Ok(())
                }
            } else if let Some(rest) = line.strip_prefix("resume:") {
                if resume_off {
                    Err(anyhow!("resume: is given twice; a plan has one"))
                } else if !rest.trim().eq_ignore_ascii_case("off") {
                    Err(anyhow!(
                        "resume: only takes 'off'; leave it out to use the profile setting"
                    ))
                } else {
                    resume_off = true;
                    Ok(())
                }
            } else if let Some(rest) = line.strip_prefix("model:") {
                if model.is_some() {
                    Err(anyhow!("model: is given twice; a plan has one"))
                } else {
                    let name = rest.trim();
                    crate::models::check_name(name).map(|()| model = Some(name.to_owned()))
                }
            } else if let Some(rest) = line.strip_prefix("effort:") {
                if effort.is_some() {
                    Err(anyhow!("effort: is given twice; a plan has one"))
                } else {
                    let level = rest.trim();
                    crate::models::check_effort(level)
                        .map(|()| effort = Some(level.to_ascii_lowercase()))
                }
            } else if let Some(rest) = line.strip_prefix("context:") {
                if context_window.is_some() {
                    Err(anyhow!("context: is given twice; a plan has one"))
                } else {
                    let window = rest.trim();
                    crate::models::check_context(window)
                        .map(|()| context_window = Some(window.to_ascii_lowercase()))
                }
            } else if let Some(rest) = line.strip_prefix("kind:") {
                if kind.is_some() {
                    Err(anyhow!("kind: is given twice; a plan has one"))
                } else {
                    parse_kind(rest).map(|k| kind = Some(k))
                }
            } else if let Some(rest) = line.strip_prefix("checks:") {
                let mode = rest.trim().to_ascii_lowercase();
                if checks.is_some() {
                    Err(anyhow!("checks: is given twice; a plan has one"))
                } else {
                    crate::profile::PlanChecks::parse(&mode)
                        .map(|mode| checks = Some(mode))
                        .ok_or_else(|| {
                            anyhow!(
                                "checks: takes local, ci or auto (where checks its folders' pull \
                                 request CI also runs go), got {:?}",
                                rest.trim()
                            )
                        })
                }
            } else if let Some(rest) = line.strip_prefix("wait:") {
                let off = rest.trim().eq_ignore_ascii_case("off");
                if off && wait_off {
                    Err(anyhow!("wait: off is given twice"))
                } else if (off && !waits.is_empty()) || (!off && wait_off) {
                    Err(anyhow!(
                        "wait: off has the plan wait for nothing: leave out its other wait: lines"
                    ))
                } else if off {
                    wait_off = true;
                    Ok(())
                } else {
                    waits::parse_line(rest, &mut waits).and_then(|()| match waits.last() {
                        Some(wait) => waits::refuse_superseded_wait(wait, &supersedes),
                        None => Ok(()),
                    })
                }
            } else if let Some(rest) = line.strip_prefix("supersedes:") {
                waits::parse_supersedes(rest, &mut supersedes, &waits)
            } else if let Some(rest) = line.strip_prefix("priority:") {
                if priority.is_some() {
                    Err(anyhow!("priority: is given twice; a plan has one"))
                } else {
                    parse_priority(rest).map(|p| priority = Some(p))
                }
            } else if let Some(rest) = line.strip_prefix("about:") {
                let (continuation, next) = continuation_after(&lines, at);
                n = next;
                if about.is_some() {
                    Err(anyhow!("about: is given twice; a plan has one"))
                } else {
                    parse_about(rest, &continuation).map(|a| about = Some(a))
                }
            } else {
                let (continuation, next) = continuation_after(&lines, at);
                n = next;
                parse_step(line, &continuation).map(|s| steps.push(s))
            };
            if let Err(e) = parsed {
                errors.push(format!("line {}: {e}", at + 1));
            }
        }
        let plan = Plan {
            claims,
            steps,
            tracker,
            track,
            project,
            retro_off,
            delegate_off,
            resume_off,
            model,
            effort,
            context_window,
            kind,
            about,
            checks,
            waits,
            wait_off,
            supersedes,
            priority,
        };
        (plan, errors)
    }

    pub(super) fn apply_model_defaults(&self, step: &mut Step) {
        if step.runs_model() {
            if step.model.is_none() {
                step.model.clone_from(&self.model);
            }
            if step.effort.is_none() {
                step.effort.clone_from(&self.effort);
            }
            if step.context_window.is_none() {
                step.context_window.clone_from(&self.context_window);
            }
        }
    }

    pub fn run_issue(&self) -> Option<&NamedIssue> {
        match &self.track {
            Some(Track::Issue(issue)) => Some(issue),
            _ => None,
        }
    }

    /// The work item in Azure Boards the run works on (`track: ado:<organization>/<project>#N`,
    /// #1891), if the plan names one.
    pub fn run_work_item(&self) -> Option<&NamedWorkItem> {
        match &self.track {
            Some(Track::WorkItem(item)) => Some(item),
            _ => None,
        }
    }

    /// The GitHub repository a plan names for the run (`owner/repo`), before linked tracker
    /// defaults: none when `tracker:` names an Azure Boards project (see
    /// [`Plan::boards_tracker`]). `tracker:` may name its host too (see [`Plan::tracking_host`]).
    pub fn tracking_repo(&self) -> Option<&str> {
        self.tracker
            .as_deref()
            .filter(|tracker| !crate::tracker::names_boards(tracker))
            .map(|tracker| split_tracker_host(tracker).1)
            .or_else(|| self.run_issue()?.repo())
    }

    /// The host of [`Plan::tracking_repo`], when the plan names one (`tracker: host/owner/repo`,
    /// or without a `tracker:`, `track: host/owner/repo#N`); else the profile's GitHub host is
    /// the run's.
    pub fn tracking_host(&self) -> Option<&str> {
        match self
            .tracker
            .as_deref()
            .filter(|tracker| !crate::tracker::names_boards(tracker))
        {
            Some(tracker) => split_tracker_host(tracker).0,
            None => self.run_issue()?.host(),
        }
    }

    /// The Azure DevOps project whose Azure Boards track the run (`ado:<organization>/<project>`),
    /// if the plan names one: in `tracker:`, or with the work item `track:` names.
    pub fn boards_tracker(&self) -> Option<&str> {
        self.tracker
            .as_deref()
            .filter(|tracker| crate::tracker::names_boards(tracker))
            .or_else(|| Some(self.run_work_item()?.project.as_str()))
    }

    /// Whether the plan names existing issues in `track:` or `issue=`.
    pub fn names_issues(&self) -> bool {
        self.run_issue().is_some() || self.steps.iter().any(|s| s.issue.is_some())
    }

    /// With a profile's default repository, also catches bare and qualified references
    /// to the same issue when the plan itself doesn't name their repository. A run tracked in
    /// Azure Boards names no GitHub issue, and the work item `track:` names is in the project
    /// `tracker:` names, if it names one.
    pub(crate) fn check_issues(&self, default_repo: Option<&str>) -> Result<()> {
        if let (Some(tracker), Some(item)) = (&self.tracker, self.run_work_item()) {
            let parsed = |text: &str| crate::tracker::BoardsProject::parse(text).ok();
            if !parsed(tracker)
                .zip(parsed(&item.project))
                .is_some_and(|(tracker, item)| tracker.same(&item))
            {
                bail!(
                    "tracker: {tracker} conflicts with track: {item}; they must name the same \
                     Azure DevOps project"
                );
            }
        }
        if let Some(project) = self.boards_tracker()
            && self.names_issues()
        {
            let named = match self.run_work_item() {
                Some(item) if self.tracker.is_none() => format!("track: {item}"),
                _ => format!("tracker: {project}"),
            };
            bail!(
                "{named} tracks the run in Azure Boards, where track: #N and issue= can't name \
                 GitHub issues: leave them out, or track the run on GitHub with tracker: \
                 owner/repo"
            );
        }
        let run = self.run_issue();
        if let (Some(named), Some(issue)) = (self.tracker.as_deref(), run)
            && !crate::tracker::names_boards(named)
        {
            let (host, repo) = split_tracker_host(named);
            let other = |mine: Option<&str>, theirs: Option<&str>| {
                mine.zip(theirs)
                    .is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b))
            };
            if other(Some(repo), issue.repo()) || other(host, issue.host()) {
                bail!(
                    "tracker: {named} conflicts with track: {issue}; they must name the same \
                     repository"
                );
            }
        }
        // In a project, its repositories say where an issue named without a host or a
        // repository is (see crate::tracker::IssueResolver), which this check doesn't know.
        let (repo, host) = match self.project {
            Some(_) => (None, None),
            None => (self.tracking_repo().or(default_repo), self.tracking_host()),
        };
        let key = |issue: &NamedIssue| -> IssueKey {
            let (repo, number) = issue.identity(repo);
            let host = issue.host().or(host).map(str::to_ascii_lowercase);
            (host, repo, number)
        };
        self.check_own_issues(|issue| Ok(key(issue)), run.map(key))
    }

    /// Checks that no step works on the run's own issue (`run`, as `key` tells it), and no two
    /// steps on one, whatever forms the plan names them in: `key` tells an issue from any other.
    pub(crate) fn check_own_issues(
        &self,
        key: impl Fn(&NamedIssue) -> Result<IssueKey>,
        run_key: Option<IssueKey>,
    ) -> Result<()> {
        let run = self.run_issue();
        let mut issues = HashMap::new();
        for step in &self.steps {
            let Some(issue) = &step.issue else { continue };
            let issue_key = key(issue).with_context(|| format!("step '{}'", step.id))?;
            if let Some(run) = run.filter(|_| run_key.as_ref() == Some(&issue_key)) {
                bail!(
                    "step '{}' works on {issue}, the run's own issue (track: {run}); its steps get sub-issues",
                    step.id
                );
            }
            if let Some(other) = issues.insert(issue_key, step.id.as_str()) {
                bail!(
                    "steps '{other}' and '{}' both work on issue {issue}; a step has its own issue",
                    step.id
                );
            }
        }
        Ok(())
    }

    /// Unique ids, known dependencies and claims, sensible options and no cycles.
    pub fn validate(&self) -> Result<()> {
        if self.steps.is_empty() {
            bail!("the plan has no steps");
        }
        if self.model.is_some() {
            let mut providers = self
                .steps
                .iter()
                .filter(|s| s.runs_model())
                .map(|s| s.provider);
            if let Some(first) = providers.next()
                && providers.any(|p| p != first)
            {
                bail!(
                    "model: needs all model steps to use the same provider; give each step its own model= instead"
                );
            }
        }
        let mut claim_ids = HashMap::new();
        for claim in &self.claims {
            if claim_ids.insert(claim.id.as_str(), claim).is_some() {
                bail!("claim '{}' is defined twice", claim.id);
            }
        }
        let mut seen = HashMap::new();
        for step in &self.steps {
            if seen.insert(step.id.as_str(), step).is_some() {
                bail!("step '{}' is defined twice", step.id);
            }
        }
        self.check_issues(None)?;
        for step in &self.steps {
            if let Some(why) = step.workiq_refusal() {
                bail!("{why}");
            }
            if step.is_workiq()
                && let Some(id) = &step.agent
                && !valid_workiq_agent_id(id)
            {
                bail!(
                    "@workiq step '{}': agent= needs a Work IQ agent id, got {id:?}",
                    step.id
                );
            }
            for dep in &step.after {
                if dep == &step.id {
                    bail!("step '{}' can't depend on itself", step.id);
                }
                if !seen.contains_key(dep.as_str()) {
                    bail!("step '{}' depends on unknown step '{dep}'", step.id);
                }
            }
            if let Some(claim) = step
                .claims
                .iter()
                .find(|c| !claim_ids.contains_key(c.as_str()))
            {
                bail!(
                    "step '{}' proves unknown claim '{claim}'; define it first with a line: claim: {claim} <what must be true>",
                    step.id
                );
            }
            // Each step whose work it applies runs before it (#2309: several, for a fan-in).
            if !step.is_workiq()
                && let Some(apply) = step.apply.iter().find(|a| !step.after.contains(a))
            {
                bail!(
                    "step '{}' applies the work of '{apply}', so it must run after it (after {apply})",
                    step.id
                );
            }
            if step.attempts.is_some() && step.checks.is_empty() {
                bail!(
                    "step '{}' sets attempts but no checks to retry on (verify=...)",
                    step.id
                );
            }
            if step.approve
                && (!step.checks.is_empty() || !step.apply.is_empty() || step.share.is_some())
            {
                bail!(
                    "approval step '{}' can't have checks, a folder or a patch",
                    step.id
                );
            }
            if step.approve && step.save.is_some() {
                bail!("approval step '{}' has no result to save", step.id);
            }
            if step.approve && !step.workiq.is_empty() {
                bail!(
                    "approval step '{}' is a person's decision: it has no task to search Microsoft 365 for (workiq=)",
                    step.id
                );
            }
            if step.approve && step.agent.is_some() {
                bail!(
                    "approval step '{}' is a person's decision: it can't act as an agent",
                    step.id
                );
            }
            if step.approve && matches!(step.target, Target::Squad(_)) {
                bail!("approval step '{}' needs a person: @name or @me", step.id);
            }
            if step.team.is_some()
                && (!step.checks.is_empty()
                    || step.attempts.is_some()
                    || !step.apply.is_empty()
                    || !step.mcp.is_empty()
                    || step.agent.is_some())
            {
                bail!(
                    "team step '{}' is done and proven by the lead's team plan: it can't have checks, attempts, apply=, mcp= or agent=",
                    step.id
                );
            }
        }
        // Kahn's algorithm: whatever can't be ordered is on a cycle.
        let mut pending: BTreeMap<&str, usize> = self
            .steps
            .iter()
            .map(|s| (s.id.as_str(), s.after.len()))
            .collect();
        let mut ready: Vec<&str> = pending
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(id, _)| *id)
            .collect();
        while let Some(done) = ready.pop() {
            pending.remove(done);
            for step in &self.steps {
                if step.after.iter().any(|d| d == done)
                    && let Some(n) = pending.get_mut(step.id.as_str())
                {
                    *n -= 1;
                    if *n == 0 {
                        ready.push(step.id.as_str());
                    }
                }
            }
        }
        if !pending.is_empty() {
            let stuck: Vec<&str> = pending.keys().copied().collect();
            bail!("dependency cycle between steps: {}", stuck.join(", "));
        }
        self.check_changes()?;
        for step in self.steps.iter().filter(|s| s.pr) {
            let place = format!(
                "{}:{}",
                step.target,
                step.share.as_deref().unwrap_or_default()
            );
            let sources = pr_sources(self, step);
            if sources.is_empty() {
                bail!(
                    "pull request step '{}' comes after no step that works in {place}: there is no work to open it with",
                    step.id
                );
            }
            let here: Vec<_> = sources
                .iter()
                .copied()
                .filter(|s| matches!(step.target, Target::Squad(_)) || s.target == step.target)
                .collect();
            let ends = chain_ends(self, &here);
            if ends.len() > 1 {
                // A fan-in joins them: one step that applies the work of each (#2309).
                let ids: Vec<&str> = ends.iter().map(|s| s.id.as_str()).collect();
                let join = free_id(self, "join");
                bail!(
                    "pull request step '{pr}' comes after steps {and} that work in {place} on separate branches: a step builds on others' work only with apply=, so join theirs in one step and open the pull request after it, e.g. {join} after {list} {place} apply={list} Join the work of {and}, with {pr} after {join}; or open a pull request for each",
                    pr = step.id,
                    list = ids.join(","),
                    and = ids.join(" and "),
                );
            }
            let before = ancestors(self, &step.id);
            for previous in previous_prs(self, step, &before) {
                if !pr_sources(self, previous)
                    .iter()
                    .any(|work| same_pr_folder(work, step))
                {
                    continue;
                }
                if let Some(source) = sources
                    .iter()
                    .find(|s| !ancestors(self, &s.id).contains(&previous.id))
                {
                    bail!(
                        "pull request step '{}' comes after step '{}' in {place}, but that work doesn't wait for pull request step '{}': run it after that pull request merges",
                        step.id,
                        source.id,
                        previous.id
                    );
                }
            }
        }
        Ok(())
    }

    /// The rules of `@workiq apply=STEP` steps (docs/work-iq.md, section 7): STEP is a step
    /// that proposes (no sign-off, pull request or other apply step), the apply step runs
    /// after it through your own sign-off (`approve @me`: the changes are made with your
    /// account), and no other step makes the same changes.
    fn check_changes(&self) -> Result<()> {
        let mut makers: HashMap<&str, &str> = HashMap::new();
        for step in &self.steps {
            let Some(proposer) = step.applies_changes() else {
                continue;
            };
            let id = &step.id;
            let Some(source) = self.steps.iter().find(|s| s.id == proposer) else {
                bail!("@workiq step '{id}' makes the changes of unknown step '{proposer}'");
            };
            if source.approve || source.pr || source.applies_changes().is_some() {
                bail!(
                    "@workiq step '{id}' makes the Microsoft 365 changes step '{proposer}' proposes, but '{proposer}' {}: name the step whose result proposes them",
                    if source.approve {
                        "is a sign-off"
                    } else if source.pr {
                        "opens a pull request"
                    } else {
                        "makes changes itself"
                    }
                );
            }
            let fix = format!(
                "sign them off in between, e.g. ok after {proposer} approve @me Make these changes? and {id} after ok @workiq apply={proposer}"
            );
            let before = ancestors(self, id);
            if !before.contains(proposer) {
                bail!(
                    "@workiq step '{id}' makes the Microsoft 365 changes step '{proposer}' proposes, so it runs after it; {fix}"
                );
            }
            let signoffs: Vec<&Step> = self
                .steps
                .iter()
                .filter(|s| {
                    s.approve && before.contains(&s.id) && ancestors(self, &s.id).contains(proposer)
                })
                .collect();
            if !signoffs
                .iter()
                .any(|s| s.target == Target::Peer("me".into()))
            {
                bail!(
                    "@workiq step '{id}' makes the Microsoft 365 changes step '{proposer}' proposes with your account, so {}; {fix}",
                    if signoffs.is_empty() {
                        "you sign them off first".to_owned()
                    } else {
                        format!(
                            "only your own sign-off counts (approve @me), not {}",
                            signoffs
                                .iter()
                                .map(|s| s.target.to_string())
                                .collect::<Vec<_>>()
                                .join(" or ")
                        )
                    }
                );
            }
            if let Some(other) = makers.insert(proposer, id) {
                bail!(
                    "steps '{other}' and '{id}' both make the Microsoft 365 changes step '{proposer}' proposes; a change is made once"
                );
            }
        }
        Ok(())
    }
}

fn parse_claim(rest: &str) -> Result<ClaimDef> {
    let rest = rest.trim();
    let (id, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    validate_name(id).map_err(|_| anyhow!("invalid claim id {id:?}"))?;
    let text = text.trim();
    if text.is_empty() {
        bail!("claim {id} needs a statement: claim: {id} <what must be true>");
    }
    Ok(ClaimDef {
        id: id.to_owned(),
        text: text.to_owned(),
    })
}

/// What a step line looks like, for error messages.
const STEP_FORM: &str = "a step line is: name [after steps] @peer[:folder] or #squad [options] what to do, e.g. fix @alice:app skill=implement-change Fix the parser";

const RESERVED_STEP_NAMES: &[&str] = &["online", "pause", "offline", "now"];

/// What the plan editor's palette (ui/plan-text.js) writes for a new step's task and a
/// new claim's statement, for you to type over.
pub(super) const TODO_TASK: &str = "What to do";
pub(super) const TODO_CLAIM: &str = "What must be true at the end";

/// Step options (`name=value`, before what to do).
const STEP_OPTIONS: &[&str] = &[
    "verify", "force", "attempts", "claims", "claim", "apply", "context", "skill", "skills", "mcp",
    "save", "agent", "levels", "timeout", "issue", "workiq", "model", "effort", "pin", "os",
    "access", "expect",
];

/// Who decides on the messages that ask code owners for approval (#4783), for the refusals of
/// `tell=` and [`sets_message`].
const OWNER_SETS_MESSAGE: &str = "only the owner sets whether and where code owners are asked for approval, who is named and what it says (proofkin repo notify, or Settings › Merging)";

/// Whether `key` would set a channel, a person or text for the message that asks code owners
/// for approval (#4783). No step takes such an option: before a pull request step's title it is
/// refused, so that it isn't read as the title's first word.
fn sets_message(key: &str) -> bool {
    key.starts_with("tell-")
        || matches!(
            key,
            "channel"
                | "teams-channel"
                | "mention"
                | "mentions"
                | "mention-channel"
                | "mail"
                | "notify"
                | "remind"
                | "working-hours"
                | "person"
                | "people"
                | "recipients"
                | "message"
                | "text"
        )
}

/// How plan text is written, for a model that writes a plan (see [`crate::plan_draft`]):
/// every kind of line and step, and every option, [`Plan::parse`] takes. A test fails when
/// the parser takes one this doesn't name.
pub const FORMAT: &str = "\
One setting, claim, step or comment per line:
- `// comment`: ignored.
- `retro: off`: don't write planning lessons after this run; at most one.
- `resume: off`: leave a run stopped for the owner, even if it stopped for a machine reason.
- `kind: bug|feature|enhancement|docs|task`: what kind of work the plan is, at most one, \
before the claims and steps: `bug` (something that works wrong), `feature` (something new), \
`enhancement` (something that works, made better), `docs` (documentation only) or `task` \
(work that isn't a change to a repository, such as a document, research, a \
decision or an event). The issues a tracked run makes get its type and label.
- `priority: urgent|high|normal|low`: how much the plan's work matters, at most one, before \
the claims and steps; without it, `normal`. Where its work waits for room (a squad member, a \
peer's free slot, or plans that change the same files that become ready at once), the boss \
starts the higher priority first, then the order its owner set by hand, then the earliest. \
Write it only when the goal or the issue says how much the work matters: `urgent` for urgent \
work or a hotfix, `high` for work that goes before other work, `low` for work that can wait.
- `about: summary`: the plan's description in Markdown, at most one, before the claims and \
steps. Lines indented under it continue it, kept as written; at most 6,000 characters in \
all. Its first line is its summary: the title of the run's new issue unless `track:` names \
one. The run's issue holds the whole description.
- `model: name`, `effort: minimal|low|medium|high|xhigh|max` and `context: max|default`: before \
the claims and steps, at most one of each. They set defaults for the steps a model runs, not \
`approve`, `pr`, `team` or `@workiq` steps. A step's own `model=`, `effort=` or \
`context=max|default` wins. `model:` needs all model steps to use the same provider; otherwise \
give each step its own `model=`. Model names use letters, digits and -._:/@+.
- `claim: ID what must be true`: a claim the plan proves (ID: letters, digits, '-', '_' or \
'.'). Only passing checks (`verify=` on a step with `claims=ID`) or a sign-off (`approve` \
with `claims=ID`) prove it. Optional: the plan check passes a plan without claims.
- `tracker: owner/repo` (or `tracker: host/owner/repo` for a repository on another host the \
owner has an account on, such as a GHE.com one): the repository the run and its new step \
issues are tracked in, with the account mapped to it on its host, at most one. A bare #N in \
`track:` or `issue=` refers to the run's repository, but in a `project:` to the project's \
tracker, or its only repository; it can't make #N one outside the project. Without it, the \
run uses the tracker \
the repository it works in maps to (`proofkin tracker link <tracker> --repo <repository>`), \
else the linked tracker (the tasks tracker for `kind: task` if linked) for a repository on \
its host or none, unless a qualified `track:` names another repository. Neither explicit \
form needs a linked tracker. \
`tracker: ado:organization/project` tracks the run in that Azure DevOps project's Azure \
Boards instead: the run gets a work item of the project's backlog type and each step a Task \
under it, with the account of a repository connected in that project; such a plan names no \
GitHub issue (no `track: #N`, `track: owner/repo#N` or `issue=`).
- `track: #N` (the run works on issue N), `track: owner/repo#N` (also chooses the run's \
repository, which must match `tracker:` if given; `host/owner/repo#N` or the issue's address, \
`https://host/owner/repo/issues/N`, names its host too), `track: ado:organization/project#N` (the \
run works on work item N of that Azure DevOps project's Azure Boards: its Tasks go under that \
work item and its comments go there, and the work item keeps its state; it tracks the run in \
that project, which must match `tracker:` if given), `track: a title` (a new issue with that \
title), or `track: off` (don't track the run): at most one. Without it, a run with a \
tracking repository gets a new issue. A step's `issue=` can't be the run's own `track: #N` \
or `track: owner/repo#N`: name the same issue one way, not both.
- `project: name`: the project of several repositories (`proofkin project create`) the \
plan's work is in, at most one. Its run is tracked in the project's tracker unless \
`tracker:`, `track: owner/repo#N` or `track: ado:organization/project#N` names another, and \
its pull requests merge in the project's order: one in a repository that lands later waits \
until the plan's pull requests in those that land before it merge. `owner/repo#N` that names \
one of its repositories is on that repository's host. When it names no tracker and has \
several repositories, write which issue you mean instead of a bare #N.
- `delegate: off`: keep this plan's sign-offs and declined pull request comments for people, even if the profile delegates \
its own sign-offs to the boss's model.
- `checks: local|ci|auto`: where steps whose work goes to a `pr` step run the checks their \
folder's pull request CI also runs, at most one: `local` on the worker, `ci` left to the pull \
request's CI, `auto` wherever they finished faster in recent runs (CI while either time is \
unknown). Without it, the profile's setting decides (`local` by default).
- `wait: #N`, `wait: owner/repo#N` or `wait: plan N`: hold the whole plan, before any step \
starts, until issue N of the plans' tracker repository is closed as completed (a pull \
request: merged), or until plan N (running or run here) has finished with its pull requests \
merged. A plan may have several, each once. If what it waits for fails, or is closed as not \
planned, the plan waits for its owner. Use it for plans that change the same files as a \
running plan, so their pull requests don't conflict.
- `supersedes: #N, owner/repo#N`: the pull requests the plan takes over, redoing their work in \
its own (`#N`: a pull request of the repository its steps' folders are in); commas or spaces \
between them, each once, and several lines add up. They make the plan no wait: `wait: \
overlapping` adds none for them, and the plan has no `wait:` line for one, since each closes \
only once the plan's own pull request merges.
- A step: `id [after a,b] [approve|team|pr] who [or #squad] [using provider] [options] what to do`.

A step's id is letters, digits, '-', '_' or '.', and unique in the plan. `after a,b` runs it \
once steps a and b are done, and gives it their results; steps run in parallel where they \
can, and a step whose prerequisites failed is skipped. Lines indented under a step's line \
are more of what it does, kept as written.

Who runs a step:
- `@peer:folder`: that peer's agent, in a folder it shares with you (`@peer` alone: its \
data folder).
- `#squad:folder`: the least busy online member of the squad (`#squad` alone: its data \
folder).
- `#any:folder`: a squad that is built in: every peer on your allowlist, so the least busy \
connected peer that can run the step there (`#any` alone: its data folder).
- `using copilot`, `using claude` or `using codex`, after who runs it, picks the provider \
(default: copilot): the peer must run it.
- `@peer:folder or #squad`: a fallback for a step pinned to a peer: while the peer isn't \
connected the step goes to the squad at once, and while it waits on the peer for a free slot \
(or for the peer to resume) it moves to the squad after `move-after=N` minutes (1 to 1440, \
default 10). Not for sign-offs, pull request, team or `@workiq` steps.
- A model step pinned to a peer without `or #squad` follows its folder's squad when its peer \
stays away: while the peer is offline, on standby or asleep it waits `move-after=N` minutes \
(default 10), then moves to the squad the plan's other steps or the folder's plan conventions \
use there, else to `#any`, to a member with the folder and the access it needs. `pin=strict` \
keeps it waiting for its peer instead; not with `or #squad` or `move-after=`, nor on a squad step.

A model step's options are `key=value` words after who runs it and before what to do (the \
first word that isn't one starts what to do). Lists are a,b, and add up when repeated; the \
others are given once:
- `verify=a,b`: checks run after the model as signed proof of the work: the folder's own \
(they need full access in it) or built-in ones (most need only read access). For Rust \
dependency changes, list the built-in `deps` first, e.g. `verify=deps,fmt,clippy`. The \
runtime updates Cargo.lock before the other checks run. `deps` needs full access in a \
folder shared with --worktrees and a committed Cargo.lock at its root. The built-in `changed` \
runs the Rust tests the step's change adds or edits and the unit tests of the source files it \
changes, never a whole integration test file nor the whole suite (CI runs that); a model step \
whose work goes to a pull request uses `verify=fmt,clippy,changed` to run them before the pull \
request opens. `changed` needs full access. The built-in `hooks` runs the repository's own \
pre-commit and commit-msg hooks (pre-commit, husky, lefthook or a `core.hooksPath` folder) on \
a copy of the step's changes, with the base branch's hook config and the scripts its hooks run, \
never the step's copies. They run in the worker's OS sandbox, with no network and writing only \
in a scratch folder (Bubblewrap on Linux, Seatbelt on macOS; a worker without one, such as \
Windows, fails the check without running them). The worker's pre-commit cache is read-only to \
them, so a hook tool or hook environment the worker lacks fails the check as \"missing on this \
worker\", apart from the hooks' own failures: that isn't the step's fault. It needs full access.
- `force=a,b`: checks that run even when the step's change touches none of the files they \
check, and that the step runs too (as `verify=`). Otherwise the worker skips such a check and \
signs it as not affected: `changed` and the folder's `clippy` and `fmt` (when they run only \
`cargo clippy` or `cargo fmt`) skip a change with no Rust code, manifest or tool settings, such \
as a docs-only one.
- `attempts=N` (1 to 5): the model tries again after failed checks or if it leaves no work \
that a later `apply=` or pull request step needs; needs `verify=`.
- `claims=ID,ID` (or `claim=ID`): the claims the step's checks prove.
- `apply=a,b`: it starts from the work (the commit) of earlier steps, and runs after each of \
them (`after a,b`). With one step, it starts from that step's work. With several (a fan-in), it \
starts from the first's work and merges the others' onto it in the order given: work they \
share from an earlier step is merged once, and a conflict is left in its folder for its model \
to resolve. A fan-in runs only on a peer whose release merges the work of each step it applies \
(the plan check names one that doesn't). A pull request step after a fan-in opens one pull \
request with all the work it joins.
- `base=RUN:STEP`: it starts from the work step STEP of an earlier evidence run RUN made; \
not with `apply=`, and it needs a folder.
- `model=name` and `effort=minimal|low|medium|high|xhigh|max`: the model and reasoning \
effort its task runs at (the peer must allow them). Without these, use the plan's \
defaults if set, then the named agent's model if set, then the peer's defaults.
- `context=max` or `context=default`: the context window its task runs on: `max` the largest \
its model offers on its provider, `default` the provider's normal one. Windows vary by model \
and provider. Without it, the plan's `context:` if set, then the peer's default (`max` unless \
its owner says otherwise); a window the peer's owner refuses runs on the largest allowed.
- `skill=a,b` (or `skills=a,b`): skills its model follows.
- `agent=name` (or `agent=name@version`, a factory agent's release): it acts as that agent: \
the agent's instructions first, its skills and MCP servers added.
- `mcp=a,b`: MCP servers of the folder its model may use.
- `context=topic,topic` (or `context=all`): knowledge topics put in its prompt. Among \
`context=`'s items, `max` and `default` name the context window and every other item a topic \
(`context=max,arch` is both); a topic named max or default is put in only by `context=all`.
- `save=topic`: its verified result is saved as that knowledge topic.
- `workiq=all` (or `workiq=email,meetings,files,teams,people,connectors`): its own words \
are searched in Microsoft 365 with Work IQ first, and what is found goes in front of its \
task (Work IQ must be signed in).
- `issue=#N` or `issue=owner/repo#N` (or `host/owner/repo#N`, or the issue's address): the \
step works on that issue and gets its text. A \
step's `issue=` can't be the run's own `track: #N` or `track: owner/repo#N`: name the same \
issue one way, not both.
- `timeout=30m` (s, m, h or d; at most 7d): the longest its task may run; then it is \
cancelled. Only the time its task runs counts: not the time it waits at its peer before it \
starts (for a free slot, its machine, a folder or the peer to come back), nor paused time, \
nor the time its checks run after its model.
- `os=linux` (or `windows`, `macos`; a list a,b): the operating systems its runs, tests or \
builds need. The plan check warns when no member of its squad (or the peer it names) runs one, \
by the system each last reported; it doesn't change where the step runs. The check also reads \
a clear request in what to do (`Run the tests on Linux`, `then build it on macOS`, `once the \
loops pass on Windows`), but not a system only mentioned (`the test that fails on Windows`, \
`CI runs on Linux`): give `os=` when the step needs a system its words only name.
- `access=read`: its task only reads: its member runs its model read-only in the folder, \
whatever access you have there (read tools, no shell, no writes), and only a member whose \
release does that runs it. Only on a step a model runs, and not with `verify=`, `attempts=`, \
`apply=`, `base=` or `mcp=`.
- `expect=pattern`: what its model's whole answer must match, else the step fails and is not \
tried again: one word of plain text without spaces, letter case ignored, where `*` stands for \
any text, line breaks included. A word anywhere in the answer is `expect=*word*`. Only on a \
step a model runs, at most one. Say in what to do which words to answer with. (Any step a \
model runs also fails when its answer's last line starts with `NOT DONE:`; its model is told \
so, and what to do needn't say it.)

Other kinds of step:
- `id after x approve @person [claims=ID] [changes=N] [delegate=off] what to approve`: a sign-off: that \
person (`@me`: you) approves the work so far before the steps after it go on. `changes=N` \
(0 to 5, default 2): how many times they may ask for changes, which the work before it \
makes. An explicit `changes=N` on your own sign-off (`approve @me`) also lets you have \
read-only `@workiq` steps revised. `delegate=off` keeps this sign-off for you. Sign-offs \
for Microsoft 365 changes always wait for you. A sign-off has no folder, `verify=`, `apply=`, `base=`, \
`save=`, `workiq=`, `agent=`, `model=`, `effort=`, `context=max|default`, `os=` or `expect=`, and isn't for a squad.
- `id after x pr @peer:folder [reviewers=me,peer,#squad,login] [approvers=auto|ask|people|none] [labels=a,b] [update=off] [comments=off] [ci=off] [tell=off] [draft=on] [merge=owner|hold] [delegate=off] [title]`: opens a pull request \
with the work before it in that folder that isn't already covered by an earlier pull request \
step it waits for. The peer that holds the clone opens it (the folder must take pull request \
steps), and the step succeeds only once the pull request merges. With `pr #squad:folder`, \
the member that commits the branch opens it. \
`reviewers=` (or `reviewer=`; at most 10, or `none`): who is asked to \
review it (default: those who signed off before it). On Azure Repos it also takes Azure DevOps \
users by email, asked as optional reviewers, or as required ones with a `!` after the email \
(`reviewers=ada@example.com,bo@example.com!`). Peers that review the repository's pull \
requests for you review it with their own GitHub account: those `reviewers=` names (a \
`#squad` names its members), else one, a code owner of the changed paths if any, never the \
one whose work it is while another can. `approvers=` says who is asked for the approvals \
it lacks, code-owned paths first: `auto` (the default) asks peers that approve automatically \
on their owners' conditions, then those that ask their owners, then people; `ask` only peers \
that ask their owners, then people; `people` only people; `none` no one. \
`labels=windows,ci` (at most 10): labels the step adds to the pull request when it opens it, \
with those the plan conventions of its folder's repository give (`pr_labels:`), so that a \
workflow that runs on a label runs before the merge; on Azure Repos they are its tags. `comments=off` leaves \
review threads to people, and `ci=off` leaves failed checks to people. \
`update=off` leaves conflicts with the base for people to resolve. \
`tell=off`, its only value, keeps the boss from telling code owners in Teams that this pull \
request needs their approval; only the owner turns those messages on and sets their channel, \
people and text, never a plan. \
`draft=on` opens a draft that the step marks ready for review once checks and reviews allow it. \
`merge=owner` leaves the merge to the owner even when the boss is set to merge automatically. \
`merge=hold` starts with its merge held: the step keeps the pull request ready, and the boss \
merges it only once you release the hold. \
`delegate=off` leaves the pull request's declined review comments to people. \
Of the other options it takes only `timeout=` and `issue=`, and no `using`.
- `id team @lead:folder [levels=N] what to do`: hands the task to that lead, whose own team \
does it, in a folder that takes team steps. `levels=N` (1 to 3): how many levels down it \
may go. It has no `verify=`, `attempts=`, `apply=`, `base=`, `mcp=`, `agent=`, `model=`, \
`effort=`, `context=max|default`, `os=` or `expect=`.
- `id [after x] @workiq [agent=id] [save=topic] question`: asks Microsoft 365 through Work \
IQ (it must be signed in), with the results of the steps it runs after; `agent=` names a \
Work IQ agent. Its answer is context for the steps after it, never proof: it has no folder, \
`approve`, `team`, `claims=`, `verify=`, `attempts=`, `base=`, `mcp=`, `skill=`, `context=`, \
`workiq=`, `model=`, `effort=`, `os=` or `expect=`.
- `id after ok @workiq apply=STEP`: makes the Microsoft 365 changes step STEP's result \
proposes, with your account, once you signed them off: it runs after STEP through your own \
sign-off (`ok after STEP approve @me Make these changes?`), the profile must allow changes, \
and it needs no text.
- `id [after x] online @peer`, `id [after x] pause @peer`, `id [after x] offline @peer [now]`:
the boss changes one peer's availability with its permission, or for its own digital worker.
Only `offline` takes `now` (stops running steps); otherwise it waits for the peer to go idle.
No folder, squad, `@me`, `@workiq`, options or task text.";

/// The longest `timeout=` a step may have (a week).
pub(super) const MAX_TIMEOUT: u64 = 7 * 24 * 3600;

/// Seconds in a step's `timeout=` value: a number and a unit (s, m, h or d).
pub(crate) fn parse_timeout(value: &str) -> Result<u64> {
    let digits = value.chars().take_while(char::is_ascii_digit).count();
    let (n, unit) = value.split_at(digits);
    let n: u64 = n.parse().map_err(|_| {
        anyhow!("timeout= needs a number and a unit, e.g. 30m or 2h, got {value:?}")
    })?;
    let secs = match unit {
        "s" | "sec" | "secs" => n,
        "m" | "min" | "mins" => n.saturating_mul(60),
        "h" | "hr" | "hrs" => n.saturating_mul(3600),
        "d" | "day" | "days" => n.saturating_mul(86_400),
        _ => bail!("timeout= needs a unit (s, m, h or d), e.g. 30m, got {value:?}"),
    };
    if secs == 0 || secs > MAX_TIMEOUT {
        bail!("timeout= must be more than 0 and at most 7 days, got {value:?}");
    }
    Ok(secs)
}

/// `secs` as a step's timeout reads: "30m", "2h", "45s".
pub fn timeout_text(secs: u64) -> String {
    match secs {
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

/// Whether `word` sets a step option.
pub(crate) fn is_option(word: &str) -> bool {
    word.split_once('=')
        .is_some_and(|(key, value)| !value.is_empty() && STEP_OPTIONS.contains(&key))
}

/// `text` without its backtick code spans (one or more backticks, closed by a run of the
/// same length; an unclosed one quotes to the end), each replaced by a space.
pub(super) fn without_code_spans(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '`' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let open = chars[i..].iter().take_while(|&&c| c == '`').count();
        let mut j = i + open;
        let mut end = chars.len();
        while j < chars.len() {
            if chars[j] == '`' {
                let run = chars[j..].iter().take_while(|&&c| c == '`').count();
                if run == open {
                    end = j + run;
                    break;
                }
                j += run;
            } else {
                j += 1;
            }
        }
        out.push(' ');
        i = end;
    }
    out
}

/// Adds an option's comma-separated values to `list`: repeating an option adds to it.
fn add(list: &mut Vec<String>, value: &str) {
    for v in value.split(',').map(str::trim).filter(|v| !v.is_empty()) {
        if !list.iter().any(|have| have == v) {
            list.push(v.to_owned());
        }
    }
}

/// The lines after the step line `lines[at]` that are indented more than it, with their
/// common indentation removed and blank lines between them kept, and the index of the
/// first line after them. A blank line followed by a line not indented more ends the step.
pub(crate) fn continuation_after(lines: &[&str], at: usize) -> (String, usize) {
    let indent = |l: &str| l.chars().take_while(|c| c.is_whitespace()).count();
    let base = indent(lines[at]);
    let mut end = at + 1;
    let mut last = at;
    while end < lines.len() {
        let l = lines[end];
        if l.trim().is_empty() {
            end += 1;
        } else if indent(l) > base {
            end += 1;
            last = end - 1;
        } else {
            break;
        }
    }
    if last == at {
        return (String::new(), at + 1);
    }
    let body = &lines[at + 1..=last];
    let common = body
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| indent(l))
        .min()
        .unwrap_or(0);
    let text = body
        .iter()
        .map(|l| {
            let l = l.trim_end();
            l.char_indices().nth(common).map_or("", |(i, _)| &l[i..])
        })
        .collect::<Vec<_>>()
        .join("\n");
    (text, last + 1)
}

/// Where the task text of step line `line` starts, as a byte offset into it: after its name,
/// `after`, kind, who runs it and the options [`parse_step`] reads before what to do. None when
/// the parser doesn't take the line as a step, or its task text is all on the lines under it.
pub(crate) fn step_text_at(line: &str) -> Option<usize> {
    // Lines under it, so a step whose text is all there parses: its first line then has none.
    let step = parse_step(line, "x").ok()?;
    let first = step.prompt.strip_suffix("\nx")?;
    let words = first.split_whitespace().count();
    let starts: Vec<usize> = line
        .char_indices()
        .filter(|&(i, c)| {
            !c.is_whitespace()
                && line[..i]
                    .chars()
                    .next_back()
                    .is_none_or(char::is_whitespace)
        })
        .map(|(i, _)| i)
        .collect();
    let at = starts.len().checked_sub(words)?;
    (words > 0).then(|| starts[at])
}

/// `text`, a plan's, without its steps' `expect=` options (#4569): an older parser would take
/// one as the start of the step's task. What the steps are told stays as it is.
pub(crate) fn without_expect(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let step = parse_step(line, "x").is_ok();
        if step {
            let (options, task) = line.split_at(step_text_at(line).unwrap_or(line.len()));
            let kept: String = options
                .split_inclusive(char::is_whitespace)
                .filter(|word| !word.starts_with("expect="))
                .collect();
            out[at] = format!("{kept}{task}").trim_end().to_owned();
        }
        at = if step || line.trim_start().starts_with("about:") {
            continuation_after(&lines, at).1
        } else {
            at + 1
        };
    }
    out.join("\n")
}

fn parse_step(line: &str, continuation: &str) -> Result<Step> {
    let mut words = line.split_whitespace().peekable();
    let id = words.next().context("missing step id")?.to_owned();
    if validate_name(&id).is_err() {
        if id.contains('=') {
            bail!("starts with the option {id}, but {STEP_FORM}");
        }
        if id.starts_with(['@', '#']) {
            bail!("starts with who runs it ({id}), but {STEP_FORM}");
        }
        bail!("invalid step name {id:?}: use letters, digits, '-', '_' or '.'");
    }
    if RESERVED_STEP_NAMES.contains(&id.as_str()) {
        bail!("{id:?} is reserved; choose another step name");
    }
    let mut after = Vec::new();
    if words.peek() == Some(&"after") {
        words.next();
        let deps = words
            .next()
            .context("'after' needs step ids, e.g. after a,b")?;
        after = deps
            .split(',')
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .collect();
    }
    let approve = words.peek() == Some(&"approve");
    if approve {
        words.next();
    }
    let team = !approve && words.peek() == Some(&"team");
    if team {
        words.next();
    }
    let pr = !approve && !team && words.peek() == Some(&"pr");
    if pr {
        words.next();
    }
    let control = if !approve && !team && !pr {
        match words.peek().copied() {
            Some("online") => Some(ControlState::Online),
            Some("pause") => Some(ControlState::Paused),
            Some("offline") => Some(ControlState::Offline),
            _ => None,
        }
    } else {
        None
    };
    if control.is_some() {
        words.next();
    }
    let target = words.next().with_context(|| {
        if control.is_some() {
            "an availability step needs a peer (@peer)".to_owned()
        } else {
            format!("who runs it is missing; {STEP_FORM}")
        }
    })?;
    let availability = if let Some(state) = control {
        let mut action = AvailabilityStep { state, now: false };
        let kind = action.keyword();
        if !target.strip_prefix('@').is_some_and(|peer| {
            !matches!(peer, "me" | WORKIQ_TARGET) && validate_name(peer).is_ok()
        }) {
            bail!(
                "{kind} needs a peer (@peer), not a folder, squad, @me or @workiq; got {target:?}"
            );
        }
        if words.peek() == Some(&"now") {
            if state != ControlState::Offline {
                bail!("'now' is only for offline steps (offline @peer now)");
            }
            words.next();
            action.now = true;
        }
        if let Some(word) = words.peek() {
            bail!("{kind} steps take no options or task text; unexpected {word:?} after @peer");
        }
        if !continuation.is_empty() {
            bail!("{kind} steps take no task text, including indented lines");
        }
        Some(action)
    } else {
        None
    };
    let Some(rest) = target
        .strip_prefix('@')
        .or_else(|| target.strip_prefix('#'))
    else {
        bail!(
            "who runs it (@peer, @peer:folder or #squad) comes after the step's name, got {target:?}"
        );
    };
    let (name, share) = match rest.split_once(':') {
        Some((name, share)) => (name, Some(share.to_owned()).filter(|s| !s.is_empty())),
        None => (rest, None),
    };
    validate_name(name).map_err(|_| anyhow!("invalid target {target:?}"))?;
    let target = if target.starts_with('@') && name == WORKIQ_TARGET {
        Target::Workiq
    } else if target.starts_with('@') {
        Target::Peer(name.to_owned())
    } else {
        Target::Squad(name.to_owned())
    };
    // `or #squad`: where it goes when it can't start on its peer.
    let mut fallback: Option<Fallback> = None;
    if words.peek() == Some(&"or") && words.clone().nth(1).is_some_and(|w| w.starts_with('#')) {
        words.next();
        let given = words.next().expect("peeked");
        let squad = &given[1..];
        if squad.contains(':') {
            bail!(
                "'or {given}' takes no folder: the step runs in its own folder there; write or #{}",
                squad.split(':').next().unwrap_or_default()
            );
        }
        validate_name(squad).map_err(|_| anyhow!("invalid squad {given:?} after 'or'"))?;
        let pinned = matches!(&target, Target::Peer(peer) if peer != "me");
        let kind = if approve {
            Some("a sign-off needs its person")
        } else if pr {
            Some("a pull request step stays with the peer that holds its branch")
        } else if team {
            Some("a team step needs its lead")
        } else if !pinned {
            Some("only a step pinned to a peer (@peer:folder) has a fallback squad")
        } else {
            None
        };
        if let Some(why) = kind {
            bail!("step '{id}' can't have 'or {given}': {why}");
        }
        fallback = Some(Fallback {
            squad: squad.to_owned(),
            move_after: None,
        });
    }
    let mut provider = Provider::Copilot;
    let mut using = false;
    let (mut checks, mut attempts, mut claims) = (Vec::new(), None, Vec::new());
    let mut force: Vec<String> = Vec::new();
    let mut apply: Vec<String> = Vec::new();
    let (mut context, mut save, mut skills, mut mcp) = (Vec::new(), None, Vec::new(), Vec::new());
    let mut agent = None;
    let mut workiq = Vec::new();
    let (mut model, mut effort, mut context_window) = (None, None, None::<String>);
    let (mut levels, mut timeout, mut issue) = (None, None, None);
    let mut reviewers: Option<Vec<String>> = None;
    let mut labels: Option<Vec<String>> = None;
    let mut approvers = None;
    let (mut update_off, mut comments_off, mut draft) = (false, false, false);
    let mut ci_off = false;
    let mut tell_off = false;
    let mut merge_owner = false;
    let mut merge_hold = false;
    let mut delegate_off = false;
    let mut changes: Option<u32> = None;
    let mut base: Option<String> = None;
    let mut pin = Pin::default();
    let mut os: Vec<String> = Vec::new();
    let mut read_only = false;
    let mut expect: Option<String> = None;
    let mut once = std::collections::HashSet::new();
    loop {
        match words.peek().copied() {
            Some("using") => {
                words.next();
                let name = words.next().context("'using' needs a provider")?;
                provider = clap::ValueEnum::from_str(name, true)
                    .map_err(|_| anyhow!("unknown provider {name:?}"))?;
                using = true;
            }
            Some(word) if word.contains('=') => {
                let (key, value) = word.split_once('=').expect("contains '='");
                if matches!(
                    key,
                    "attempts"
                        | "apply"
                        | "save"
                        | "agent"
                        | "levels"
                        | "timeout"
                        | "issue"
                        | "model"
                        | "effort"
                        | "changes"
                        | "delegate"
                        | "base"
                        | "update"
                        | "comments"
                        | "ci"
                        | "tell"
                        | "draft"
                        | "merge"
                        | "approvers"
                        | "move-after"
                        | "pin"
                        | "access"
                        | "expect"
                ) && !once.insert(key)
                {
                    bail!("{key}= is given twice; a step has one");
                }
                match key {
                    "move-after" => {
                        let n: u64 = value.parse().map_err(|_| {
                            anyhow!("move-after= needs a number of minutes, got {value:?}")
                        })?;
                        if !(1..=MAX_MOVE_AFTER).contains(&n) {
                            bail!("move-after= must be between 1 and {MAX_MOVE_AFTER} minutes");
                        }
                        // With `or #squad`, its fallback's; else how long it waits while its
                        // peer is away before it follows its folder's squad (#1943).
                        match &mut fallback {
                            Some(fallback) => fallback.move_after = Some(n),
                            None => pin.move_after = Some(n),
                        }
                    }
                    "pin" => {
                        let squad = value.strip_prefix("own:");
                        if !matches!(value, "strict" | "own")
                            && !squad.is_some_and(crate::profile::name_ok)
                        {
                            bail!(
                                "pin= only takes 'strict' (it keeps the step on its peer), 'own' (and only while that peer is your own) or 'own:<squad>' (and in that squad); got {value:?}"
                            );
                        }
                        pin.strict = true;
                        pin.own = value != "strict";
                        pin.squad = squad.map(str::to_owned);
                    }
                    "access" => {
                        if value != "read" {
                            bail!(
                                "access= only takes 'read' (its task only reads its folder); got {value:?}"
                            );
                        }
                        read_only = true;
                    }
                    "expect" => {
                        if value.is_empty() {
                            bail!(
                                "expect= needs a pattern the step's answer must match: one word without spaces, where * stands for any text, e.g. expect=*done*"
                            );
                        }
                        expect = Some(value.to_owned());
                    }
                    "delegate" => {
                        if !approve && !pr {
                            bail!("delegate=off is only for sign-offs and pull request steps");
                        }
                        if !value.eq_ignore_ascii_case("off") {
                            bail!(
                                "delegate= only takes 'off'; leave it out to use the profile setting"
                            );
                        }
                        delegate_off = true;
                    }
                    "verify" => add(&mut checks, value),
                    // A forced check is one the step runs too (#2884).
                    "force" => {
                        add(&mut force, value);
                        add(&mut checks, value);
                    }
                    "model" => {
                        crate::models::check_name(value).map_err(|_| {
                            anyhow!(
                                "model= needs a model's name, e.g. model=claude-sonnet-5.5, got {value:?}"
                            )
                        })?;
                        model = Some(value.to_owned());
                    }
                    "effort" => {
                        crate::models::check_effort(value).map_err(|_| {
                            anyhow!(
                                "effort= needs a reasoning effort ({}), got {value:?}",
                                crate::models::EFFORTS.join(", ")
                            )
                        })?;
                        effort = Some(value.to_ascii_lowercase());
                    }
                    "attempts" => {
                        let n: u32 = value
                            .parse()
                            .map_err(|_| anyhow!("attempts must be a number, got {value:?}"))?;
                        if !(1..=crate::evidence::MAX_ATTEMPTS).contains(&n) {
                            bail!(
                                "attempts must be between 1 and {}",
                                crate::evidence::MAX_ATTEMPTS
                            );
                        }
                        attempts = Some(n);
                    }
                    "claims" | "claim" => add(&mut claims, value),
                    // The steps whose work it starts from, in order: the first's, then the
                    // others' merged onto it (#2309).
                    "apply" => add(&mut apply, value),
                    // `max` and `default` name the step's context window; the rest are topics.
                    "context" => {
                        for item in value.split(',').map(str::trim).filter(|v| !v.is_empty()) {
                            if !crate::models::is_context(item) {
                                add(&mut context, item);
                                continue;
                            }
                            let window = item.to_ascii_lowercase();
                            if context_window.as_ref().is_some_and(|have| *have != window) {
                                bail!(
                                    "context= names one context window ({}) per step",
                                    crate::models::CONTEXTS.join(" or ")
                                );
                            }
                            context_window = Some(window);
                        }
                    }
                    "skill" | "skills" => add(&mut skills, value),
                    "workiq" => add_workiq(&mut workiq, value)?,
                    "os" => add_os(&mut os, value)?,
                    "mcp" => {
                        add(&mut mcp, value);
                        if let Some(bad) = mcp.iter().find(|m| validate_name(m).is_err()) {
                            bail!("mcp= needs MCP server names, got {bad:?}");
                        }
                    }
                    "save" => {
                        validate_name(value)
                            .map_err(|_| anyhow!("save= needs a topic name, got {value:?}"))?;
                        crate::knowledge::check_writable(value)
                            .map_err(|e| anyhow!("save= can't write it: {e:#}"))?;
                        save = Some(value.to_owned());
                    }
                    "agent" if target == Target::Workiq => {
                        if !valid_workiq_agent_id(value) {
                            bail!(
                                "agent= on a @workiq step needs a Work IQ agent id (letters, digits and - _ . : @, at most {MAX_WORKIQ_AGENT_ID} characters), got {value:?}"
                            );
                        }
                        agent = Some(value.to_owned());
                    }
                    "agent" => {
                        let (base, version) = match value.split_once('@') {
                            Some((base, version)) => (base, Some(version)),
                            None => (value, None),
                        };
                        let bad = || {
                            anyhow!(
                                "agent= needs an agent's name, or a factory agent's name@version (e.g. fin-analyst@1.2.0), got {value:?}"
                            )
                        };
                        validate_name(base).map_err(|_| bad())?;
                        if let Some(version) = version {
                            version
                                .parse::<crate::factory::release::Version>()
                                .map_err(|_| bad())?;
                        }
                        agent = Some(value.to_owned());
                    }
                    "levels" => {
                        let n: u32 = value
                            .parse()
                            .map_err(|_| anyhow!("levels must be a number, got {value:?}"))?;
                        if !(1..=crate::team::MAX_LEVELS).contains(&n) {
                            bail!("levels must be between 1 and {}", crate::team::MAX_LEVELS);
                        }
                        levels = Some(n);
                    }
                    "timeout" => timeout = Some(parse_timeout(value)?),
                    "issue" => {
                        issue = Some(
                            crate::tracker::parse_issue_ref(value)
                                .map_err(|e| anyhow!("issue= {e:#}"))?
                                .ok_or_else(|| {
                                    anyhow!(
                                        "issue= needs an issue number, e.g. issue=#12 or \
                                         issue=owner/repo#12 (or host/owner/repo#12, or the \
                                         issue's address), got {value:?}"
                                    )
                                })?,
                        );
                    }
                    "reviewers" | "reviewer" => {
                        add(reviewers.get_or_insert_with(Vec::new), value);
                    }
                    "labels" => add(labels.get_or_insert_with(Vec::new), value),
                    "approvers" => {
                        if !pr {
                            bail!(
                                "approvers= is for pull request steps (name after steps pr @peer:folder or #squad:folder)"
                            );
                        }
                        let parsed = crate::pulls::peer_approve::Approvers::parse(value);
                        approvers = Some(parsed.ok_or_else(|| {
                            anyhow!("approvers= takes auto, ask, people or none, got {value:?}")
                        })?);
                    }
                    "update" | "comments" | "ci" => {
                        if !pr {
                            bail!(
                                "{key}= is for pull request steps (name after steps pr @peer:folder or #squad:folder)"
                            );
                        }
                        if value != "off" {
                            bail!(
                                "use {key}=off to leave pull request {key} to people, got {value:?}"
                            );
                        }
                        match key {
                            "update" => update_off = true,
                            "comments" => comments_off = true,
                            _ => ci_off = true,
                        }
                    }
                    "tell" => {
                        if !pr {
                            bail!(
                                "tell= is for pull request steps (name after steps pr @peer:folder or #squad:folder), and only takes 'off': {OWNER_SETS_MESSAGE}"
                            );
                        }
                        if value != "off" {
                            bail!(
                                "tell= only takes 'off' (no message to code owners about this pull request), got {value:?}: {OWNER_SETS_MESSAGE}"
                            );
                        }
                        tell_off = true;
                    }
                    "draft" => {
                        if !pr {
                            bail!(
                                "draft= is for pull request steps (name after steps pr @peer:folder or #squad:folder)"
                            );
                        }
                        if value != "on" {
                            bail!("use draft=on to open a draft pull request, got {value:?}");
                        }
                        draft = true;
                    }
                    "merge" => {
                        if !pr {
                            bail!("merge= is only for pull request steps");
                        }
                        match value {
                            "owner" => merge_owner = true,
                            "hold" => merge_hold = true,
                            _ => bail!(
                                "merge= takes 'owner' or 'hold'; leave it out to use the profile \
                                 setting"
                            ),
                        }
                    }
                    "changes" => {
                        let n: u32 = value.parse().map_err(|_| {
                            anyhow!("changes= needs a number of rounds, got {value:?}")
                        })?;
                        if n > MAX_CHANGE_ROUNDS {
                            bail!("changes= allows at most {MAX_CHANGE_ROUNDS} rounds");
                        }
                        changes = Some(n);
                    }
                    "base" => {
                        let named = value
                            .split_once(':')
                            .filter(|(run, step)| {
                                validate_name(run).is_ok() && validate_name(step).is_ok()
                            })
                            .is_some();
                        if !named {
                            bail!(
                                "base= needs an evidence run and its step, e.g. base=20261124-031414-851a6:impl, got {value:?}"
                            );
                        }
                        base = Some(value.to_owned());
                    }
                    _ if pr && sets_message(key) => bail!(
                        "a pull request step takes no {key}=: {OWNER_SETS_MESSAGE}; a plan can only turn the message off, with tell=off"
                    ),
                    _ => break,
                }
                words.next();
            }
            _ => break,
        }
    }
    let mut prompt = words.collect::<Vec<_>>().join(" ");
    if !continuation.is_empty() {
        let lead = continuation.trim_start_matches('\n');
        prompt = if prompt.is_empty() {
            lead.to_owned()
        } else {
            format!("{prompt}\n{continuation}")
        };
    }
    if prompt.is_empty()
        && !pr
        && availability.is_none()
        && !(target == Target::Workiq && !apply.is_empty())
    {
        bail!("missing the task prompt: what to do comes last, after who runs it and the options");
    }
    if pr {
        let given = [
            ("using", using),
            ("force=", !force.is_empty()),
            ("verify=", !checks.is_empty()),
            ("attempts=", attempts.is_some()),
            ("claims=", !claims.is_empty()),
            ("apply=", !apply.is_empty()),
            ("context=", !context.is_empty() || context_window.is_some()),
            ("save=", save.is_some()),
            ("skill=", !skills.is_empty()),
            ("mcp=", !mcp.is_empty()),
            ("agent=", agent.is_some()),
            ("workiq=", !workiq.is_empty()),
            ("model=", model.is_some()),
            ("effort=", effort.is_some()),
            ("levels=", levels.is_some()),
            ("os=", !os.is_empty()),
        ];
        if let Some((what, _)) = given.iter().find(|(_, present)| *present) {
            bail!(
                "pull request step '{id}' opens a pull request with the work before it: it can't have {what}"
            );
        }
        let valid_target = matches!(&target, Target::Peer(name) if name != "me")
            || matches!(&target, Target::Squad(_));
        if !valid_target || share.is_none() {
            bail!("pull request step '{id}' needs @peer:folder or #squad:folder");
        }
    }
    if let Some(list) = &mut reviewers {
        if !pr {
            bail!(
                "reviewers= is for pull request steps (name after steps pr @peer:folder or #squad:folder)"
            );
        }
        check_reviewers(list)?;
    }
    if let Some(list) = &labels {
        if !pr {
            bail!(
                "labels= is for pull request steps (name after steps pr @peer:folder or #squad:folder)"
            );
        }
        check_labels("labels=", list)?;
    }
    if changes.is_some() && !approve {
        bail!(
            "changes= is for sign-offs (name after steps approve @person): how many times the approver may ask for changes"
        );
    }
    if base.is_some() {
        if approve || team || pr || target == Target::Workiq {
            bail!(
                "base= is for steps a model does in a folder: step '{id}' {}",
                if approve {
                    "is a person's sign-off"
                } else if team {
                    "is a team step"
                } else if pr {
                    "opens a pull request with the work before it"
                } else {
                    "is answered by Work IQ"
                }
            );
        }
        if !apply.is_empty() {
            bail!(
                "step '{id}' starts from one earlier work: base= (another run's) or apply= (this run's), not both"
            );
        }
        if share.is_none() {
            bail!("step '{id}' has base=, so it needs a folder: @peer:folder or #squad:folder");
        }
    }
    if levels.is_some() && target == Target::Workiq {
        bail!(
            "@workiq step '{id}' can't have levels=: an answer from Microsoft 365 is context and never proof"
        );
    }
    if levels.is_some() && !team {
        bail!("levels= is for team steps (name team @lead ...)");
    }
    // A step pinned to a peer follows its folder's squad when its peer stays away, unless it
    // is strict (#1943).
    let pinned = matches!(&target, Target::Peer(peer) if peer != "me") && !approve;
    if pin.strict {
        let named = if pin.own { "pin=own" } else { "pin=strict" };
        if !pinned || pr || team {
            bail!(
                "{named} is for a step a model runs pinned to a peer (@peer:folder): it keeps the step there; step '{id}' {}",
                if approve {
                    "is a person's sign-off"
                } else if pr {
                    "opens a pull request, which stays with the peer that holds its branch"
                } else if team {
                    "is a team step, which stays with its lead"
                } else {
                    "isn't pinned to a peer"
                }
            );
        }
        if fallback.is_some() {
            bail!(
                "step '{id}' can't have both {named} and 'or #squad': {named} keeps it on its peer"
            );
        }
        if pin.move_after.is_some() {
            bail!("step '{id}' can't have both {named} and move-after=: it never moves");
        }
    }
    if pin.move_after.is_some() && (!pinned || pr || team) {
        bail!(
            "move-after= is for a step a model runs pinned to a peer (@peer:folder move-after=N, or @peer:folder or #squad move-after=N): how many minutes it waits on its peer before it moves to its squad"
        );
    }
    // Options only a step a model runs takes: its model, effort and context window, and the
    // systems its runs need (`os=`).
    let model_option = if model.is_some() {
        Some("model=".to_owned())
    } else if effort.is_some() {
        Some("effort=".to_owned())
    } else {
        context_window
            .as_ref()
            .map(|window| format!("context={window}"))
            .or_else(|| (!os.is_empty()).then(|| "os=".to_owned()))
    };
    if let Some(option) = model_option
        && (approve || team || target == Target::Workiq)
    {
        bail!(
            "{option} is for steps a model runs; step '{id}' {}",
            if approve {
                "is a person's sign-off"
            } else if team {
                "is a team step: its lead's team plan says who runs what"
            } else {
                "is answered by Work IQ"
            }
        );
    }
    // A step that only reads has its model read its folder (#2618): nothing it would apply,
    // run or reach beyond it.
    if read_only {
        let kind = if approve {
            Some("is a person's sign-off")
        } else if pr {
            Some("opens a pull request with the work before it")
        } else if team {
            Some("is a team step: its lead's team plan says who runs what")
        } else if target == Target::Workiq {
            Some("is answered by Work IQ")
        } else if availability.is_some() {
            Some("changes a peer's availability")
        } else {
            None
        };
        if let Some(kind) = kind {
            bail!("access=read is for steps a model runs; step '{id}' {kind}");
        }
        let given = [
            ("force=", !force.is_empty()),
            ("verify=", !checks.is_empty()),
            ("attempts=", attempts.is_some()),
            ("apply=", !apply.is_empty()),
            ("base=", base.is_some()),
            ("mcp=", !mcp.is_empty()),
        ];
        if let Some((what, _)) = given.iter().find(|(_, present)| *present) {
            bail!(
                "step '{id}' has access=read: its task only reads its folder, so it can't have {what}"
            );
        }
    }
    // What the model's answer must match (#4569): only a model answers in its own words.
    if expect.is_some() {
        let kind = if approve {
            Some("is a person's sign-off")
        } else if pr {
            Some("opens a pull request with the work before it")
        } else if team {
            Some("is a team step: its lead's team plan says who runs what")
        } else if target == Target::Workiq {
            Some("is answered by Work IQ")
        } else {
            None
        };
        if let Some(kind) = kind {
            bail!("expect= is for steps a model runs; step '{id}' {kind}");
        }
    }
    let step = Step {
        id,
        after,
        target,
        share,
        provider,
        prompt,
        brief: String::new(),
        checks,
        force,
        attempts,
        claims,
        apply,
        approve,
        delegate_off,
        context,
        save,
        skills,
        skill_sections: Vec::new(),
        shared: Vec::new(),
        mcp,
        agent,
        team: team.then(|| levels.unwrap_or(1)),
        timeout,
        issue,
        m365: None,
        workiq,
        model,
        effort,
        context_window,
        pr,
        availability,
        reviewers,
        approvers,
        update_off,
        comments_off,
        ci_off,
        tell_off,
        draft,
        labels: labels.unwrap_or_default(),
        merge_owner,
        merge_hold,
        changes,
        base,
        fallback,
        pin,
        os,
        read_only,
        expect,
    };
    if let Some(why) = step.workiq_refusal() {
        bail!("{why}");
    }
    Ok(step)
}

/// Checks the reviewers a step names (see [`Step::reviewers`]): GitHub logins, Azure DevOps
/// users by email (required ones with [`crate::pulls::REQUIRED_REVIEWER`] after them), peer
/// names, `#squad`s (whose members that review pull requests are asked to, #1127) or `me`, at
/// most [`MAX_REVIEWERS`] (each once), or `none` alone, which leaves `list` empty.
fn check_reviewers(list: &mut Vec<String>) -> Result<()> {
    if list.is_empty() {
        bail!(
            "reviewers= needs GitHub logins, Azure DevOps users by email, peer names, #squads, me or none"
        );
    }
    let known = |r: &str| {
        let squad = r
            .strip_prefix('#')
            .is_some_and(|name| SquadStore::check_name(name).is_ok() || name == ANY_SQUAD);
        squad || validate_name(r).is_ok() || crate::github::login_ok(r)
    };
    if let Some(bad) = list
        .iter()
        .find(|r| !known(r) && crate::pulls::azure_reviewer(r).is_none())
    {
        if bad
            .strip_suffix(crate::pulls::REQUIRED_REVIEWER)
            .is_some_and(known)
        {
            bail!(
                "reviewers= makes only Azure DevOps users required, by email with a '{}' after it (ada@example.com{}), got {bad:?}",
                crate::pulls::REQUIRED_REVIEWER,
                crate::pulls::REQUIRED_REVIEWER
            );
        }
        bail!(
            "reviewers= needs GitHub logins, Azure DevOps users by email, peer names, me or none, got {bad:?}"
        );
    }
    let named = std::mem::take(list);
    for name in &named {
        crate::pulls::add_reviewer(list, name);
    }
    if list.iter().any(|r| r.eq_ignore_ascii_case("none")) {
        if list.len() > 1 {
            bail!("reviewers=none asks no one; don't name reviewers with it");
        }
        list.clear();
    }
    if list.len() > MAX_REVIEWERS {
        bail!("reviewers= names at most {MAX_REVIEWERS} reviewers");
    }
    Ok(())
}

/// The reviewers `value` names as `reviewers=` does (commas or spaces between them, a
/// leading `@` left off), checked; empty for `none`.
pub fn parse_reviewers(value: &str) -> Result<Vec<String>> {
    let mut list = Vec::new();
    for name in value.split(|c: char| c == ',' || c.is_whitespace()) {
        add(&mut list, name.trim_start_matches('@'));
    }
    check_reviewers(&mut list)?;
    Ok(list)
}

/// Checks the labels `what` names (a pull request step's `labels=`, or the plan conventions'
/// `pr_labels:`): at least one, each a name GitHub takes ([`label_ok`]), at most
/// [`MAX_LABELS`].
pub(super) fn check_labels(what: &str, labels: &[String]) -> Result<()> {
    if labels.is_empty() {
        bail!("{what} needs label names, such as windows");
    }
    if let Some(bad) = labels.iter().find(|label| !label_ok(label)) {
        bail!(
            "{what} names {bad:?}, which can't be a label: a label has at most \
             {MAX_LABEL_CHARS} characters, and no comma or control character"
        );
    }
    if labels.len() > MAX_LABELS {
        bail!("{what} names at most {MAX_LABELS} labels");
    }
    Ok(())
}

/// Adds the sources of a `workiq=` value to `list`: `all`, or names from
/// [`WORKIQ_SOURCES`]. Unknown sources are refused, as is `all` next to others.
pub(super) fn add_workiq(list: &mut Vec<String>, value: &str) -> Result<()> {
    let mut given = Vec::new();
    add(&mut given, &value.to_ascii_lowercase());
    if given.is_empty() {
        bail!("workiq= needs sources: {}", workiq_sources_text());
    }
    if let Some(bad) = given
        .iter()
        .find(|s| *s != "all" && !WORKIQ_SOURCES.iter().any(|(name, _)| name == s))
    {
        bail!(
            "workiq= doesn't know the source {bad:?}; use {}",
            workiq_sources_text()
        );
    }
    add(list, &given.join(","));
    if list.len() > 1 && list.iter().any(|s| s == "all") {
        bail!("workiq=all already searches everything; don't list sources with it");
    }
    Ok(())
}

fn workiq_sources_text() -> String {
    let names: Vec<&str> = WORKIQ_SOURCES.iter().map(|(name, _)| *name).collect();
    format!("all or a list of {}", names.join(", "))
}

/// Adds the systems of an `os=` value to `list` (see [`Step::os`]): names from
/// [`super::os_runs::SYSTEMS`], in any case. Others are refused.
fn add_os(list: &mut Vec<String>, value: &str) -> Result<()> {
    let systems = super::os_runs::SYSTEMS.join(", ");
    let mut given = Vec::new();
    add(&mut given, &value.to_ascii_lowercase());
    if given.is_empty() {
        bail!("os= needs a system: {systems}, or a list a,b");
    }
    if let Some(bad) = given
        .iter()
        .find(|os| !super::os_runs::SYSTEMS.contains(&os.as_str()))
    {
        bail!("os= takes {systems}, or a list a,b; got {bad:?}");
    }
    add(list, &given.join(","));
    Ok(())
}

/// `first`, then those of `then` that aren't in it.
pub(super) fn union(first: &[String], then: &[String]) -> Vec<String> {
    let mut all = first.to_vec();
    all.extend(then.iter().filter(|x| !first.contains(x)).cloned());
    all
}

/// The step as it runs as its agent: the agent's skills and MCP servers come first, and
/// its model is the step's unless the step or plan names one.
pub(crate) fn with_agent(step: &Step, plan: &Plan, skills: &Skills) -> Result<Step> {
    let mut step = step.clone();
    plan.apply_model_defaults(&mut step);
    if step.is_workiq() {
        return Ok(step);
    }
    if let Some(name) = &step.agent {
        let agent = skills.agent(name)?;
        step.skills = union(&agent.skills, &step.skills);
        step.mcp = union(&agent.mcp, &step.mcp);
        if step.model.is_none() && step.runs_model() {
            step.model = agent.model.clone();
        }
        // A factory agent's release, as Plan::prepare names it for the run.
        if let Some(version) = &agent.version {
            step.agent = Some(format!("{}@{version}", agent.name));
        }
    }
    Ok(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::PeerInfo;
    use crate::knowledge::KnowledgeBase;
    use crate::llm::Access;
    use crate::plan::rework::redoable;
    use crate::plan::{
        DEFAULT_CHANGE_ROUNDS, DEFAULT_MOVE_AFTER, Recipients, StepState, preflight,
    };
    use crate::shares::ShareInfo;

    #[test]
    fn availability_steps_round_trip_without_a_task() {
        let text = concat!(
            "morning online @devbox\n",
            "quiet after morning pause @devbox\n",
            "night after quiet offline @devbox\n",
            "stop after morning,night offline @devbox now",
        );
        let plan = Plan::parse(text).unwrap();
        let cases = [
            (ControlState::Online, false),
            (ControlState::Paused, false),
            (ControlState::Offline, false),
            (ControlState::Offline, true),
        ];
        for ((step, line), (state, now)) in plan.steps.iter().zip(text.lines()).zip(cases) {
            assert_eq!(step.target, Target::Peer("devbox".into()));
            assert_eq!(step.availability, Some(AvailabilityStep { state, now }));
            assert!(step.share.is_none() && step.prompt.is_empty() && !step.runs_model());
            assert_eq!(step.availability_line().as_deref(), Some(line));
        }
        let json = serde_json::to_string(&plan).unwrap();
        assert_eq!(serde_json::from_str::<Plan>(&json).unwrap(), plan);
    }

    #[test]
    fn availability_steps_refuse_bad_targets_options_text_and_reserved_names() {
        let bad = [
            ("p pause", "needs a peer (@peer)"),
            ("p pause peer", "needs a peer (@peer)"),
            ("p pause @devbox:app", "not a folder"),
            ("p pause @devbox:", "not a folder"),
            ("p pause #dev", "squad"),
            ("p online @me", "@me"),
            ("p offline @workiq", "@workiq"),
            ("p pause @devbox now", "'now' is only for offline"),
            ("p online @devbox now", "'now' is only for offline"),
            ("p offline @devbox now now", "unexpected"),
            ("p offline @devbox using claude", "no options"),
            ("p offline @devbox timeout=1m", "no options"),
            ("p offline @devbox finish it", "no options or task text"),
            (
                "p offline @devbox now\n  finish it",
                "including indented lines",
            ),
        ];
        for (text, why) in bad {
            let error = Plan::parse(text).unwrap_err().to_string();
            assert!(
                error.starts_with("line 1:") && error.contains(why),
                "{text}: {error}"
            );
        }
        for name in ["online", "pause", "offline", "now"] {
            let error = Plan::parse(&format!("{name} @devbox Do it")).unwrap_err();
            assert!(error.to_string().contains("is reserved"), "{error}");
        }
    }

    #[test]
    fn parses_plan_text() {
        let plan = Plan::parse(
            "// release notes\n\
             api @alice:repo Summarize the public API\n\
             \n\
             tests after api #qa:code using claude Write test ideas for it\n\
             report after api,tests @helper Combine both into a status report\n",
        )
        .unwrap();
        assert_eq!(plan.steps.len(), 3);
        let tests = &plan.steps[1];
        assert_eq!(tests.id, "tests");
        assert_eq!(tests.after, ["api"]);
        assert_eq!(tests.target, Target::Squad("qa".into()));
        assert_eq!(tests.share.as_deref(), Some("code"));
        assert_eq!(tests.provider, Provider::Claude);
        assert_eq!(tests.prompt, "Write test ideas for it");
        assert_eq!(plan.steps[0].target, Target::Peer("alice".into()));
        assert_eq!(plan.steps[0].provider, Provider::Copilot);
        assert_eq!(plan.steps[2].after, ["api", "tests"]);
        assert_eq!(plan.steps[2].share, None);

        let err = Plan::parse("a @x\nb nobody do it\nc @y using gpt hi").unwrap_err();
        let err = err.to_string();
        assert!(err.contains("line 1: missing the task prompt"), "{err}");
        assert!(
            err.contains("line 2: who runs it (@peer, @peer:folder or #squad) comes after the step's name, got \"nobody\""),
            "{err}"
        );
        assert!(err.contains("line 3: unknown provider"), "{err}");
        assert!(Plan::parse("// only a comment").is_err());
    }

    #[test]
    fn step_lines_say_what_is_wrong_and_repeated_options_add_up() {
        // What the plan editor makes of clicking two skills, and the same typed out.
        for text in [
            "step1 @worker:repo skill=adr,api-contract What to do",
            "step1 @worker:repo skill=adr skills=api-contract,adr What to do",
        ] {
            assert_eq!(
                Plan::parse(text).unwrap().steps[0].skills,
                ["adr", "api-contract"]
            );
        }
        let step = &Plan::parse("a @x verify=build verify=test,build mcp=web mcp=db do it")
            .unwrap()
            .steps[0];
        assert_eq!(step.checks, ["build", "test"]);
        assert_eq!(step.mcp, ["web", "db"]);

        let fails = |text: &str, expected: &str| {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text:?}: {err}");
        };
        let form = "a step line is: name [after steps] @peer[:folder] or #squad [options] what to do, e.g. fix @alice:app";
        fails(
            "skill=adr skill=api-contract",
            "line 1: starts with the option skill=adr, but a step line is",
        );
        fails("skill=adr skill=api-contract", form);
        fails(
            "@worker:repo Do it",
            "line 1: starts with who runs it (@worker:repo), but",
        );
        fails("a! @x do", "invalid step name \"a!\"");
        fails("a", "who runs it is missing; a step line is");
        fails(
            "a skill=adr do",
            "comes after the step's name, got \"skill=adr\"",
        );
        fails("a ü@x do", "comes after the step's name, got \"ü@x\"");
        fails("a @x save=one save=two do", "save= is given twice");
        fails(
            "a @x verify=t attempts=2 attempts=3 do",
            "attempts= is given twice",
        );
    }

    #[test]
    fn rejects_cycles_and_unknown_dependencies() {
        let cycle = Plan::parse("a after c @x do\nb after a @x do\nc after b @x do\nd @x ok");
        assert!(
            cycle
                .unwrap_err()
                .to_string()
                .contains("cycle between steps: a, b, c")
        );
        let unknown = Plan::parse("a after z @x do").unwrap_err().to_string();
        assert!(unknown.contains("unknown step 'z'"), "{unknown}");
        let own = Plan::parse("a after a @x do").unwrap_err().to_string();
        assert!(own.contains("itself"), "{own}");
        let twice = Plan::parse("a @x do\na @y again").unwrap_err().to_string();
        assert!(twice.contains("defined twice"), "{twice}");
    }

    #[test]
    fn parses_claims_checks_patches_and_approvals() {
        let plan = Plan::parse(
            "claim: C-1 The parser handles empty input\n\
             impl @dev:app using claude verify=test,lint attempts=3 claims=C-1 Fix the parser\n\
             check after impl #qa:app apply=impl verify=test claims=C-1 Review it\n\
             signoff after check approve @alice claims=C-1 Approve the release\n\
             note @bob verify the=prompt words stay in the prompt",
        )
        .unwrap();
        assert_eq!(
            plan.claims,
            [ClaimDef {
                id: "C-1".into(),
                text: "The parser handles empty input".into()
            }]
        );
        let impl_ = &plan.steps[0];
        assert_eq!(impl_.provider, Provider::Claude);
        assert_eq!(impl_.checks, ["test", "lint"]);
        assert_eq!(impl_.attempts, Some(3));
        assert_eq!(impl_.claims, ["C-1"]);
        assert_eq!(impl_.prompt, "Fix the parser");
        assert_eq!(plan.steps[1].apply, ["impl"]);
        let signoff = &plan.steps[2];
        assert!(signoff.approve && !impl_.approve);
        assert_eq!(signoff.target, Target::Peer("alice".into()));
        assert_eq!(signoff.prompt, "Approve the release");
        assert_eq!(
            plan.steps[3].prompt,
            "verify the=prompt words stay in the prompt"
        );

        let fails = |text: &str, expected: &str| {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text:?}: {err}");
        };
        fails("a @x claims=C-9 do", "unknown claim 'C-9'");
        fails("a @x do\nb @x apply=a check", "must run after it");
        fails("a @x attempts=2 do", "no checks to retry on");
        fails(
            "a @x verify=t attempts=9 do",
            "attempts must be between 1 and 5",
        );
        fails("a approve #qa ok?", "needs a person");
        fails(
            "a approve @x:repo ok?",
            "can't have checks, a folder or a patch",
        );
        fails("claim: C-1\na @x do", "needs a statement");
        fails(
            "claim: C-1 x\nclaim: C-1 y\na @x do",
            "claim 'C-1' is defined twice",
        );
        fails("a approve @me save=notes ok?", "no result to save");
        fails("a @x save=../up do", "save= needs a topic name");
    }

    #[test]
    fn a_plan_says_how_its_run_is_tracked_and_its_steps_name_their_issues() {
        let plan = Plan::parse("track: #12\na @x issue=#15 Do it\nb after a @y issue=16 Then this")
            .unwrap();
        assert_eq!(plan.track, Some(Track::Issue(NamedIssue::Local(12))));
        assert_eq!(plan.steps[0].issue, Some(NamedIssue::Local(15)));
        assert_eq!(plan.steps[1].issue, Some(NamedIssue::Local(16)));
        assert_eq!(plan.steps[1].prompt, "Then this");
        assert!(plan.names_issues());
        let track = |text: &str| Plan::parse(text).unwrap().track;
        assert_eq!(
            track("track: Ship the tracker\na @x Do it"),
            Some(Track::New("Ship the tracker".into()))
        );
        assert_eq!(track("track: OFF\na @x Do it"), Some(Track::Off));
        assert!(!Plan::parse("a @x Do it").unwrap().names_issues());
        for (text, expected) in [
            ("track: #x\na @x Do it", "track: #N needs an issue number"),
            ("track:\na @x Do it", "track: needs #<issue number>"),
            (
                "track: #1\ntrack: #2\na @x Do it",
                "line 2: track: is given twice",
            ),
            ("a @x issue=abc Do it", "issue= needs an issue number"),
            ("a @x issue=#1 issue=#2 Do it", "issue= is given twice"),
            (
                "a @x issue=#3 Do it\nb @y issue=3 Do that",
                "both work on issue #3",
            ),
            ("track: #4\na @x issue=#4 Do it", "the run's own issue"),
        ] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text:?}: {err}");
        }
    }

    #[test]
    fn tracker_headers_and_qualified_issues_are_read_without_changing_bare_issues() {
        let plan = Plan::parse("tracker: Acme/tools._-\ntrack: acme/TOOLS._-#12\na @x issue=acme/docs#12 Do it\nb @x issue=#3 Test it").unwrap();
        assert_eq!(plan.tracking_repo(), Some("Acme/tools._-"));
        assert_eq!(plan.run_issue().unwrap().number(), 12);
        assert_eq!(
            plan.steps[0].issue.as_ref().unwrap().repo(),
            Some("acme/docs")
        );
        let saved = serde_json::to_value(&plan).unwrap();
        assert_eq!(saved["steps"][1]["issue"], 3);
        assert_eq!(serde_json::from_value::<Plan>(saved).unwrap(), plan);
        let old = Plan::parse("track: #4\na @x issue=#5 Do it").unwrap();
        let saved = serde_json::to_value(old).unwrap();
        assert_eq!(saved["track"]["issue"], 4);
        assert!(saved.get("tracker").is_none());
        assert_eq!(
            Plan::parse("track: acme/tools#7\na @x Do it")
                .unwrap()
                .tracking_repo(),
            Some("acme/tools")
        );
        for bad in [
            "",
            "acme",
            "ac_me/tools",
            "acme/tools/",
            "host/acme/tools",
            "acme/t ools",
            "acme/",
        ] {
            let err = Plan::parse(&format!("tracker: {bad}\na @x Do it")).unwrap_err();
            assert!(
                err.to_string().contains("tracker: needs owner/repo"),
                "{bad}: {err}"
            );
        }
        let twice = Plan::parse("tracker: acme/app\ntracker: acme/app\na @x Do it").unwrap_err();
        assert!(
            twice
                .to_string()
                .contains("line 2: tracker: is given twice")
        );
        let bad = Plan::parse("a @x issue=acme/docs#0 Do it").unwrap_err();
        assert!(bad.to_string().contains("issue= needs an issue number"));
    }

    #[test]
    fn an_issue_on_a_named_host_is_read_in_track_and_issue_kept_and_never_taken_for_a_title() {
        let hosted = NamedIssue::Hosted {
            host: "corp.ghe.com".into(),
            repo: "acme/app".into(),
            number: 497,
        };
        for form in [
            "corp.ghe.com/acme/app#497",
            "Corp.GHE.com/acme/app#497",
            "https://corp.ghe.com/acme/app/issues/497",
            "https://corp.ghe.com/acme/app/issues/497/",
            "https://corp.ghe.com/acme/app/issues/497?tab=all#issuecomment-1",
        ] {
            let plan = Plan::parse(&format!("track: {form}\na @x Do it")).unwrap();
            assert_eq!(plan.track, Some(Track::Issue(hosted.clone())), "{form}");
            assert_eq!(plan.tracking_repo(), Some("acme/app"));
            assert_eq!(plan.tracking_host(), Some("corp.ghe.com"));
            let plan = Plan::parse(&format!("a @x issue={form} Do it")).unwrap();
            assert_eq!(plan.steps[0].issue.as_ref(), Some(&hosted), "{form}");
            assert_eq!(plan.steps[0].prompt, "Do it");
            let saved = serde_json::to_value(&plan).unwrap();
            assert_eq!(
                serde_json::from_value::<Plan>(saved).unwrap(),
                plan,
                "a saved run keeps the host"
            );
        }
        for wrong in [
            "corp.ghe.com/acme/app#",
            "corp.ghe.com/acme/app#0",
            "corp.ghe.com/acme/app",
            "https://corp.ghe.com/acme/app",
            "https://corp.ghe.com/acme/app/pull/497",
            "https://corp.ghe.com/acme/app/issues/new",
            "https://corp.ghe.com/acme/app/issues/497 Rotate the keys",
        ] {
            let err = Plan::parse(&format!("track: {wrong}\na @x Do it")).unwrap_err();
            assert!(err.to_string().contains("track: "), "{wrong}: {err}");
        }
        for title in ["Fix acme/app#497 on corp.ghe.com", "Move to corp.ghe.com"] {
            let plan = Plan::parse(&format!("track: {title}\na @x Do it")).unwrap();
            assert_eq!(plan.track, Some(Track::New(title.into())));
        }
    }

    #[test]
    fn the_plan_check_compares_the_repository_and_number_of_named_issues() {
        for (text, problem) in [
            (
                "tracker: acme/app\ntrack: acme/docs#4\na @x Do it",
                "conflicts with track:",
            ),
            (
                "tracker: acme/app\ntrack: #4\na @x issue=ACME/App#4 Do it",
                "the run's own issue",
            ),
            (
                "track: Acme/App#4\na @x issue=#4 Do it",
                "the run's own issue",
            ),
            (
                "track: Acme/App#4\na @x issue=acme/app#4 Do it",
                "the run's own issue",
            ),
            (
                "tracker: acme/app\na @x issue=#4 Do it\nb @x issue=ACME/APP#4 Test",
                "both work on issue",
            ),
            (
                "track: corp.ghe.com/acme/app#4\n\
                 a @x issue=https://corp.ghe.com/Acme/App/issues/4 Do it",
                "the run's own issue",
            ),
            (
                "tracker: github.com/acme/app\ntrack: corp.ghe.com/acme/app#4\na @x Do it",
                "conflicts with track:",
            ),
        ] {
            let err = Plan::parse(text).unwrap_err();
            assert!(err.to_string().contains(problem), "{text}: {err}");
        }
        let two_hosts = "track: corp.ghe.com/acme/app#4\na @x issue=github.com/acme/app#4 Do it";
        assert!(Plan::parse(two_hosts).is_ok(), "two issues of one number");
        let plan = Plan::parse("track: #4\na @x issue=ACME/App#4 Do it").unwrap();
        assert!(plan.check_issues(Some("acme/app")).is_err());
        assert!(plan.check_issues(Some("acme/other")).is_ok());
        assert!(Plan::parse("track: acme/app#4\na @x issue=acme/docs#4 Do it").is_ok());
    }

    #[test]
    fn a_plan_says_what_kind_of_work_it_is_in_any_case_and_refuses_another_or_a_second() {
        for (text, kind) in [
            ("bug", Kind::Bug),
            ("Feature", Kind::Feature),
            ("ENHANCEMENT", Kind::Enhancement),
            ("docs", Kind::Docs),
            ("  tAsk ", Kind::Task),
        ] {
            let plan = Plan::parse(&format!("kind:{text}\na @x Do it")).unwrap();
            assert_eq!(plan.kind, Some(kind), "{text:?}");
        }
        let plan = Plan::parse("kind: BUG\na @x Do it").unwrap();
        assert_eq!(serde_json::to_value(&plan).unwrap()["kind"], "bug");
        let refused = "kind: needs one of bug, feature, enhancement, docs, task";
        for (text, expected) in [
            ("kind: chore\na @x Do it", format!("line 1: {refused}")),
            ("a @x Do it\nkind:", format!("line 2: {refused}")),
            ("kind: documentation\na @x Do it", refused.to_owned()),
            (
                "kind: bug\nkind: bug\na @x Do it",
                "line 2: kind: is given twice; a plan has one".to_owned(),
            ),
        ] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(&expected), "{text:?}: {err}");
        }
    }

    #[test]
    fn an_about_line_and_the_lines_indented_under_it_describe_the_plan() {
        let plan = Plan::parse(
            "kind: feature\nabout: Plans  say what they are for\n  **Why**\n\n  - the owner \
             asked\n    - nested\n\nclaim: C-1 It works\na @x claims=C-1 verify=test Do it\n  more",
        )
        .unwrap();
        assert_eq!(
            plan.about.as_deref(),
            Some("Plans  say what they are for\n**Why**\n\n- the owner asked\n  - nested")
        );
        assert_eq!(plan.claims[0].id, "C-1");
        assert_eq!(plan.steps[0].prompt, "Do it\nmore");
        let about = |text: &str| Plan::parse(text).unwrap().about;
        assert_eq!(
            about("about:\n  Summary\n  - more\na @x Do it").as_deref(),
            Some("Summary\n- more")
        );
        assert_eq!(about("a @x Do it\nabout: Last").as_deref(), Some("Last"));
        let long = |n: usize| format!("about: {}\na @x Do it", "é".repeat(n));
        assert_eq!(about(&long(MAX_ABOUT)).unwrap().chars().count(), MAX_ABOUT);
        for (text, expected) in [
            (
                long(MAX_ABOUT + 1),
                "line 1: about: a plan's description has at most 6,000 characters (this one \
                 has 6001)",
            ),
            (
                "about: One\n  more\nabout: Two\na @x Do it".to_owned(),
                "line 3: about: is given twice; a plan has one",
            ),
            (
                "about:\na @x Do it".to_owned(),
                "line 1: about: needs the plan's description",
            ),
        ] {
            let err = Plan::parse(&text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text:?}: {err}");
        }
    }

    #[test]
    fn plans_without_kind_or_about_parse_and_load_as_before() {
        let plan =
            Plan::parse("track: #3\nclaim: C-1 It works\na @x claims=C-1 verify=t Do it").unwrap();
        assert_eq!((plan.kind, plan.about.as_deref()), (None, None));
        let json = serde_json::to_value(&plan).unwrap();
        assert!(
            json.get("kind").is_none() && json.get("about").is_none(),
            "{json}"
        );
        let saved = serde_json::json!({"claims": json["claims"], "steps": json["steps"],
            "track": json["track"]});
        let loaded: Plan = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded, plan);
    }

    #[test]
    fn plan_model_defaults_apply_only_to_model_steps_and_each_override_wins() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        skills
            .add_agent(
                "arch",
                "---\ndescription: Architect\nmodel: claude-opus-5.5\n---\nDesign it.",
            )
            .unwrap();
        let plan = Plan::parse(
            "track: off
model: claude-sonnet-5.5
effort: HIGH
work @alice:app using claude Propose changes
  model: an example in the task text
squad #dev using claude agent=arch Design it
model-only @alice using claude model=claude-haiku-4.5 Edit it
effort-only @alice using claude effort=low Check it
ok after work approve @me Approve the changes
ship after work pr @alice:app
lead team @lead:app Do the follow-up
ask @workiq What changed?
send after ok @workiq apply=work",
        )
        .unwrap();
        assert_eq!(plan.model.as_deref(), Some("claude-sonnet-5.5"));
        assert_eq!(plan.effort.as_deref(), Some("high"));
        assert!(
            plan.steps[0]
                .prompt
                .ends_with("model: an example in the task text")
        );
        let ready = plan.prepare(&kb, &skills).unwrap();
        let choices: Vec<_> = ready
            .steps
            .iter()
            .map(|s| (s.model.as_deref(), s.effort.as_deref()))
            .collect();
        assert_eq!(
            choices,
            [
                (Some("claude-sonnet-5.5"), Some("high")),
                (Some("claude-sonnet-5.5"), Some("high")),
                (Some("claude-haiku-4.5"), Some("high")),
                (Some("claude-sonnet-5.5"), Some("low")),
                (None, None),
                (None, None),
                (None, None),
                (None, None),
                (None, None),
            ]
        );
    }

    #[test]
    fn plan_model_headers_reject_duplicates_bad_values_and_models_for_mixed_providers() {
        let mixed = "a @x Do it\nb @y using claude Check it";
        for (text, expected) in [
            (
                "model: a\nmodel: b\na @x Do it",
                "line 2: model: is given twice",
            ),
            (
                "effort: low\neffort: max\na @x Do it",
                "line 2: effort: is given twice",
            ),
            ("model: two words\na @x Do it", "isn't a model name"),
            ("effort: turbo\na @x Do it", "isn't a reasoning effort"),
        ] {
            let error = Plan::parse(text).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        let error = Plan::parse(&format!("model: a\n{mixed}")).unwrap_err();
        assert!(error.to_string().contains("give each step its own model="));
        assert!(Plan::parse(&format!("effort: low\n{mixed}")).is_ok());
    }

    #[test]
    fn steps_and_plans_name_their_context_window_like_effort_apart_from_knowledge_topics() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path());
        let skills = Skills::new(dir.path().join("skills"));
        kb.write("arch", "Three services.", "").unwrap();
        kb.write("max", "A topic named like a window.", "").unwrap();
        let plan = Plan::parse(
            "context: DEFAULT
a @x context=max Build it
b @x context=arch,Max,arch Design it
c @x context=all Read it
d @x effort=low Check it
ok approve @me Approve it",
        )
        .unwrap();
        assert_eq!(plan.context_window.as_deref(), Some("default"));
        assert_eq!(plan.steps[1].context, ["arch"]);
        let ready = plan.prepare(&kb, &skills).unwrap();
        let windows: Vec<&str> = ready
            .steps
            .iter()
            .map(|s| s.context_window.as_deref().unwrap_or("none"))
            .collect();
        assert_eq!(windows, ["max", "max", "default", "default", "none"]);
        // `max` and `default` name the window, never a topic: a topic named so is put in
        // only by context=all.
        assert!(ready.steps[1].prompt.contains("### Knowledge: arch"));
        assert!(!ready.steps[1].prompt.contains("### Knowledge: max"));
        assert!(ready.steps[2].prompt.contains("### Knowledge: max"));
        let fails = |text: &str, expected: &str| {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text}: {err}");
        };
        fails(
            "a @x context=max,default Do it",
            "context= names one context window (max or default) per step",
        );
        fails(
            "a @x context=max context=DEFAULT Do it",
            "one context window",
        );
        fails(
            "ok approve @me context=max Fine",
            "context=max is for steps a model runs",
        );
        fails("t team @lead:app context=default Do", "is a team step");
        fails("w @workiq context=max Ask", "is answered by Work IQ");
        fails(
            "a @x:app Do it\ns after a pr @x:app context=max",
            "can't have context=",
        );
        fails(
            "context: max\ncontext: max\na @x Do it",
            "line 2: context: is given twice",
        );
        fails("context: huge\na @x Do it", "isn't a context window");
        // A plan's context: that no model step takes is flagged when the plan is checked.
        let unused = Plan::parse("context: max\na @x context=default Do it").unwrap();
        let problems = preflight(
            &unused,
            &[],
            &SquadStore::default(),
            &kb,
            &skills,
            &Recipients::default(),
        );
        assert!(
            problems
                .iter()
                .any(|p| !p.error && p.message.starts_with("context: has no model step")),
            "{problems:?}"
        );
    }

    #[test]
    fn indented_lines_after_a_step_continue_its_task_text() {
        let text = |plan: &str| Plan::parse(plan).unwrap().steps[0].prompt.clone();
        assert_eq!(
            text("a @x Do these:\n  - one\n  - two\nb @x Next"),
            "Do these:\n- one\n- two"
        );
        assert_eq!(
            text("a @x Intro\n  first\n\n  second\n\nb @x Next"),
            "Intro\nfirst\n\nsecond"
        );
        assert_eq!(
            text("a @x Plan:\n    - top\n      - nested\n    - more"),
            "Plan:\n- top\n  - nested\n- more"
        );
        let plan = Plan::parse("a @x One\n  more\nb @x Two").unwrap();
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[1].prompt, "Two");
        assert_eq!(
            text("a @x\n  Starts here\n  - and a list"),
            "Starts here\n- and a list"
        );
    }

    #[test]
    fn plans_indented_uniformly_parse_as_before() {
        let plan = Plan::parse("  a @x One\n  b after a @x Two\n  // note\n").unwrap();
        let tasks: Vec<_> = plan.steps.iter().map(|s| s.prompt.as_str()).collect();
        assert_eq!(tasks, ["One", "Two"]);
    }

    #[test]
    fn option_looking_words_in_continuation_lines_are_text() {
        let plan = Plan::parse("a @x Run it\n  verify=test using claude").unwrap();
        let step = &plan.steps[0];
        assert!(step.checks.is_empty());
        assert_eq!(step.provider, Provider::Copilot);
        assert_eq!(step.prompt, "Run it\nverify=test using claude");
    }

    #[test]
    fn a_step_error_names_its_first_line() {
        let err = Plan::parse("ok @x Fine\nbad nobody text\n  more\n  lines").unwrap_err();
        let err = err.to_string();
        assert!(err.starts_with("line 2: who runs it"), "{err}");
        let err = Plan::parse("a @x Fine\n\nb @x attempts=x\n  more").unwrap_err();
        assert!(
            err.to_string().contains("line 3: attempts must be"),
            "{err}"
        );
    }

    /// `team @lead` hands a step to a lead's team (as many levels down as `levels=`
    /// allows); `timeout=` limits any step. A team step's lead must offer a team plan
    /// in that folder, with edit access, and the team run proves its claims.
    #[test]
    fn team_steps_and_timeouts_parse_and_are_checked() {
        let plan = Plan::parse(
            "claim: C-1 x\n\
             build team @alice:app levels=2 timeout=90m claims=C-1 Build it\n\
             ok after build approve @me timeout=1d Check it",
        )
        .unwrap();
        assert_eq!(
            (plan.steps[0].team, plan.steps[0].timeout),
            (Some(2), Some(5400))
        );
        assert_eq!(plan.steps[1].timeout, Some(86_400));
        assert_eq!(timeout_text(5400), "90m");
        // After who runs it, "team" is a word of the task.
        let words = Plan::parse("x @alice team up with bob").unwrap();
        assert_eq!(
            (words.steps[0].team, words.steps[0].prompt.as_str()),
            (None, "team up with bob")
        );
        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        assert!(err("x team @a verify=test do").contains("proven by the lead's team plan"));
        assert!(err("x @a levels=2 do").contains("levels= is for team steps"));
        assert!(err("x team @a levels=9 do").contains("levels must be between 1 and 3"));
        assert!(err("x @a timeout=soon do").contains("timeout= needs"));
        assert!(err("x @a timeout=8d do").contains("at most 7 days"));

        let lead = |team: bool, access: Access| PeerInfo {
            name: "alice".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: Vec::new(),
            shares: vec![ShareInfo {
                name: "app".into(),
                access,
                team,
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
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("kb"));
        let skills = Skills::new(dir.path().join("skills"));
        let problems = |peer: PeerInfo| -> Vec<String> {
            preflight(
                &plan,
                &[peer],
                &SquadStore::default(),
                &kb,
                &skills,
                &Recipients::default(),
            )
            .into_iter()
            .filter(|p| p.step.as_deref() == Some("build"))
            .map(|p| p.message)
            .collect()
        };
        assert!(problems(lead(false, Access::Full))[0].contains("has no team plan"));
        assert!(problems(lead(true, Access::ReadOnly))[0].contains("needs edit access"));
        // No provider needed, and its claim needs no check of its own.
        assert_eq!(
            problems(lead(true, Access::WorkspaceWrite)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_pull_request_refuses_unordered_work_even_when_there_is_an_earlier_pull_request() {
        for (text, why) in [
            (
                concat!(
                    "add-pause @bob:app Add pause\n",
                    "control @bob:app Add control\n",
                    "ship after add-pause,control pr @bob:app",
                ),
                "steps add-pause and control that work in @bob:app on separate branches",
            ),
            (
                concat!(
                    "add-pause @bob:app Add pause\n",
                    "open-pr after add-pause pr @bob:app\n",
                    "control @bob:app Add control\n",
                    "ship after open-pr,control pr @bob:app",
                ),
                "that work doesn't wait for pull request step 'open-pr'",
            ),
        ] {
            let error = Plan::parse(text).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
    }

    #[test]
    fn a_second_pull_request_in_the_folder_needs_new_work() {
        let error = Plan::parse(concat!(
            "work @bob:app Add pause\n",
            "ship after work pr @bob:app\n",
            "repeat after ship pr @bob:app",
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("'repeat' comes after no step that works in @bob:app"),
            "{error}"
        );
    }

    /// Issue #2309: `apply=a,b` names several earlier steps whose work a step starts from (a
    /// fan-in), in the order given; one `apply=` names one, as before. `apply=` is still given
    /// once, base= still doesn't go with it, and a `@workiq` step makes one step's changes.
    #[test]
    fn apply_names_several_steps_in_order_and_one_as_before() {
        let plan = Plan::parse(
            "core @w1:app Write the core\n\
             tests @w1:app Write the tests\n\
             docs @w1:app Write the docs\n\
             join after docs,core,tests @w1:app apply=tests,core,docs,core Join them\n\
             review after join @w1:app apply=join Review it",
        )
        .unwrap();
        assert_eq!(plan.steps[3].apply, ["tests", "core", "docs"]);
        assert!(plan.steps[3].fans_in());
        assert_eq!(plan.steps[4].apply, ["join"]);
        assert!(!plan.steps[4].fans_in());
        assert!(plan.steps[0].apply.is_empty());
        let fails = |text: &str, expected: &str| {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(expected), "{text:?}: {err}");
        };
        fails(
            "a @x:app do\nb @x:app do\nc after a,b @x:app apply=a apply=b Join",
            "apply= is given twice; a step has one",
        );
        fails(
            "a @x:app do\nb @x:app do\nc after a,b @x:app apply=a,b base=r1:x Join",
            "step 'c' starts from one earlier work: base= (another run's) or apply= (this run's), not both",
        );
        fails(
            "draft @worker:app Draft\nok after draft approve @me Fine?\n\
             send after ok @workiq apply=draft,ok",
            "@workiq step 'send' makes the Microsoft 365 changes one step proposed: apply= names that step, not draft,ok",
        );
    }

    /// Issue #2309: a step runs after each step whose work it applies, as it runs after the one
    /// step it applies: the plan check refuses one that doesn't, naming the step it misses.
    #[test]
    fn a_step_that_doesnt_run_after_each_step_it_applies_is_refused() {
        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        assert!(
            err("a @x do\nb @x do\nc after a @x apply=a,b Join")
                .contains("step 'c' applies the work of 'b', so it must run after it (after b)")
        );
        assert!(
            err("a @x do\nb @x do\nc after b @x apply=a,b Join")
                .contains("step 'c' applies the work of 'a', so it must run after it (after a)")
        );
        // Through another step isn't after it.
        assert!(
            err("a @x do\nb after a @x do\nc after b @x apply=a,b Join")
                .contains("step 'c' applies the work of 'a', so it must run after it (after a)")
        );
        assert!(err("a @x do\nb @x apply=a check").contains("must run after it (after a)"));
        Plan::parse("a @x do\nb @x do\nc after a,b @x apply=a,b Join").unwrap();
    }

    /// Issue #2309: when a pull request step's work in its folder is on separate branches, the
    /// plan check suggests a step that joins it, applying the work of each, with the pull
    /// request step after it (named so no step has its name); a fan-in that joins them, and a
    /// step that builds on the fan-in, make one branch, and then there is nothing to suggest.
    #[test]
    fn the_plan_check_suggests_a_fan_in_for_work_on_separate_branches_but_not_after_one() {
        let err = Plan::parse(
            "core @bob:app Write the core\n\
             docs @bob:app Write the docs\n\
             ship after core,docs pr @bob:app",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(
                "pull request step 'ship' comes after steps core and docs that work in @bob:app on \
                 separate branches: a step builds on others' work only with apply=, so join \
                 theirs in one step and open the pull request after it, e.g. join after \
                 core,docs @bob:app apply=core,docs Join the work of core and docs, with ship \
                 after join; or open a pull request for each"
            ),
            "{err}"
        );
        let err = Plan::parse(
            "join @bob:web Other work\n\
             core #devs:app Write the core\n\
             docs #devs:app Write the docs\n\
             ship after core,docs pr #devs:app",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(
                "e.g. join-2 after core,docs #devs:app apply=core,docs Join the work of core and \
                 docs, with ship after join-2;"
            ),
            "{err}"
        );
        for (text, branch) in [
            (
                "core @bob:app Write the core\n\
                 docs @bob:app Write the docs\n\
                 join after core,docs @bob:app apply=core,docs Join them\n\
                 ship after join pr @bob:app",
                "join",
            ),
            (
                "core #devs:app Write the core\n\
                 docs #devs:app Write the docs\n\
                 join after core,docs #devs:app apply=core,docs Join them\n\
                 review after join #devs:app apply=join Review it\n\
                 ship after review pr #devs:app",
                "review",
            ),
        ] {
            let plan = Plan::parse(text).unwrap();
            let ship = plan.steps.iter().find(|s| s.pr).unwrap();
            let sources: Vec<&str> = crate::plan::pr_branch_sources(&plan, ship)
                .iter()
                .map(|s| s.id.as_str())
                .collect();
            assert_eq!(sources, [branch], "{text}");
        }
    }

    #[test]
    fn only_pull_request_steps_can_turn_off_automatic_updates() {
        let plan =
            |option| Plan::parse(&format!("a @bob:app Do it\np after a pr @bob:app {option}"));
        assert!(!plan("").unwrap().steps[1].update_off);
        assert!(plan("update=off").unwrap().steps[1].update_off);
        assert!(plan("update=always").is_err());
        assert!(plan("update=off update=off").is_err());
        for text in [
            "a @bob:app update=off Do it",
            "a team @bob:app update=off Do it",
            "a approve @bob update=off Sign off",
            "a @workiq update=off Answer this",
        ] {
            assert!(
                format!("{:#}", Plan::parse(text).unwrap_err())
                    .contains("update= is for pull request steps")
            );
        }
    }

    #[test]
    fn only_pull_request_steps_can_turn_off_addressing_review_comments() {
        let plan =
            |option| Plan::parse(&format!("a @bob:app Do it\np after a pr @bob:app {option}"));
        assert!(!plan("").unwrap().steps[1].comments_off);
        assert!(plan("comments=off").unwrap().steps[1].comments_off);
        assert!(plan("comments=on").is_err());
        assert!(plan("comments=off comments=off").is_err());
        for text in [
            "a @bob:app comments=off Do it",
            "a team @bob:app comments=off Do it",
            "a approve @bob comments=off Sign off",
            "a @workiq comments=off Answer this",
        ] {
            assert!(
                format!("{:#}", Plan::parse(text).unwrap_err())
                    .contains("comments= is for pull request steps")
            );
        }
    }

    #[test]
    fn only_pull_request_steps_can_turn_off_ci_fixes() {
        let plan = |option| {
            Plan::parse(&format!(
                "a @bob:app Do it
p after a pr @bob:app {option}"
            ))
        };
        assert!(!plan("").unwrap().steps[1].ci_off);
        let off = plan("ci=off").unwrap();
        let wire = serde_json::to_value(&off.steps[1]).unwrap();
        assert_eq!(wire["ci_off"], true);
        assert!(plan("ci=on").is_err());
        assert!(plan("ci=off ci=off").is_err());
        for step in [
            "a @bob:app",
            "a team @bob:app",
            "a approve @bob",
            "a @workiq",
        ] {
            let error = Plan::parse(&format!("{step} ci=off Do it")).unwrap_err();
            assert!(format!("{error:#}").contains("ci= is for pull request steps"));
        }
    }

    /// Issue #4783: `tell=off` is kept on the pull request step, in its saved form too.
    #[test]
    fn a_pull_request_step_keeps_tell_off_for_the_boss() {
        let step = |option: &str| {
            Plan::parse(&format!("a @bob:app Do it\np after a pr @bob:app {option}"))
                .unwrap()
                .steps
                .remove(1)
        };
        let told = step("Ship it");
        assert!(!told.tell_off);
        assert!(serde_json::to_value(&told).unwrap()["tell_off"].is_null());
        let off = step("comments=off tell=off Ship it");
        assert!(off.tell_off);
        assert_eq!(off.prompt, "Ship it");
        let wire = serde_json::to_value(&off).unwrap();
        assert_eq!(wire["tell_off"], true);
        assert!(serde_json::from_value::<Step>(wire).unwrap().tell_off);
    }

    /// Issue #4783: a plan can't turn the message to code owners on, or say where it goes, whom
    /// it names or what it says: the refusal says that only the owner does.
    #[test]
    fn a_plan_can_only_turn_the_message_to_code_owners_off() {
        let refused = |text: &str, why: &str| {
            let error = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(error.contains(why), "{text}: {error}");
            assert!(error.contains("only the owner sets"), "{text}: {error}");
        };
        for value in ["on", "OFF", "", "Shop/Reviews", "@ana", "off,on"] {
            refused(
                &format!("a @bob:app Do it\np after a pr @bob:app tell={value} Ship it"),
                "tell= only takes 'off'",
            );
        }
        for step in [
            "a @bob:app",
            "a team @bob:app",
            "a approve @bob",
            "a @workiq",
        ] {
            refused(
                &format!("{step} tell=off Do it"),
                "tell= is for pull request steps",
            );
        }
        for option in [
            "channel=Shop/Reviews",
            "tell-channel=Shop/Reviews",
            "mention-channel=on",
            "mention=ana",
            "people=ana,ben",
            "mail=ana@example.com",
            "message=Approve",
            "text=Approve",
        ] {
            let key = option.split_once('=').unwrap().0;
            refused(
                &format!("a @bob:app Do it\np after a pr @bob:app tell=off {option} Ship it"),
                &format!("a pull request step takes no {key}="),
            );
        }
        let twice = Plan::parse("a @bob:app Do it\np after a pr @bob:app tell=off tell=off");
        assert!(
            twice
                .unwrap_err()
                .to_string()
                .contains("tell= is given twice")
        );
        // Another step's words, and a title's after its first, may still have them.
        let plan = Plan::parse(
            "a @bob:app channel=beta is the default: test it\n\
             p after a pr @bob:app Take channel=beta in the settings",
        )
        .unwrap();
        assert!(plan.steps[0].prompt.starts_with("channel=beta"));
        assert_eq!(plan.steps[1].prompt, "Take channel=beta in the settings");
    }

    #[test]
    fn only_pull_request_steps_can_open_a_draft() {
        let plan =
            |option| Plan::parse(&format!("a @bob:app Do it\np after a pr @bob:app {option}"));
        assert!(!plan("").unwrap().steps[1].draft);
        let draft = plan("draft=on").unwrap();
        let wire = serde_json::to_value(&draft.steps[1]).unwrap();
        assert_eq!(wire["draft"], true);
        assert!(plan("draft=off").is_err());
        assert!(plan("draft=on draft=on").is_err());
        for step in [
            "a @bob:app",
            "a team @bob:app",
            "a approve @bob",
            "a @workiq",
        ] {
            assert!(
                format!(
                    "{:#}",
                    Plan::parse(&format!("{step} draft=on Do it")).unwrap_err()
                )
                .contains("draft= is for pull request steps")
            );
        }
    }

    /// Issue #1646: a pull request step names the labels it adds to the pull request it
    /// opens, a list that adds up when repeated, each a name GitHub takes, at most 10. Other
    /// steps open no pull request to label.
    #[test]
    fn a_pull_request_step_names_the_labels_it_adds_and_other_steps_take_none() {
        let plan = |option: &str| {
            Plan::parse(&format!("a @bob:app Do it\np after a pr @bob:app {option}"))
        };
        assert!(plan("").unwrap().steps[1].labels.is_empty());
        let labeled = plan("labels=windows labels=ci,windows").unwrap();
        assert_eq!(labeled.steps[1].labels, ["windows", "ci"]);
        let wire = serde_json::to_value(&labeled.steps[1]).unwrap();
        assert_eq!(wire["labels"], serde_json::json!(["windows", "ci"]));
        let long = format!("labels={}", "x".repeat(51));
        for (option, why) in [
            ("labels=,", "labels= needs label names"),
            (long.as_str(), "which can't be a label"),
            (
                "labels=a,b,c,d,e,f,g,h,i,j,k",
                "labels= names at most 10 labels",
            ),
        ] {
            let error = format!("{:#}", plan(option).unwrap_err());
            assert!(error.contains(why), "{option}: {error}");
        }
        for step in [
            "a @bob:app",
            "a team @bob:app",
            "a approve @bob",
            "a @workiq",
        ] {
            let error = format!(
                "{:#}",
                Plan::parse(&format!("{step} labels=windows Do it")).unwrap_err()
            );
            assert!(
                error.contains("labels= is for pull request steps"),
                "{step}: {error}"
            );
        }
    }

    #[test]
    fn approvers_say_who_a_pull_request_step_asks_to_approve() {
        use crate::pulls::peer_approve::Approvers;
        let pr = |options: &str| {
            Plan::parse(&format!(
                "a @bob:app do\np after a pr @bob:app {options} Go"
            ))
            .map(|plan| plan.steps[1].approvers)
        };
        assert_eq!(pr("").unwrap(), None);
        for (text, approvers) in [
            ("auto", Approvers::Auto),
            ("ask", Approvers::Ask),
            ("people", Approvers::People),
            ("none", Approvers::Nobody),
        ] {
            assert_eq!(pr(&format!("approvers={text}")).unwrap(), Some(approvers));
        }
        assert!(Approvers::Auto.asks_peers() && Approvers::Ask.asks_peers());
        assert!(!Approvers::People.asks_peers() && !Approvers::Nobody.asks_peers());
        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        for (text, why) in [
            (
                "a @bob:app approvers=auto do",
                "approvers= is for pull request steps",
            ),
            (
                "a @bob:app do\np after a pr @bob:app approvers=robots Go",
                "approvers= takes auto, ask, people or none, got \"robots\"",
            ),
            (
                "a @bob:app do\np after a pr @bob:app approvers=ask approvers=auto Go",
                "approvers= is given twice",
            ),
        ] {
            assert!(err(text).contains(why), "{text}: {}", err(text));
        }
    }

    #[test]
    fn sign_offs_say_how_often_their_approver_may_ask_for_changes() {
        let plan = Plan::parse(
            "a @bob:app do\n\
             ok after a approve @me Fine?\n\
             strict after a approve @carol changes=0 Fine?\n\
             patient after a approve @carol changes=5 Fine?",
        )
        .unwrap();
        let rounds: Vec<Option<u32>> = plan.steps.iter().map(|s| s.changes).collect();
        assert_eq!(rounds, [None, None, Some(0), Some(5)]);
        let err = |text: &str| Plan::parse(text).unwrap_err().to_string();
        for (text, why) in [
            ("a @bob changes=1 do", "changes= is for sign-offs"),
            (
                "a @bob do\nok after a approve @me changes=6 Fine?",
                "at most 5 rounds",
            ),
            (
                "a @bob do\nok after a approve @me changes=x Fine?",
                "changes= needs a number",
            ),
            (
                "a @bob do\nok after a approve @me changes=1 changes=2 Fine?",
                "changes= is given twice",
            ),
        ] {
            assert!(err(text).contains(why), "{text}: {}", err(text));
        }
        // Only the work a model did that it waits for directly is done again.
        let plan = Plan::parse(
            "a @bob:app do\nb @bob:app do\nfirst after a approve @me Fine?\nok after b,first approve @me Fine?",
        )
        .unwrap();
        let done = |peer: &str| StepState::Done {
            peer: peer.into(),
            output: "ok".into(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        let states: BTreeMap<String, StepState> = [
            ("a", done("bob")),
            ("b", done("bob")),
            ("first", done("you")),
            ("ok", StepState::Waiting),
        ]
        .into_iter()
        .map(|(id, s)| (id.to_owned(), s))
        .collect();
        let redo: Vec<&str> = redoable(&plan, &plan.steps[3], &states)
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(redo, ["b"]);
        assert!(redoable(&plan, &plan.steps[2], &BTreeMap::new()).is_empty());
    }

    /// `@peer:folder or #squad move-after=N` gives a step pinned to a peer a fallback squad
    /// (10 minutes when it doesn't say); a squad, sign-off or pull request step has none,
    /// `move-after=` needs one, and `or` before words that aren't a squad is what to do.
    #[test]
    fn a_pinned_step_takes_a_fallback_squad_and_how_long_it_waits_on_its_peer() {
        let step = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let pinned = step("build @w1:app or #devboxes move-after=5 verify=test Build it");
        assert_eq!(pinned.target, Target::Peer("w1".into()));
        assert_eq!(pinned.share.as_deref(), Some("app"));
        assert_eq!(pinned.checks, ["test"]);
        assert_eq!(pinned.prompt, "Build it");
        let fallback = pinned.fallback.unwrap();
        assert_eq!(
            (fallback.squad.as_str(), fallback.minutes()),
            ("devboxes", 5)
        );
        let default = step("build @w1:app or #devboxes Build it")
            .fallback
            .unwrap();
        assert_eq!(default.minutes(), DEFAULT_MOVE_AFTER);
        let plain = step("build @w1:app or else Build it");
        assert_eq!(
            (plain.fallback, plain.prompt.as_str()),
            (None, "or else Build it")
        );
        for (text, error) in [
            (
                "build #qa:app or #devboxes Build it",
                "only a step pinned to a peer",
            ),
            (
                "build #qa:app move-after=5 Build it",
                "move-after= is for a step a model runs pinned to a peer",
            ),
            ("build @w1:app or #devboxes:app Build it", "takes no folder"),
            (
                "build @w1:app or #devboxes move-after=0 Build it",
                "between 1 and 1440",
            ),
            (
                "ok approve @w1 or #qa Check it",
                "a sign-off needs its person",
            ),
            (
                "a @w1:app Do it\nship after a pr @w1:app or #qa",
                "stays with the peer that holds its branch",
            ),
        ] {
            let refused = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(refused.contains(error), "{text}: {refused}");
        }
    }

    /// A step pinned to a peer follows its folder's squad when its peer stays away (#1943):
    /// `move-after=N` says how long it waits first, and `pin=strict` keeps it on its peer. The
    /// plan check takes `pin=strict` only on a step pinned to a peer, without `or #squad` or
    /// `move-after=`.
    #[test]
    fn pin_strict_keeps_a_pinned_step_on_its_peer_and_move_after_sets_its_grace() {
        let step = |text: &str| Plan::parse(text).unwrap().steps.remove(0);
        let strict = step("build @w1:app pin=strict verify=test Build it");
        assert_eq!(
            (strict.pin, strict.fallback, strict.prompt.as_str()),
            (
                Pin {
                    strict: true,
                    ..Pin::default()
                },
                None,
                "Build it"
            )
        );
        assert_eq!(
            step("build @w1:app move-after=30 Build it").pin,
            Pin {
                move_after: Some(30),
                ..Pin::default()
            }
        );
        assert_eq!(step("build @w1:app Build it").pin, Pin::default());
        for (text, error) in [
            (
                "build #qa:app pin=strict Build it",
                "isn't pinned to a peer",
            ),
            ("build #any pin=strict Build it", "isn't pinned to a peer"),
            (
                "a @w1:app Do it\nship after a pr @w1:app pin=strict",
                "stays with the peer that holds its branch",
            ),
            (
                "build @w1:app or #qa pin=strict Build it",
                "both pin=strict and 'or #squad'",
            ),
            (
                "build @w1:app pin=strict move-after=5 Build it",
                "both pin=strict and move-after=",
            ),
            ("ok approve @w1 pin=strict Check it", "a person's sign-off"),
            (
                "build @w1:app pin=loose Build it",
                "pin= only takes 'strict'",
            ),
            (
                "build @w1:app pin=strict pin=strict Build it",
                "pin= is given twice",
            ),
            (
                "a @w1:app Do it\nship after a pr @w1:app move-after=5",
                "move-after= is for a step a model runs",
            ),
        ] {
            let refused = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(refused.contains(error), "{text}: {refused}");
        }
    }

    /// `pin=own` (#3053) keeps a step on its peer as `pin=strict` does, and says it is only for
    /// the owner's own: it is taken where `pin=strict` is, and errors name it.
    #[test]
    fn pin_own_is_strict_and_only_for_the_owners_own_peer() {
        let step = Plan::parse("build @w1:app pin=own Build it")
            .unwrap()
            .steps
            .remove(0);
        assert_eq!(
            step.pin,
            Pin {
                strict: true,
                own: true,
                squad: None,
                move_after: None
            }
        );
        assert_eq!(step.prompt, "Build it");
        let member = Plan::parse("build @w1:app pin=own:qa Build it").unwrap();
        let pin = &member.steps[0].pin;
        assert!(pin.strict && pin.own, "{pin:?}");
        assert_eq!(pin.squad.as_deref(), Some("qa"));
        for (text, error) in [
            ("build @w1:app pin=own: Build it", "pin= only takes"),
            ("build @w1:app pin=strict:qa Build it", "pin= only takes"),
            ("build #qa:app pin=own Build it", "pin=own is for a step"),
            (
                "build @w1:app or #qa pin=own Build it",
                "both pin=own and 'or #squad'",
            ),
            (
                "build @w1:app pin=own move-after=5 Build it",
                "both pin=own and move-after=",
            ),
        ] {
            let refused = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(refused.contains(error), "{text}: {refused}");
        }
    }

    #[test]
    fn a_workiq_step_parses_and_everything_that_would_make_an_answer_proof_is_refused() {
        let plan = Plan::parse(
            "a @x do\nb after a @workiq agent=sales-agent:v1.2@acme save=notes What changed?",
        )
        .unwrap();
        let step = &plan.steps[1];
        assert_eq!(step.target, Target::Workiq);
        assert!(step.is_workiq() && step.brings_m365());
        assert_eq!(step.agent.as_deref(), Some("sales-agent:v1.2@acme"));
        assert_eq!(step.workiq_name(), "workiq:sales-agent:v1.2@acme");
        assert_eq!(step.target.to_string(), "@workiq");
        assert_eq!(
            Plan::parse("a @workiq hi").unwrap().steps[0].workiq_name(),
            "workiq"
        );
        // The longest id is allowed; anything past it, or a stray character, is not.
        let longest = "a".repeat(MAX_WORKIQ_AGENT_ID);
        assert!(Plan::parse(&format!("a @workiq agent={longest} hi")).is_ok());
        for bad in [format!("{longest}a"), "bad/id".to_owned(), "a#b".to_owned()] {
            let err = Plan::parse(&format!("a @workiq agent={bad} hi"))
                .unwrap_err()
                .to_string();
            assert!(err.contains("needs a Work IQ agent id"), "{bad}: {err}");
        }

        for option in [
            "claims=C-1",
            "verify=test",
            "mcp=docs",
            "skill=adr",
            "attempts=2",
            "levels=2",
        ] {
            let err = Plan::parse(&format!("a @workiq {option} What changed?"))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("@workiq step 'a'")
                    && err.contains(option.split('=').next().unwrap())
                    && err.contains("context and never proof"),
                "{option}: {err}"
            );
        }
        for text in ["a team @workiq do", "a approve @workiq ok?"] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains("context and never proof"), "{text}: {err}");
        }
        for (text, what) in [
            ("a @workiq context=hr do", "context="),
            ("a @workiq workiq=all do", "workiq="),
            ("a @workiq:app do", "a folder"),
        ] {
            let err = Plan::parse(text).unwrap_err().to_string();
            assert!(err.contains(what), "{text}: {err}");
        }
        // The round trip through JSON keeps the target.
        let json = serde_json::to_string(&plan.steps[1].target).unwrap();
        assert_eq!(json, r#"{"kind":"workiq"}"#);
    }

    /// `@workiq apply=STEP` makes the Microsoft 365 changes STEP proposed: only after your
    /// own sign-off of them (`approve @me` between the two), once, and with nothing that
    /// would make it more than that.
    #[test]
    fn a_step_that_makes_changes_runs_after_your_own_sign_off_and_is_the_only_one() {
        let ok = "draft @worker:app mcp=workiq Draft the replies\n\
                  ok after draft approve @me Send these replies?\n\
                  send after ok @workiq apply=draft";
        let plan = Plan::parse(ok).unwrap();
        let send = &plan.steps[2];
        assert_eq!(send.applies_changes(), Some("draft"));
        assert!(send.is_workiq() && send.prompt.is_empty());
        assert_eq!(plan.steps[0].applies_changes(), None);
        let worded = Plan::parse(&format!("{ok} Send them as signed off")).unwrap();
        assert_eq!(worded.steps[2].prompt, "Send them as signed off");
        // The sign-off may come through another step.
        Plan::parse(
            "draft @worker:app Draft\nok after draft approve @me Fine?\nnote after ok @worker:app Log it\nsend after note @workiq apply=draft",
        )
        .unwrap();

        let fix = "sign them off in between, e.g. ok after draft approve @me Make these changes? and send after ok @workiq apply=draft";
        let twice = format!("{ok}\nagain after ok @workiq apply=draft");
        for (text, why) in [
            (
                "draft @worker:app Draft\nsend after draft @workiq apply=draft",
                "with your account, so you sign them off first",
            ),
            (
                "draft @worker:app Draft\nok after draft approve @carol Fine?\nsend after ok @workiq apply=draft",
                "only your own sign-off counts (approve @me), not @carol",
            ),
            (
                "ok approve @me Fine?\ndraft after ok @worker:app Draft\nsend after draft @workiq apply=draft",
                "you sign them off first",
            ),
            (
                "draft @worker:app Draft\nok approve @me Fine?\nsend after ok @workiq apply=draft",
                "so it runs after it",
            ),
            (
                twice.as_str(),
                "steps 'send' and 'again' both make the Microsoft 365 changes step 'draft' proposes",
            ),
            (
                "ok approve @me Fine?\nsend after ok @workiq apply=nope",
                "unknown step 'nope'",
            ),
            (
                "draft @worker:app Draft\nok after draft approve @me Fine?\nsend after ok @workiq apply=ok",
                "'ok' is a sign-off",
            ),
        ] {
            let err = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(err.contains(why), "{text}: {err}");
        }
        let err = format!(
            "{:#}",
            Plan::parse("draft @worker:app Draft\nsend after draft @workiq apply=draft")
                .unwrap_err()
        );
        assert!(err.contains(fix), "{err}");
        for (option, why) in [
            ("agent=sales", "can't have agent="),
            ("save=notes", "can't have save="),
            ("context=hr", "can't have context="),
            ("claims=C-1", "context and never proof"),
            ("attempts=2", "context and never proof"),
        ] {
            let text = format!(
                "draft @worker:app Draft\nok after draft approve @me Fine?\nsend after ok @workiq apply=draft {option} Send"
            );
            let err = format!("{:#}", Plan::parse(&text).unwrap_err());
            assert!(err.contains(why), "{option}: {err}");
        }
        let err = format!(
            "{:#}",
            Plan::parse("draft @worker:app Draft\nok after draft approve @me Fine?\nsend after ok @workiq:app apply=draft")
                .unwrap_err()
        );
        assert!(err.contains("can't have a folder"), "{err}");
    }

    /// Issue #2618: `access=read` marks a step that only reads, on steps a model runs only,
    /// and never with checks, earlier work or MCP servers: its task gets none of them.
    #[test]
    fn access_read_marks_a_step_that_only_reads_on_steps_a_model_runs() {
        let plan =
            Plan::parse("ask #devboxes:app timeout=30m access=read What does it do?").unwrap();
        assert!(plan.steps[0].read_only);
        assert_eq!(plan.steps[0].prompt, "What does it do?");
        assert!(!Plan::parse("ask @w1:app What?").unwrap().steps[0].read_only);
        let err = |text: &str| format!("{:#}", Plan::parse(text).unwrap_err());
        for (text, why) in [
            (
                "ask @w1:app access=write Do it",
                "access= only takes 'read' (its task only reads its folder); got \"write\"",
            ),
            (
                "ok approve @me access=read Check it",
                "access=read is for steps a model runs; step 'ok' is a person's sign-off",
            ),
            (
                "lead team @w1:app access=read Do it",
                "access=read is for steps a model runs; step 'lead' is a team step",
            ),
            (
                "ask @workiq access=read What changed?",
                "access=read is for steps a model runs; step 'ask' is answered by Work IQ",
            ),
            (
                "fix @w1:app verify=test access=read Fix it",
                "step 'fix' has access=read: its task only reads its folder, so it can't have \
                 verify=",
            ),
            (
                "a @w1:app Do it\nb @w1:app apply=a access=read Read it",
                "so it can't have apply=",
            ),
            (
                "ask @w1:app mcp=docs access=read What?",
                "so it can't have mcp=",
            ),
        ] {
            let err = err(text);
            assert!(err.contains(why), "{text}: {err}");
        }
    }

    /// Issue #4569: `expect=` is the pattern a model step's answer must match, given once and
    /// never empty; every other kind of step refuses it by name.
    #[test]
    fn expect_is_a_pattern_given_once_on_steps_a_model_runs() {
        let step = &Plan::parse("sync #devs:app expect=*done* timeout=30m Sync, then say done")
            .unwrap()
            .steps[0];
        assert_eq!(step.expect.as_deref(), Some("*done*"));
        assert_eq!(step.prompt, "Sync, then say done");
        // The pattern is the whole word after the first '=', whatever it holds.
        let step = &Plan::parse("sync @w1:app expect=a=b?[c] Sync")
            .unwrap()
            .steps[0];
        assert_eq!(step.expect.as_deref(), Some("a=b?[c]"));
        for (text, why) in [
            ("sync @w1:app expect= Sync", "expect= needs a pattern"),
            (
                "sync @w1:app expect=a expect=b Sync",
                "expect= is given twice; a step has one",
            ),
            (
                "ok approve @me expect=*done* Check it",
                "expect= is for steps a model runs; step 'ok' is a person's sign-off",
            ),
            (
                "lead team @w1:app expect=*done* Do it",
                "expect= is for steps a model runs; step 'lead' is a team step",
            ),
            (
                "ask @workiq expect=*done* What changed?",
                "expect= is for steps a model runs; step 'ask' is answered by Work IQ",
            ),
            (
                "a @w1:app Do it\nb after a pr @w1:app expect=*done* Open it",
                "expect= is for steps a model runs; step 'b' opens a pull request",
            ),
            (
                "up online @w1 expect=*done*",
                "unexpected \"expect=*done*\"",
            ),
        ] {
            let err = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(err.contains(why), "{text}: {err}");
        }
    }

    /// Issue #4569: a plan's text for an older release has no `expect=` options, and is
    /// otherwise as it was.
    #[test]
    fn without_expect_leaves_out_the_option_and_nothing_a_step_is_told() {
        let text = "// expect=a in a comment\nabout: What expect=b is\n  one @w1:app expect=b Do\n\
                    a @w1:app expect=*done* timeout=30m Say expect=c\n  two @w1:app expect=d Do\n\
                    b after a @w1:app timeout=30m expect=*\n  Do it";
        let older = without_expect(text);
        assert_eq!(
            older,
            "// expect=a in a comment\nabout: What expect=b is\n  one @w1:app expect=b Do\n\
             a @w1:app timeout=30m Say expect=c\n  two @w1:app expect=d Do\n\
             b after a @w1:app timeout=30m\n  Do it"
        );
        let mut plan = Plan::parse(text).unwrap();
        for step in &mut plan.steps {
            assert!(step.expect.take().is_some());
        }
        assert_eq!(Plan::parse(&older).unwrap(), plan);
    }

    /// (`keywords`), option keys, header lines (`key:`) and targets that are neither a
    /// peer nor a squad.
    struct ParserWords {
        keywords: Vec<&'static str>,
        options: Vec<&'static str>,
        lines: Vec<&'static str>,
        targets: Vec<&'static str>,
    }

    /// Every word the parser could take is a string in its source: each is tried in each
    /// place a plan takes a word, and found where the parser takes it.
    fn parser_words() -> ParserWords {
        let words: std::collections::BTreeSet<&'static str> =
            regex::Regex::new(r#""([a-z][a-z0-9_-]*):?""#)
                .unwrap()
                .captures_iter(concat!(
                    include_str!("../plan.rs"),
                    include_str!("checking.rs"),
                    include_str!("controls.rs"),
                    include_str!("finished_runs.rs"),
                    include_str!("forecast.rs"),
                    include_str!("m365.rs"),
                    include_str!("parsing.rs"),
                    include_str!("placement.rs"),
                    include_str!("prompts.rs"),
                    include_str!("pull_requests.rs"),
                    include_str!("rework.rs"),
                    include_str!("routing.rs"),
                    include_str!("running.rs"),
                    include_str!("testing.rs"),
                ))
                .map(|c| c.get(1).unwrap().as_str())
                .collect();
        let mut found = ParserWords {
            keywords: Vec::new(),
            options: Vec::new(),
            lines: Vec::new(),
            targets: Vec::new(),
        };
        for &w in &words {
            match Plan::parse(&format!("s {w} @a:f do it")) {
                Err(e) if e.to_string().contains(&format!("got {w:?}")) => {}
                _ => found.keywords.push(w),
            }
            match Plan::parse(&format!("s @a:f {w} x do it")) {
                Ok(p) if p.steps[0].prompt.starts_with(&format!("{w} x")) => {}
                _ => found.keywords.push(w),
            }
            match Plan::parse(&format!("s @a:f {w}=1 do it")) {
                Ok(p) if p.steps[0].prompt.starts_with(&format!("{w}=1")) => {}
                _ => found.options.push(w),
            }
            match Plan::parse(&format!("{w}: x")) {
                Err(e)
                    if e.to_string()
                        .contains(&format!("invalid step name \"{w}:\"")) => {}
                _ => found.lines.push(w),
            }
            if let Ok(p) = Plan::parse(&format!("s @{w} do it"))
                && !matches!(p.steps[0].target, Target::Peer(_) | Target::Squad(_))
            {
                found.targets.push(w);
            }
        }
        found
    }

    /// Issue #2884: `force=a,b` forces checks the step runs too, as `verify=` adds them, each
    /// once; a pull request step, a step that only reads and a sign-off refuse it.
    #[test]
    fn force_names_checks_the_step_runs_whatever_it_changes() {
        let step = &Plan::parse("a @x:app verify=fmt,changed force=clippy,fmt force=clippy do it")
            .unwrap()
            .steps[0];
        assert_eq!(step.checks, ["fmt", "changed", "clippy"]);
        assert_eq!(step.force, ["clippy", "fmt"]);
        assert!(
            Plan::parse("a @x:app do it").unwrap().steps[0]
                .force
                .is_empty()
        );
        for (text, said) in [
            ("a pr @x:app force=clippy", "it can't have force="),
            (
                "a @x:app access=read force=clippy Read it",
                "it can't have force=",
            ),
            ("a approve @me force=clippy Sign it", "can't have checks"),
        ] {
            let err = format!("{:#}", Plan::parse(text).unwrap_err());
            assert!(err.contains(said), "{text}: {err}");
        }
    }

    #[test]
    fn the_format_reference_names_every_step_kind_and_option_the_parser_takes() {
        // Each word the parser takes, wherever it takes it, must be named.
        let ParserWords {
            keywords,
            options,
            lines,
            targets,
        } = parser_words();
        // The probes find what the parser is known to take.
        for (found, known) in [
            (&keywords, &["after", "approve", "team", "pr", "using"][..]),
            (
                &options,
                &["verify", "claim", "skills", "reviewer", "base"][..],
            ),
            (
                &lines,
                &["claim", "track", "model", "effort", "kind", "about"][..],
            ),
            (&targets, &[WORKIQ_TARGET][..]),
        ] {
            for w in known {
                assert!(found.contains(w), "the probes find {w}");
            }
        }
        let whole_word = |w: &str| {
            regex::Regex::new(&format!(r"(^|[^a-z_=-]){}([^a-z_=:-]|$)", regex::escape(w)))
                .unwrap()
                .is_match(FORMAT)
        };
        let mut missing: Vec<String> = keywords
            .iter()
            .filter(|w| !whole_word(w))
            .map(|w| w.to_string())
            .collect();
        let named = [
            options.iter().map(|w| format!("`{w}=")).collect::<Vec<_>>(),
            lines.iter().map(|w| format!("`{w}:")).collect(),
            targets.iter().map(|w| format!("@{w}")).collect(),
        ];
        missing.extend(named.into_iter().flatten().filter(|n| !FORMAT.contains(n)));
        assert!(missing.is_empty(), "the reference doesn't name {missing:?}");

        // And the values and limits the parser takes.
        let sources: Vec<&str> = WORKIQ_SOURCES.iter().map(|(name, _)| *name).collect();
        let kinds: Vec<&str> = Kind::ALL.iter().map(|k| k.name()).collect();
        let priorities: Vec<&str> = crate::plan::Priority::ALL
            .iter()
            .map(|p| p.name())
            .collect();
        let mut parts = vec![
            "`// comment`".to_owned(),
            "`track: off`".to_owned(),
            format!("`kind: {}`", kinds.join("|")),
            format!("`priority: {}`", priorities.join("|")),
            "Lines indented under it continue it".to_owned(),
            "at most 6,000 characters".to_owned(),
            "`@me`".to_owned(),
            "`#squad:folder`".to_owned(),
            "`#any:folder`".to_owned(),
            "Lines indented under a step's line".to_owned(),
            "`context=all`".to_owned(),
            "`workiq=all`".to_owned(),
            format!("`workiq={}`", sources.join(",")),
            format!("effort={}`", crate::models::EFFORTS.join("|")),
            format!("`effort: {}`", crate::models::EFFORTS.join("|")),
            format!("`context: {}`", crate::models::CONTEXTS.join("|")),
            "`context=max` or `context=default`".to_owned(),
            format!("`attempts=N` (1 to {})", crate::evidence::MAX_ATTEMPTS),
            format!("`levels=N` (1 to {})", crate::team::MAX_LEVELS),
            format!("(0 to {MAX_CHANGE_ROUNDS}, default {DEFAULT_CHANGE_ROUNDS})"),
            format!("at most {MAX_REVIEWERS}, or `none`"),
            format!("`labels=windows,ci` (at most {MAX_LABELS})"),
        ];
        for provider in <Provider as clap::ValueEnum>::value_variants() {
            parts.push(format!("`using {provider}`"));
        }
        for part in parts {
            assert!(FORMAT.contains(&part), "the reference names {part}");
        }
    }

    #[test]
    fn the_plan_editor_knows_every_header_option_and_step_kind_the_parser_takes() {
        // ui/plan-text.js colors plan lines and suggests what to type from its own lists of
        // the parser's words: they must be the words the parser takes, no more and no fewer.
        let read = r"const code = require('node:fs').readFileSync(process.argv[1], 'utf8');
process.stdout.write(JSON.stringify(require('node:vm').runInNewContext(code + '\n;planText.GRAMMAR', {})));";
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/ui/plan-text.js");
        let out = std::process::Command::new("node")
            .args(["-e", read, script])
            .output()
            .expect("node must be installed to read the plan editor's lists");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let grammar: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let editor = |key: &str| -> std::collections::BTreeSet<String> {
            grammar[key]
                .as_array()
                .unwrap_or_else(|| panic!("ui/plan-text.js has no {key} list"))
                .iter()
                .map(|w| w.as_str().unwrap().to_owned())
                .collect()
        };
        let parser = |words: &[&str]| -> std::collections::BTreeSet<String> {
            words.iter().copied().map(String::from).collect()
        };
        let found = parser_words();
        assert_eq!(
            editor("headers"),
            parser(found.lines.as_slice()),
            "header lines"
        );
        assert_eq!(
            editor("options"),
            parser(found.options.as_slice()),
            "option keys"
        );
        // The step line's other words: after names the steps it waits for, using a provider.
        let mut kinds = editor("kinds");
        kinds.extend(["after".to_owned(), "using".to_owned()]);
        assert_eq!(kinds, parser(found.keywords.as_slice()), "step kinds");
        assert_eq!(
            editor("reserved"),
            parser(RESERVED_STEP_NAMES),
            "reserved step names"
        );
        // What each word means, said beside each suggestion and where a part of a plan is
        // pointed at: every word above has one, in one short line, and no other word has.
        let meanings = |key: &str| -> std::collections::BTreeSet<String> {
            let said = grammar["meanings"][key]
                .as_object()
                .unwrap_or_else(|| panic!("ui/plan-text.js has no meanings of its {key}"));
            for (word, meaning) in said {
                let meaning = meaning.as_str().unwrap_or_default();
                assert!(
                    !meaning.trim().is_empty()
                        && !meaning.contains('\n')
                        && meaning.chars().count() <= 100,
                    "{key}: {word} means something in one short line, not {meaning:?}"
                );
            }
            said.keys().cloned().collect()
        };
        assert_eq!(
            meanings("headers"),
            editor("headers"),
            "header lines' meanings"
        );
        assert_eq!(
            meanings("options"),
            editor("options"),
            "option keys' meanings"
        );
        assert_eq!(meanings("kinds"), editor("kinds"), "step kinds' meanings");
        // The step line's other words: after, using, and now (offline now), a reserved name.
        let mut words = meanings("words");
        assert!(words.remove("now"), "offline now's now has a meaning");
        assert!(RESERVED_STEP_NAMES.contains(&"now"));
        words.extend(meanings("kinds"));
        assert_eq!(
            words,
            parser(found.keywords.as_slice()),
            "step line words' meanings"
        );
    }

    #[test]
    fn the_format_reference_says_a_steps_issue_cant_be_the_runs_own_track() {
        // Where it explains each of track: and issue=, so a model that drafts a plan doesn't
        // give both for one issue (the plan check refuses that).
        for entry in ["- `track: #N`", "- `issue=#N`"] {
            let line = FORMAT
                .lines()
                .find(|l| l.starts_with(entry))
                .unwrap_or_else(|| panic!("the reference explains {entry}"));
            assert!(
                line.contains("step's `issue=` can't be the run's own `track: #N`")
                    && line.contains("`track: owner/repo#N`")
                    && line.contains("name the same issue one way, not both"),
                "{line}"
            );
        }
    }
}
