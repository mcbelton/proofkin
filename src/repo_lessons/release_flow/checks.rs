//! GitHub workflow names are not necessarily the job names in branch protection.

use std::collections::BTreeMap;

use super::*;
use crate::repo_fit::{CheckSource, RequiredCheck};

/// What a look at the required workflows found, when none failed.
pub(super) enum Look {
    Green,
    /// Not all passed yet: the named workflows among them, each with how far it is.
    Waits(Vec<String>),
}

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

/// The workflow's file. GitHub adds `@<ref>` to some.
fn file(run: &Value) -> &str {
    let path = run["path"].as_str().unwrap_or("");
    path.split_once('@').map_or(path, |(file, _)| file)
}

/// Whether `name` is the workflow's name, or its file's.
fn is_of(run: &Value, name: &str) -> bool {
    let path = file(run);
    run["name"]
        .as_str()
        .is_some_and(|n| n.eq_ignore_ascii_case(name))
        || path == name
        || path.rsplit('/').next() == Some(name)
}

/// Whether the owner's `name` means the run's workflow: also its file's name without the
/// extension, as GitHub gives a workflow's `run-name` as the run's name.
fn is_named(run: &Value, name: &str) -> bool {
    let stem = file(run).rsplit('/').next().and_then(|file| {
        file.strip_suffix(".yml")
            .or_else(|| file.strip_suffix(".yaml"))
    });
    is_of(run, name) || stem == Some(name)
}

fn workflow<'a>(runs: &'a [Value], name: &str) -> Option<&'a Value> {
    runs.iter()
        .filter(|run| is_of(run, name))
        .max_by_key(|run| (run["id"].as_u64(), run["run_attempt"].as_u64()))
}

/// The latest attempt of the workflow the owner named `name`. Rerunning an older run makes that
/// the latest one. Two workflows of the same name can't be told apart, so it answers one each.
fn named<'a>(runs: &'a [Value], name: &str) -> Vec<&'a Value> {
    let began = |run: &'a Value| {
        (
            run["run_started_at"].as_str(),
            run["id"].as_u64(),
            run["run_attempt"].as_u64(),
        )
    };
    let mut latest: BTreeMap<&str, &Value> = BTreeMap::new();
    for run in runs.iter().filter(|run| is_named(run, name)) {
        let kept = latest.entry(file(run)).or_insert(run);
        if began(run) > began(kept) {
            *kept = run;
        }
    }
    latest.into_values().collect()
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
) -> Result<Look> {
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
    let mut waits = Vec::new();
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
            let passed = job_passed(&runs, &jobs, required, sha)?;
            green &= passed == Some(true);
            if passed.is_none() {
                missing.push(required.name.clone());
            }
        }
    } else {
        let mut failed = Vec::new();
        for name in &settings.workflows {
            let latest = named(&runs, name);
            if latest.is_empty() {
                missing.push(name.clone());
                waits.push(format!("{name} (no run yet)"));
            }
            for run in latest {
                match passed(run, name, sha, false) {
                    Ok(true) => {}
                    Ok(false) => {
                        let status = run["status"].as_str().unwrap_or("unknown status");
                        waits.push(format!("{name} ({})", status.replace('_', " ")));
                    }
                    Err(why) => failed.push(format!("{why:#}")),
                }
            }
        }
        ensure!(failed.is_empty(), "{}", failed.join("; "));
        green = waits.is_empty();
    }
    let waited = Duration::from_millis(now_ms().saturating_sub(state.entered_ms));
    ensure!(
        missing.is_empty() || waited < WAIT,
        "No run of {} on commit {sha} within {} minutes; run it on that commit or correct the \
         required workflows",
        missing.join(", "),
        WAIT.as_secs() / 60
    );
    Ok(if green {
        Look::Green
    } else {
        Look::Waits(waits)
    })
}
