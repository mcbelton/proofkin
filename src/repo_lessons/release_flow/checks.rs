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

fn passed(run: &Value, name: &str, sha: &str) -> Result<bool> {
    if run["status"] != "completed" {
        return Ok(false);
    }
    let conclusion = run["conclusion"].as_str().unwrap_or("no conclusion");
    ensure!(
        conclusion == "success",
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

fn job_passed(runs: &[Value], jobs: &[Value], check: &RequiredCheck, sha: &str) -> Result<bool> {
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
        return Ok(false);
    };
    let run = runs
        .iter()
        .find(|r| r["check_suite_id"] == job["check_suite"]["id"])
        .context("missing workflow for required job")?;
    let workflow_name = run["name"].as_str().context("missing workflow name")?;
    let latest = workflow(runs, workflow_name).context("missing required workflow")?;
    // The newest run can fail before it even creates the required job.
    let workflow_ok = passed(latest, workflow_name, sha)?;
    if latest["id"] != run["id"] {
        return Ok(false);
    }
    let job_ok = passed(job, &format!("{workflow_name} / {name}"), sha)?;
    Ok(workflow_ok && job_ok)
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
        for check in &rules.checks {
            ensure!(
                matches!(
                    check.source,
                    CheckSource::GithubActions | CheckSource::AnySource
                ),
                "Required check {} on commit {sha} is not a GitHub Actions workflow",
                check.name
            );
            green &= job_passed(&runs, &jobs, check, sha)?;
        }
    } else {
        for name in &settings.workflows {
            green &= match workflow(&runs, name) {
                Some(run) => passed(run, name, sha)?,
                None => false,
            };
        }
    }
    Ok(green)
}
