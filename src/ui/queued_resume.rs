//! `GET`, `POST` and `DELETE /api/runs/{id}/queued-resume` (#2961): the resume an owner queues
//! for a run still going, which the boss makes once the run's last running step ends (see
//! [`crate::resume::queued`]).

use super::*;
use crate::resume::queued::{self, Refused};

fn missing(id: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("there is no run {id}") })),
    )
}

/// The resume queued for run `id`, with the steps it still waits for; null when none is.
fn answer(profile: &Profile, queued: Option<queued::QueuedResume>) -> Value {
    match queued {
        Some(queued) => json!({
            "waits_for": queued::waits_for(profile, &queued.run),
            "run": queued.run,
            "ask": queued.ask,
            "queued_unix": queued.queued_unix,
        }),
        None => Value::Null,
    }
}

/// `GET /api/runs/{id}/queued-resume`: the resume queued for run `id`, or null.
pub(super) async fn get_queued_resume(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::profile::validate_name(&id).map_err(|_| missing(&id))?;
    let profile = s.profile_now();
    let queued = queued::queued(&profile, &id).map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "queued": answer(&profile, queued) })))
}

/// `POST /api/runs/{id}/queued-resume`: queues the resume the body asks, as
/// `POST /api/runs/{id}/resume` takes it, for run `id` while it goes on, in place of any
/// queued before. Refused once the run has stopped (it can be resumed now), and for a step
/// that hasn't failed.
pub(super) async fn queue_resume(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(ask): Json<crate::resume::Ask>,
) -> Result<Json<Value>, ApiError> {
    crate::profile::validate_name(&id).map_err(|_| missing(&id))?;
    let profile = s.profile_now();
    let queued = queued::queue(&profile, &id, ask).map_err(|refused| match refused {
        Refused::Missing => missing(&id),
        Refused::NotGoing(why) => (StatusCode::CONFLICT, Json(json!({ "error": why }))),
        Refused::Bad(e) => bad_request(format!("{e:#}")),
    })?;
    s.send(json!({ "type": "runs" }));
    show_retries(&s, &id);
    Ok(Json(json!({ "queued": answer(&profile, Some(queued)) })))
}

/// `DELETE /api/runs/{id}/queued-resume`: cancels the resume queued for run `id`.
pub(super) async fn cancel_queued_resume(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::profile::validate_name(&id).map_err(|_| missing(&id))?;
    let cancelled =
        queued::cancel(&s.profile_now(), &id).map_err(|e| bad_request(format!("{e:#}")))?;
    if !cancelled {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("no resume is queued for run {id}") })),
        ));
    }
    s.send(json!({ "type": "runs" }));
    show_retries(&s, &id);
    Ok(Json(json!({ "cancelled": true })))
}

/// Shows on each failed step's card of run `id`, while it goes on, what happens next to it
/// once the run stops (#2961, see [`crate::resume::retries`]): it changes as its other steps
/// end, as a resume is queued for it or cancelled, and with the owner's automatic resumes.
pub(super) fn show_retries(s: &AppState, id: &str) {
    if let Some((_, steps)) = going_runs(s).into_iter().find(|(run, _)| run == id) {
        show(s, id, &steps);
    }
}

/// [`show_retries`] for each run going.
pub(super) fn show_all_retries(s: &AppState) {
    for (run, steps) in going_runs(s) {
        show(s, &run, &steps);
    }
}

/// Each run going, with its steps' task ids.
fn going_runs(s: &AppState) -> Vec<(String, HashMap<String, u64>)> {
    let Ok(entries) = std::fs::read_dir(s.info.profile.runs_in_progress_dir()) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<PlanProgress>(&bytes).ok())
        .map(|kept| (kept.run_id, kept.steps))
        .collect()
}

fn show(s: &AppState, id: &str, steps: &HashMap<String, u64>) {
    let retries = crate::resume::retries::of_going(&s.profile_now(), id);
    for (step, task) in steps {
        let retry = retries.get(step).cloned();
        let shown = s
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == *task)
            .is_none_or(|t| t.retry == retry);
        if !shown {
            s.update_task(*task, |t| t.retry = retry);
        }
    }
}

/// Run `run` ended and was saved: makes the resume queued for it, as the Resume dialog would.
/// True when one was queued, which takes the place of its automatic resume.
pub(super) fn run_ended(s: &AppState, run: &RunRecord) -> bool {
    match queued::take(&s.info.profile, run) {
        Ok(Some(ask)) => {
            make(s, run.id.clone(), ask);
            true
        }
        Ok(None) => false,
        Err(e) => {
            s.system(
                "warn",
                format!("Could not read the queued resume of run {}: {e:#}", run.id),
            );
            false
        }
    }
}

/// Makes the queued resumes of runs that ended while the boss was stopped, as it starts.
pub(super) fn restore(s: &AppState) {
    let profile = &s.info.profile;
    let resumed: Vec<String> = RunRecord::list(&profile.runs_dir())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|run| run.resumes)
        .collect();
    for run in queued::left_over(profile) {
        let ask = match queued::take(profile, &run) {
            Ok(ask) => ask,
            Err(e) => {
                s.system(
                    "warn",
                    format!("Could not read the queued resume of run {}: {e:#}", run.id),
                );
                continue;
            }
        };
        if let Some(ask) = ask.filter(|_| !resumed.contains(&run.id)) {
            make(s, run.id, ask);
        }
    }
}

fn make(s: &AppState, id: String, ask: crate::resume::Ask) {
    let s = s.clone();
    tokio::spawn(async move {
        match resume_run_for(&s, &id, &ask, None).await {
            Ok(Json(started)) => s.system(
                "info",
                format!(
                    "Made the resume queued for run {id}: run {}",
                    started["run"].as_str().unwrap_or("?")
                ),
            ),
            Err((_, Json(error))) => {
                let why = error["error"].as_str().unwrap_or("it was refused");
                s.system(
                    "warn",
                    format!("run {id} needs the owner: could not make its queued resume: {why}"),
                );
                s.send(json!({ "type": "runs" }));
            }
        }
    });
}
