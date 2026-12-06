//! Running a peer folder's checks on demand from the page (#1038), and the end-to-end test
//! results an `e2e` check kept with a run.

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

use super::{
    ApiError, AppState, Settled, TaskControl, bad_request, finish_task, settle, standalone_task,
};
use crate::check_run::{append_output, clean_checks, task_for};
use crate::e2e::{E2eFile, E2eReport};
use crate::protocol::Progress;
use crate::runs::RunRecord;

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
    let active = s.agent.try_work_in_progress().map_err(bad_request)?;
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
