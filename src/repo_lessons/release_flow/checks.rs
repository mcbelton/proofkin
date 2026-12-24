//! GitHub workflow names are not necessarily the job names in branch protection.

use super::*;
use crate::repo_fit::{CheckSource, RequiredCheck};

async fn pages(hub: &dyn Hub, path: &str, key: &str) -> Result<Vec<Value>> {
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

/// `protection`: branch protection takes a skipped or neutral check for a passed one, but a
/// workflow the owner named must have run.
fn passed(run: &Value, name: &str, sha: &str, protection: bool) -> Result<bool> {
    if run["status"] != "completed" {
        return Ok(false);
    }
    let conclusion = run["conclusion"].as_str().unwrap_or("no conclusion");
    ensure!(
        conclusion == "success" || (protection && matches!(conclusion, "skipped" | "neutral")),
        "Workflow {name} on commit {sha} did not pass: {conclusion}"
    );
    Ok(true)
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

/// None while the newest runs don't have the job.
fn job_passed(
    runs: &[Value],
    jobs: &[Value],
    check: &RequiredCheck,
    sha: &str,
) -> Result<Option<bool>> {
    let name = &check.name;
    let job = jobs
        .iter()
        .filter(|job| {
            job["head_sha"] == sha
                && job["name"].as_str() == Some(name.as_str())
                && job["app"]["id"] == 15368
                && runs.iter().any(|r| {
                    r["check_suite_id"].is_u64() && r["check_suite_id"] == job["check_suite"]["id"]
                })
        })
        .max_by_key(|job| job["id"].as_u64());
    let Some(job) = job else {
        // GitHub adds a job only once those it needs are done.
        let running = runs.iter().any(|run| run["status"] != "completed");
        return Ok(running.then_some(false));
    };
    let run = runs
        .iter()
        .find(|r| r["check_suite_id"] == job["check_suite"]["id"])
        .context("missing workflow for required job")?;
    let workflow_name = run["name"].as_str().context("missing workflow name")?;
    let latest = workflow(runs, workflow_name).context("missing required workflow")?;
    // The newest run can fail before it even creates the required job.
    let workflow_ok = passed(latest, workflow_name, sha, true)?;
    if latest["id"] != run["id"] {
        return Ok((!workflow_ok).then_some(false));
    }
    let job_ok = passed(job, &format!("{workflow_name} / {name}"), sha, true)?;
    Ok(Some(workflow_ok && job_ok))
}

pub(super) async fn green(
    hub: &dyn Hub,
    repo: &Repo,
    settings: &Settings,
    state: &State,
) -> Result<bool> {
    let sha = state.commit.as_deref().context("missing merge commit")?;
    let branch = state.branch.as_deref().context("missing default branch")?;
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
    let mut green = true;
    let mut missing = Vec::new();
    let mut check = |name: &str, passed: Option<bool>| {
        green &= passed == Some(true);
        if passed.is_none() {
            missing.push(name.to_owned());
        }
    };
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
            check(&required.name, job_passed(&runs, &jobs, required, sha)?);
        }
    } else {
        for name in &settings.workflows {
            let run = workflow(&runs, name);
            check(
                name,
                run.map(|run| passed(run, name, sha, false)).transpose()?,
            );
        }
    }
    let waited = Duration::from_millis(now_ms().saturating_sub(state.entered_ms));
    ensure!(
        missing.is_empty() || waited < WAIT,
        "No run of {} on commit {sha} within {} minutes; run it on that commit or correct the \
         required workflows",
        missing.join(", "),
        WAIT.as_secs() / 60
    );
    Ok(green)
}
