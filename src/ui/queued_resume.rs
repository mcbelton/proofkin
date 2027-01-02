//! `GET`, `POST` and `DELETE /api/runs/{id}/queued-resume` (#2961): the resume an owner queues
//! for a run still going, which the boss makes once the run's last running step ends (see
//! [`crate::resume::queued`]). And `POST /api/runs/{id}/steps/{step}/retry-now` (#2962): a
//! failed step tried again now, in its run still going.

use super::*;
use crate::plan::NotEligible;
use crate::plan::retry_now::refused_line;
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

/// `POST /api/runs/{id}/steps/{step}/retry-now` (#2962): tries failed step `step` of run `id`
/// again now, while the run goes on: it runs again from the work its member kept, with twice
/// the timeout that cancelled it, and the steps skipped behind it wait again. Answered once
/// its run took that and kept it; with 202 when the run doesn't within [`ANSWER_WAIT`]: the
/// ask stays with the run, which takes it at its next look (#4431). Refused, with the reason,
/// for a step its timeout didn't cancel or that made no progress first (400), a run that has
/// ended or whose runner here no longer takes it (409) and a run there isn't (404). Each ask
/// gets a line in the boss's log.
pub(super) async fn retry_step_now(
    State(s): State<AppState>,
    Path((id, step)): Path<(String, String)>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    retry_step_within(&s, &id, &step, ANSWER_WAIT, &|line| eprintln!("{line}")).await
}

/// How long [`retry_step_now`] waits for the run to answer: well within the 15 seconds a page
/// loaded before #4431 gives the request.
const ANSWER_WAIT: Duration = Duration::from_secs(3);

/// [`retry_step_now`], waiting `wait` for the run. An ask refused without asking the run is
/// logged with `log`; the run's retries log the others once their outcome is known.
async fn retry_step_within(
    s: &AppState,
    id: &str,
    step: &str,
    wait: Duration,
    log: &(dyn Fn(&str) + Send + Sync),
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let came = std::time::SystemTime::now();
    let unasked = |why: &dyn std::fmt::Display| log(&refused_line(id, step, came, why));
    let no_run = || {
        unasked(&"there is no such run");
        missing(id)
    };
    crate::profile::validate_name(id).map_err(|_| no_run())?;
    let profile = s.profile_now();
    let refusal = |why: NotEligible| {
        let status = match why {
            NotEligible::RunEnded => StatusCode::CONFLICT,
            NotEligible::NotTimedOut | NotEligible::NoProgress => StatusCode::BAD_REQUEST,
        };
        let error = format!("step {step} can't be tried again now: {why}");
        (status, Json(json!({ "error": error, "reason": why })))
    };
    crate::resume::retries::retry_now(&profile, id, step).map_err(|why| {
        if why == NotEligible::RunEnded && !profile.runs_dir().join(id).join("run.json").is_file() {
            return no_run();
        }
        unasked(&why);
        refusal(why)
    })?;
    // Its run is kept as going, but its runner here has ended.
    let retries = s.run_retries.lock().unwrap().get(id).cloned();
    let retries = retries.ok_or_else(|| {
        unasked(&NotEligible::RunEnded);
        refusal(NotEligible::RunEnded)
    })?;
    let answered = retries.ask_within(id, step, wait).await;
    let Some(retried) = answered.map_err(refusal)? else {
        let asked = json!({
            "asked": true,
            "message": "Asked: the run takes it at its next look",
        });
        return Ok((StatusCode::ACCEPTED, Json(asked)));
    };
    let next = retried.timeout;
    let tried = json!({
        "run": id,
        "step": step,
        "timeout_secs": retried.cut_at,
        "next_timeout_secs": next,
        "message": format!(
            "Trying step {step} again now, from its kept work, with timeout={}.",
            crate::plan::timeout_text(next)
        ),
    });
    Ok((StatusCode::OK, Json(tried)))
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

/// Held while a run's retries are worked out and shown: each shows what is stored when it
/// is worked out, so one worked out before a resume was queued or cancelled can't show over
/// one worked out after.
static SHOWING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn show(s: &AppState, id: &str, steps: &HashMap<String, u64>) {
    let _showing = SHOWING.lock().unwrap_or_else(|e| e.into_inner());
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
    plan_controls::show_actions_of_run(s, id);
}

/// How often the boss looks for a change to its owner's settings, as `proofkin plan
/// auto-resume` makes to its automatic resumes without telling it.
const SETTING_EVERY: Duration = Duration::from_secs(5);

/// Shows again what happens next to the failed steps of the runs going when the owner's
/// settings file changes, as the command line changes the automatic resumes setting outside
/// `PUT /api/plans/auto-resume`, until the agent stops. Any change of the file counts, not
/// only of the setting read last: the setting turned off on the page and on again from the
/// command line between two looks still shows again.
pub(super) fn follow_setting(s: &AppState) {
    let s = s.clone();
    let file = s.info.profile.dir.join("profile.json");
    let changed = move || std::fs::metadata(&file).and_then(|m| m.modified()).ok();
    tokio::spawn(async move {
        let mut seen = changed();
        let follow = async {
            loop {
                tokio::time::sleep(SETTING_EVERY).await;
                let now = changed();
                if now != seen {
                    seen = now;
                    show_all_retries(&s);
                }
            }
        };
        tokio::select! {
            biased;
            _ = s.agent.wait_stopped() => {}
            _ = follow => {}
        }
    });
}

/// Run `run` ended and was saved: makes the resume queued for it, as the Resume dialog would.
/// True when one was queued, which takes the place of its automatic resume.
pub(super) fn run_ended(s: &AppState, run: &RunRecord) -> bool {
    match queued::to_make(&s.info.profile, run) {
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

/// Makes the queued resumes of runs that ended while the boss was stopped, as it starts. One
/// a run resumes already, kept or still going, is queued no longer.
pub(super) fn restore(s: &AppState) {
    let profile = &s.info.profile;
    let resumed: Vec<String> = RunRecord::list(&profile.runs_dir())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|run| run.resumes)
        .collect();
    let progress = profile.runs_in_progress_dir();
    for run in queued::left_over(profile) {
        if resumed.contains(&run.id) || crate::resume::still_going(&progress, &run.id).is_some() {
            if let Err(e) = queued::cancel(profile, &run.id) {
                s.system(
                    "warn",
                    format!("Could not clear the queued resume of run {}: {e:#}", run.id),
                );
            }
            continue;
        }
        match queued::to_make(profile, &run) {
            Ok(Some(ask)) => make(s, run.id, ask),
            Ok(None) => {}
            Err(e) => s.system(
                "warn",
                format!("Could not read the queued resume of run {}: {e:#}", run.id),
            ),
        }
    }
}

/// How long the boss tries again to make a queued resume refused for now, as while the peers
/// its steps need are away, before it leaves the run to its owner.
const MAKE_WAIT: Duration = Duration::from_secs(60 * 60);
/// How long it waits before it tries again.
const MAKE_EVERY: Duration = Duration::from_secs(30);

/// Makes the resume queued for run `id`, which stopped, as `ask` asks. Refused for now, it is
/// tried again until [`MAKE_WAIT`] has passed; refused for good, or then, it is given up and
/// the run needs its owner. It stays queued meanwhile, and for the next start if the agent
/// stops first, until the run that resumes it is kept.
fn make(s: &AppState, id: String, ask: crate::resume::Ask) {
    let s = s.clone();
    tokio::spawn(async move {
        let agent = s.agent.clone();
        tokio::select! {
            biased;
            _ = agent.wait_stopped() => {}
            _ = make_until(&s, &id, &ask) => {}
        }
    });
}

async fn make_until(s: &AppState, id: &str, ask: &crate::resume::Ask) {
    let deadline = tokio::time::Instant::now() + MAKE_WAIT;
    let mut told = false;
    loop {
        let why = match resume_run_for(s, id, ask, None).await {
            Ok(Json(started)) => {
                s.system(
                    "info",
                    format!(
                        "Made the resume queued for run {id}: run {}",
                        started["run"].as_str().unwrap_or("?")
                    ),
                );
                return;
            }
            Err((_, Json(error))) => error["error"]
                .as_str()
                .unwrap_or("it was refused")
                .to_owned(),
        };
        let profile = s.profile_now();
        // Its owner resumed the run or cancelled it meanwhile.
        if !matches!(queued::queued(&profile, id), Ok(Some(_))) {
            return;
        }
        let taken = crate::resume::still_going(&profile.runs_in_progress_dir(), id).is_some()
            || RunRecord::list(&profile.runs_dir())
                .unwrap_or_default()
                .iter()
                .any(|run| run.resumes.as_deref() == Some(id));
        // What it asks doesn't fit the run's record: trying again changes nothing.
        let lasting = taken
            || crate::resume::prepare_profile(&profile, id, &s.agent.id().to_string(), ask)
                .is_err();
        if lasting || tokio::time::Instant::now() >= deadline {
            if let Err(e) = queued::cancel(&profile, id) {
                s.system(
                    "warn",
                    format!("Could not clear the queued resume of run {id}: {e:#}"),
                );
            }
            if !taken {
                s.system(
                    "warn",
                    format!("run {id} needs the owner: could not make its queued resume: {why}"),
                );
            }
            s.send(json!({ "type": "runs" }));
            return;
        }
        if !told {
            told = true;
            s.system(
                "info",
                format!("Could not make the resume queued for run {id} yet, trying again: {why}"),
            );
        }
        tokio::time::sleep(MAKE_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Retries, RunRetries};
    use crate::ui::images::tests::{Boss, boss_with};

    /// A boss that keeps run `run-1` as going, without running it: its steps a and c were
    /// cancelled by their timeout=1h, a after 3 edits and c before any, and b failed its check.
    /// The plan, its steps' states and its retries let the test look at the asks as its runner
    /// would.
    async fn going() -> (Boss, Plan, BTreeMap<String, StepState>, RunRetries) {
        let boss = boss_with(None).await;
        let s = &boss.server.shared;
        let timed_out = json!({
            "status": "failed",
            "peer": "w",
            "error": "cancelled: it took longer than its timeout=1h",
        });
        let broke = json!({ "status": "failed", "peer": "w", "error": "checks failed: test" });
        let finished = json!({ "a": timed_out, "b": broke, "c": timed_out });
        let finished: BTreeMap<String, StepState> = serde_json::from_value(finished).unwrap();
        let cut = json!({ "a": { "peer": "w", "edits": 3 }, "c": { "peer": "w", "edits": 0 } });
        let kept: Retries = serde_json::from_value(json!({ "cut": cut })).unwrap();
        let text = "a @w:app timeout=1h Build\nb @w:app Check\nc @w:app timeout=1h Write";
        PlanProgress {
            run_id: "run-1".into(),
            text: text.into(),
            plan: 4,
            finished: finished.clone(),
            retries: kept.clone(),
            ..PlanProgress::default()
        }
        .keep(&s.info.profile.runs_in_progress_dir())
        .unwrap();
        let retries = RunRetries::new(kept);
        s.run_retries
            .lock()
            .unwrap()
            .insert("run-1".into(), retries.clone());
        (boss, Plan::parse(text).unwrap(), finished, retries)
    }

    /// Issue #4431: Try again now is answered with what the run did, as before, when the run
    /// takes it at once.
    #[tokio::test]
    async fn try_again_now_answers_what_the_run_did_when_it_takes_it_at_once() {
        let (boss, plan, mut states, retries) = going().await;
        let mut changes = retries.subscribe();
        let runner = async {
            changes.changed().await.unwrap();
            retries.look(&plan, &mut states)
        };
        let wait = Duration::from_secs(60);
        let asked = retry_step_within(&boss.server.shared, "run-1", "a", wait, &|_| {});
        let (answer, tried) = tokio::join!(asked, runner);
        let (status, Json(body)) = answer.unwrap();
        assert_eq!((status, tried), (StatusCode::OK, 1));
        assert_eq!(
            body,
            json!({
                "run": "run-1",
                "step": "a",
                "timeout_secs": 3600,
                "next_timeout_secs": 7200,
                "message": "Trying step a again now, from its kept work, with timeout=2h.",
            })
        );
    }

    /// Issue #4431: while the run is busy, Try again now is answered with 202, saying the run
    /// takes it at its next look, before a page that waits 15 seconds gives up, and so is a
    /// second one; the run then tries the step once.
    #[tokio::test]
    async fn try_again_now_answers_202_while_the_run_is_busy_and_the_run_retries_once() {
        let (boss, plan, mut states, retries) = going().await;
        let ask = || {
            let path = Path(("run-1".to_owned(), "a".to_owned()));
            let asked = retry_step_now(State(boss.server.shared.clone()), path);
            tokio::time::timeout(Duration::from_secs(15), asked)
        };
        let (first, second) = tokio::join!(ask(), ask());
        for answer in [first, second] {
            let (status, Json(body)) = answer.expect("answered in time").unwrap();
            assert_eq!(status, StatusCode::ACCEPTED);
            assert_eq!(
                body,
                json!({ "asked": true, "message": "Asked: the run takes it at its next look" })
            );
        }
        assert_eq!(retries.of("a"), None);
        assert_eq!(retries.look(&plan, &mut states), 1);
        assert_eq!(retries.look(&plan, &mut states), 0);
        assert_eq!(retries.of("a").unwrap().timeout, 7200);
    }

    /// Issue #4431: what the boss can refuse from the run's files it refuses at once, with its
    /// status and reason, without asking the run, which here would never answer. Each such ask
    /// gets its line in the log too, one line whatever names the request gave.
    #[tokio::test]
    async fn try_again_now_refuses_at_once_without_asking_the_run() {
        let (boss, plan, mut states, retries) = going().await;
        let s = &boss.server.shared;
        let ended = s.info.profile.runs_dir().join("run-0");
        std::fs::create_dir_all(&ended).unwrap();
        std::fs::write(ended.join("run.json"), "{}").unwrap();
        // With no wait, an ask the run would have to answer gets 202.
        let refused = async |run: &str, step: &str| {
            let lines = std::sync::Mutex::new(Vec::new());
            let log = |line: &str| lines.lock().unwrap().push(line.to_owned());
            let answer = retry_step_within(s, run, step, Duration::ZERO, &log).await;
            let (status, Json(body)) = answer.unwrap_err();
            let lines = lines.into_inner().unwrap();
            let [line] = lines.as_slice() else {
                panic!("one line for the ask: {lines:?}");
            };
            let names = format!("run {} step {}", run.escape_debug(), step.escape_debug());
            let asked = format!("try again now, {names}: asked 2");
            assert!(line.starts_with(&asked), "{line}");
            assert_eq!(line.lines().count(), 1, "{line}");
            let (_, why) = line.split_once(", never taken, answer: refused: ").unwrap();
            if status == StatusCode::NOT_FOUND {
                assert_eq!(why, "there is no such run");
            } else {
                assert!(body["error"].as_str().unwrap().ends_with(why), "{line}");
            }
            (status.as_u16(), body["reason"].clone())
        };
        assert_eq!(refused("run-1", "b").await, (400, json!("not_timed_out")));
        assert_eq!(refused("run-1", "c").await, (400, json!("no_progress")));
        assert_eq!(refused("run-0", "a").await, (409, json!("run_ended")));
        assert_eq!(refused("run-9", "a").await, (404, Value::Null));
        assert_eq!(refused("run\n9", "a\nb").await, (404, Value::Null));
        assert_eq!(retries.look(&plan, &mut states), 0, "the run wasn't asked");
        // It is kept as going, but its runner here has ended.
        s.run_retries.lock().unwrap().remove("run-1");
        assert_eq!(refused("run-1", "a").await, (409, json!("run_ended")));
    }
}
