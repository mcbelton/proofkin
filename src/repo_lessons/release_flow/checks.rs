//! GitHub workflow names are not necessarily the job names in branch protection.

use super::*;
use crate::repo_fit::{CheckSource, RequiredCheck};

pub(super) async fn pages(hub: &dyn Hub, path: &str, key: &str) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    for page in 1..=10 {
        let mut answer = hub.get(&format!("{path}&per_page=100&page={page}")).await?;
        let rows = answer[key]
            .as_array_mut()
            .context("missing GitHub check list")?;
        let last = rows.len() < 100;
        all.append(rows);
        if last || answer["total_count"].as_u64() == Some(all.len() as u64) {
            return Ok(all);
        }
    }
    bail!("GitHub returned too many checks to verify this release")
}

/// What the required checks of one commit say. It passes once nothing is left here.
#[derive(Debug, Default)]
pub(super) struct Verdict {
    /// The runs that failed, or whose required job did while the run goes on, and why.
    pub failed: Vec<(Value, String)>,
    pub running: Vec<Value>,
    /// The required checks that never ran.
    pub missing: Vec<String>,
}

impl Verdict {
    pub(super) fn green(&self) -> bool {
        self.failed.is_empty() && self.running.is_empty() && self.missing.is_empty()
    }

    /// Adds `check`, which is `run` or a job of it, and says whether it passed. `protection`:
    /// branch protection takes a skipped or neutral check for a passed one, but a workflow the
    /// owner named must have run.
    fn judge(
        &mut self,
        run: &Value,
        check: &Value,
        name: &str,
        sha: &str,
        protection: bool,
    ) -> bool {
        if check["status"] != "completed" {
            self.running.push(run.clone());
            return false;
        }
        let conclusion = check["conclusion"].as_str().unwrap_or("no conclusion");
        if conclusion == "success" || (protection && matches!(conclusion, "skipped" | "neutral")) {
            return true;
        }
        if !self
            .failed
            .iter()
            .any(|(known, _)| known["id"] == run["id"])
        {
            let why = format!("Workflow {name} on commit {sha} did not pass: {conclusion}");
            self.failed.push((run.clone(), why));
        }
        false
    }

    /// Adds a job branch protection requires. The newest runs may not have it yet, or at all.
    fn job(
        &mut self,
        runs: &[Value],
        jobs: &[Value],
        check: &RequiredCheck,
        sha: &str,
        protection: bool,
    ) -> Result<()> {
        let name = &check.name;
        let job = jobs
            .iter()
            .filter(|job| {
                job["head_sha"] == sha
                    && job["name"].as_str() == Some(name.as_str())
                    && job["app"]["id"] == 15368
                    && runs.iter().any(|r| {
                        r["check_suite_id"].is_u64()
                            && r["check_suite_id"] == job["check_suite"]["id"]
                    })
            })
            .max_by_key(|job| job["id"].as_u64());
        let Some(job) = job else {
            // GitHub adds a job only once those it needs are done.
            let running: Vec<_> = runs
                .iter()
                .filter(|run| run["status"] != "completed")
                .cloned()
                .collect();
            if running.is_empty() {
                self.missing.push(name.clone());
            }
            self.running.extend(running);
            return Ok(());
        };
        let run = runs
            .iter()
            .find(|r| r["check_suite_id"] == job["check_suite"]["id"])
            .context("missing workflow for required job")?;
        let workflow_name = run["name"].as_str().context("missing workflow name")?;
        let latest = workflow(runs, workflow_name).context("missing required workflow")?;
        // The newest run can fail before it even creates the required job.
        let passed = self.judge(latest, latest, workflow_name, sha, protection);
        if latest["id"] == run["id"] {
            let name = format!("{workflow_name} / {name}");
            self.judge(run, job, &name, sha, protection);
        } else if passed {
            self.missing.push(name.clone());
        }
        Ok(())
    }
}

fn workflow<'a>(runs: &'a [Value], name: &str) -> Option<&'a Value> {
    runs.iter()
        .filter(|run| {
            let path = run["path"].as_str().unwrap_or("").split('@').next();
            run["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
                || path.is_some_and(|p| p == name || p.rsplit('/').next() == Some(name))
        })
        .max_by_key(|run| (run["id"].as_u64(), run["run_attempt"].as_u64()))
}

/// Reads the required checks of commit `sha` of the default branch `branch`. `protection`: a
/// skipped or neutral one passes there as in branch protection; else it must have run.
pub(super) async fn verdict(
    hub: &dyn Hub,
    repo: &Repo,
    settings: &Settings,
    branch: &str,
    sha: &str,
    protection: bool,
) -> Result<Verdict> {
    let slug = &repo.slug;
    let mut runs = pages(
        hub,
        &format!("repos/{slug}/actions/runs?head_sha={sha}"),
        "workflow_runs",
    )
    .await?;
    runs.retain(|run| {
        run["head_sha"] == sha
            && run["head_branch"] == branch
            && matches!(
                run["event"].as_str(),
                Some("push" | "workflow_dispatch" | "workflow_run")
            )
    });
    let mut verdict = Verdict::default();
    if settings.workflows.is_empty() {
        let rules = crate::repo_fit::github_rules(hub, slug, branch).await;
        ensure!(
            rules.unreadable.is_empty(),
            "Cannot verify {branch}: {}",
            rules.unreadable.join("; ")
        );
        ensure!(
            !rules.checks.is_empty(),
            "No required checks on {branch}; name them with proofkin release auto --workflow"
        );
        let jobs = pages(
            hub,
            &format!("repos/{slug}/commits/{sha}/check-runs?filter=latest"),
            "check_runs",
        )
        .await?;
        for required in &rules.checks {
            ensure!(
                matches!(
                    required.source,
                    CheckSource::GithubActions | CheckSource::AnySource
                ),
                "Required check {} on commit {sha} is not a GitHub Actions workflow",
                required.name
            );
            verdict.job(&runs, &jobs, required, sha, protection)?;
        }
    } else {
        for name in &settings.workflows {
            match workflow(&runs, name) {
                Some(run) => {
                    verdict.judge(run, run, name, sha, false);
                }
                None => verdict.missing.push(name.clone()),
            }
        }
    }
    Ok(verdict)
}
