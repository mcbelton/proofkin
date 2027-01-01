use std::cell::Cell;
use std::time::Instant;

use super::*;
use crate::read_counts::Counts;
use crate::resume::kept::Kept;

/// What `GET /api/audit` takes (#2499): `q` words, `kind`, `by` and `from` lists, `since` and
/// `until` times, as [`crate::audit::search::Filter::of_query`] reads them; `before` the `next`
/// cursor of the page before; and `limit`, 50 entries by default, at most 1000.
#[derive(Deserialize)]
pub(super) struct AuditQuery {
    #[serde(default)]
    limit: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    by: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    before: Option<String>,
}

/// What `GET /api/runs` takes (#2499): `q` words, `verdict` and `schedule` lists (schedule `*`
/// for any named schedule), `plan`, `since` and `until`,
/// as [`crate::runs::search::Filter::of_query`] reads them; `cursor` (or `before`, its name
/// before #3182) the `next` cursor of the page before (a run's id); and `limit`, 20 runs by
/// default, at most 200. Asked for none of them, it answers every run, as before them. Asked
/// for a `limit`, its runs are rows (see [`RunRow`]), with the page's `limit` and the index's
/// `version` (#3182). `lists` asks for the task cards' run links and active resumptions,
/// alone while the runs card is hidden or alongside its page on a runs event.
#[derive(Default, Deserialize)]
pub(super) struct RunsQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    verdict: Option<String>,
    #[serde(default)]
    schedule: Option<String>,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    before: Option<String>,
    #[serde(default)]
    limit: Option<String>,
    #[serde(default)]
    lists: Option<String>,
}

impl RunsQuery {
    /// The page's cursor: `cursor`, as every paged list names it, or `before`.
    fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref().or(self.before.as_deref())
    }
}

#[derive(Deserialize)]
pub(super) struct StatsQuery {
    /// How far back to look, as `--since` takes it (`7d`); none: all runs.
    #[serde(default)]
    since: Option<String>,
    /// Only the runs of the plan with this ID.
    #[serde(default)]
    plan: Option<String>,
    /// Also answer `saved_runs`: of the runs the stats list or say they resume, each saved
    /// evidence run's title by its ID, which the page opens (#3505). Without it, the answer is
    /// what the command prints.
    #[serde(default)]
    saved: Option<String>,
}

/// Where this boss's plan runs' time and premium requests went, from their ledgers (#2267):
/// per run, largest first, with its bottleneck flags, and per day and per member, as
/// `proofkin runs stats --json` prints them, for the Performance view. Read off the server's
/// workers: a runs folder of many runs takes a while.
pub(super) async fn runs_stats(
    State(s): State<AppState>,
    Query(query): Query<StatsQuery>,
) -> Result<Json<Value>, ApiError> {
    let (since, plan) = (query.since.as_deref(), query.plan.as_deref());
    let filter = crate::run_stats::Filter::of_query(since, plan).map_err(bad_request)?;
    let dir = s.info.profile.runs_dir();
    let saved = query.saved.is_some();
    tokio::task::spawn_blocking(move || {
        let stats = crate::run_stats::gather(&dir, &filter);
        let mut body = json!(stats);
        if saved {
            let wanted: HashSet<&str> = stats
                .runs
                .iter()
                .flat_map(|run| std::iter::once(run.run.as_str()).chain(run.resumes.as_deref()))
                .collect();
            let runs = s.runs_index.runs();
            let titles: BTreeMap<&str, &str> = runs
                .iter()
                .filter(|run| wanted.contains(run.id.as_str()))
                .map(|run| (run.id.as_str(), run.title.as_str()))
                .collect();
            body["saved_runs"] = json!(titles);
        }
        body
    })
    .await
    .map(Json)
    .map_err(internal)
}

#[derive(Serialize)]
struct ResumingRun {
    id: String,
    resumes: String,
    plan: u64,
    step_outcomes: BTreeMap<String, String>,
}

/// A run as the run list's row shows it (#3182): a page asked for with `limit` has these, not
/// its steps' outcomes or roll-up, which the run's own read (`GET /api/runs/{id}`) has.
#[derive(Debug, Serialize)]
struct RunRow<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    schedule: Option<&'a str>,
    title: &'a str,
    started_unix: u64,
    passed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pull_request_checks_passed: bool,
    proven: usize,
    claims: usize,
    steps: usize,
    steps_done: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    resumes: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    resumed_by: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<u64>,
}

impl<'a> RunRow<'a> {
    fn of(run: &'a crate::runs::RunSummary) -> Self {
        Self {
            id: &run.id,
            schedule: run.schedule.as_deref(),
            title: &run.title,
            started_unix: run.started_unix,
            passed: run.passed,
            pull_request_checks_passed: run.pull_request_checks_passed,
            proven: run.proven,
            claims: run.claims,
            steps: run.steps,
            steps_done: run.steps_done,
            resumes: run.resumes.as_deref(),
            resumed_by: &run.resumed_by,
            plan: run.plan,
        }
    }
}

/// The page of `runs` (newest first) that `filter`, `before` and `limit` ask for, as rows
/// (see [`RunRow`]), with how many `filter` keeps in all (`total`), the cursor of the older
/// page (`next`), the page's `limit` and the index's `version` the runs are of.
fn run_rows(
    runs: &[crate::runs::RunSummary],
    version: u64,
    filter: &crate::runs::search::Filter,
    before: Option<&str>,
    limit: usize,
) -> Value {
    let page = crate::runs::search::page(runs, filter, before, Some(limit));
    let rows: Vec<RunRow> = page.runs.iter().map(RunRow::of).collect();
    let mut body = json!({
        "runs": rows,
        "total": page.total,
        "next": page.next,
        "limit": limit,
        "version": version,
    });
    // Offer names across the whole index, even when the current page has none of their runs.
    if before.is_none() {
        let names: BTreeSet<_> = runs.iter().filter_map(|r| r.schedule.as_deref()).collect();
        body["schedule_names"] = json!(names);
    }
    body
}

/// Saved evidence runs, newest first, a page of them that a search keeps (see [`RunsQuery`]),
/// with how many it keeps in all (`total`) and the cursor of the older page (`next`); and the
/// runs resuming them now. Asked for a `limit`, the page's rows alone (see [`run_rows`]). The
/// runs come from the profile's index of them (#3180), not a read of each record, and the
/// answer is made off the server's workers. Pages ask for it as they open and as runs are saved,
/// so it then has the newest runs' resume previews prepared (see [`prepare_previews`]).
pub(super) async fn list_runs(
    State(s): State<AppState>,
    Query(query): Query<RunsQuery>,
) -> Result<Json<Value>, ApiError> {
    let answer = runs_answer(s.clone(), query).await;
    if answer.is_ok() {
        tokio::task::spawn_blocking(move || prepare_previews(&s));
    }
    answer
}

/// How many of the newest runs that can be resumed have their previews prepared.
const PREPARED: usize = 20;

/// Does what the first resume previews of the newest stopped runs would otherwise wait for
/// (#4298): verifies each run, and finds which run each pull request receipt is of. The boss
/// does it as it starts, and each time the runs are listed. It blocks.
pub(super) fn prepare_previews(s: &Shared) {
    Kept::of(&s.info.profile).prepare_latest(|| {
        s.runs_index.build();
        let runs = s.runs_index.snapshot();
        runs.iter()
            .filter(|run| run.steps_done < run.steps && run.resumed_by.is_empty())
            .take(PREPARED)
            .map(|run| run.id.clone())
            .collect()
    });
}

async fn runs_answer(s: AppState, query: RunsQuery) -> Result<Json<Value>, ApiError> {
    if query.lists.is_some() && query.limit.is_none() {
        return tokio::task::spawn_blocking(move || {
            let (resuming, _) = resuming_runs(&s);
            with_run_lists(&s, resuming, json!({}))
        })
        .await
        .map(Json)
        .map_err(internal);
    }
    let filter = crate::runs::search::Filter::of_query(
        query.q.as_deref(),
        query.verdict.as_deref(),
        query.plan.as_deref(),
        query.since.as_deref(),
        query.until.as_deref(),
        s.clock.utc(),
    )
    .and_then(|filter| filter.with_schedules(query.schedule.as_deref()))
    .map_err(bad_request)?;
    let paged = [
        &query.q,
        &query.verdict,
        &query.schedule,
        &query.plan,
        &query.since,
        &query.until,
        &query.cursor,
        &query.before,
        &query.limit,
    ]
    .iter()
    .any(|given| given.is_some());
    let limit = if paged {
        Some(crate::list_query::limit(query.limit.as_deref(), 20, 200).map_err(bad_request)?)
    } else {
        None
    };
    if let (Some(limit), Some(_)) = (limit, &query.limit) {
        return tokio::task::spawn_blocking(move || {
            // The version first: the runs read after it are as new as it says, or newer.
            let version = s.runs_index.version();
            if query.lists.is_some() {
                let (resuming, runs) = resuming_runs(&s);
                let page = run_rows(&runs, version, &filter, query.cursor(), limit);
                return with_run_lists(&s, resuming, page);
            }
            let runs = s.runs_index.runs();
            run_rows(&runs, version, &filter, query.cursor(), limit)
        })
        .await
        .map(Json)
        .map_err(internal);
    }
    tokio::task::spawn_blocking(move || listed_runs(&s, &filter, query.cursor(), limit))
        .await
        .map(Json)
        .map_err(internal)
}

/// What [`list_runs`] answers. It blocks.
fn listed_runs(
    s: &Shared,
    filter: &crate::runs::search::Filter,
    before: Option<&str>,
    limit: Option<usize>,
) -> Value {
    let (resuming, runs) = resuming_runs(s);
    let page = crate::runs::search::page(runs.iter(), filter, before, limit);
    // With the links, the pending automatic resumes and the superseded runs `GET /api/state`
    // has, so the page keeps them as runs change.
    let body = json!({ "runs": page.runs, "total": page.total, "next": page.next });
    with_run_lists(s, resuming, body)
}

/// What the task cards need besides the saved runs: with the run lists, which of the stopped
/// tasks' runs are saved (`saved_runs`), whichever pages of runs the page read. It blocks.
fn with_run_lists(s: &Shared, resuming: Vec<ResumingRun>, mut body: Value) -> Value {
    let profile = s.profile_now();
    let (links, auto_resumes, superseded) = s.run_lists(&profile);
    let stopped = Shared::stopped_task_runs(&s.tasks.lock().unwrap());
    body["resuming"] = json!(resuming);
    body["run_links"] = links;
    body["auto_resumes"] = auto_resumes;
    body["run_superseded"] = superseded;
    body["saved_runs"] = s.saved_runs(&profile, stopped.iter().map(String::as_str));
    body
}

/// The runs resuming another now, from their checkpoints, but those saved since, and the saved
/// runs, read after the checkpoints. It blocks.
fn resuming_runs(s: &Shared) -> (Vec<ResumingRun>, Arc<Vec<crate::runs::RunSummary>>) {
    let profile = &s.info.profile;
    // If a checkpoint disappears during the read, its saved run follows.
    let mut resuming: Vec<_> = std::fs::read_dir(profile.runs_in_progress_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                return None;
            }
            let kept: PlanProgress = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            let earlier = kept.resumes?;
            let plan = Plan::parse(&kept.text).ok()?;
            let step_outcomes: BTreeMap<_, _> = plan
                .steps
                .iter()
                .filter_map(|s| {
                    let state = kept.finished.get(&s.id)?;
                    let outcome = crate::runs::step_outcome(state, s.pr)?;
                    Some((s.id.clone(), outcome))
                })
                .collect();
            Some(ResumingRun {
                id: kept.run_id,
                resumes: earlier.run,
                plan: kept.plan,
                step_outcomes,
            })
        })
        .collect();
    let runs = s.runs_index.runs();
    resuming.retain(|active| !runs.iter().any(|r| r.id == active.id));
    (resuming, runs)
}

/// Each run, saved or still going, that resumes another or is resumed (see
/// [`crate::runs::RunLinks`]): `going` as [`going_resumes`] read them, then `saved`, as the
/// runs index keeps them, read after, so a run that ends between the two reads is in `saved`.
pub(super) fn run_links(
    going: Vec<crate::runs::RunResume>,
    saved: Vec<crate::runs::RunResume>,
) -> Vec<crate::runs::RunLinks> {
    crate::runs::RunLinks::of(saved.into_iter().chain(going))
}

/// What each run still going resumes, from its checkpoint. Read them before the saved runs:
/// if a checkpoint disappears during the read, its saved run follows.
pub(super) fn going_resumes(profile: &Profile) -> Vec<crate::runs::RunResume> {
    std::fs::read_dir(profile.runs_in_progress_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                return None;
            }
            let kept: PlanProgress = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
            let resumes = kept.resumes;
            Some(crate::runs::RunResume {
                id: kept.run_id,
                automatic_try: resumes
                    .as_ref()
                    .and_then(|r| r.automatic.as_ref())
                    .map(|a| a.try_number),
                resumes: resumes.map(|resuming| resuming.run),
            })
        })
        .collect()
}

/// One run: its summary, the Markdown report and a fresh signature check.
pub(super) async fn get_run(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    run_details(&s, id).await.map(Json).map_err(run_read_error)
}

fn run_read_error(e: anyhow::Error) -> ApiError {
    if e.is::<tokio::task::JoinError>() {
        return internal(e);
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("{e:#}") })),
    )
}

/// Saved run `id`'s run.json as it is, to download: anyone can re-check its
/// signatures with `proofkin runs verify --file`.
pub(super) async fn run_file(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no run {id}") })),
        )
    };
    crate::profile::validate_name(&id).map_err(|_| missing())?;
    let path = s.info.profile.runs_dir().join(&id).join("run.json");
    let bytes = tokio::fs::read(&path).await.map_err(|_| missing())?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{id}.json\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

/// Saved run `id`: its summary, verdict, Markdown report, re-checked signatures, the steps
/// with something to preview and where the steps' Microsoft 365 work context came from.
pub(super) async fn run_details(s: &AppState, id: String) -> Result<Value> {
    let s = s.clone();
    tokio::task::spawn_blocking(move || read_run_details(&s, &id)).await?
}

fn read_run_details(s: &Shared, id: &str) -> Result<Value> {
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, id)?;
    let (run, checks) = run.reverified(Some(&dir.join(&run.id)));
    let checks: Vec<Value> = checks
        .into_iter()
        .map(|(step, r)| match r {
            Ok(text) => json!({ "step": step, "ok": true, "text": text }),
            Err(e) => json!({ "step": step, "ok": false, "text": format!("{e:#}") }),
        })
        .collect();
    // Steps whose patch created something to preview (POST /api/previews opens it).
    let patches: Vec<(&str, String)> = run
        .steps
        .iter()
        .filter_map(|s| {
            let step = s.step.id.as_str();
            let patch =
                std::fs::read_to_string(dir.join(&run.id).join(format!("{step}.patch"))).ok()?;
            Some((step, patch))
        })
        .collect();
    let previews: Vec<Value> = patches
        .iter()
        .filter_map(|(step, patch)| {
            let label = crate::preview::label(&crate::preview::sources_from_patch(patch))?;
            Some(json!({ "step": step, "label": label }))
        })
        .collect();
    // How many documents its steps created (POST /api/documents shows them).
    let documents = crate::docs::from_patches(patches.iter().map(|(_, p)| p.as_str())).len();
    let mut summary = run.summary();
    // Only a button hint. The preview and the start each check reuse and placement anew.
    let unfinished = summary.steps_done < summary.steps;
    let refused = if unfinished {
        crate::resume::still_going(&s.info.profile.runs_in_progress_dir(), id)
            .or_else(|| crate::resume::another_agents(id, &run.boss_id, &s.agent.id().to_string()))
    } else {
        None
    };
    // Keep the freshly verified summary; only its incoming links need the index.
    if let Some(links) = resumed_by(s, &run.id) {
        summary.resumed_by = links;
    }
    Ok(json!({
        "summary": summary,
        "verdict": run.verdict_line(),
        "report": run.render_markdown(),
        "released_waits": run.released_waits,
        "graph": run.graph(),
        "signatures": checks,
        "previews": previews,
        "documents": documents,
        "tracked": run.tracked,
        "pull_requests": run_pulls_json(s, &run),
        "workiq": run_workiq_json(&run),
        "can_resume": unfinished && refused.is_none() && summary.resumed_by.is_empty(),
        "resume_refused": refused,
        // End-to-end test reports: GET /api/runs/{id}/e2e shows them.
        "e2e": run.e2e_reports().count(),
        // Performance reports: GET /api/runs/{id}/perf shows them.
        "perf": run.perf_reports().count(),
    }))
}

fn resumed_by(s: &Shared, id: &str) -> Option<Vec<String>> {
    let runs = s.runs_index.snapshot();
    // newest_first orders the snapshot by descending run id.
    let at = runs.binary_search_by(|r| id.cmp(&r.id)).ok()?;
    Some(runs[at].resumed_by.clone())
}

fn timed_preview<T>(s: &Shared, id: &str, part: &str, read: impl FnOnce() -> T) -> T {
    let laps = Laps::new(s, id);
    let result = read();
    laps.lap(part);
    result
}

/// Times the parts of a preview that follow one another, with what each read and checked.
struct Laps<'a> {
    s: &'a Shared,
    id: &'a str,
    last: Cell<(Instant, Counts)>,
}

impl<'a> Laps<'a> {
    fn new(s: &'a Shared, id: &'a str) -> Self {
        let last = Cell::new((Instant::now(), Counts::now()));
        Self { s, id, last }
    }

    /// `part` is what was done since the last lap.
    fn lap(&self, part: &str) {
        let (start, before) = self.last.get();
        let (elapsed, counts) = (start.elapsed(), Counts::now().since(before));
        preview_part(self.s, self.id, part, elapsed, counts);
        self.last.set((Instant::now(), Counts::now()));
    }
}

fn preview_part(s: &Shared, id: &str, part: &str, elapsed: Duration, counts: Counts) {
    if crate::profile::env_setting_os("DEBUG_RESUME").is_some() {
        let profile = &s.info.profile.name;
        eprintln!("DEBUG resume-preview {profile} {id} {part}: {elapsed:?} {counts}");
    }
    #[cfg(test)]
    timing::record(&s.info.profile, part, elapsed, counts);
}

/// Only the saved work and choices that don't need a placement check. Each step whose timeout
/// cut work short says what it would go on from if the resume started now (`kept_work`, #4837),
/// and which steps' work it builds on (`apply`).
pub(super) async fn resume_preview(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let ask = crate::resume::Ask::default();
    read_resume_preview(s, id, ask, |s, id, resumed| {
        let ledger = timed_preview(s, id, "ledger", || {
            let (laps, dir) = (Laps::new(s, id), s.info.profile.runs_dir());
            crate::run_ledger::RunLedger::load_timed(&dir, id, &|part| laps.lap(part))
        });
        let laps = Laps::new(s, id);
        let profile = s.profile_now();
        let skills = profile.skills();
        laps.lap("profile and skills");
        let mut summary = resumed.preview_summary(ledger.as_ref(), &skills);
        let squads = s.squads.lock().unwrap().clone();
        let kept_work = resumed.kept_work(&s.agent, &profile, &squads);
        for row in summary["steps"].as_array_mut().into_iter().flatten() {
            if let Some(kept) = row["step"].as_str().and_then(|step| kept_work.get(step)) {
                // Work sent back in the dialog may have a step this one builds on run again.
                let steps = &resumed.plan.steps;
                let step = steps.iter().find(|step| row["step"] == step.id.as_str());
                if let Some(step) = step.filter(|step| !step.apply.is_empty()) {
                    row["apply"] = json!(step.apply);
                }
                row["kept_work"] = json!(kept);
            }
        }
        laps.lap("summary");
        summary
    })
    .await
}

/// A cancelled HTTP read doesn't stop spawn_blocking. Each read keeps its permit with the work
/// so reopening a dialog can't start another 16 workers while those are still busy.
static PLACEMENTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// What `GET /api/runs/{id}/resume-preview/placements` takes: the one failed `step` to check
/// places for (none: each), with the `model` and `effort` chosen for it (none: as it ran).
#[derive(Default, Deserialize)]
pub(super) struct PlacementsQuery {
    #[serde(default)]
    step: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

impl PlacementsQuery {
    /// The resume these choices ask for, so its places are checked as its start checks them.
    fn ask(self) -> Result<crate::resume::Ask> {
        let mut ask = crate::resume::Ask::default();
        let Self {
            step,
            model,
            effort,
        } = self;
        if let Some(step) = step {
            let again = crate::resume::GoOn::Again {
                on: None,
                timeout: None,
                model,
                effort,
            };
            ask.steps.insert(step, again);
        } else if model.is_some() || effort.is_some() {
            bail!("model and effort need the step they are for");
        }
        Ok(ask)
    }
}

pub(super) async fn resume_placements(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<PlacementsQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let only = query.step.clone();
    let ask = query.ask().map_err(bad_request)?;
    let permit = PLACEMENTS.acquire().await.map_err(internal)?;
    // Dropped with this future when the client goes away, which closes `request`: the work
    // then starts no other check, so the next read waits only for those already running.
    let (request, _open) = tokio::sync::oneshot::channel::<()>();
    read_resume_preview(s, id, ask, move |s, id, resumed| {
        let _permit = permit;
        let peers = s.agent.peers();
        let squads = s.squads.lock().unwrap().clone();
        let profile = s.profile_now();
        let (kb, skills) = (profile.knowledge(), profile.skills());
        let recipients = crate::plan::Recipients::of(&s.agent, &profile);
        let check = |plan: &Plan, placement: Option<(&str, &str)>| {
            let label = match placement {
                Some((step, place)) => format!("preflight {step} {place}"),
                None => "preflight base".into(),
            };
            timed_preview(s, id, &label, || {
                crate::plan::preflight_untimed(plan, &peers, &squads, &kb, &skills, &recipients)
            })
        };
        let abandoned = || request.is_closed();
        let only = only.as_deref();
        let Some(rows) = resumed.placements(only, &peers, &squads, check, abandoned) else {
            return Value::Null;
        };
        let failed: Vec<_> = rows
            .into_iter()
            .map(|(step, places)| {
                let mut row = json!({ "step": step.id, "places": places });
                if let Some(pull) = resumed.pulls.get(&step.id) {
                    row["original_online"] = json!(pull.original_online(step, &peers));
                }
                row
            })
            .collect();
        json!({ "failed": failed })
    })
    .await
}

/// Each GET answers for the run as it is saved now. It reuses what verifying the run proved for
/// an earlier GET, or ahead of the first one (see [`prepare_previews`]), while the files that
/// read are the same by size, modified time and hash. Otherwise it waits for a new verification,
/// which GETs at the same time share (see [`Kept::reverified`]). A failed one isn't kept. The
/// report and the start don't use it: each verifies the run anew.
async fn read_resume_preview(
    s: AppState,
    id: String,
    ask: crate::resume::Ask,
    render: impl FnOnce(&Shared, &str, &crate::resume::Resumed) -> Value + Send + 'static,
) -> Result<impl IntoResponse, ApiError> {
    let asked = Instant::now();
    let preview = tokio::task::spawn_blocking(move || {
        preview_part(&s, &id, "wait to start", asked.elapsed(), Counts::default());
        timed_preview(&s, &id, "load and checks", || {
            let laps = Laps::new(&s, &id);
            let lap = |part: &str| laps.lap(part);
            Kept::of(&s.info.profile)
                .reverified(&id, &lap)
                .map(|report| checked_resume(&s, &id, &ask, &report, &lap))
        })
        .map(|resumed| match resumed {
            Ok(resumed) => render(&s, &id, &resumed),
            Err(e) => json!({ "refused": format!("{e:#}") }),
        })
    })
    .await
    .map_err(internal)?
    .map_err(run_read_error)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(preview)))
}

fn checked_resume(
    s: &Shared,
    id: &str,
    ask: &crate::resume::Ask,
    report: &crate::resume::Reverified,
    lap: &dyn Fn(&str),
) -> Result<crate::resume::Resumed> {
    let profile = &s.info.profile;
    let going = crate::resume::still_going(&profile.runs_in_progress_dir(), id);
    lap("runs in progress");
    if let Some(why) = going {
        bail!(why);
    }
    let boss = s.agent.id().to_string();
    let resumed = crate::resume::prepare_preview(profile, id, &boss, ask, report, lap)?;
    // Follow runs saved or removed by another process since the report opened. Starting
    // a resume still checks the saved records under the start lock, not this index.
    let runs = s.runs_index.runs();
    lap("runs index");
    if let Some(next) = runs.iter().find(|r| r.resumes.as_deref() == Some(id)) {
        bail!("run {id} was already resumed in run {}", next.id);
    }
    Ok(resumed)
}

/// What Work IQ found for each step that used it (its `workiq=` search, or a `@workiq` step's
/// answer), in step order: its sources, their labels and how many results were kept and
/// withheld (see [`crate::plan::WorkRecord`]). Never the context itself (`text`): the page
/// learns where a step's work context came from, not what it said.
fn run_workiq_json(run: &RunRecord) -> Vec<Value> {
    run.steps
        .iter()
        .filter_map(|s| {
            let work = run.workiq.get(&s.step.id)?;
            let mut entry = json!({
                "step": s.step.id,
                "sources": work.sources,
                "labels": work.labels,
                "kept": work.kept,
                "withheld": work.withheld,
            });
            if let Some(note) = work.fallback_note() {
                entry["fallback_note"] = json!(note);
            }
            Some(entry)
        })
        .collect()
}

/// The work of `run` a pull request can be opened from (see [`crate::plan::run_work`]),
/// each with why it can't be now (its peer is offline, or its folder doesn't take pull
/// requests from you) and whether the folder's owner approves each one first.
fn run_pulls_json(s: &Shared, run: &RunRecord) -> Vec<Value> {
    let peers = s.agent.peers();
    crate::plan::run_work(run)
        .into_iter()
        .map(|w| {
            let peer = peers.iter().find(|p| p.name == w.peer);
            let why = match peer {
                None => Some(format!("{} isn't connected", w.peer)),
                Some(p) => crate::plan::pull_request_refusal(p, &w.folder),
            };
            let approval = peer
                .and_then(|p| p.shares.iter().find(|f| f.name == w.folder))
                .is_some_and(|f| f.pull_request_approval);
            json!({
                "step": w.step,
                "peer": w.peer,
                "folder": w.folder,
                "branch": w.branch,
                "commit": w.commit.chars().take(12).collect::<String>(),
                "title": w.title,
                "why": why,
                "approval": approval,
            })
        })
        .collect()
}

#[derive(Deserialize)]
pub(super) struct RunPullBody {
    /// The step whose work it opens (see [`crate::plan::run_work`]).
    step: String,
    /// Its title (default: that of the work).
    #[serde(default)]
    title: Option<String>,
    /// Who is asked to review it, as `reviewers=` names them (default: those who signed
    /// off on the work).
    #[serde(default)]
    reviewers: Option<String>,
}

/// Asks the agent that holds the clone to open a pull request with the work of a step of
/// finished run `id` (see [`crate::plan::run_pull_request`]): it shows up as a task,
/// followed until the pull request is merged or closed.
pub(super) async fn open_run_pull_request(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RunPullBody>,
) -> Result<Json<Value>, ApiError> {
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no run {id}") })),
        )
    };
    crate::profile::validate_name(&id).map_err(|_| missing())?;
    let dir = s.info.profile.runs_dir();
    let run = RunRecord::load(&dir, &id).map_err(|_| missing())?;
    // Only work whose records still check out, as the run's card lists it.
    let (run, _) = run.reverified(Some(&dir.join(&run.id)));
    let reviewers = body
        .reviewers
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(crate::plan::parse_reviewers)
        .transpose()
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let recipients = crate::plan::Recipients::of(&s.agent, &s.info.profile);
    let (work, ask) = crate::plan::run_pull_request(
        &run,
        &body.step,
        body.title.as_deref(),
        reviewers.as_deref(),
        &s.agent.id(),
        &recipients,
    )
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let peer = s
        .agent
        .peers()
        .into_iter()
        .find(|p| p.name == work.peer)
        .ok_or_else(|| {
            bad_request(format!(
                "{} isn't connected: its agent holds the clone of '{}' with the work",
                work.peer, work.folder
            ))
        })?;
    if let Some(why) = crate::plan::pull_request_refusal(&peer, &work.folder) {
        return Err(bad_request(why));
    }
    let approval = peer
        .shares
        .iter()
        .any(|f| f.name == work.folder && f.pull_request_approval);
    let prompt = format!("Open a pull request from {}: {}", ask.branch, ask.title);
    let mut task = LlmTask::new(Provider::Copilot, prompt.clone()).in_share(work.folder.clone());
    task.title = Some(ask.title.clone());
    let reviewers = ask.reviewers.clone();
    task.pull_request = Some(Box::new(ask));
    let task_id = s.next_task_id.fetch_add(1, Ordering::Relaxed);
    let view = TaskView {
        id: task_id,
        provider: Provider::Copilot,
        model: None,
        usage: None,
        prompt,
        target: peer.name.clone(),
        folder: task.share.clone(),
        status: "running",
        output: None,
        started_ms: s.clock.ms(),
        finished_ms: None,
        stopped_ms: None,
        plan: None,
        step: None,
        after: Vec::new(),
        approval: false,
        owner_approval: false,
        team_step: false,
        availability: None,
        pull_request: true,
        pull: None,
        workiq: false,
        workiq_ask: None,
        evidence: None,
        preview: None,
        preview_label: None,
        via: None,
        run: None,
        progress: None,
        waiting_since_ms: None,
        last_round: None,
        rerun: None,
        redo: None,
        approval_wait: None,
        team: None,
        for_peer: None,
        issue: None,
        plan_issue: None,
        squad: None,
        note: None,
        resumes: None,
        carried_from: None,
        shape: StepShape::default(),
        paused: StepPauses::default(),
        card: StepCard::default(),
        plan_run: PlanRunView::default(),
        images: Vec::new(),
        attachments: Vec::new(),
        chat: None,
        asked_again: None,
        restart: None,
        retry: None,
        outcome: None,
        cancelling: false,
    };
    s.add_task(&view);
    s.system(
        "info",
        format!(
            "Asked {} to open a pull request with the work of step {} of run {}{}",
            peer.name,
            work.step,
            run.id,
            if approval {
                ", once its owner approves it"
            } else {
                ""
            }
        ),
    );
    let origin = crate::protocol::Origin {
        run: Some(run.id.clone()),
        plan: run.plan,
        step: None,
        task: Some(task_id),
        repair: None,
    };
    let shared = s.clone();
    let handle = tokio::spawn(async move {
        let started = crate::runs::unix_now();
        let delivered = deliver_with(&shared, task_id, peer.id, &task, origin).await;
        let settled = settle(&shared, &peer.name, &task, delivered, started);
        finish_task(&shared, task_id, settled);
    });
    {
        let mut running = s.running.lock().unwrap();
        if !handle.is_finished() {
            running.insert(task_id, TaskControl::Standalone(handle.abort_handle()));
        }
    }
    Ok(Json(
        json!({ "task": view, "reviewers": reviewers, "approval": approval }),
    ))
}

pub(super) async fn approval_changes(
    State(shared): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<crate::signoff_changes::Changes>, ApiError> {
    use crate::signoff_changes::{Changes, step_changes};

    let steps = shared.agent.approval_steps(id).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no open plan sign-off {id} of your own") })),
        )
    })?;
    Ok(Json(Changes {
        steps: steps
            .iter()
            .filter_map(|(id, state)| step_changes(id, state))
            .collect(),
    }))
}

pub(super) fn approvals_json(s: &Shared) -> Value {
    json!(s.agent.approvals())
}

#[derive(Deserialize)]
pub(super) struct ApprovalBody {
    approved: bool,
    #[serde(default)]
    note: String,
    /// Not approved yet: the work is done again with the note, then you are asked again
    /// (only for a request that offers it).
    #[serde(default)]
    changes: bool,
}

pub(super) async fn answer_approval(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    Json(body): Json<ApprovalBody>,
) -> Result<Json<Value>, ApiError> {
    use crate::agent::Answer;
    let answer = match (body.approved, body.changes) {
        (true, _) => Answer::Approve,
        (false, true) => Answer::Changes,
        (false, false) => Answer::Reject,
    };
    if answer != Answer::Approve
        && body.note.trim().is_empty()
        && !(answer == Answer::Reject && s.agent.is_pull_approval(id))
    {
        return Err(bad_request(if answer == Answer::Changes {
            "say what to change"
        } else {
            "say why you reject it"
        }));
    }
    // Refused once a restart holds the agent idle: the request comes back with it (#1800).
    // Answered in a task of its own, which a browser that stops waiting, or goes, doesn't
    // cancel: the answer still reaches the work that waits for it.
    let agent = s.agent.clone();
    let note = body.note.clone();
    let answered = tokio::spawn(async move { agent.answer(id, answer, &note).await })
        .await
        .map_err(|e| internal(format!("answering request #{id} stopped: {e}")))?;
    answered.map_err(|e| {
        if e.is::<crate::agent::Restarting>() {
            super::restarting(&e)
        } else {
            bad_request(format!("{e:#}"))
        }
    })?;
    s.system(
        "info",
        match answer {
            Answer::Approve => format!("You approved request #{id}"),
            Answer::Reject => format!("You rejected request #{id}"),
            Answer::Changes => format!(
                "You asked for changes on request #{id}: the work is done again, then you are asked again"
            ),
        },
    );
    Ok(Json(json!({ "answered": id })))
}

/// The audit log of tasks peers ran on this agent, and what else it keeps, newest first: a page
/// of the entries a search keeps (see [`AuditQuery`]), read from the log's end, and the cursor
/// of the older page (`next`, none when there is none).
pub(super) async fn audit(
    State(s): State<AppState>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let path = s.info.profile.audit_path();
    if !s.info.serving && !path.is_file() {
        return Ok(Json(
            json!({ "enabled": false, "entries": [], "next": null }),
        ));
    }
    audit_of(&s, path, q).await
}

/// The page `q` asks for of the audit log at `path`: this agent's, or a digital worker's.
pub(super) async fn audit_of(
    s: &Shared,
    path: std::path::PathBuf,
    q: AuditQuery,
) -> Result<Json<Value>, ApiError> {
    let filter = crate::audit::search::Filter::of_query(
        q.q.as_deref(),
        q.kind.as_deref(),
        q.by.as_deref(),
        q.from.as_deref(),
        q.since.as_deref(),
        q.until.as_deref(),
        s.clock.utc(),
    )
    .map_err(bad_request)?;
    let limit = crate::list_query::limit(q.limit.as_deref(), 50, 1000).map_err(bad_request)?;
    let before = match q.before.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        None => None,
        Some(before) => Some(before.parse::<u64>().map_err(|_| {
            bad_request(format!(
                "before is the next cursor of the page before, a number, not {before:?}"
            ))
        })?),
    };
    let page = tokio::task::spawn_blocking(move || {
        crate::audit::search::read_page(&path, &filter, before, limit)
    })
    .await
    .map_err(internal)?
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("reading the audit log: {e}") })),
        )
    })?;
    // Who changed this agent's limits reads as the CLI's `proofkin audit` says it.
    let entries: Vec<Value> = page
        .records
        .into_iter()
        .map(|record| {
            let text = match &record {
                crate::audit::AuditRecord::Limits(limits) => {
                    Some(("limits_text", limits.describe()))
                }
                crate::audit::AuditRecord::PeerReview(review) => {
                    Some(("peer_review_text", review.describe()))
                }
                crate::audit::AuditRecord::PeerApproval(approval) => {
                    Some(("peer_approval_text", approval.describe()))
                }
                crate::audit::AuditRecord::PeerAccount(account) => {
                    Some(("peer_account_text", account.describe()))
                }
                crate::audit::AuditRecord::KnowledgeShare(share) => {
                    Some(("knowledge_share_text", share.describe()))
                }
                crate::audit::AuditRecord::Conversation(conversation) => {
                    Some(("conversation_text", conversation.describe()))
                }
                crate::audit::AuditRecord::ChatAction(action) => {
                    Some(("chat_action_text", action.describe()))
                }
                crate::audit::AuditRecord::PlanPriority(priority) => {
                    Some(("plan_priority_text", priority.describe()))
                }
                crate::audit::AuditRecord::PlanWait(wait) => {
                    Some(("plan_wait_text", wait.describe()))
                }
                crate::audit::AuditRecord::PlanPause(pause) => {
                    Some(("plan_pause_text", pause.text()))
                }
                crate::audit::AuditRecord::ChatToolAction(action) => {
                    Some(("chat_action_text", action.describe()))
                }
                crate::audit::AuditRecord::PeerName(name) => {
                    Some(("peer_name_text", name.describe()))
                }
                crate::audit::AuditRecord::FixMain(fix) => Some(("fix_main_text", fix.describe())),
                crate::audit::AuditRecord::OwnerMerge(owner) => {
                    Some(("owner_merge_text", owner.describe()))
                }
                crate::audit::AuditRecord::InboxCall(call) => {
                    Some(("inbox_call_text", call.describe()))
                }
                // Shown as a conversation's line is: it names the conversation by its id.
                crate::audit::AuditRecord::ChatMemory(memory) => {
                    Some(("conversation_text", memory.describe()))
                }
                crate::audit::AuditRecord::InboxRun(run) => {
                    Some(("inbox_run_text", run.describe()))
                }
                crate::audit::AuditRecord::InboxAct(act) => {
                    Some(("inbox_act_text", act.describe()))
                }
                crate::audit::AuditRecord::InboxDelete(delete) => {
                    Some(("inbox_delete_text", delete.describe()))
                }
                crate::audit::AuditRecord::InboxDone(done) => {
                    Some(("inbox_done_text", done.describe()))
                }
                crate::audit::AuditRecord::BranchRemoved(removed) => {
                    Some(("branch_removed_text", removed.describe()))
                }
                crate::audit::AuditRecord::WorkerEdit(edit) => {
                    Some(("worker_edit_text", edit.describe()))
                }
                _ => None,
            };
            let mut value = serde_json::to_value(&record).unwrap_or(Value::Null);
            if let (Some((key, text)), Some(object)) = (text, value.as_object_mut()) {
                object.insert(key.into(), text.into());
            }
            value
        })
        .collect();
    Ok(Json(
        json!({ "enabled": true, "entries": entries, "next": page.next }),
    ))
}

#[cfg(test)]
mod timing;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runs::RunSummary;

    #[tokio::test]
    async fn opening_one_of_1000_runs_keeps_its_resume_links_without_reading_the_others() {
        use crate::runs::RECORD_LOADS;

        let boss = crate::ui::images::tests::boss().await;
        let dir = boss.server.shared.info.profile.runs_dir();
        let text = "work @worker Do it";
        let plan = Plan::parse(text).unwrap();
        let states = BTreeMap::from([("work".to_owned(), StepState::Waiting)]);
        let boss_id = boss.agent.id().to_string();
        let mut run = RunRecord::new("boss", &boss_id, text, &plan, &states, 0);
        for n in 1..=1000 {
            run.id = format!("run-{n:04}");
            run.resumes = match n {
                3 | 5 => Some("run-0001".into()),
                4 => Some("run-0002".into()),
                _ => None,
            };
            run.save(&dir).unwrap();
        }
        let (_, list) = boss.get("/api/runs?limit=20").await;
        assert_eq!(list["total"], 1000);
        let runs = RunRecord::list(&dir).unwrap();
        let expected = runs.iter().find(|r| r.id == "run-0001").unwrap();
        assert_eq!(expected.resumed_by, ["run-0005", "run-0003"]);

        RECORD_LOADS.lock().unwrap().insert(dir.clone(), Vec::new());
        let (status, details) = boss.get("/api/runs/run-0001").await;
        let loads = RECORD_LOADS.lock().unwrap().remove(&dir).unwrap();
        assert_eq!(status, 200, "{details}");
        assert_eq!(details["summary"]["id"], expected.id);
        assert_eq!(details["summary"]["resumed_by"], json!(expected.resumed_by));
        assert_eq!(loads.len(), 1, "only the requested record, once");
        assert_eq!(loads[0].0, expected.id);
        // This test's runtime has one async worker, the test thread.
        assert_ne!(loads[0].1, std::thread::current().id());
        boss.agent.shutdown().await;
    }

    fn stopped_run(boss_id: &str) -> RunRecord {
        let text = "work @worker Do it";
        let plan = Plan::parse(text).unwrap();
        let states = BTreeMap::from([("work".to_owned(), StepState::Waiting)]);
        let mut run = RunRecord::new("boss", boss_id, text, &plan, &states, 0);
        run.id = "run-1".into();
        run
    }

    #[tokio::test]
    async fn a_resume_preview_follows_runs_another_process_saves_and_removes() {
        let boss = crate::ui::images::tests::boss().await;
        let dir = boss.server.shared.info.profile.runs_dir();
        let mut run = stopped_run(&boss.agent.id().to_string());
        run.save(&dir).unwrap();
        let (_, list) = boss.get("/api/runs?limit=20").await;
        assert_eq!(list["total"], 1);
        let path = "/api/runs/run-1/resume-preview";
        let (_, preview) = boss.get(path).await;
        assert_eq!(preview["runs"], json!(["work"]), "{preview}");

        // Saved elsewhere and copied in, so that this process's save doesn't tell the index.
        let elsewhere = tempfile::tempdir().unwrap();
        run.id = "run-2".into();
        run.resumes = Some("run-1".into());
        run.save(elsewhere.path()).unwrap();
        let made = dir.join("run-2");
        std::fs::create_dir_all(&made).unwrap();
        std::fs::copy(
            elsewhere.path().join("run-2/run.json"),
            made.join("run.json"),
        )
        .unwrap();
        let (_, preview) = boss.get(path).await;
        assert_eq!(
            preview["refused"],
            "run run-1 was already resumed in run run-2"
        );

        std::fs::remove_dir_all(&made).unwrap();
        let (_, preview) = boss.get(path).await;
        assert_eq!(preview["runs"], json!(["work"]), "{preview}");
        boss.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_runs_details_say_when_only_another_agent_can_resume_it() {
        let boss = crate::ui::images::tests::boss().await;
        let dir = boss.server.shared.info.profile.runs_dir();
        stopped_run("another").save(&dir).unwrap();
        let (status, details) = boss.get("/api/runs/run-1").await;
        assert_eq!(status, 200, "{details}");
        assert_eq!(details["can_resume"], false);
        assert_eq!(
            details["resume_refused"],
            "run run-1 is another agent's: only the agent that ran it resumes it"
        );
        let (_, preview) = boss.get("/api/runs/run-1/resume-preview").await;
        assert_eq!(preview["refused"], details["resume_refused"]);
        boss.agent.shutdown().await;
    }

    fn summary(n: u64) -> RunSummary {
        RunSummary {
            id: format!("run-{n:03}"),
            schedule: None,
            title: format!("Run {n}"),
            started_unix: n,
            passed: n.is_multiple_of(2),
            pull_request_checks_passed: false,
            proven: 1,
            claims: 2,
            steps: 3,
            steps_done: 3,
            step_outcomes: BTreeMap::from([("work".to_owned(), "done".to_owned())]),
            resumes: (n > 1).then(|| format!("run-{:03}", n - 1)),
            resumed_by: vec![format!("run-{:03}", n + 1)],
            plan: Some(n),
            resumes_plan: Some(n.saturating_sub(1)),
            state: crate::status::roll_up([crate::status::Status::Done]),
        }
    }

    fn filter(q: Option<&str>, verdict: Option<&str>) -> crate::runs::search::Filter {
        crate::runs::search::Filter::of_query(q, verdict, None, None, None, chrono::Utc::now())
            .unwrap()
    }

    /// #3182: a page's runs are the rows the list shows: what a run card draws, without the
    /// steps' outcomes, the resumed run's plan or the roll-up; its cursor walks every run the
    /// filter keeps once, and it says the index's version.
    #[test]
    fn a_runs_page_has_the_rows_the_list_shows_and_its_cursor_walks_each_run_once() {
        let runs: Vec<RunSummary> = (1..=45).rev().map(summary).collect();
        let first = run_rows(&runs, 7, &filter(None, None), None, 20);
        assert_eq!(
            (&first["version"], &first["limit"]),
            (&json!(7), &json!(20))
        );
        assert_eq!(
            (first["total"].clone(), first["next"].clone()),
            (json!(45), json!("run-026"))
        );
        assert_eq!(
            first["runs"][0],
            json!({
                "id": "run-045", "title": "Run 45", "started_unix": 45, "passed": false,
                "proven": 1, "claims": 2, "steps": 3, "steps_done": 3,
                "resumes": "run-044", "resumed_by": ["run-046"], "plan": 45,
            })
        );

        let passed = filter(None, Some("pass"));
        let mut seen = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let page = run_rows(&runs, 7, &passed, before.as_deref(), 10);
            assert_eq!(page["total"], 22);
            for row in page["runs"].as_array().unwrap() {
                seen.push(row["id"].as_str().unwrap().to_owned());
            }
            match page["next"].as_str() {
                Some(next) => before = Some(next.to_owned()),
                None => break,
            }
        }
        let expected: Vec<String> = (1..=45u64)
            .rev()
            .filter(|n| n.is_multiple_of(2))
            .map(|n| format!("run-{n:03}"))
            .collect();
        assert_eq!(seen, expected);

        let found = run_rows(&runs, 7, &filter(Some("run 44"), None), None, 20);
        let ids: Vec<&str> = found["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        // Run 45 resumes run 44: the words are looked for in the run it resumes too.
        assert_eq!(ids, ["run-045", "run-044"]);
    }
}
