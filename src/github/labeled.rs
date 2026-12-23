//! The checks a pull request step's labels start (#1646). A step labels the pull request it
//! opens (`labels=`, with its repository's `pr_labels:`) for the workflows that run on a
//! label, such as a repository's Windows tests on `windows`. The boss merges it only once a
//! check run from each of them is on its ready head and completed (see
//! [`GithubCredentials::check_plan_merge`]), and a failed one starts a CI-fix round, as a
//! failed required check does (see [`crate::pulls::PullRequests::failed_check`]). A cancelled
//! one counts for nothing once another run of its job replaced it, and holds the merge while
//! none did (#1717, see [`super::jobs`]).
//!
//! A workflow a label starts runs on `pull_request` events of type `labeled`, as the
//! repository's default branch has it; one whose text reads the label's name
//! (`github.event.label.name`, or the pull request's `labels.*.name`) runs only for the labels
//! it names in quotes. Its check runs are those of its own runs on the head, and those of the
//! jobs of other workflows that call it (`uses: ./.github/workflows/windows.yml`), which GitHub
//! names `<job> / <its job>`: a later push runs it that way, as ci.yml runs windows.yml for a
//! pull request labeled `windows`.
//!
//! GitHub adds the check run of a job that needs others only once they finished, as
//! windows.yml's `test-windows` needs its parts of the Windows tests (#2059). So a run of
//! such a workflow, or of one that calls it, that hasn't finished holds the merge for a while
//! after its check runs did: such a job may yet start (see [`LabeledState::settling`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde_json::Value;

use super::GithubCredentials;
use super::batches::{yaml_children, yaml_key, yaml_lines, yaml_list, yaml_on};
use super::jobs::{self, Job};
use crate::pulls::ChecksVerdict;
use crate::pulls::ci::{RunningJob, actions_job, check_run_conclusion};
use crate::pulls::reviews;
use crate::tracker::{Api, GhApi};

/// How long the boss waits for a check run from each workflow its pull request step's labels
/// start to appear on the ready head (#1646), at most its whole wait for the head's checks.
/// Without one by then, the step's card says which, and the boss merges without it.
pub(crate) const LABELED_CHECKS_WAIT: Duration = Duration::from_secs(5 * 60);

/// What the boss's check of a ready head waits for of the checks its step's labels start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LabeledChecks {
    /// The labels the pull request step adds to its pull request: those the pull request has
    /// count.
    pub(crate) labels: Vec<String>,
    /// The boss waited for a check run from each workflow they start on this head already: it
    /// doesn't wait again for one that didn't appear.
    pub(crate) waited: bool,
}

/// A workflow a pull request's labels start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LabeledWorkflow {
    /// Its file, as `.github/workflows/windows.yml`.
    pub(crate) path: String,
    /// The labels that start it.
    pub(crate) labels: Vec<String>,
    /// The jobs of other workflows that call it: each one's workflow file, and the name its
    /// check runs' names start with, before ` / `.
    pub(crate) callers: Vec<(String, String)>,
}

/// Which of `workflows` (paths and YAML) `labels` start (see [`LabeledWorkflow`]), as they are
/// usually written.
pub(crate) fn labeled_workflows(
    labels: &[String],
    workflows: &[(String, String)],
) -> Vec<LabeledWorkflow> {
    let mut found = Vec::new();
    for (path, text) in workflows {
        if !runs_on_labeled(text) {
            continue;
        }
        let starting: Vec<String> = labels
            .iter()
            .filter(|label| runs_for(text, label))
            .cloned()
            .collect();
        if starting.is_empty() {
            continue;
        }
        let callers = workflows
            .iter()
            .filter(|(other, _)| other != path)
            .flat_map(|(other, text)| {
                callers_of(text, path)
                    .into_iter()
                    .map(move |job| (other.clone(), job))
            })
            .collect();
        found.push(LabeledWorkflow {
            path: path.clone(),
            labels: starting,
            callers,
        });
    }
    found
}

/// Whether workflow `text` runs on `pull_request` events of type `labeled`. A `pull_request`
/// trigger without `types` runs on GitHub's default ones, which don't include it, and a
/// `pull_request_target` one runs on the base branch, whose check runs aren't on the pull
/// request's head.
fn runs_on_labeled(text: &str) -> bool {
    let lines = yaml_lines(text);
    let Some(start) = yaml_on(&lines) else {
        return false;
    };
    // `on: pull_request` and `on: [push, pull_request]` name no types.
    if yaml_key(lines[start].1).is_none_or(|(_, value)| !value.is_empty()) {
        return false;
    }
    let events = yaml_children(&lines, start);
    let Some(level) = events.first().map(|(indent, _)| *indent) else {
        return false;
    };
    let Some(at) = events.iter().position(|(indent, line)| {
        *indent == level && yaml_key(line).is_some_and(|(key, _)| key == "pull_request")
    }) else {
        return false;
    };
    match yaml_key(events[at].1) {
        // `pull_request: { types: [labeled] }`
        Some((_, value)) if value.starts_with('{') => value
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|word| word == "labeled"),
        _ => yaml_list(yaml_children(events, at), "types")
            .is_some_and(|types| types.contains(&"labeled")),
    }
}

/// Whether workflow `text`, which runs on `labeled` events, runs for `label`: one that reads
/// the label's name (`github.event.label.name`, or the pull request's `labels.*.name`) runs
/// only for the labels it names in quotes, case aside, as GitHub's expressions compare them.
fn runs_for(text: &str, label: &str) -> bool {
    let text = text.to_lowercase();
    if !text.contains("label.name") && !text.contains("labels.*.name") {
        return true;
    }
    let label = label.to_lowercase();
    text.contains(&format!("'{label}'")) || text.contains(&format!("\"{label}\""))
}

/// The jobs of workflow `text` that call workflow `path` (`uses: ./<path>`), by the name GitHub
/// gives their check runs before ` / `: the job's `name:`, else its ID.
fn callers_of(text: &str, path: &str) -> Vec<String> {
    jobs::calls_in(text)
        .into_iter()
        .filter(|(_, called)| called == path)
        .map(|(job, _)| job)
        .collect()
}

/// Where required check `check`, which hasn't started on a pull request's head, comes from
/// among `workflows` (paths and YAML), as workflows are usually written (#2496): the workflow
/// with a job of its name (`<job> / <its job>` for a job of a workflow another one calls:
/// the calling workflow), and the labels it runs on when it runs on a pull request's label.
pub(crate) fn check_start(
    workflows: &[(String, String)],
    check: &str,
) -> Option<crate::pulls::merge_rules::CheckStart> {
    let caller = check.split_once(" / ").map(|(job, _)| job);
    let (path, text, called) = workflows.iter().find_map(|(path, text)| {
        let jobs = jobs::workflow_jobs(text);
        if jobs.iter().any(|(job, _)| job == check) {
            Some((path, text, false))
        } else if jobs.iter().any(|(job, _)| Some(job.as_str()) == caller) {
            Some((path, text, true))
        } else {
            None
        }
    })?;
    // A job a label starts: one of a workflow that runs on labels, or one calling another
    // workflow only for a label.
    let labels = if runs_on_labeled(text) || (called && text.contains("labels.*.name")) {
        named_labels(text)
    } else {
        Vec::new()
    };
    Some(crate::pulls::merge_rules::CheckStart {
        workflow: path.clone(),
        labels,
    })
}

/// The labels workflow `text` names in quotes on the lines that read a label's name
/// (`github.event.label.name == 'windows'`, `contains(...labels.*.name, 'windows')`).
fn named_labels(text: &str) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for line in text.lines().filter(|line| {
        let line = line.to_lowercase();
        line.contains("label.name") || line.contains("labels.*.name")
    }) {
        for quote in ['\'', '"'] {
            for label in line.split(quote).skip(1).step_by(2) {
                let label = label.trim();
                let plain = !label.is_empty()
                    && label.len() <= 50
                    && label
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ' | ':'));
                if plain && !labels.iter().any(|seen| seen.eq_ignore_ascii_case(label)) {
                    labels.push(label.to_owned());
                }
            }
        }
    }
    labels
}

/// The check runs on a head of the workflows a pull request's labels start.
pub(crate) struct LabeledRuns<'a> {
    workflows: &'a [LabeledWorkflow],
    /// The workflow file of each workflow run on the head, by the run's ID.
    runs: HashMap<u64, String>,
    /// The workflow runs on the head that haven't finished, by their IDs.
    unfinished: HashSet<u64>,
    host: &'a str,
    slug: &'a str,
}

/// What a head's check runs say of the workflows its pull request's labels start.
#[derive(Debug)]
pub(crate) struct LabeledState<'a> {
    /// A failed one: its name, as plain text.
    pub(crate) failed: Option<String>,
    /// A cancelled one that no other run of its job on the head replaced (#1717): its name, as
    /// plain text. It neither passed nor failed: it gets no CI-fix round, and holds the merge.
    pub(crate) cancelled: Option<String>,
    /// One hasn't finished, or a job of theirs may yet start (see `settling`).
    pub(crate) pending: bool,
    /// The GitHub Actions jobs of those that haven't finished, where GitHub says when they
    /// started.
    pub(crate) running: Vec<RunningJob>,
    /// The workflows without a check run on the head that ran: none, or only skipped ones, as
    /// a workflow's jobs are for another label.
    pub(crate) missing: Vec<&'a LabeledWorkflow>,
    /// A run of theirs on the head, or of a workflow that calls one, hasn't finished, though
    /// each of its check runs that counts for them did, the last one at most
    /// [`LABELED_CHECKS_WAIT`] ago (#2059): a job that needs those may yet start, and GitHub
    /// adds its check run only then. It keeps them pending, and the boss waits for it as for a
    /// check run that runs.
    pub(crate) settling: bool,
    /// Lessons wait for the workflow itself, even after a plan's settling time expires.
    unfinished: bool,
}

impl<'a> LabeledRuns<'a> {
    /// The runs of `workflows` on a head of `slug` on `host`, whose workflow runs on the head
    /// GitHub Actions lists as `runs` (its REST API's answer).
    pub(crate) fn new(
        workflows: &'a [LabeledWorkflow],
        runs: &Value,
        host: &'a str,
        slug: &'a str,
    ) -> Self {
        Self {
            workflows,
            runs: jobs::run_files(runs),
            unfinished: unfinished_runs(runs),
            host,
            slug,
        }
    }

    /// The ID of the workflow run on the head that check run `check` is a job of.
    fn run_of(&self, check: &Value) -> Option<u64> {
        if check["checkSuite"]["app"]["slug"] != "github-actions" {
            return None;
        }
        let (run, _) = actions_job(self.host, self.slug, check["detailsUrl"].as_str()?)?;
        Some(run.get())
    }

    /// The workflow file of the workflow run on the head that check run `check` is a job of.
    fn run_file(&self, check: &Value) -> Option<&String> {
        self.runs.get(&self.run_of(check)?)
    }

    /// The workflow that check run `check` (a node of the head's rollup) is a job of, if it is
    /// one of them.
    pub(crate) fn workflow_of(&self, check: &Value) -> Option<&'a LabeledWorkflow> {
        let path = self.run_file(check)?;
        let name = check["name"].as_str()?;
        let called = |(caller, job): &(String, String)| {
            caller == path
                && name
                    .strip_prefix(job.as_str())
                    .is_some_and(|rest| rest.starts_with(" / "))
        };
        self.workflows
            .iter()
            .find(|workflow| workflow.path == *path || workflow.callers.iter().any(called))
    }

    /// The job of one of them that check run `check` runs (#1717): a job of the workflow by its
    /// own name, or, run by a job that calls the workflow, the one its name gives after that
    /// job's (` / `).
    fn job_of(&self, check: &Value) -> Option<Job> {
        let workflow = self.workflow_of(check)?;
        let path = self.run_file(check)?;
        let name = check["name"].as_str()?;
        let name = if *path == workflow.path {
            name
        } else {
            workflow
                .callers
                .iter()
                .filter(|(caller, _)| caller == path)
                .find_map(|(_, job)| name.strip_prefix(job.as_str())?.strip_prefix(" / "))?
        };
        Some(Job {
            workflow: workflow.path.clone(),
            name: name.to_owned(),
        })
    }

    /// What `checks`, the head's rollup nodes, say of them. A cancelled check run that another
    /// run of its job on the head replaced counts for nothing: that run counts instead (#1717).
    pub(crate) fn state(&self, checks: &[Value]) -> LabeledState<'a> {
        self.state_at(checks, Utc::now())
    }

    /// [`Self::state`] as of `now`.
    fn state_at(&self, checks: &[Value], now: DateTime<Utc>) -> LabeledState<'a> {
        let (mut failed, mut cancelled, mut pending, mut running) = (None, None, false, Vec::new());
        let mut ran = BTreeSet::new();
        // Of each run that hasn't finished: whether one of its check runs that count still runs,
        // and when the last of them finished.
        let mut unfinished: HashMap<u64, (bool, Option<DateTime<Utc>>)> = HashMap::new();
        let replaced = jobs::replaced(checks, |check| self.job_of(check));
        for (check, replaced) in checks.iter().zip(replaced) {
            let Some(workflow) = self.workflow_of(check) else {
                continue;
            };
            let conclusion = check_run_conclusion(check);
            match conclusion.as_deref() {
                // Its job didn't run for this event, as for another label.
                Some("SKIPPED") => continue,
                Some("SUCCESS" | "NEUTRAL") => {}
                Some("CANCELLED") if replaced => {}
                // No other run replaced it: it neither passed nor failed.
                Some("CANCELLED") => {
                    cancelled.get_or_insert_with(|| plain_name(check));
                }
                Some(_) => {
                    failed.get_or_insert_with(|| plain_name(check));
                }
                None => {
                    pending = true;
                    running.extend(RunningJob::of(self.host, self.slug, check));
                }
            }
            ran.insert(workflow.path.as_str());
            if let Some(run) = self
                .run_of(check)
                .filter(|run| self.unfinished.contains(run))
            {
                let (runs, last) = unfinished.entry(run).or_default();
                if conclusion.is_none() {
                    *runs = true;
                } else {
                    *last = (*last).max(completed_at(check));
                }
            }
        }
        let settling = unfinished.values().any(|(runs, last)| {
            !runs
                && last.is_some_and(|last| {
                    (now - last).to_std().unwrap_or_default() <= LABELED_CHECKS_WAIT
                })
        });
        let missing = self
            .workflows
            .iter()
            .filter(|workflow| !ran.contains(workflow.path.as_str()))
            .collect();
        LabeledState {
            failed,
            cancelled,
            pending: pending || settling,
            running,
            missing,
            settling,
            unfinished: !unfinished.is_empty(),
        }
    }
}

/// The IDs of the workflow runs GitHub Actions lists in `runs` (its REST API's answer) that
/// haven't finished: GitHub gives each a status other than `completed`.
fn unfinished_runs(runs: &Value) -> HashSet<u64> {
    runs["workflow_runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|run| {
            run["status"]
                .as_str()
                .is_some_and(|status| status != "completed")
        })
        .filter_map(|run| run["id"].as_u64())
        .collect()
}

/// When check run `check` finished, as GitHub says (GraphQL's `completedAt`, REST's
/// `completed_at`).
fn completed_at(check: &Value) -> Option<DateTime<Utc>> {
    let at = check["completedAt"]
        .as_str()
        .or_else(|| check["completed_at"].as_str())?;
    let at = DateTime::parse_from_rfc3339(at).ok()?;
    Some(at.with_timezone(&Utc))
}

impl LabeledState<'_> {
    /// A lessons pull request waits even when the only runs of a workflow were skipped.
    pub(crate) fn lessons_wait(&self) -> Option<String> {
        if let Some(workflow) = self.missing.first() {
            return Some(format!(
                "waiting for GitHub checks to start: {} (label: {})",
                workflow.path,
                workflow.labels.join(", ")
            ));
        }
        match self.verdict(ChecksVerdict::Passed) {
            ChecksVerdict::Passed if !self.unfinished => None,
            ChecksVerdict::Failed(name) => Some(format!("GitHub check {name} failed")),
            ChecksVerdict::Cancelled(name) => Some(format!("GitHub check {name} was cancelled")),
            ChecksVerdict::Passed | ChecksVerdict::Pending | ChecksVerdict::NotStarted => {
                Some("waiting for GitHub checks to finish".into())
            }
        }
    }

    /// `verdict`, on the head's checks that count, with theirs: a failed one fails it, a
    /// cancelled one that no other run of its job replaced keeps it from passing (#1717), and
    /// one that hasn't finished keeps a passed verdict pending.
    pub(crate) fn verdict(&self, verdict: ChecksVerdict) -> ChecksVerdict {
        match (verdict, &self.failed, &self.cancelled) {
            (failed @ ChecksVerdict::Failed(_), _, _) => failed,
            (_, Some(name), _) => ChecksVerdict::Failed(name.clone()),
            (cancelled @ ChecksVerdict::Cancelled(_), None, _) => cancelled,
            (_, None, Some(name)) => ChecksVerdict::Cancelled(name.clone()),
            (ChecksVerdict::Passed, None, None) if self.pending => ChecksVerdict::Pending,
            (verdict, None, None) => verdict,
        }
    }
}

/// A check run's name, as plain text.
fn plain_name(check: &Value) -> String {
    let name = crate::redact::redact(check["name"].as_str().unwrap_or("a check")).0;
    name.replace(char::is_control, " ")
        .replace('`', "'")
        .trim()
        .to_owned()
}

/// What a ready pull request's card says when no check run from the workflows `missing`
/// appeared on its head `short` in `waited`, and the boss goes on without them: "no check run
/// from `windows.yml` (label `windows`) appeared on `abc1234` in 5 minutes: the boss merges
/// without it".
pub(crate) fn missing_words(missing: &[&LabeledWorkflow], short: &str, waited: Duration) -> String {
    let clean = |text: &str| text.replace(char::is_control, " ").replace('`', "'");
    let named: Vec<String> = missing
        .iter()
        .map(|workflow| {
            let file = workflow.path.rsplit('/').next().unwrap_or(&workflow.path);
            let labels: Vec<String> = workflow
                .labels
                .iter()
                .map(|label| format!("`{}`", clean(label)))
                .collect();
            let noun = if labels.len() == 1 { "label" } else { "labels" };
            format!("`{}` ({noun} {})", clean(file), labels.join(", "))
        })
        .collect();
    format!(
        "no check run from {} appeared on `{short}` in {}: the boss merges without {}",
        named.join(" or "),
        crate::pulls::duration_words(waited),
        if missing.len() == 1 { "it" } else { "them" }
    )
}

impl GithubCredentials {
    /// Add labels without replacing any already on the pull request.
    pub(crate) async fn add_pull_labels(
        &self,
        slug: &str,
        number: u64,
        labels: &[String],
    ) -> Result<()> {
        let endpoint = format!("repos/{slug}/issues/{number}/labels");
        let body = serde_json::json!({ "labels": labels });
        let answer = GhApi::new(self.clone())
            .rest("POST", &endpoint, Some(&body))
            .await?;
        let has = |label: &String| {
            answer.as_array().is_some_and(|all| {
                all.iter().any(|have| {
                    have["name"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(label))
                })
            })
        };
        if let Some(missing) = labels.iter().find(|label| !has(label)) {
            bail!("GitHub didn't confirm that it added the label {missing}");
        }
        Ok(())
    }

    /// Which of `labels`, a pull request step's, pull request `number` of `slug` has, case
    /// aside, as GitHub tells labels apart.
    pub(crate) async fn labels_on(
        &self,
        slug: &str,
        number: u64,
        labels: &[String],
    ) -> Result<Vec<String>> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let data = reviews::confirmed(
            GhApi::new(self.clone())
                .graphql(
                    "query PullRequestLabels($owner: String!, $name: String!, $number: Int!) {
                        repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                            labels(first: 100) { nodes { name } }
                        } }
                    }",
                    serde_json::json!({ "owner": owner, "name": name, "number": number }),
                )
                .await?,
        )?;
        let on = data["repository"]["pullRequest"]["labels"]["nodes"]
            .as_array()
            .context("GitHub didn't report the pull request's labels")?;
        let has = |label: &String| {
            on.iter().any(|node| {
                node["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(label))
            })
        };
        Ok(labels.iter().filter(|label| has(label)).cloned().collect())
    }

    /// The workflows of `slug` that `labels` start, as its default branch has them.
    pub(crate) async fn labeled_workflows(
        &self,
        slug: &str,
        labels: &[String],
    ) -> Result<Vec<LabeledWorkflow>> {
        if labels.is_empty() {
            return Ok(Vec::new());
        }
        let workflows = self.workflow_texts(slug).await?.unwrap_or_default();
        Ok(labeled_workflows(labels, &workflows))
    }

    /// Where each of `checks`, checks the base branch requires, comes from among the
    /// workflows of `slug`'s default branch, by check (see [`check_start`]).
    pub(crate) async fn check_starts(
        &self,
        slug: &str,
        checks: &[String],
    ) -> Result<BTreeMap<String, crate::pulls::merge_rules::CheckStart>> {
        if checks.is_empty() {
            return Ok(BTreeMap::new());
        }
        let workflows = self.workflow_texts(slug).await?.unwrap_or_default();
        Ok(checks
            .iter()
            .filter_map(|check| Some((check.clone(), check_start(&workflows, check)?)))
            .collect())
    }

    /// The check runs of `workflows` on `head` of `slug` on `host`, by the workflow runs
    /// GitHub Actions lists on it.
    pub(crate) async fn labeled_runs<'a>(
        &self,
        host: &'a str,
        slug: &'a str,
        head: &str,
        workflows: &'a [LabeledWorkflow],
    ) -> Result<LabeledRuns<'a>> {
        let endpoint =
            format!("repos/{slug}/actions/runs?head_sha={head}&event=pull_request&per_page=100");
        let runs = GhApi::new(self.clone())
            .rest("GET", &endpoint, None)
            .await
            .context("listing the workflow runs on the pull request's head")?;
        Ok(LabeledRuns::new(workflows, &runs, host, slug))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WINDOWS: &str = ".github/workflows/windows.yml";
    const CI: &str = ".github/workflows/ci.yml";

    /// As this repository's windows.yml runs: on main, by hand, and on the `windows` label.
    const WINDOWS_YML: &str = "name: windows\n\
        on:\n  push:\n    branches: [main]\n  workflow_dispatch:\n  # Only when a label is added.\n  \
        pull_request:\n    types: [labeled]\n  workflow_call:\n\
        jobs:\n  test-windows:\n    if: >-\n      github.event_name != 'pull_request'\n      \
        || github.event.label.name == 'windows'\n    runs-on: windows-latest\n    steps:\n      \
        - uses: actions/checkout@v7\n";

    /// As its ci.yml runs on every push, with a job that calls windows.yml for a pull request
    /// labeled `windows`.
    const CI_YML: &str = "name: ci\non:\n  push:\n    branches: [main]\n  pull_request:\n\
        jobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v7\n  \
        windows:\n    if: contains(github.event.pull_request.labels.*.name, 'windows')\n    \
        uses: ./.github/workflows/windows.yml\n";

    fn labels(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn windows_workflows() -> Vec<(String, String)> {
        vec![
            (CI.to_owned(), CI_YML.to_owned()),
            (WINDOWS.to_owned(), WINDOWS_YML.to_owned()),
        ]
    }

    /// Issue #1646: the workflows a label starts are those that run on `pull_request` events of
    /// type `labeled`: one that reads the label's name only for the labels it names, one that
    /// doesn't for any label. Their check runs include those of the jobs of other workflows
    /// that call them, by those jobs' names. A trigger without `labeled` in its types, and a
    /// `pull_request_target` one, start nothing on the head.
    #[test]
    fn the_workflows_a_label_starts_run_on_labeled_pull_requests_for_it_and_are_called_by_other_jobs()
     {
        let expected = LabeledWorkflow {
            path: WINDOWS.into(),
            labels: labels(&["Windows"]),
            callers: vec![(CI.into(), "windows".into())],
        };
        let workflows = windows_workflows();
        assert_eq!(
            labeled_workflows(&labels(&["ci", "Windows"]), &workflows),
            [expected]
        );
        assert!(labeled_workflows(&labels(&["ci"]), &workflows).is_empty());
        // A job's name is what its check runs' names start with.
        let named = CI_YML.replace("  windows:\n", "  windows:\n    name: Windows tests\n");
        let workflows = vec![
            (CI.to_owned(), named),
            (WINDOWS.to_owned(), WINDOWS_YML.to_owned()),
        ];
        assert_eq!(
            labeled_workflows(&labels(&["windows"]), &workflows)[0].callers,
            [(CI.to_owned(), "Windows tests".to_owned())]
        );
        let any_label = "on:\n  pull_request:\n    types:\n      - opened\n      - 'labeled'\n\
            jobs:\n  triage:\n    runs-on: ubuntu-latest\n";
        let flow = "on:\n  pull_request: { types: [labeled, synchronize] }\njobs: {}\n";
        for text in [any_label, flow] {
            let workflows = vec![(".github/workflows/x.yml".to_owned(), text.to_owned())];
            let found = labeled_workflows(&labels(&["ci", "docs"]), &workflows);
            assert_eq!(found.len(), 1, "{text}");
            assert_eq!(found[0].labels, labels(&["ci", "docs"]), "{text}");
        }
        for text in [
            "on: [push, pull_request]\njobs: {}\n",
            "on:\n  pull_request:\n    branches: [main]\n",
            "on:\n  pull_request:\n    types: [opened, unlabeled]\n",
            "on:\n  pull_request_target:\n    types: [labeled]\n",
            "on:\n  - pull_request\n  - push\n",
        ] {
            let workflows = vec![(".github/workflows/x.yml".to_owned(), text.to_owned())];
            let found = labeled_workflows(&labels(&["ci"]), &workflows);
            assert!(found.is_empty(), "{text}: {found:?}");
        }
    }

    /// A check run of `name`, of job 9 of workflow run `run` of acme/app: completed with
    /// `conclusion`, else in progress.
    fn check(name: &str, run: u64, conclusion: Option<&str>) -> Value {
        json!({
            "name": name,
            "status": if conclusion.is_some() { "COMPLETED" } else { "IN_PROGRESS" },
            "conclusion": conclusion,
            "startedAt": "2026-12-08T21:43:20Z",
            "checkSuite": { "app": { "slug": "github-actions" } },
            "detailsUrl": format!("https://github.com/acme/app/actions/runs/{run}/job/9"),
        })
    }

    /// Issue #1646: a check run counts for a workflow the labels start when its workflow run is
    /// of that workflow, or of a workflow whose calling job its name starts with. A skipped one
    /// doesn't count as there, as for another label: until one ran, the workflow is missing.
    /// One that hasn't finished keeps a passed verdict pending, and a failed one fails it.
    #[test]
    fn check_runs_of_a_labeled_workflow_or_of_jobs_calling_it_count_and_skipped_ones_dont() {
        let workflows = labeled_workflows(&labels(&["windows"]), &windows_workflows());
        // Run 1 of ci.yml, runs 2 and 3 of windows.yml, run 4 of another workflow.
        let runs = json!({ "workflow_runs": [
            { "id": 1, "path": CI },
            { "id": 2, "path": format!("{WINDOWS}@refs/pull/7/merge") },
            { "id": 3, "path": WINDOWS },
            { "id": 4, "path": ".github/workflows/docs.yml" },
        ] });
        let runs = LabeledRuns::new(&workflows, &runs, "github.com", "acme/app");
        let state = |checks: &[Value]| runs.state(checks);
        let test = check("test", 1, Some("SUCCESS"));
        let skipped = check("test-windows", 2, Some("SKIPPED"));
        let missing = state(&[test.clone(), skipped.clone()]);
        assert!(missing.lessons_wait().unwrap().contains("windows.yml"));
        assert_eq!(missing.missing, [&workflows[0]]);
        assert!(!missing.pending && missing.failed.is_none());
        assert_eq!(
            missing.verdict(ChecksVerdict::Passed),
            ChecksVerdict::Passed
        );
        let running = state(&[
            test.clone(),
            skipped.clone(),
            check("test-windows", 3, None),
        ]);
        assert!(running.missing.is_empty() && running.pending);
        assert!(running.lessons_wait().is_some());
        assert_eq!(running.running.len(), 1);
        assert_eq!(running.running[0].name(), "test-windows");
        assert_eq!(
            running.verdict(ChecksVerdict::Passed),
            ChecksVerdict::Pending
        );
        let failed = state(&[test.clone(), check("test-windows", 3, Some("FAILURE"))]);
        assert!(failed.lessons_wait().is_some());
        assert_eq!(failed.failed.as_deref(), Some("test-windows"));
        assert_eq!(
            failed.verdict(ChecksVerdict::Passed),
            ChecksVerdict::Failed("test-windows".into())
        );
        let passed = state(&[test.clone(), check("test-windows", 3, Some("SUCCESS"))]);
        assert_eq!(passed.lessons_wait(), None);
        assert!(passed.missing.is_empty() && !passed.pending && passed.failed.is_none());
        // On a later head, ci.yml's job runs it: `windows / test-windows`.
        let called = state(&[test.clone(), check("windows / test-windows", 1, None)]);
        assert!(called.missing.is_empty() && called.pending);
        // Not its jobs: another job of ci.yml, the same name in another workflow, a run GitHub
        // doesn't list on the head, and a check of another app.
        let mut other_app = check("test-windows", 3, None);
        other_app["checkSuite"]["app"]["slug"] = json!("circleci");
        for other in [
            check("windows-lint", 1, None),
            check("test-windows", 4, None),
            check("test-windows", 5, None),
            other_app,
        ] {
            assert_eq!(runs.workflow_of(&other), None, "{other}");
        }
        assert_eq!(
            missing_words(&missing.missing, "abc1234", LABELED_CHECKS_WAIT),
            "no check run from `windows.yml` (label `windows`) appeared on `abc1234` in 5 \
             minutes: the boss merges without it"
        );
    }

    /// Issue #1717: a cancelled check run of a workflow the labels start counts for nothing
    /// once another run of its job replaced it. On #1715, ci.yml's `windows / test-windows`
    /// was cancelled and windows.yml's own `test-windows` passed: they passed. While that run
    /// runs, they are pending. One that no other run of its job replaced (a passing
    /// `test-windows` of another workflow isn't one) neither passed nor failed: its workflow
    /// ran, so the boss doesn't merge without it, and the verdict never passes. A failed check
    /// comes first.
    #[test]
    fn a_cancelled_labeled_check_run_counts_for_nothing_once_another_run_of_its_job_replaced_it() {
        let workflows = labeled_workflows(&labels(&["windows"]), &windows_workflows());
        // Run 1 of ci.yml, run 3 of windows.yml, run 4 of another workflow.
        let runs = json!({ "workflow_runs": [
            { "id": 1, "path": CI },
            { "id": 3, "path": WINDOWS },
            { "id": 4, "path": ".github/workflows/docs.yml" },
        ] });
        let runs = LabeledRuns::new(&workflows, &runs, "github.com", "acme/app");
        let test = check("test", 1, Some("SUCCESS"));
        let cancelled = check("windows / test-windows", 1, Some("CANCELLED"));
        let windows = |conclusion| check("test-windows", 3, conclusion);
        let passed = runs.state(&[test.clone(), cancelled.clone(), windows(Some("SUCCESS"))]);
        assert!(passed.cancelled.is_none() && passed.failed.is_none() && !passed.pending);
        assert!(passed.missing.is_empty());
        assert_eq!(passed.verdict(ChecksVerdict::Passed), ChecksVerdict::Passed);
        let running = runs.state(&[test.clone(), cancelled.clone(), windows(None)]);
        assert!(running.cancelled.is_none() && running.pending);
        assert_eq!(running.running.len(), 1);
        assert_eq!(
            running.verdict(ChecksVerdict::Passed),
            ChecksVerdict::Pending
        );
        let docs = check("test-windows", 4, Some("SUCCESS"));
        for alone in [
            vec![test.clone(), cancelled.clone()],
            vec![test.clone(), cancelled.clone(), docs],
        ] {
            let found = runs.state(&alone);
            assert_eq!(found.cancelled.as_deref(), Some("windows / test-windows"));
            assert!(found.failed.is_none() && found.missing.is_empty());
            let held = ChecksVerdict::Cancelled("windows / test-windows".into());
            for verdict in [ChecksVerdict::Passed, ChecksVerdict::Pending] {
                assert_eq!(found.verdict(verdict), held);
            }
            let failed = ChecksVerdict::Failed("test".into());
            assert_eq!(found.verdict(failed.clone()), failed);
        }
        let failed = runs.state(&[test, cancelled, windows(Some("FAILURE"))]);
        assert!(failed.cancelled.is_none());
        assert_eq!(
            failed.verdict(ChecksVerdict::Passed),
            ChecksVerdict::Failed("test-windows".into())
        );
    }

    /// Issue #2059: GitHub adds the check run of a job that needs others only once they
    /// finished, as windows.yml's `test-windows` needs its parts of the Windows tests. So
    /// while a run of a workflow the labels start, or of a workflow that calls it, hasn't
    /// finished, though its check runs that count did, they are pending and settling, for up to
    /// LABELED_CHECKS_WAIT after the last one finished; then they pass. Once that job's check
    /// run is there, it runs as any other. A finished run, and one whose check runs were all
    /// skipped (as for another label), hold nothing.
    #[test]
    fn a_labeled_run_that_hasnt_finished_holds_its_passed_checks_while_a_job_needing_them_may_start()
     {
        let workflows = labeled_workflows(&labels(&["windows"]), &windows_workflows());
        // Run 1 of ci.yml, run 3 of windows.yml for the label, run 5 of it for another label.
        let listed = |status: &str| {
            json!({ "workflow_runs": [
                { "id": 1, "path": CI, "status": status },
                { "id": 3, "path": WINDOWS, "status": status },
                { "id": 5, "path": WINDOWS, "status": "in_progress" },
            ] })
        };
        let finished = "2026-12-08T22:00:00Z";
        let half = |name: &str, run: u64| {
            let mut half = check(name, run, Some("SUCCESS"));
            half["completedAt"] = json!(finished);
            half
        };
        let at = |minutes: i64| {
            DateTime::parse_from_rfc3339(finished)
                .unwrap()
                .with_timezone(&Utc)
                + chrono::TimeDelta::minutes(minutes)
        };
        let test = check("test", 1, Some("SUCCESS"));
        let own = vec![
            test.clone(),
            half("test-windows (half 1)", 3),
            half("test-windows (half 2)", 3),
        ];
        let called = vec![
            test.clone(),
            half("windows / test-windows (half 1)", 1),
            half("windows / test-windows (half 2)", 1),
        ];
        let running = listed("in_progress");
        let runs = LabeledRuns::new(&workflows, &running, "github.com", "acme/app");
        for checks in [&own, &called] {
            let found = runs.state_at(checks, at(1));
            assert!(found.settling && found.pending, "{checks:?}");
            assert!(found.running.is_empty() && found.missing.is_empty());
            assert_eq!(found.verdict(ChecksVerdict::Passed), ChecksVerdict::Pending);
            // No job of theirs started in LABELED_CHECKS_WAIT: they pass.
            let late = runs.state_at(checks, at(6));
            assert!(!late.settling && !late.pending, "{checks:?}");
            assert_eq!(late.verdict(ChecksVerdict::Passed), ChecksVerdict::Passed);
            assert!(late.lessons_wait().is_some(), "{checks:?}");
        }
        // test-windows started: it runs, as any other check run.
        let mut started = own.clone();
        started.push(check("test-windows", 3, None));
        let found = runs.state_at(&started, at(1));
        assert!(found.pending && !found.settling);
        assert_eq!(found.running.len(), 1);
        // Their runs finished; run 5, for another label, holds nothing with its skipped ones.
        let done = listed("completed");
        let runs = LabeledRuns::new(&workflows, &done, "github.com", "acme/app");
        let found = runs.state_at(&own, at(1));
        assert!(!found.settling && !found.pending);
        assert_eq!(found.verdict(ChecksVerdict::Passed), ChecksVerdict::Passed);
        assert_eq!(found.lessons_wait(), None);
        let mut skipped = check("test-windows (half 1)", 5, Some("SKIPPED"));
        skipped["completedAt"] = json!(finished);
        let found = runs.state_at(&[test, skipped], at(1));
        assert!(!found.settling && !found.pending);
        assert_eq!(found.missing, [&workflows[0]]);
    }
}
