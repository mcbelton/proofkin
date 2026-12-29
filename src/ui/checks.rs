//! Running a peer folder's checks on demand from the page (#1038), the end-to-end test
//! results an `e2e` check kept with a run, and the performance a `perf` check measured, with
//! its analysis's fixes filed as issues on request (#1039). And a shared folder's checks as
//! its files propose them, tried once before they are saved (#1152).

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::tools::{err400, no_share};
use super::{
    ApiError, AppState, Settled, TaskControl, bad_request, finish_task, internal, settle,
    standalone_task,
};
use crate::check_run::{append_output, clean_checks, task_for};
use crate::e2e::{E2eFile, E2eReport};
use crate::evidence::{CHECK_TIMEOUT, CheckResult};
use crate::llm::Access;
use crate::protocol::Progress;
use crate::runs::RunRecord;
use crate::shares::valid_checks;

#[derive(Deserialize)]
pub(super) struct RunChecks {
    /// The peer, by id or name.
    peer: String,
    share: String,
    checks: Vec<String>,
    /// A pull request's branch; none: the folder's default branch.
    #[serde(default)]
    branch: Option<String>,
    /// Answer with the run's progress and output as they come (one JSON object a line),
    /// as `proofkin checks run` asks, rather than the new task's card.
    #[serde(default)]
    stream: bool,
}

/// Runs a folder's checks on its peer now, as a task of this page: its card shows their
/// output as it comes, and the evidence run kept of them.
pub(super) async fn run_checks(
    State(s): State<AppState>,
    Json(body): Json<RunChecks>,
) -> Result<Response, ApiError> {
    let peer = s
        .agent
        .peers()
        .into_iter()
        .find(|p| p.id.to_string() == body.peer || p.name == body.peer)
        .ok_or_else(|| bad_request(format!("{} is not connected", body.peer)))?;
    let checks = clean_checks(&body.checks);
    let branch = body
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    let check_runs = s.agent.check_run_peers().contains(&peer.id);
    let task = task_for(&peer, check_runs, body.share.trim(), &checks, branch)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let active = super::new_work(&s.agent, crate::agent::WorkKind::Check)?;
    let id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let origin = crate::protocol::Origin {
        task: Some(id),
        ..Default::default()
    };
    let delegation = s
        .agent
        .send_task(peer.id, task.clone(), Some(origin))
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let mut view = standalone_task(
        id,
        task.provider,
        task.prompt.clone(),
        peer.name.clone(),
        None,
        s.clock.ms(),
    );
    view.progress = Some(Progress::new(
        crate::protocol::Phase::Running,
        format!("sent to {}", peer.name),
    ));
    s.add_task(&view);

    let (lines, receiver) = mpsc::unbounded_channel::<Value>();
    let lines = body.stream.then_some(lines);
    if let Some(lines) = &lines {
        let _ = lines.send(json!({ "task": id, "text": format!("sent to {}", peer.name) }));
    }
    let shared = s.clone();
    let handle = tokio::spawn(async move {
        let _work = active;
        let started = crate::runs::unix_now();
        let progress = shared.clone();
        let delivered = delegation
            .finish(|p: Progress| {
                if let Some(lines) = &lines {
                    let line = match &p.output {
                        Some(chunk) => json!({ "output": chunk }),
                        None => json!({ "text": p.text }),
                    };
                    let _ = lines.send(line);
                }
                progress.update_task(id, |t| {
                    let kept = t.progress.as_ref().and_then(|old| old.output.as_deref());
                    let output = match &p.output {
                        Some(chunk) => Some(append_output(kept, chunk)),
                        None => kept.map(str::to_owned),
                    };
                    t.progress = Some(Progress { output, ..p });
                });
            })
            .await;
        let settled: Settled = settle(&shared, &peer.name, &task, delivered, started);
        if let Some(lines) = &lines {
            let output = match &settled.result {
                Ok(output) => output.clone(),
                Err(e) => format!("{e:#}"),
            };
            let _ = lines.send(json!({
                "done": true,
                "ok": settled.result.is_ok(),
                "run": settled.run,
                "output": output,
            }));
        }
        finish_task(&shared, id, settled);
    });
    {
        // The task removes itself when done; insert only if it's still running.
        let mut running = s.running.lock().unwrap();
        if !handle.is_finished() {
            running.insert(id, TaskControl::Standalone(handle.abort_handle()));
        }
    }
    if !body.stream {
        return Ok(Json(json!(view)).into_response());
    }
    let stream = UnboundedReceiverStream::new(receiver)
        .map(|line| Ok::<_, Infallible>(Bytes::from(format!("{line}\n"))));
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

/// What Try checks calls this agent: the checks run here, on this machine.
const HERE: &str = "here";

/// A shared folder's checks, the checks its files propose that none of them runs yet (see
/// [`crate::check_detect`]), each saying where it came from, and where Try checks can run
/// them (#1152). Nothing runs and nothing is saved.
pub(super) async fn proposed_checks(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let share = s
        .agent
        .shares()
        .get(&name)
        .cloned()
        .ok_or_else(|| no_share(&name))?;
    let path = share.path.clone();
    let proposals = tokio::task::spawn_blocking(move || crate::check_detect::detect(&path))
        .await
        .map_err(internal)?;
    Ok(Json(json!({
        "name": name,
        "checks": share.checks,
        "proposals": crate::check_detect::new_to(&share.checks, proposals),
        "workers": try_workers(&s, &name),
    })))
}

/// Where Try checks can run folder `share`'s checks: here, and each connected peer that
/// runs checks on demand in a folder of that name it shares with full access, with the
/// checks it has there (it runs its own commands for them).
fn try_workers(s: &AppState, share: &str) -> Vec<Value> {
    let check_runs = s.agent.check_run_peers();
    let mut workers = vec![json!({ "id": HERE, "name": s.agent.name(), "here": true })];
    for peer in s.agent.peers() {
        let Some(folder) = peer.shares.iter().find(|f| f.name == share) else {
            continue;
        };
        if check_runs.contains(&peer.id) && folder.access >= Access::Full {
            workers.push(json!({
                "id": peer.id.to_string(),
                "name": peer.name,
                "here": false,
                "checks": folder.checks,
            }));
        }
    }
    workers
}

#[derive(Deserialize)]
pub(super) struct TryChecks {
    /// The checks to try, by name, with their commands as the owner kept or edited them.
    checks: BTreeMap<String, String>,
    /// Where: a connected peer, by id or name; left out or `here`, this agent.
    #[serde(default)]
    worker: Option<String>,
}

/// Each check's result for Try checks, with what it came to (`exit 1 in 2.1s`).
fn tried_json(results: &[CheckResult]) -> Vec<Value> {
    results
        .iter()
        .map(|r| {
            let mut result = json!(r);
            result["outcome"] = json!(r.outcome());
            result
        })
        .collect()
}

/// Try checks (#1152): runs checks once each on the folder's default branch, and answers
/// with each one's result and how long it took; it saves no checks. Here, it runs the
/// commands as sent, in a clean checkout of the commit the folder is on. On a connected
/// peer, the peer runs its own commands for the checks of those names it has in its folder
/// of this name (the others are `skipped`), and its signed run is kept, as on-demand runs
/// are, so its times seed the check history.
pub(super) async fn try_checks(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<TryChecks>,
) -> Result<Json<Value>, ApiError> {
    let share = s
        .agent
        .shares()
        .get(&name)
        .cloned()
        .ok_or_else(|| no_share(&name))?;
    let checks = valid_checks(body.checks).map_err(err400)?;
    // Here or on a peer, they hold this agent busy until they end (#1800).
    let _work = super::new_work(&s.agent, crate::agent::WorkKind::Check)?;
    let worker = body
        .worker
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty() && *w != HERE);
    let Some(worker) = worker else {
        let root = s.info.profile.worktrees_dir().join(&name);
        let tried = crate::check_detect::try_checks(&share.path, &root, &checks, CHECK_TIMEOUT)
            .await
            .map_err(err400)?;
        return Ok(Json(json!({
            "worker": s.agent.name(),
            "here": true,
            "on": tried.on,
            "results": tried_json(&tried.results),
            "skipped": [],
        })));
    };
    let peer = s
        .agent
        .peers()
        .into_iter()
        .find(|p| p.id.to_string() == worker || p.name == worker)
        .ok_or_else(|| bad_request(format!("{worker} is not connected")))?;
    let has: Vec<String> = peer
        .shares
        .iter()
        .find(|f| f.name == name)
        .map(|f| f.checks.clone())
        .unwrap_or_default();
    let (names, skipped): (Vec<String>, Vec<String>) =
        checks.into_keys().partition(|c| has.contains(c));
    if names.is_empty() {
        return Err(bad_request(format!(
            "{} has none of these checks in its folder '{name}': it runs only the checks its \
             owner set there (it has: {}); try them here",
            peer.name,
            if has.is_empty() {
                "none".to_owned()
            } else {
                has.join(", ")
            }
        )));
    }
    let check_runs = s.agent.check_run_peers().contains(&peer.id);
    let task = task_for(&peer, check_runs, &name, &names, None).map_err(err400)?;
    let delegation = s
        .agent
        .send_task(peer.id, task.clone(), None)
        .map_err(err400)?;
    let started = crate::runs::unix_now();
    let delivered = delegation.finish(|_| {}).await;
    let results = delivered
        .as_ref()
        .ok()
        .and_then(|d| d.evidence.as_ref())
        .map(|e| e.checks.clone())
        .unwrap_or_default();
    let settled = settle(&s, &peer.name, &task, delivered, started);
    if results.is_empty() {
        let why = match settled.result {
            Ok(output) => output,
            Err(e) => format!("{e:#}"),
        };
        return Err(bad_request(format!("{} ran no checks: {why}", peer.name)));
    }
    Ok(Json(json!({
        "worker": peer.name,
        "here": false,
        "on": format!("its folder '{name}', on its default branch"),
        "results": tried_json(&results),
        "skipped": skipped,
        "run": settled.run,
    })))
}

#[derive(Deserialize)]
pub(super) struct SaveChecks {
    checks: BTreeMap<String, String>,
}

/// Saves a shared folder's checks as its owner kept, edited or dropped them (#1152).
pub(super) async fn save_checks(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<SaveChecks>,
) -> Result<Json<Value>, ApiError> {
    if s.agent.shares().get(&name).is_none() {
        return Err(no_share(&name));
    }
    let folder = name.clone();
    let (checks, followed) = super::tools::change_shares(&s, move |shares| {
        shares.set_checks(&folder, body.checks)?;
        Ok(shares
            .get(&folder)
            .map(|f| f.checks.clone())
            .unwrap_or_default())
    })
    .await?;
    s.agent.publish_shares(&s.info.profile);
    s.start.changed();
    s.broadcast_me();
    let answer = json!({ "name": name, "checks": checks });
    Ok(super::tools::say_followed(&s, &followed, answer))
}

fn no_run(id: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("there is no run {id}") })),
    )
}

/// Saved run `id`'s end-to-end test results, for its dialog: each `e2e` check's tests,
/// failures first, with their screenshots inline and their failures' traces and videos to
/// download, and the accessibility violations found.
pub(super) async fn run_e2e(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::profile::validate_name(&id).map_err(|_| no_run(&id))?;
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, &id).map_err(|_| no_run(&id))?;
    let run_dir = dir.join(&run.id);
    let reports: Vec<Value> = run
        .e2e_reports()
        .map(|report| e2e_json(report, &run_dir))
        .collect();
    Ok(Json(json!({ "reports": reports })))
}

/// The types the page shows inline as images (never SVG, which may carry scripts).
const INLINE_IMAGES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// A report as the run dialog shows it.
fn e2e_json(report: &E2eReport, run_dir: &std::path::Path) -> Value {
    let file = |sha: &str| -> Option<Value> {
        let file = report.file(sha)?;
        Some(json!({
            "sha256": file.sha256,
            "name": file.name,
            "content_type": file.content_type,
            "bytes": file.bytes,
        }))
    };
    let screenshot = |sha: &String| -> Option<Value> {
        let meta = report.file(sha)?;
        let mut shown = file(sha)?;
        if INLINE_IMAGES.contains(&meta.content_type.as_str())
            && let Some(bytes) = crate::e2e::saved_file(run_dir, sha)
        {
            shown["src"] = json!(format!(
                "data:{};base64,{}",
                meta.content_type,
                data_encoding::BASE64.encode(&bytes)
            ));
        }
        Some(shown)
    };
    let tests: Vec<Value> = report
        .sorted()
        .into_iter()
        .map(|test| {
            json!({
                "title": test.title,
                "file": test.file,
                "project": test.project,
                "status": test.status,
                "millis": test.millis,
                "error": test.error,
                "screenshots": test.screenshots.iter().filter_map(screenshot).collect::<Vec<_>>(),
                "trace": test.trace.as_deref().and_then(file),
                "video": test.video.as_deref().and_then(file),
            })
        })
        .collect();
    json!({
        "check": report.check,
        "tally": report.tally(),
        "tests": tests,
        "violations": report.violations,
        "errors": report.errors,
        "omitted": report.omitted,
        "truncated": report.truncated,
    })
}

/// A screenshot, trace or video an `e2e` check kept with run `id`, to download.
pub(super) async fn run_e2e_file(
    State(s): State<AppState>,
    Path((id, sha)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "the run kept no such file" })),
        )
    };
    crate::profile::validate_name(&id).map_err(|_| no_run(&id))?;
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, &id).map_err(|_| no_run(&id))?;
    let file: E2eFile = run
        .e2e_reports()
        .find_map(|r| r.file(&sha))
        .cloned()
        .ok_or_else(missing)?;
    let bytes = crate::e2e::saved_file(&dir.join(&run.id), &sha).ok_or_else(missing)?;
    let name: String = file
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    let name = if name.trim_matches('.').is_empty() {
        sha.clone()
    } else {
        name
    };
    let content_type = if INLINE_IMAGES.contains(&file.content_type.as_str())
        || ["application/zip", "video/webm"].contains(&file.content_type.as_str())
    {
        file.content_type
    } else {
        "application/octet-stream".to_owned()
    };
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

/// Where the issues filed from run `id`'s performance analyses are kept, by `<report>:<fix>`,
/// so a fix is filed once.
const PERF_ISSUES: &str = "perf-issues.json";

fn filed_perf_issues(run_dir: &std::path::Path) -> serde_json::Map<String, Value> {
    std::fs::read(run_dir.join(PERF_ISSUES))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Adds `new` to the issues filed from the run in `run_dir`.
fn note_perf_issues(
    run_dir: &std::path::Path,
    new: serde_json::Map<String, Value>,
) -> anyhow::Result<()> {
    let path = run_dir.join(PERF_ISSUES);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut all = filed_perf_issues(run_dir);
    all.extend(new);
    crate::store::write_atomic(&path, &serde_json::to_vec_pretty(&all)?)
}

/// Saved run `id`'s performance reports, for its dialog: each `perf` check's metrics with
/// their baseline and SLOs, what missed, and the model's analysis with the issues its fixes
/// became.
pub(super) async fn run_perf(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::profile::validate_name(&id).map_err(|_| no_run(&id))?;
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, &id).map_err(|_| no_run(&id))?;
    let filed = filed_perf_issues(&dir.join(&run.id));
    let reports: Vec<Value> = run
        .perf_reports()
        .enumerate()
        .map(|(i, report)| {
            let mut view = report.view();
            view["index"] = json!(i);
            let issues: serde_json::Map<String, Value> = filed
                .iter()
                .filter_map(|(key, issue)| {
                    let (index, fix) = key.split_once(':')?;
                    (index == i.to_string()).then(|| (fix.to_owned(), issue.clone()))
                })
                .collect();
            view["issues"] = Value::Object(issues);
            view
        })
        .collect();
    Ok(Json(json!({ "reports": reports })))
}

#[derive(Deserialize)]
pub(super) struct FilePerfIssues {
    /// The report, by its place in the run's reports.
    report: usize,
    /// The analysis's fixes to file, by id (`F1`).
    fixes: Vec<String>,
}

/// Files fixes of a performance analysis of run `id` as issues in the tracker the run is
/// tracked in, held to the privacy guard as the run is (see [`run_tracker`]): each an
/// enhancement labeled `performance`. A fix already filed isn't filed again.
pub(super) async fn file_perf_issues(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<FilePerfIssues>,
) -> Result<Json<Value>, ApiError> {
    crate::profile::validate_name(&id).map_err(|_| no_run(&id))?;
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, &id).map_err(|_| no_run(&id))?;
    let report = run
        .perf_reports()
        .nth(body.report)
        .ok_or_else(|| bad_request("the run has no such performance report"))?;
    let analysis = report
        .analysis
        .as_ref()
        .ok_or_else(|| bad_request("this report has no analysis to file fixes from"))?;
    if body.fixes.is_empty() {
        return Err(bad_request("choose the fixes to file"));
    }
    if let Some(unknown) = body
        .fixes
        .iter()
        .find(|id| !analysis.fixes.iter().any(|f| &f.id == *id))
    {
        return Err(bad_request(format!("the analysis has no fix {unknown}")));
    }
    let run_dir = dir.join(&run.id);
    let earlier = filed_perf_issues(&run_dir);
    let key = |fix: &str| format!("{}:{fix}", body.report);
    let mut issues = Vec::new();
    let mut wanted = Vec::new();
    for fix in &body.fixes {
        match earlier.get(&key(fix)) {
            Some(issue) => {
                let mut issue = issue.clone();
                issue["fix"] = json!(fix);
                issue["already"] = json!(true);
                issues.push(issue);
            }
            None => wanted.push(fix.clone()),
        }
    }
    let mut errors = Vec::new();
    if !wanted.is_empty() {
        let tracker = run_tracker(&s, &run).await?;
        let mut new = serde_json::Map::new();
        for (fix, result) in crate::perf::file_fixes(&tracker, report, &wanted, &run.id).await {
            match result {
                Ok(filed) => {
                    let issue = json!({
                        "repo": filed.repo,
                        "number": filed.number,
                        "url": filed.url,
                        "title": filed.title,
                    });
                    new.insert(key(&fix), issue.clone());
                    let mut issue = issue;
                    issue["fix"] = json!(fix);
                    issue["already"] = json!(false);
                    issue["problems"] = json!(filed.problems);
                    issues.push(issue);
                }
                Err(e) => errors.push(format!("{fix}: {e:#}")),
            }
        }
        if !new.is_empty()
            && let Err(e) = note_perf_issues(&run_dir, new)
        {
            errors.push(format!(
                "the issues were filed but not noted with the run: {e:#}"
            ));
        }
    }
    if issues.is_empty() && !errors.is_empty() {
        return Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": errors.join("; ") })),
        ));
    }
    Ok(Json(json!({ "issues": issues, "errors": errors })))
}

/// The tracker the issues filed about `run` go to: the one it is tracked in, from the
/// repositories its steps worked in, held to the privacy guard as the run is (#2197, see
/// [`crate::tracker::open_for_run`]). The guard's refusal says why, with its code and fixes.
async fn run_tracker(s: &AppState, run: &RunRecord) -> Result<crate::tracker::Tracker, ApiError> {
    let mut plan = crate::plan::Plan::parse(&run.plan_text)
        .map_err(|e| bad_request(format!("run {}'s plan doesn't parse now: {e:#}", run.id)))?;
    // As it ran: a step a resume moved worked in the folder it went to.
    for step in &mut plan.steps {
        if let Some(ran) = run.steps.iter().find(|s| s.step.id == step.id) {
            step.target = ran.step.target.clone();
            step.share = ran.step.share.clone();
        }
    }
    let profile = s.profile_now();
    let squads = s.squads.lock().unwrap().clone();
    let repos = crate::tracker::work_repositories(&profile, &plan, &s.agent.peers(), &squads);
    crate::tracker::open_for_run(&profile, &plan, &repos)
        .await
        .map_err(|e| match crate::tracker::refused(&e) {
            Some(refusal) => (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": refusal.message,
                    "code": refusal.code,
                    "fixes": refusal.fixes,
                })),
            ),
            None => bad_request(format!("{e:#}")),
        })?
        .ok_or_else(|| bad_request("this agent has no tracker: link one to file issues"))
}
