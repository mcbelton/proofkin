//! Evidence runs: the durable record of a plan run. Each run is saved in the boss's
//! profile (`runs/<id>/run.json`, a Markdown `report.md` and the patch of each
//! step that committed work) with a verdict for every claim:
//!
//! - **proven**: every step that claims it finished, each backed by runtime
//!   evidence signed by the peer that did the work: checks that all passed, or a
//!   team member's approval. Checks left to the pull request's CI, or that failed on
//!   the worker without the change too, count once its folder's pull request step
//!   signed that the merged head's CI passed;
//! - **failed**: a step that claims it failed or was skipped;
//! - **unverified**: it rests on a model's word only (no checks or approval), or
//!   no step claims it;
//! - **pending**: the run stopped before its steps finished.
//!
//! The run passes only if every claim is proven. Anyone with `run.json` can
//! re-check every signature (`proofkin runs verify`), without trusting the boss.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::evidence::{Evidence, EvidenceKind, sha256_hex};
use crate::plan::{ClaimDef, Plan, Step, StepState};
use crate::pulls::MergedPullRequest;

pub mod index;
pub mod search;

// Observe loads for just the test profiles that asked, including failed reads and
// scans that bypass RunIndex::records_read.
#[cfg(test)]
type Loads = BTreeMap<PathBuf, Vec<(String, std::thread::ThreadId)>>;
#[cfg(test)]
pub(crate) static RECORD_LOADS: std::sync::Mutex<Loads> = std::sync::Mutex::new(BTreeMap::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Proven,
    Failed,
    Unverified,
    Pending,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Proven => "✅ proven",
            Verdict::Failed => "❌ failed",
            Verdict::Unverified => "⚠️ unverified",
            Verdict::Pending => "⏳ pending",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    pub step: Step,
    pub state: StepState,
    /// For a step that didn't finish: the newest work its timeout cut short, which its member
    /// kept and a resume goes on from (#4837). Local only, as [`RunRecord::plan`] is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_work: Option<crate::plan::CutWork>,
    /// In a run that resumes another, what the step went on from, if there was kept work of it
    /// (#4837). Local only too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_work: Option<crate::plan::GoesOn>,
}

/// One wait released by hand. A single audit entry can release several waits (#3610).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasedWait {
    pub wait: crate::plan::Wait,
    pub action: crate::audit::PlanWaitAction,
    pub by: String,
    pub from: crate::audit::PlanActionFrom,
    pub ts_ms: u64,
}

/// A step of a run as the page's graph draws it (see [`RunRecord::graph`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphStep {
    pub id: String,
    /// What runs it: "model", "squad", "approval", "pr", "team", "availability" or "workiq".
    pub kind: &'static str,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// The steps whose work it starts from: one step's name, or a list for a fan-in that
    /// applies several (#2309).
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "crate::plan::applied::serialize"
    )]
    pub apply: Vec<String>,
    /// "waiting", "paused", "running", "done", "failed", "skipped" or "cancelled".
    pub status: &'static str,
    /// Its status in the closed set (#2620), which tells Needs you, Timed out and Lost contact
    /// apart from what `status` says.
    pub state: crate::status::Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<crate::tracker::IssueRef>,
}

/// What runs plan step `step`, as the page's graph names its kinds (ui/plan-graph.js).
pub fn step_kind(step: &Step) -> &'static str {
    if step.approve {
        "approval"
    } else if step.pr {
        "pr"
    } else if step.team.is_some() {
        "team"
    } else if step.availability.is_some() {
        "availability"
    } else if step.is_workiq() {
        "workiq"
    } else if matches!(step.target, crate::plan::Target::Squad(_)) {
        "squad"
    } else {
        "model"
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    /// The agent that ran the plan, and its endpoint id.
    pub boss: String,
    pub boss_id: String,
    pub started_unix: u64,
    pub finished_unix: u64,
    /// The plan as written.
    pub plan_text: String,
    pub claims: Vec<ClaimDef>,
    pub steps: Vec<StepRecord>,
    /// Endpoint id of each peer (by the boss's allowlist name; `you` is the boss) the
    /// steps ran on, so re-verification knows whose key must have signed each step.
    #[serde(default)]
    pub peer_ids: BTreeMap<String, String>,
    /// The GitHub issues the run was tracked on (see [`crate::tracker`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked: Option<crate::tracker::TrackedRun>,
    /// What the steps with `workiq=` found, by step: sources, counts and request ids. It
    /// stays on this machine: it is left out of a team run that goes in signed evidence.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workiq: BTreeMap<String, crate::plan::WorkRecord>,
    /// The run this one resumes (see [`crate::resume`]): its finished steps are that run's,
    /// reused as they ended, and the run starts when that one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes: Option<String>,
    /// What stopped the previous run and which automatic try this is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automatic_resume: Option<crate::resume::Automatic>,
    /// New planning lessons saved for this run. Local only (not team evidence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lessons: Option<Vec<String>>,
    /// The plan's ID in the web UI that ran it (the number on its card), never reused. Local
    /// only: a team run that goes in signed evidence has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// The plan ID of the run this one resumes, when that run had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes_plan: Option<u64>,
    /// The session keeping watch started or resumed this run, or one it resumes (#1814): a
    /// run that resumes it carries that too. Local only, as [`RunRecord::plan`] is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_watch: bool,
    /// Its merge holds and step holds when it ended (#2454), which the run that resumes it
    /// holds again, and its plan's pause. Local only, as [`RunRecord::plan`] is. Kept (`{}`)
    /// when it held nothing; none only for a run saved before #2454 (see
    /// [`crate::plan::RunHolds::audited`]) and a team run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds: Option<crate::plan::RunHolds>,
    /// Which waits were released by hand during this run, and by whom (#3610).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released_waits: Vec<ReleasedWait>,
    /// The work its steps' timeouts cut short, and the steps tried again from it, when it ended
    /// (#4837): the branches holding that work are kept while it may be resumed (see
    /// [`crate::branch_needs`]). Local only, as [`RunRecord::plan`] is.
    #[serde(default, skip_serializing_if = "crate::plan::Retries::is_empty")]
    pub retries: crate::plan::Retries,
    /// Where the run was started, when not by its owner in the web UI (#2435): over MCP or A2A,
    /// by a chat, a lead session or the inbox, or by Fix main first ([`crate::fix_main::VIA`]),
    /// whose runs don't make the agent one that runs plans for its owner (see
    /// [`crate::fix_main::runs_plans`]). A run that resumes it carries it too. Local only, as
    /// [`RunRecord::plan`] is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// The schedule that launched this run, or the run it resumes, kept even if the schedule is
    /// deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
}

/// How far (seconds) evidence timestamps may lie outside the run, for clock skew.
const CLOCK_SKEW: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimResult {
    pub claim: ClaimDef,
    pub verdict: Verdict,
    pub steps: Vec<String>,
}

/// Short summary of a saved run, for listings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSummary {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// What the run was about, in a line (see [`RunRecord::title`]).
    pub title: String,
    pub started_unix: u64,
    pub passed: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pull_request_checks_passed: bool,
    pub proven: usize,
    pub claims: usize,
    pub steps: usize,
    pub steps_done: usize,
    /// How each step of a resumed run ended, without including its output.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub step_outcomes: BTreeMap<String, String>,
    /// The run it resumes, and the runs that resume it (see [`crate::resume`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumes: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resumed_by: Vec<String>,
    /// Its plan ID, and the plan ID of the run it resumes (see [`RunRecord::plan`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumes_plan: Option<u64>,
    /// Its steps' statuses rolled up (#2620): the worst, and how many are in each, in words.
    /// None for a run with no steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<crate::status::RollUp>,
}

/// How resumes link a run (see [`crate::resume`]): the run it resumes and the runs that resume
/// it, newest first, as [`RunRecord::list`] has them, and, when the boss resumed it by itself,
/// which automatic try it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunLinks {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumes: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resumed_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic: Option<AutomaticTry>,
}

/// Which automatic resume a run is, of how many the boss makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AutomaticTry {
    pub try_number: usize,
    pub tries: usize,
}

/// A run as [`RunLinks::of`] reads it: its id, the run it resumes and, when the boss resumed
/// it by itself, which automatic try it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResume {
    pub id: String,
    pub resumes: Option<String>,
    pub automatic_try: Option<usize>,
}

impl RunLinks {
    /// The runs among `runs` (a run given twice counts once) that resume another or are
    /// resumed, newest first.
    pub fn of(runs: impl IntoIterator<Item = RunResume>) -> Vec<Self> {
        let mut resumes = BTreeMap::new();
        for run in runs {
            resumes.entry(run.id.clone()).or_insert(run);
        }
        let mut links: BTreeMap<String, Self> = BTreeMap::new();
        fn link<'a>(links: &'a mut BTreeMap<String, RunLinks>, id: &str) -> &'a mut RunLinks {
            links.entry(id.to_owned()).or_insert_with(|| RunLinks {
                id: id.to_owned(),
                resumes: None,
                resumed_by: Vec::new(),
                automatic: None,
            })
        }
        for (id, run) in resumes.iter().rev() {
            let Some(earlier) = &run.resumes else {
                continue;
            };
            let this = link(&mut links, id);
            this.resumes = Some(earlier.clone());
            this.automatic = run.automatic_try.map(|try_number| AutomaticTry {
                try_number,
                tries: crate::resume::AUTO_TRIES,
            });
            link(&mut links, earlier).resumed_by.push(id.clone());
        }
        links.into_values().rev().collect()
    }
}

pub(crate) fn step_outcome(state: &StepState, pull_request: bool) -> Option<String> {
    let (status, text) = match state {
        StepState::Done { output, .. } => ("step finished", Some(output.as_str())),
        StepState::Failed { error, .. } => ("step failed", Some(error.as_str())),
        StepState::Skipped { .. } => ("step skipped", None),
        StepState::Cancelled { .. } => ("step cancelled", None),
        _ => return None,
    };
    if pull_request
        && let Some(line) = text.and_then(|text| text.lines().next())
        && let Some((number, why)) = line
            .strip_prefix("Pull request #")
            .and_then(|line| line.split_once(" merged by the boss: "))
        && let Ok(number) = number.parse::<u64>()
    {
        let why = why.split_once(" (").map_or(why, |(why, _)| why);
        return Some(format!("pull request #{number} merged by the boss: {why}"));
    }
    if pull_request
        && let Some(line) = text.and_then(|text| text.lines().next())
        && let Some((number, ending)) = line
            .strip_prefix("Pull request #")
            .and_then(|line| line.split_once(" was "))
        && let Ok(number) = number.parse::<u64>()
    {
        let ending = ending.split_once(':').map_or(ending, |(ending, _)| ending);
        match ending {
            "merged" => return Some(format!("pull request #{number} merged")),
            "closed without being merged" => {
                return Some(format!(
                    "pull request #{number} closed without being merged"
                ));
            }
            _ => {}
        }
    }
    Some(status.to_owned())
}

/// A run's plan ID as `runs list` and its report say it, with the one of the run it resumes:
/// "plan 7", "plan 7, resumes plan 3", or nothing when it has neither.
pub fn plan_label(plan: Option<u64>, resumes_plan: Option<u64>) -> Option<String> {
    let resumes = resumes_plan.map(|p| format!("resumes plan {p}"));
    match (plan.map(|p| format!("plan {p}")), resumes) {
        (Some(plan), Some(resumes)) => Some(format!("{plan}, {resumes}")),
        (plan, resumes) => plan.or(resumes),
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The endpoint id of every peer a plan can name (`you` is the agent itself), for
/// [`RunRecord::peer_ids`].
pub fn peer_ids(agent: &crate::Agent) -> BTreeMap<String, String> {
    let mut ids: BTreeMap<String, String> = agent
        .trusted()
        .peers
        .iter()
        .map(|p| (p.name.clone(), p.id.to_string()))
        .collect();
    ids.insert("you".into(), agent.id().to_string());
    ids
}

/// `YYYY-MM-DD HH:MM:SS` (UTC) for `secs` since the Unix epoch.
pub fn utc(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// What a finished step proves on its own. A step that left checks to its pull request's CI,
/// or whose check failed on its worker without the change too (and so was deferred to that CI,
/// #2853), proves what that CI's verdict does (see [`RunRecord::ci_gate`]), once its other
/// checks pass. A check that failed only with the change leaves it unverified, whatever CI says.
fn step_verdict(record: &StepRecord, run: &RunRecord) -> Verdict {
    match &record.state {
        StepState::Waiting
        | StepState::WaitingForPeer { .. }
        | StepState::Running { .. }
        | StepState::Cancelled { .. } => Verdict::Pending,
        StepState::Failed { .. } | StepState::Skipped { .. } => Verdict::Failed,
        StepState::Done {
            evidence, verified, ..
        } => match evidence {
            Some(e)
                if *verified && e.kind == EvidenceKind::Approval && e.approved == Some(true) =>
            {
                Verdict::Proven
            }
            // A team step: proven if its team run (checked through) proves its claims.
            Some(e) if e.team.is_some() => match &e.team {
                Some(run) if *verified && run.passed() => Verdict::Proven,
                _ => Verdict::Unverified,
            },
            Some(e)
                if *verified
                    && (!e.left_to_ci.is_empty()
                        || e.checks.iter().any(crate::evidence::CheckResult::deferred))
                    && e.checks.iter().all(|c| !c.blocks(true)) =>
            {
                run.ci_gate(record)
            }
            // A step whose change touched none of its checks' files is proven by the record
            // that says so (#2884), as by checks that passed.
            Some(e)
                if *verified
                    && (!e.checks.is_empty() || !e.not_affected.is_empty())
                    && e.checks_passed() =>
            {
                run.first_push_verdict(record, e)
            }
            _ => Verdict::Unverified,
        },
    }
}

/// Whether `check` may run tests: any but the usual formatter and linter checks and the
/// built-in checks that run none. A check of the folder's own may, whatever its name.
fn may_run_tests(check: &crate::evidence::CheckResult) -> bool {
    match check.name.as_str() {
        crate::spec::CHANGED | crate::spec::HOOKS => true,
        name => {
            !crate::spec::is_built_in(name)
                && crate::check_scope::scope(name, Some(&check.command)).is_none()
        }
    }
}

/// A new run id: the time it is made, to the millisecond, so ids sort by time.
pub fn new_run_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let rand = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..1]);
    let stamp: String = utc(now / 1000)
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    format!("{}-{}-{:03}{rand}", &stamp[..8], &stamp[8..], now % 1000)
}

/// Checks a lead's team run (embedded in its signed evidence) through: it is the
/// lead's (`lead_id`), and every step's evidence is valid and belongs to it (on every
/// level below too).
pub fn verify_team(run: &RunRecord, lead_id: &str) -> Result<()> {
    if run.boss_id != lead_id {
        bail!("the team run is {}'s, not the lead's", short(&run.boss_id));
    }
    for (step, check) in run.verify(None) {
        if let Err(e) = check {
            bail!("team step {step}: {e:#}");
        }
    }
    Ok(())
}

impl RunRecord {
    pub fn new(
        boss: &str,
        boss_id: &str,
        plan_text: &str,
        plan: &Plan,
        states: &std::collections::BTreeMap<String, StepState>,
        started_unix: u64,
    ) -> Self {
        Self {
            id: new_run_id(),
            boss: boss.to_owned(),
            boss_id: boss_id.to_owned(),
            started_unix,
            finished_unix: unix_now(),
            plan_text: plan_text.to_owned(),
            claims: plan.claims.clone(),
            peer_ids: BTreeMap::new(),
            tracked: None,
            workiq: BTreeMap::new(),
            resumes: None,
            automatic_resume: None,
            lessons: None,
            plan: None,
            resumes_plan: None,
            by_watch: false,
            holds: None,
            released_waits: Vec::new(),
            retries: crate::plan::Retries::default(),
            via: None,
            schedule: None,
            steps: plan
                .steps
                .iter()
                .map(|s| {
                    let mut state = states.get(&s.id).cloned().unwrap_or(StepState::Waiting);
                    if let StepState::Running {
                        progress: Some(progress),
                        ..
                    } = &mut state
                    {
                        progress.activity = None;
                        progress.log = None;
                    }
                    StepRecord {
                        step: s.clone(),
                        state,
                        cut_work: None,
                        kept_work: None,
                    }
                })
                .collect(),
        }
    }

    /// Keeps what a resume of the run goes on from, by the run's `retries` as it ended, and what
    /// its own steps went on from (#4837).
    pub fn keep_retries(&mut self, retries: &crate::plan::Retries) {
        for record in &mut self.steps {
            let id = &record.step.id;
            if !matches!(record.state, StepState::Done { .. }) {
                record.cut_work = retries.kept(id).cloned();
            }
            let ran = matches!(
                record.state,
                StepState::Done { .. } | StepState::Failed { .. } | StepState::Cancelled { .. }
            );
            record.kept_work = retries.goes_on.get(id).filter(|_| ran).cloned();
        }
    }

    pub fn claim_results(&self) -> Vec<ClaimResult> {
        self.claims
            .iter()
            .map(|claim| {
                let steps: Vec<&StepRecord> = self
                    .steps
                    .iter()
                    .filter(|s| s.step.claims.contains(&claim.id))
                    .collect();
                let verdicts: Vec<Verdict> = steps.iter().map(|s| step_verdict(s, self)).collect();
                let verdict = if verdicts.is_empty() {
                    Verdict::Unverified
                } else if verdicts.contains(&Verdict::Failed) {
                    Verdict::Failed
                } else if verdicts.contains(&Verdict::Pending) {
                    Verdict::Pending
                } else if verdicts.contains(&Verdict::Unverified) {
                    Verdict::Unverified
                } else {
                    Verdict::Proven
                };
                ClaimResult {
                    claim: claim.clone(),
                    verdict,
                    steps: steps.iter().map(|s| s.step.id.clone()).collect(),
                }
            })
            .collect()
    }

    pub fn cancelled(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.state, StepState::Cancelled { .. }))
    }

    /// What the pull request CI that `record`'s step left checks to, or deferred a check that
    /// fails without the change to, says: proven once a pull request step that ships its work
    /// (see [`RunRecord::ships`]) signed (`pull_request` in its evidence, never its output
    /// text) that its merged head's CI passed, pending while one hasn't finished, else
    /// unverified.
    fn ci_gate(&self, record: &StepRecord) -> Verdict {
        self.ci_decision(record).0
    }

    /// Work that passed locally may still have needed a recheck with a newer base. If that
    /// timed out as the pull request step that ships the work opened its pull request, only
    /// that step's CI can finish the check: pending while the step runs, unverified once it
    /// ended without that CI passing, merged or not. What timed out runs tests, so work whose
    /// own checks run none (see [`may_run_tests`]) keeps its proof.
    fn first_push_verdict(&self, work: &StepRecord, signed: &Evidence) -> Verdict {
        if !signed.checks.iter().any(may_run_tests) {
            return Verdict::Proven;
        }
        self.steps
            .iter()
            .filter(|pr| pr.step.pr && self.ships(pr, work))
            .filter(|pr| match &pr.state {
                StepState::Done {
                    evidence: Some(opening),
                    verified: true,
                    ..
                }
                | StepState::Failed {
                    evidence: Some(opening),
                    verified: true,
                    ..
                } => opening
                    .checks
                    .iter()
                    .any(crate::evidence::CheckResult::timed_out_for_ci),
                StepState::Running {
                    progress: Some(progress),
                    ..
                } => progress.opening_warning.is_some(),
                _ => false,
            })
            .map(|pr| self.ci_gate(pr))
            .find(|verdict| *verdict != Verdict::Proven)
            .unwrap_or(Verdict::Proven)
    }

    /// [`RunRecord::ci_gate`]'s verdict, with the merged pull request that decided it: the one
    /// whose CI passed, else the first a pull request step that ships the work signed.
    fn ci_decision(&self, record: &StepRecord) -> (Verdict, Option<&MergedPullRequest>) {
        let mut pending = false;
        let mut signed = None;
        for s in &self.steps {
            if !self.ships(s, record) {
                continue;
            }
            match &s.state {
                StepState::Done {
                    evidence:
                        Some(Evidence {
                            pull_request: Some(pull),
                            ..
                        }),
                    verified: true,
                    ..
                } => {
                    if pull.has_passing_checks() {
                        return (Verdict::Proven, Some(pull));
                    }
                    signed.get_or_insert(pull);
                }
                StepState::Waiting
                | StepState::WaitingForPeer { .. }
                | StepState::Running { .. } => pending = true,
                _ => {}
            }
        }
        let verdict = if pending {
            Verdict::Pending
        } else {
            Verdict::Unverified
        };
        (verdict, signed)
    }

    /// The steps `id` waits for in this run, directly or through others.
    fn waits_for(&self, id: &str) -> std::collections::BTreeSet<String> {
        let mut found = std::collections::BTreeSet::new();
        let mut todo = vec![id.to_owned()];
        while let Some(current) = todo.pop() {
            if let Some(s) = self.steps.iter().find(|s| s.step.id == current) {
                for dep in &s.step.after {
                    if found.insert(dep.clone()) {
                        todo.push(dep.clone());
                    }
                }
            }
        }
        found
    }

    /// Whether pull request step `pr` ships `record`'s work, as the plan maps a pull request
    /// to its work (see [`crate::plan::pr_sources`]): it is of the same folder and waits for
    /// it, and no earlier pull request step of that folder it waits for already ships it. So
    /// in `work1 -> ship1 -> work2 -> ship2` only `ship2`'s CI decides for `work2`.
    fn ships(&self, pr: &StepRecord, record: &StepRecord) -> bool {
        // A timeout on the first push belongs to that pull request itself.
        if record.step.pr {
            return pr.step.id == record.step.id;
        }
        if !pr.step.pr || pr.step.share != record.step.share {
            return false;
        }
        let before = self.waits_for(&pr.step.id);
        before.contains(&record.step.id)
            && !self.steps.iter().any(|earlier| {
                earlier.step.pr
                    && earlier.step.share == pr.step.share
                    && before.contains(&earlier.step.id)
                    && self.waits_for(&earlier.step.id).contains(&record.step.id)
            })
    }

    /// What the run report says on a done step for each check that failed on its worker
    /// without the change too: "`test` failed on belton-devbox without the change too; the
    /// merged head's CI passed (PR #2836)", or timed out there and was left to that CI
    /// (#2790). That CI passed as a whole: it may not run a check of that name.
    fn deferred_lines(&self, record: &StepRecord) -> Vec<String> {
        let StepState::Done {
            evidence: Some(e),
            peer,
            ..
        } = &record.state
        else {
            return Vec::new();
        };
        let deferred: Vec<&crate::evidence::CheckResult> =
            e.checks.iter().filter(|c| c.deferred()).collect();
        if deferred.is_empty() {
            return Vec::new();
        }
        let decided = match self.ci_decision(record) {
            (Verdict::Proven, Some(pull)) => {
                format!("the merged head's CI passed (PR #{})", pull.number)
            }
            (Verdict::Pending, _) => {
                "the pull request's CI decides once its pull request step ends".to_owned()
            }
            (_, Some(pull)) => format!(
                "the merged head's CI didn't pass (PR #{}), so it stays unverified",
                pull.number
            ),
            (_, None) => "no pull request step signed its merged head's CI, so it stays \
                          unverified"
                .to_owned(),
        };
        deferred
            .iter()
            .map(|c| {
                let peer = one_line(peer);
                let how = if c.timed_out_for_ci() {
                    format!("timed out on {peer} after the model finished")
                } else {
                    format!("failed on {peer} without the change too")
                };
                format!("`{}` {how}; {decided}", one_line(&c.name).replace('`', "'"))
            })
            .collect()
    }

    /// A run passes when it wasn't cancelled, has claims and every one is proven, and no step
    /// failed on its own answer: one that proves no claim says so nowhere else (#4569).
    pub fn passed(&self) -> bool {
        if self.cancelled() || self.failed_on_answer() {
            return false;
        }
        let results = self.claim_results();
        !results.is_empty() && results.iter().all(|r| r.verdict == Verdict::Proven)
    }

    /// Whether a step's own answer failed it, which fails the run too (#4569): a step of this
    /// run, or of the team run, at any depth, that a failed team step brought back.
    fn failed_on_answer(&self) -> bool {
        self.steps.iter().any(|s| {
            let team = match &s.state {
                StepState::Failed {
                    evidence: Some(evidence),
                    ..
                } => evidence.team.as_ref(),
                _ => None,
            };
            s.state.failed_on_answer() || team.is_some_and(|run| run.failed_on_answer())
        })
    }

    pub fn summary(&self) -> RunSummary {
        let results = self.claim_results();
        RunSummary {
            id: self.id.clone(),
            schedule: self.schedule.clone(),
            title: self.title(),
            started_unix: self.started_unix,
            passed: self.passed(),
            pull_request_checks_passed: self.checked_pull_request().is_some(),
            proven: results
                .iter()
                .filter(|r| r.verdict == Verdict::Proven)
                .count(),
            claims: results.len(),
            steps: self.steps.len(),
            steps_done: self
                .steps
                .iter()
                .filter(|s| matches!(s.state, StepState::Done { .. }))
                .count(),
            step_outcomes: if self.resumes.is_some() {
                self.steps
                    .iter()
                    .filter_map(|s| {
                        step_outcome(&s.state, s.step.pr)
                            .map(|outcome| (s.step.id.clone(), outcome))
                    })
                    .collect()
            } else {
                BTreeMap::new()
            },
            resumes: self.resumes.clone(),
            resumed_by: Vec::new(),
            plan: self.plan,
            resumes_plan: self.resumes_plan,
            state: crate::status::roll_up(
                self.steps
                    .iter()
                    .map(|s| crate::status::Status::of_step(&s.state)),
            ),
        }
    }

    /// The run's steps as the page's graph draws them (ui/plan-graph.js): in plan order, each
    /// with its kind, where it ran, the steps it waits for and applies, and how it ended.
    pub fn graph(&self) -> Vec<GraphStep> {
        self.steps
            .iter()
            .map(|s| {
                let step = &s.step;
                let (status, activity) = match &s.state {
                    StepState::Waiting => ("waiting", None),
                    StepState::WaitingForPeer { progress } => (
                        if progress.phase == crate::protocol::Phase::PeerPaused
                            && !matches!(
                                progress.waiting,
                                Some(
                                    crate::protocol::Waiting::Holder
                                        | crate::protocol::Waiting::Upgrade
                                )
                            )
                        {
                            "paused"
                        } else {
                            "waiting"
                        },
                        Some(progress.text.clone()),
                    ),
                    // Underway but only waiting (for GitHub, a slot...): waiting, as its card says.
                    StepState::Running { progress, .. } => (
                        if progress.as_ref().is_some_and(|p| {
                            p.waiting.is_some() || p.phase == crate::protocol::Phase::Queued
                        }) {
                            "waiting"
                        } else {
                            "running"
                        },
                        progress.as_ref().map(|p| p.text.clone()),
                    ),
                    StepState::Done { .. } => ("done", None),
                    StepState::Failed { .. } => ("failed", None),
                    StepState::Skipped { .. } => ("skipped", None),
                    StepState::Cancelled { .. } => ("cancelled", None),
                };
                GraphStep {
                    id: step.id.clone(),
                    kind: step_kind(step),
                    target: format!(
                        "{}{}",
                        step.target,
                        step.share
                            .as_ref()
                            .map(|f| format!(":{f}"))
                            .unwrap_or_default()
                    ),
                    model: s
                        .state
                        .model()
                        .map(str::to_owned)
                        .or_else(|| step.model.clone()),
                    checks: step.checks.clone(),
                    after: step.after.clone(),
                    apply: step.apply.clone(),
                    status,
                    state: crate::status::Status::of_step(&s.state),
                    activity: activity.filter(|a| !a.is_empty()),
                    issue: self
                        .tracked
                        .as_ref()
                        .and_then(|t| t.steps.get(&step.id))
                        .cloned(),
                }
            })
            .collect()
    }

    /// What the run was about, in a line: its first claim, else its first step's task.
    pub fn title(&self) -> String {
        let text = self
            .claims
            .first()
            .map(|c| c.text.as_str())
            .or_else(|| self.steps.first().map(|s| s.step.prompt.as_str()))
            .unwrap_or_default();
        clip(&one_line(text), 100)
    }

    /// The keys that signed this run's evidence, once each in step order, by the name
    /// the boss's allowlist gives them (else the name the signer announced).
    pub fn signers(&self) -> Vec<(String, String)> {
        let mut signers: Vec<(String, String)> = Vec::new();
        for s in &self.steps {
            let (StepState::Done {
                evidence: Some(e), ..
            }
            | StepState::Failed {
                evidence: Some(e), ..
            }) = &s.state
            else {
                continue;
            };
            if signers.iter().any(|(_, id)| *id == e.signer_id) {
                continue;
            }
            let name = self
                .peer_ids
                .iter()
                .find(|(_, id)| **id == e.signer_id)
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| e.signer.clone());
            signers.push((name, e.signer_id.clone()));
        }
        signers
    }

    /// A one-step run for a task delegated on its own (outside a plan) whose peer sent
    /// back something to prove: the checks its runtime ran, or a commit. With checks,
    /// the run claims they pass after the task.
    pub fn for_task(
        boss: &str,
        boss_id: &str,
        peer: &str,
        task: &crate::llm::LlmTask,
        delivered: crate::agent::Delivered,
        started_unix: u64,
    ) -> Self {
        let prompt = one_line(&task.prompt);
        let checked = if task.check_run.is_some() {
            // Checks run on demand: nothing ran before them.
            format!("on {peer}:{}", task.share.as_deref().unwrap_or_default())
                + &task
                    .check_run
                    .as_ref()
                    .and_then(|r| r.branch.as_ref())
                    .map(|b| format!(", branch {b}"))
                    .unwrap_or_default()
        } else {
            format!("after: {}", clip(&prompt, 100))
        };
        let claims = if task.checks.is_empty() {
            Vec::new()
        } else {
            vec![ClaimDef {
                id: "T-1".into(),
                text: format!(
                    "{} pass{} {checked}",
                    task.checks.join(", "),
                    if task.checks.len() == 1 { "es" } else { "" },
                ),
            }]
        };
        let step = Step {
            id: "task".into(),
            after: Vec::new(),
            target: crate::plan::Target::Peer(peer.to_owned()),
            share: task.share.clone(),
            provider: task.provider,
            prompt: task.prompt.clone(),
            brief: String::new(),
            checks: task.checks.clone(),
            force: task.forced.clone(),
            attempts: task.attempts,
            claims: claims.iter().map(|c| c.id.clone()).collect(),
            apply: Vec::new(),
            approve: false,
            delegate_off: false,
            context: Vec::new(),
            save: None,
            skills: Vec::new(),
            skill_sections: Vec::new(),
            shared: Vec::new(),
            mcp: task.mcp.clone(),
            agent: None,
            team: None,
            timeout: None,
            issue: None,
            m365: None,
            workiq: Vec::new(),
            model: task.model.clone(),
            effort: task.effort.clone(),
            context_window: task.context_window.clone(),
            pr: false,
            availability: None,
            reviewers: None,
            approvers: None,
            update_off: false,
            comments_off: false,
            ci_off: false,
            tell_off: false,
            draft: false,
            labels: Vec::new(),
            merge_owner: false,
            merge_hold: false,
            changes: None,
            base: None,
            fallback: None,
            pin: Default::default(),
            os: Vec::new(),
            read_only: false,
            expect: None,
        };
        // The task as the plan step it amounts to.
        let mut text: String = claims
            .iter()
            .map(|c| format!("claim: {} {}\n", c.id, c.text))
            .collect();
        text += &format!(
            "task @{peer}{} using {}",
            task.share
                .as_ref()
                .map(|s| format!(":{s}"))
                .unwrap_or_default(),
            task.provider
        );
        if !task.checks.is_empty() {
            text += &format!(" verify={} claims=T-1", task.checks.join(","));
        }
        if let Some(n) = task.attempts {
            text += &format!(" attempts={n}");
        }
        if let Some(model) = &task.model {
            text += &format!(" model={model}");
        }
        if let Some(effort) = &task.effort {
            text += &format!(" effort={effort}");
        }
        if let Some(window) = &task.context_window {
            text += &format!(" context={window}");
        }
        text += &format!(" {prompt}");
        let plan = Plan {
            claims,
            steps: vec![step.clone()],
            tracker: None,
            track: None,
            project: None,
            retro_off: false,
            delegate_off: false,
            resume_off: false,
            model: None,
            effort: None,
            context_window: None,
            kind: None,
            about: None,
            checks: None,
            waits: Vec::new(),
            wait_off: false,
            supersedes: Vec::new(),
            priority: None,
        };
        let state = StepState::from_delivered(peer.to_owned(), &step, delivered);
        let states = BTreeMap::from([("task".to_owned(), state)]);
        Self::new(boss, boss_id, &text, &plan, &states, started_unix)
    }

    /// Whether a task delegated on its own brought back something to keep as an
    /// evidence run: it asked for checks, or its peer committed work.
    pub fn worth_keeping(task: &crate::llm::LlmTask, delivered: &crate::agent::Delivered) -> bool {
        !task.checks.is_empty()
            || delivered
                .evidence
                .as_ref()
                .and_then(|e| e.git.as_ref())
                .is_some_and(|g| g.commit.is_some())
    }

    /// Run evidence from GitHub instead of claims, attested by the pull request worker. None
    /// for a run that a step's own answer failed.
    pub(crate) fn checked_pull_request(&self) -> Option<&MergedPullRequest> {
        if !self.claims.is_empty() || self.cancelled() || self.failed_on_answer() {
            return None;
        }
        self.steps.iter().filter(|s| s.step.pr).find_map(|s| {
            let StepState::Done {
                evidence: Some(evidence),
                verified: true,
                peer: _,
                output: _,
                patch: _,
                model: _,
                note: _,
                pull: _,
                built_on: _,
                repo: _,
                handed_on_by: _,
            } = &s.state
            else {
                return None;
            };
            evidence
                .pull_request
                .as_ref()
                .filter(|pull| pull.has_passing_checks())
        })
    }

    pub fn verdict_line(&self) -> String {
        let s = self.summary();
        if self.cancelled() {
            format!(
                "CANCELLED: {}/{} claims proven, {}/{} steps done",
                s.proven, s.claims, s.steps_done, s.steps
            )
        } else if let Some(pull) = self.checked_pull_request() {
            format!(
                "no claims; pull request #{} merged at {} with its checks passed",
                pull.number, pull.head
            )
        } else if s.claims == 0 {
            format!(
                "NO CLAIMS: {}/{} steps done (add claim: lines to prove something)",
                s.steps_done, s.steps
            )
        } else {
            format!(
                "{}: {}/{} claims proven, {}/{} steps done",
                if s.passed { "PASS" } else { "FAIL" },
                s.proven,
                s.claims,
                s.steps_done,
                s.steps
            )
        }
    }

    /// The verdict as the peer whose team step this run did reads it: without the
    /// tip to the plan's author (the lead's user) about claims.
    pub fn team_verdict(&self) -> String {
        let s = self.summary();
        if s.claims == 0 && !self.cancelled() {
            format!("{}/{} steps done, no claims", s.steps_done, s.steps)
        } else {
            self.verdict_line()
        }
    }

    /// Re-checks every step's signed evidence: the signature and output (and patch
    /// file), and that it belongs to this run: requested by the boss, signed by the
    /// key of the peer the step ran on, of the right kind, produced during the run,
    /// and not reused by another step.
    pub fn verify(&self, dir: Option<&Path>) -> Vec<(String, Result<String>)> {
        self.verify_hashed(dir, &hash_file)
    }

    /// [`Self::verify`], with the hash of each file in `dir` as `hash` has it: none for one that
    /// isn't there.
    fn verify_hashed(&self, dir: Option<&Path>, hash: HashOf) -> Vec<(String, Result<String>)> {
        let mut seen = std::collections::HashSet::new();
        self.steps
            .iter()
            .filter_map(|s| {
                let (evidence, output, peer) = match &s.state {
                    StepState::Done {
                        evidence: Some(e),
                        output,
                        peer,
                        ..
                    } => (e, output, Some(peer)),
                    StepState::Failed {
                        evidence: Some(e),
                        error,
                        judged,
                        peer,
                        ..
                    } => (e, judged.as_ref().unwrap_or(error), peer.as_ref()),
                    _ => return None,
                };
                let check = self
                    .belongs(s, evidence, peer)
                    .and_then(|()| {
                        if seen.insert(evidence.signature.clone()) {
                            Ok(())
                        } else {
                            Err(anyhow::anyhow!("the same evidence is used by another step"))
                        }
                    })
                    .and_then(|()| self.context_recorded(s, evidence, dir, hash))
                    .and_then(|()| verify_step(evidence, output, &s.step.id, dir, hash));
                Some((s.step.id.clone(), check))
            })
            .collect()
    }

    /// A step that was sent Work IQ context: its signed evidence records the hash of the
    /// context this run kept for it, which the kept text has (in the record while the run is
    /// new, else in its `<step>.workiq.md` in `dir`; a run.json alone has only the hash).
    /// Content never enters evidence, so this is how a record says which context the work
    /// was done with.
    fn context_recorded(
        &self,
        s: &StepRecord,
        e: &Evidence,
        dir: Option<&Path>,
        hash: HashOf,
    ) -> Result<()> {
        let Some(work) = self.workiq.get(&s.step.id).filter(|w| !w.sha256.is_empty()) else {
            return Ok(());
        };
        let kept = if work.text.is_empty() {
            dir.and_then(|d| hash(&context_path(d, &s.step.id)))
        } else {
            Some(sha256_hex(work.text.as_bytes()))
        };
        if kept.is_some_and(|kept| kept != work.sha256) {
            bail!("the Work IQ context this run kept for it doesn't have the hash it records");
        }
        if !e
            .context
            .iter()
            .any(|c| c.source == "workiq" && c.sha256 == work.sha256)
        {
            bail!("its signed evidence doesn't record the Work IQ context it was sent");
        }
        Ok(())
    }

    fn belongs(&self, s: &StepRecord, e: &Evidence, peer: Option<&String>) -> Result<()> {
        if e.requester_id != self.boss_id {
            bail!(
                "requested by {}, not by this run's boss",
                short(&e.requester_id)
            );
        }
        let kind = if s.step.availability.is_some() {
            EvidenceKind::Availability
        } else if s.step.approve {
            EvidenceKind::Approval
        } else {
            EvidenceKind::Task
        };
        if e.kind != kind {
            bail!("the evidence is for {:?}, not {kind:?}", e.kind);
        }
        if kind == EvidenceKind::Availability {
            if e.signer_id != self.boss_id {
                bail!("the availability request was not recorded by this run's boss");
            }
        } else if let Some(expected) = peer.and_then(|p| self.peer_ids.get(p))
            && &e.signer_id != expected
        {
            bail!(
                "signed by {}, but {} is {}",
                short(&e.signer_id),
                peer.map(String::as_str).unwrap_or_default(),
                short(expected)
            );
        }
        if e.finished_unix + CLOCK_SKEW < self.started_unix
            || e.finished_unix > self.finished_unix + CLOCK_SKEW
        {
            bail!("produced at {} UTC, outside this run", utc(e.finished_unix));
        }
        Ok(())
    }

    /// A copy whose `verified` flags come from re-checking the evidence now (not from
    /// what was stored), with the check results; verdicts of the copy are trustworthy.
    pub fn reverified(&self, dir: Option<&Path>) -> (Self, Vec<(String, Result<String>)>) {
        self.reverified_hashed(dir, &hash_file)
    }

    /// [`Self::reverified`], with the hash of each file in `dir` as `hash` has it: none for one
    /// that isn't there.
    pub(crate) fn reverified_hashed(
        &self,
        dir: Option<&Path>,
        hash: HashOf,
    ) -> (Self, Vec<(String, Result<String>)>) {
        let checks = self.verify_hashed(dir, hash);
        let mut copy = self.clone();
        for s in &mut copy.steps {
            let ok = checks.iter().any(|(id, r)| id == &s.step.id && r.is_ok());
            match &mut s.state {
                StepState::Done { verified, .. } | StepState::Failed { verified, .. } => {
                    *verified = ok
                }
                _ => {}
            }
        }
        (copy, checks)
    }

    pub fn render_markdown(&self) -> String {
        let mut md = format!("# Evidence run {}\n\n", self.id);
        md += &format!(
            "- **Verdict: {}**\n- Run by {} (`{}`)\n- Started {} UTC, finished {} UTC\n",
            self.verdict_line(),
            self.boss,
            short(&self.boss_id),
            utc(self.started_unix),
            utc(self.finished_unix)
        );
        if let Some(plan) = self.plan {
            md += &format!("- Plan {plan}\n");
            for release in &self.released_waits {
                let text = release.action.describe(
                    plan,
                    &release.by,
                    release.from,
                    &release.wait.to_string(),
                );
                md += &format!(
                    "- {}.{:03} UTC: {text}\n",
                    utc(release.ts_ms / 1000),
                    release.ts_ms % 1000
                );
            }
        }
        md += "\n";
        if let Some(earlier) = &self.resumes {
            let plan = self
                .resumes_plan
                .map(|p| format!(" (plan {p})"))
                .unwrap_or_default();
            md += &format!(
                "It resumes evidence run {earlier}{plan}: the steps that finished there are reused as they ended.\n\n"
            );
        }
        if let Some(automatic) = &self.automatic_resume {
            md += &format!("{}\n\n", automatic.message);
        }
        if let Some(tracked) = &self.tracked
            && !tracked.close_problems.is_empty()
        {
            md += "## Tracker issue closes\n\n";
            for problem in &tracked.close_problems {
                md += &format!("- {problem}\n");
            }
            for issue in tracked.completed.iter().flatten() {
                md += &format!("- Confirmed completed: {}\n", issue.url);
            }
            md += "\n";
        }
        md += "## Claims\n\n";
        let results = self.claim_results();
        if self.checked_pull_request().is_some() {
            writeln!(
                md,
                "No claims; CI checks are recorded with the pull request step below."
            )
            .expect("writing to a String");
            writeln!(md).expect("writing to a String");
        } else if results.is_empty() {
            md += "No claims. Add `claim: ID what must be true` lines and `claims=ID` on the steps that prove them.\n\n";
        } else {
            md += "| Claim | Statement | Verdict | Steps |\n| --- | --- | --- | --- |\n";
            for r in &results {
                md += &format!(
                    "| {} | {} | {} | {} |\n",
                    r.claim.id,
                    r.claim.text.replace('|', "\\|"),
                    r.verdict.label(),
                    if r.steps.is_empty() {
                        "none".to_owned()
                    } else {
                        r.steps.join(", ")
                    }
                );
            }
            md += "\n";
        }
        md += "## Steps\n";
        for s in &self.steps {
            md += &self.render_step(s);
        }
        md += &format!("\n## Plan\n\n```text\n{}\n```\n", self.plan_text.trim_end());
        if let Some(lessons) = &self.lessons {
            md += "\n## Lessons\n\n";
            if lessons.is_empty() {
                md += "No new lessons.\n";
            }
            for lesson in lessons {
                md += &format!("- {lesson}\n");
            }
        }
        md
    }

    fn render_step(&self, s: &StepRecord) -> String {
        let step = &s.step;
        let who = if let Some(action) = step.availability_line() {
            action
        } else if step.is_workiq() {
            // The run's own agent asks Work IQ: no provider answers it, and no peer.
            "Work IQ".to_owned()
        } else {
            let kind = if step.approve {
                "approval".to_owned()
            } else if step.team.is_some() {
                "team".to_owned()
            } else if step.pr {
                "pull request".to_owned()
            } else {
                step.provider.to_string()
            };
            format!(
                "{kind} → {}{}",
                step.target,
                step.share
                    .as_ref()
                    .map(|f| format!(":{f}"))
                    .unwrap_or_default()
            )
        };
        let (status, peer) = match &s.state {
            StepState::Waiting | StepState::WaitingForPeer { .. } => ("waiting", None),
            StepState::Running { peer, .. } => ("running", Some(peer.clone())),
            StepState::Done { peer, .. } => ("done", Some(peer.clone())),
            StepState::Failed { peer, .. } => ("failed", peer.clone()),
            StepState::Skipped { .. } => ("skipped", None),
            StepState::Cancelled { peer, .. } => ("cancelled", peer.clone()),
        };
        let mut md = format!(
            "\n### {} ({who}) {}: {status}\n\n",
            step.id,
            peer.map(|p| format!("on {p}")).unwrap_or_default()
        );
        if !step.after.is_empty() {
            md += &format!("- After: {}\n", step.after.join(", "));
        }
        if !step.claims.is_empty() {
            md += &format!(
                "- Claims: {} ({})\n",
                step.claims.join(", "),
                step_verdict(s, self).label()
            );
        }
        for line in self.deferred_lines(s) {
            md += &format!("- {line}\n");
        }
        if let Some((first, others)) = step.apply.split_first() {
            md += &format!("- Applied the commit of step {first}");
            if !others.is_empty() {
                md += &format!(
                    ", with the work of step{} {} merged onto it",
                    if others.len() == 1 { "" } else { "s" },
                    others.join(" and ")
                );
            }
            md += "\n";
        }
        if let Some(note) = s.state.note() {
            md += &format!("- Note: {note}\n");
        }
        if let Some(pull) = s.state.finished_pull() {
            let ended = if pull.merged {
                "merged"
            } else {
                "closed without being merged"
            };
            md += &format!("- Pull request: #{} {ended}: {}\n", pull.number, pull.url);
        }
        if let Some((run, from)) = step.base.as_deref().and_then(|b| b.split_once(':')) {
            md += &format!("- Started from the commit of step {from} of evidence run {run}\n");
        }
        md += &format!("- Task: {}\n", step.prompt);
        if let Some(note) = self
            .workiq
            .get(&step.id)
            .and_then(crate::plan::WorkRecord::fallback_note)
        {
            md += &format!("- Microsoft 365 sources: {note}\n");
        }
        if let Some(model) = s.state.model() {
            md += &format!("- Model: `{}`\n", crate::llm::clean_model(model));
        }
        let (evidence, verified, text) = match &s.state {
            StepState::Done {
                evidence,
                verified,
                output,
                ..
            } => (evidence.as_ref(), *verified, Some(output.as_str())),
            StepState::Failed {
                evidence,
                verified,
                error,
                ..
            } => (evidence.as_ref(), *verified, Some(error.as_str())),
            StepState::Skipped { reason } => {
                md += &format!("- Skipped: {reason}\n");
                (None, false, None)
            }
            StepState::Cancelled { by, why, .. } => {
                md += &format!("- {}\n", crate::plan::cancellation_text(by, why.as_deref()));
                (None, false, None)
            }
            _ => (None, false, None),
        };
        if let Some(e) = evidence {
            md += &format!(
                "- Evidence signed by {} (`{}`): {}\n",
                e.signer,
                short(&e.signer_id),
                if verified {
                    "signature ✓ verified"
                } else {
                    "signature ✗ NOT valid"
                }
            );
            if let Some(run) = &e.team {
                md += &format!(
                    "- Team run `{}` by {} (its plan, with every step's evidence, is in the signed record): {}\n",
                    run.id,
                    run.boss,
                    run.team_verdict()
                );
                for t in &run.steps {
                    md += &format!("  - {}\n", team_line(t));
                }
            } else if let Some(pull) = &e.pull_request {
                writeln!(
                    md,
                    "- CI checks for pull request #{} merged at `{}`:",
                    pull.number, pull.head
                )
                .expect("writing to a String");
                for check in &pull.checks {
                    let name = one_line(&check.name).replace('`', "'");
                    let required = if check.required { " (required)" } else { "" };
                    let result = one_line(&check.result);
                    writeln!(md, "  - `{name}`{required}: {result}").expect("writing to a String");
                }
            } else if e.kind == EvidenceKind::Task {
                md += &format!(
                    "- Model attempts: {}; checks run by the worker's runtime:\n",
                    e.attempts
                );
                if e.checks.is_empty() {
                    md += "  - none requested (the result rests on the model's word)\n";
                }
                // A done step's failed check didn't block it: the pull request's CI decides.
                let deferred = matches!(s.state, StepState::Done { .. });
                for c in &e.checks {
                    md += &format!(
                        "  - {} `{}` (`{}`): {}{}\n",
                        c.mark(),
                        c.name,
                        c.command,
                        c.outcome(),
                        c.warning(deferred)
                            .map(|why| format!("; {why}"))
                            .unwrap_or_default()
                    );
                }
            }
            if let Some(git) = &e.git {
                match &git.commit {
                    Some(commit) => {
                        md += &format!(
                            "- Commit `{commit}` on branch `{}` (from `{}`), files: {}; patch: `{}.patch`\n",
                            git.branch,
                            short(&git.base),
                            git.files.join(", "),
                            step.id
                        )
                    }
                    None => md += &format!("- No changes committed (branch `{}`)\n", git.branch),
                }
                if let Some(merged) = &git.merged {
                    md += &format!("- {}\n", merged.sentence());
                }
            }
            for c in e.checks.iter().filter(|c| !c.passed) {
                md += &format!(
                    "\n<details><summary>Output of failed check {}</summary>\n\n```text\n{}\n```\n</details>\n",
                    c.name,
                    c.output.trim_end()
                );
            }
        } else if matches!(s.state, StepState::Done { .. }) {
            md += if step.is_workiq() {
                "- No evidence: an answer from Microsoft 365 Copilot is context, never proof\n"
            } else {
                "- No evidence (the peer runs an older version)\n"
            };
        }
        if let Some(text) = text {
            md += &format!(
                "\n<details><summary>Result</summary>\n\n{}\n\n</details>\n",
                text.trim_end()
            );
        }
        md
    }

    /// What the e2e checks of its steps found, step by step.
    pub fn e2e_reports(&self) -> impl Iterator<Item = &crate::e2e::E2eReport> {
        self.steps
            .iter()
            .filter_map(|s| match &s.state {
                StepState::Done {
                    evidence: Some(evidence),
                    ..
                }
                | StepState::Failed {
                    evidence: Some(evidence),
                    ..
                } => Some(&evidence.e2e),
                _ => None,
            })
            .flatten()
    }

    /// What the perf checks of its steps measured, step by step.
    pub fn perf_reports(&self) -> impl Iterator<Item = &crate::perf::PerfReport> {
        self.steps
            .iter()
            .filter_map(|s| match &s.state {
                StepState::Done {
                    evidence: Some(evidence),
                    ..
                }
                | StepState::Failed {
                    evidence: Some(evidence),
                    ..
                } => Some(&evidence.perf),
                _ => None,
            })
            .flatten()
    }

    /// Saves `run.json`, `report.md`, step patches, the Work IQ context of the steps that
    /// had some (`<step>.workiq.md`, never in run.json) and the screenshots and recordings of
    /// their e2e checks (`e2e/<sha256>`) in `runs_dir/<id>/`.
    pub fn save(&self, runs_dir: &Path) -> Result<PathBuf> {
        let dir = runs_dir.join(&self.id);
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        // Screenshots and failure recordings of e2e checks are kept apart, by hash.
        if self
            .e2e_reports()
            .any(|r| r.files.iter().any(|f| f.data.is_some()))
        {
            let mut record = self.clone();
            for s in &mut record.steps {
                if let StepState::Done {
                    evidence: Some(evidence),
                    ..
                }
                | StepState::Failed {
                    evidence: Some(evidence),
                    ..
                } = &mut s.state
                {
                    for report in &mut evidence.e2e {
                        crate::e2e::save_files(report, &dir)?;
                    }
                }
            }
            return record.save(runs_dir);
        }
        for s in &self.steps {
            if let StepState::Done {
                patch: Some(patch), ..
            } = &s.state
            {
                std::fs::write(dir.join(format!("{}.patch", s.step.id)), patch)?;
            }
        }
        for (step, work) in self.workiq.iter().filter(|(_, w)| !w.text.is_empty()) {
            std::fs::write(context_path(&dir, step), &work.text)?;
        }
        std::fs::write(dir.join("run.json"), serde_json::to_vec_pretty(self)?)?;
        let report = dir.join("report.md");
        std::fs::write(&report, self.render_markdown())?;
        index::saved(runs_dir, self);
        Ok(report)
    }

    pub fn load(runs_dir: &Path, id: &str) -> Result<Self> {
        crate::profile::validate_name(id).context("invalid run id")?;
        #[cfg(test)]
        if let Some(loads) = RECORD_LOADS.lock().unwrap().get_mut(runs_dir) {
            loads.push((id.to_owned(), std::thread::current().id()));
        }
        let path = runs_dir.join(id).join("run.json");
        let text = crate::read_counts::read_to_string(&path)
            .with_context(|| format!("there is no run {id} ({})", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Merge a later update (tracker settlement or lessons) into the latest record.
    /// Never rewrite the run's patches or other evidence to update its report.
    pub(crate) fn update_saved(
        runs_dir: &Path,
        id: &str,
        update: impl FnOnce(&mut Self) -> Result<bool>,
    ) -> Result<()> {
        crate::profile::validate_name(id)?;
        let dir = runs_dir.join(id);
        let path = dir.join("run.json");
        let _lock = crate::store::FileLock::acquire(&path)?;
        let mut record = Self::load(runs_dir, id)?;
        if record.id != id {
            bail!("the saved run's id changed");
        }
        if update(&mut record)? {
            crate::store::write_atomic(
                &dir.join("report.md"),
                record.render_markdown().as_bytes(),
            )?;
            crate::store::write_atomic(&path, &serde_json::to_vec_pretty(&record)?)?;
            index::saved(runs_dir, &record);
        }
        Ok(())
    }

    /// Saved runs, newest first.
    pub fn list(runs_dir: &Path) -> Result<Vec<RunSummary>> {
        let mut runs = Vec::new();
        let Ok(entries) = std::fs::read_dir(runs_dir) else {
            return Ok(runs);
        };
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if let Ok(run) = Self::load(runs_dir, &id) {
                runs.push(run.summary());
            }
        }
        newest_first(&mut runs);
        Ok(runs)
    }

    /// The highest plan ID a saved run in `runs_dir` has (see [`Self::plan`]), reading only
    /// that from each record.
    pub fn highest_plan(runs_dir: &Path) -> Option<u64> {
        #[derive(Deserialize)]
        struct Planned {
            #[serde(default)]
            plan: Option<u64>,
        }
        std::fs::read_dir(runs_dir)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let bytes = std::fs::read(entry.path().join("run.json")).ok()?;
                serde_json::from_slice::<Planned>(&bytes).ok()?.plan
            })
            .max()
    }

    /// Each saved run's id, the run it resumes and its automatic try, reading only those from
    /// its record.
    pub fn saved_resumes(runs_dir: &Path) -> Vec<RunResume> {
        #[derive(Deserialize)]
        struct Automatic {
            try_number: usize,
        }
        #[derive(Deserialize)]
        struct Resumes {
            id: String,
            #[serde(default)]
            resumes: Option<String>,
            #[serde(default)]
            automatic_resume: Option<Automatic>,
        }
        let Ok(entries) = std::fs::read_dir(runs_dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let bytes = std::fs::read(entry.path().join("run.json")).ok()?;
                let run: Resumes = serde_json::from_slice(&bytes).ok()?;
                (entry.file_name().to_str() == Some(run.id.as_str())).then(|| RunResume {
                    id: run.id,
                    resumes: run.resumes,
                    automatic_try: run.automatic_resume.map(|a| a.try_number),
                })
            })
            .collect()
    }

    /// The newest saved run with a step backed by the evidence record signed
    /// `signature`, re-verified (its verdicts come from checking the evidence now).
    pub fn with_evidence(runs_dir: &Path, signature: &str) -> Option<Self> {
        let mut ids: Vec<String> = std::fs::read_dir(runs_dir)
            .ok()?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids.iter()
            .filter_map(|id| Self::load(runs_dir, id).ok())
            .find(|run| {
                run.steps.iter().any(|s| match &s.state {
                    StepState::Done {
                        evidence: Some(e), ..
                    }
                    | StepState::Failed {
                        evidence: Some(e), ..
                    } => e.signature == signature,
                    _ => false,
                })
            })
            .map(|run| {
                let dir = runs_dir.join(&run.id);
                run.reverified(Some(&dir)).0
            })
    }
}

/// Sorts saved runs' summaries newest first and names in each the runs that resume it, as
/// [`RunRecord::list`] has them.
fn newest_first(runs: &mut [RunSummary]) {
    runs.sort_by(|a, b| b.id.cmp(&a.id));
    let resumed: Vec<(String, String)> = runs
        .iter()
        .filter_map(|r| Some((r.resumes.clone()?, r.id.clone())))
        .collect();
    for run in runs {
        run.resumed_by = resumed
            .iter()
            .filter(|(earlier, _)| earlier == &run.id)
            .map(|(_, by)| by.clone())
            .collect();
    }
}

/// Where a saved run keeps the Work IQ context step `step` was sent.
pub(crate) fn context_path(dir: &Path, step: &str) -> PathBuf {
    dir.join(format!("{step}.workiq.md"))
}

/// The SHA-256 of a file by its path, if it is there.
type HashOf<'a> = &'a dyn Fn(&Path) -> Option<String>;

fn hash_file(path: &Path) -> Option<String> {
    let bytes = crate::read_counts::read(path).ok()?;
    Some(sha256_hex(&bytes))
}

fn verify_step(
    evidence: &Evidence,
    output: &str,
    step: &str,
    dir: Option<&Path>,
    hash: HashOf,
) -> Result<String> {
    evidence.verify_self(output)?;
    if let Some(run) = &evidence.team {
        verify_team(run, &evidence.signer_id)?;
        return Ok(format!(
            "signed by {} ({}), output intact; its team run {} checked through ({} step{})",
            evidence.signer,
            short(&evidence.signer_id),
            run.id,
            run.steps.len(),
            if run.steps.len() == 1 { "" } else { "s" }
        ));
    }
    if let (Some(dir), Some(signed)) = (
        dir,
        evidence.git.as_ref().and_then(|g| g.patch_sha256.as_ref()),
    ) {
        let path = dir.join(format!("{step}.patch"));
        if let Some(patch) = hash(&path) {
            if &patch != signed {
                bail!("{} doesn't match the signed patch hash", path.display());
            }
            return Ok(format!(
                "signed by {} ({}), output and patch intact",
                evidence.signer,
                short(&evidence.signer_id)
            ));
        }
    }
    Ok(format!(
        "signed by {} ({}), output intact",
        evidence.signer,
        short(&evidence.signer_id)
    ))
}

/// The first 10 characters (never splits a character).
fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

/// A team run's step in a line of the report: where it ran, how it ended, whether
/// its evidence is signed, and its own team run, if it is a team step too.
pub(crate) fn team_line(s: &StepRecord) -> String {
    let (status, peer, signed, nested) = match &s.state {
        StepState::Done {
            peer,
            evidence,
            verified,
            ..
        } => (
            "done",
            Some(peer.as_str()),
            *verified,
            evidence.as_ref().and_then(|e| e.team.as_ref()),
        ),
        StepState::Failed {
            peer,
            evidence,
            verified,
            ..
        } => (
            "failed",
            peer.as_deref(),
            *verified,
            evidence.as_ref().and_then(|e| e.team.as_ref()),
        ),
        StepState::Skipped { .. } => ("skipped", None, false, None),
        StepState::Cancelled { peer, .. } => ("cancelled", peer.as_deref(), false, None),
        _ => ("not finished", None, false, None),
    };
    let mut line = format!(
        "{} on {}: {status}{}",
        s.step.id,
        peer.map_or_else(|| s.step.target.to_string(), str::to_owned),
        if signed { ", signed ✓" } else { "" }
    );
    match &s.state {
        StepState::Failed { error, .. } => {
            line += &format!(" ({})", clip(error.lines().next().unwrap_or_default(), 200))
        }
        StepState::Skipped { reason } => line += &format!(" ({reason})"),
        StepState::Cancelled { by, .. } => line += &format!(" (by {by})"),
        _ => {}
    }
    if let Some(run) = nested {
        line += &format!(" (team run {}: {})", run.id, run.team_verdict());
    }
    line
}

/// `text` on one line, each run of whitespace a single space.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` cut to at most `max` characters, ending with an ellipsis if it was longer.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::CheckResult;
    use iroh::SecretKey;
    use std::collections::BTreeMap;

    fn task_evidence(key: &SecretKey, output: &str, passed: bool) -> Evidence {
        let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 1);
        e.attempts = 1;
        e.checks.push(CheckResult {
            name: "test".into(),
            command: "cargo test".into(),
            exit_code: Some(if passed { 0 } else { 101 }),
            passed,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1500,
            output: if passed { "ok" } else { "boom" }.into(),
            cost: None,
        });
        e.sign(output, key)
    }

    fn done(output: &str, evidence: Option<Evidence>, verified: bool) -> StepState {
        StepState::Done {
            peer: "worker".into(),
            output: output.into(),
            evidence,
            verified,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    #[test]
    fn claims_are_proven_only_by_verified_runtime_evidence() {
        let text = "claim: C-1 the parser handles empty input\n\
                    claim: C-2 the docs describe it\n\
                    claim: C-3 nobody signs it off\n\
                    impl @worker:repo verify=test attempts=2 claims=C-1 Fix the parser\n\
                    docs after impl @worker claims=C-2 Write the docs\n\
                    signoff after impl approve @me claims=C-3 Review the change";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let mut states = BTreeMap::new();
        states.insert(
            "impl".to_owned(),
            done("fixed", Some(task_evidence(&key, "fixed", true)), true),
        );
        // A model-only result proves nothing.
        states.insert("docs".to_owned(), done("written", None, false));
        states.insert(
            "signoff".to_owned(),
            StepState::failed(Some("you".into()), "Rejected by boss".into()),
        );
        let run = RunRecord::new("boss", &key.public().to_string(), text, &plan, &states, 0);
        let verdicts: Vec<Verdict> = run.claim_results().iter().map(|r| r.verdict).collect();
        assert_eq!(
            verdicts,
            vec![Verdict::Proven, Verdict::Unverified, Verdict::Failed]
        );
        assert!(!run.passed());
        assert!(run.verdict_line().starts_with("FAIL: 1/3 claims proven"));

        // Failing checks or an unverified signature don't prove a claim either.
        states.insert(
            "impl".to_owned(),
            done("fixed", Some(task_evidence(&key, "fixed", false)), true),
        );
        let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
        assert_eq!(run.claim_results()[0].verdict, Verdict::Unverified);
        states.insert(
            "impl".to_owned(),
            done("fixed", Some(task_evidence(&key, "fixed", true)), false),
        );
        let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
        assert_eq!(run.claim_results()[0].verdict, Verdict::Unverified);
    }

    /// Issue #4569: a step its own answer failed fails its run, though the run's claims are
    /// proven by its other steps.
    #[test]
    fn a_step_its_answer_failed_fails_a_run_whose_claims_are_proven() {
        let text = "claim: C-1 the parser handles empty input\n\
                    impl @worker:repo verify=test attempts=2 claims=C-1 Fix the parser\n\
                    sync after impl @worker expect=*synced* Sync the calendars";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let run = |sync: StepState| {
            let proven = done("fixed", Some(task_evidence(&key, "fixed", true)), true);
            let states = BTreeMap::from([("impl".to_owned(), proven), ("sync".to_owned(), sync)]);
            RunRecord::new("boss", "x", text, &plan, &states, 0)
        };
        let failed = || StepState::failed(Some("worker".into()), "Not done: no access".into());
        let judged = run(failed().judged_on(Some("NOT DONE: no access".into())));
        assert_eq!(judged.claim_results()[0].verdict, Verdict::Proven);
        assert!(!judged.passed());
        let verdict = judged.verdict_line();
        assert!(verdict.starts_with("FAIL: 1/1 claims proven"), "{verdict}");

        // One that failed for another reason leaves it to the claims, as before.
        assert!(run(failed()).passed());
    }

    /// Issue #4569: a step its own answer failed in a team's run, or in that of a team under it,
    /// fails the run of the team step too, though other steps prove every claim.
    #[test]
    fn a_teams_step_its_answer_failed_fails_the_run_that_asked_the_team() {
        let key = SecretKey::generate();
        let record = |text: &str, states: BTreeMap<String, StepState>| {
            RunRecord::new("boss", "x", text, &Plan::parse(text).unwrap(), &states, 0)
        };
        let team_failed = |team: RunRecord| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 3);
            e.team = Some(Box::new(team));
            StepState::Failed {
                peer: Some("worker".into()),
                error: "the team didn't finish".into(),
                evidence: Some(e.sign("the team didn't finish", &key)),
                verified: true,
                model: None,
                note: None,
                machine_stop: None,
                judged: None,
            }
        };
        let run = |judged: Option<&str>, levels: usize| {
            let mut sync = StepState::failed(Some("worker".into()), "Not done: no access".into())
                .judged_on(judged.map(Into::into));
            // As a lead sends its record.
            sync.without_judged();
            let mut team = record(
                "sync @worker:repo Sync the calendars",
                BTreeMap::from([("sync".to_owned(), sync)]),
            );
            for _ in 1..levels {
                team = record(
                    "lead team @worker:repo Sync the calendars",
                    BTreeMap::from([("lead".to_owned(), team_failed(team))]),
                );
            }
            let proven = done("fixed", Some(task_evidence(&key, "fixed", true)), true);
            record(
                "claim: C-1 the parser handles empty input\n\
                 impl @worker:repo verify=test claims=C-1 Fix the parser\n\
                 lead team @worker:repo Sync the calendars",
                BTreeMap::from([
                    ("impl".to_owned(), proven),
                    ("lead".to_owned(), team_failed(team)),
                ]),
            )
        };
        for levels in [1, 2] {
            let judged = run(Some("NOT DONE: no access"), levels);
            assert_eq!(judged.claim_results()[0].verdict, Verdict::Proven);
            assert!(!judged.summary().passed, "{levels}");

            // One that failed for another reason leaves it to the claims, as before.
            assert!(run(None, levels).summary().passed, "{levels}");
        }
    }

    /// Issue #4569: a run without claims doesn't pass by its merged pull request's checks when
    /// the answer of another step failed that step.
    #[test]
    fn a_step_its_answer_failed_fails_a_run_whose_pull_request_merged() {
        use crate::pulls::{MergedPullRequest, PullRequestCheck};
        let text = "impl @worker:repo Fix the parser\n\
                    ship after impl pr @worker:repo Fix the parser\n\
                    sync @worker expect=*synced* Sync the calendars";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let run = |sync: StepState| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 2);
            e.pull_request = Some(MergedPullRequest {
                number: 7,
                head: "abc1234".into(),
                checks: vec![PullRequestCheck {
                    name: "CI / test".into(),
                    required: true,
                    result: "SUCCESS".into(),
                    millis: None,
                }],
            });
            let states = BTreeMap::from([
                ("impl".to_owned(), done("fixed", None, false)),
                (
                    "ship".to_owned(),
                    done("merged", Some(e.sign("merged", &key)), true),
                ),
                ("sync".to_owned(), sync),
            ]);
            RunRecord::new("boss", "x", text, &plan, &states, 0)
        };
        let failed = || StepState::failed(Some("worker".into()), "Not done: no access".into());
        let judged = run(failed().judged_on(Some("NOT DONE: no access".into())));
        let summary = judged.summary();
        assert!(!summary.passed && !summary.pull_request_checks_passed);
        let verdict = judged.verdict_line();
        assert!(
            verdict.starts_with("NO CLAIMS: 2/3 steps done"),
            "{verdict}"
        );

        // One that failed for another reason leaves it to the pull request, as before.
        assert!(run(failed()).summary().pull_request_checks_passed);
    }

    /// Issue #2884: a step whose checks its change didn't affect proves its claim by the signed
    /// record that says so, as by checks that passed; a record with neither checks nor such
    /// checks proves nothing.
    #[test]
    fn a_step_whose_checks_its_change_didnt_affect_proves_its_claim() {
        let text = "claim: C-1 the docs describe it\n\
                    docs @worker:repo verify=clippy claims=C-1 Write the docs";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let record = |skipped: bool| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 1);
            e.attempts = 1;
            if skipped {
                e.not_affected = vec![crate::evidence::NotAffected {
                    name: "clippy".into(),
                    why: "Markdown only".into(),
                }];
            }
            e.sign("written", &key)
        };
        let verdict = |skipped: bool| {
            let states = BTreeMap::from([(
                "docs".to_owned(),
                done("written", Some(record(skipped)), true),
            )]);
            let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
            run.claim_results()[0].verdict
        };
        assert_eq!(verdict(true), Verdict::Proven);
        assert_eq!(verdict(false), Verdict::Unverified);
    }

    /// Issue #1049: a step that left a check to its pull request's CI proves its claim only
    /// once its own checks pass and its folder's pull request step signed that the merged
    /// head's CI passed: pending while that step runs, unverified when it gave no such proof.
    #[test]
    fn a_step_that_left_checks_to_ci_proves_its_claim_by_the_pull_requests_ci() {
        use crate::pulls::{MergedPullRequest, PullRequestCheck};
        let text = "claim: C-1 the parser handles empty input\n\
                    impl @worker:repo verify=fmt,claims claims=C-1 Fix the parser\n\
                    ship after impl pr @worker:repo Fix the parser";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let mut base = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 1);
        base.left_to_ci = vec!["claims".into()];
        let work = |passed| {
            let mut e = base.clone();
            e.checks = task_evidence(&key, "fixed", passed).checks;
            e.sign("fixed", &key)
        };
        let pull = |result: &str| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 2);
            e.pull_request = Some(MergedPullRequest {
                number: 7,
                head: "abc".into(),
                checks: vec![PullRequestCheck {
                    name: "CI / test".into(),
                    required: true,
                    result: result.into(),
                    millis: None,
                }],
            });
            done("merged", Some(e.sign("merged", &key)), true)
        };
        let verdict = |work: StepState, ship: StepState| {
            let states = BTreeMap::from([("impl".to_owned(), work), ("ship".to_owned(), ship)]);
            RunRecord::new("boss", "x", text, &plan, &states, 0).claim_results()[0].verdict
        };
        let running = || StepState::Running {
            peer: "worker".into(),
            progress: None,
        };
        let worked = || done("fixed", Some(work(true)), true);
        assert_eq!(verdict(worked(), StepState::Waiting), Verdict::Pending);
        assert_eq!(verdict(worked(), running()), Verdict::Pending);
        assert_eq!(verdict(worked(), pull("SUCCESS")), Verdict::Proven);
        assert_eq!(verdict(worked(), pull("FAILURE")), Verdict::Unverified);
        assert_eq!(
            verdict(worked(), done("merged", None, false)),
            Verdict::Unverified
        );
        let failing = done("fixed", Some(work(false)), true);
        assert_eq!(verdict(failing, pull("SUCCESS")), Verdict::Unverified);
    }

    /// #2853: a review step whose `test` fails on its worker without the change too, with a
    /// pull request step of its folder, as plan 2470 had them.
    struct Deferred {
        key: SecretKey,
        text: &'static str,
        plan: Plan,
    }

    impl Deferred {
        fn new() -> Self {
            let text = "claim: C-1 the board shows labels\n\
                        claim: C-2 the docs say so\n\
                        review @belton-devbox:repo verify=fmt,test claims=C-1,C-2 Review it\n\
                        ship after review pr @belton-devbox:repo Ship it";
            Self {
                key: SecretKey::generate(),
                text,
                plan: Plan::parse(text).unwrap(),
            }
        }

        /// The review step, done, with `fmt` passed and `test` failed (without the change
        /// too, if `anyway`).
        fn review(&self, anyway: bool) -> StepState {
            let mut e = Evidence::new(
                EvidenceKind::Task,
                "belton-devbox",
                self.key.public(),
                self.key.public(),
                1,
            );
            e.attempts = 1;
            let check = |name: &str, passed: bool| CheckResult {
                name: name.into(),
                command: format!("cargo {name}"),
                exit_code: Some(if passed { 0 } else { 101 }),
                passed,
                fails_without_change: !passed && anyway,
                timed_out_to_ci: false,
                toolchain: None,
                millis: 1000,
                output: "boom".into(),
                cost: None,
            };
            e.checks = vec![check("fmt", true), check("test", false)];
            StepState::Done {
                peer: "belton-devbox".into(),
                output: "reviewed".into(),
                evidence: Some(e.sign("reviewed", &self.key)),
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        }

        /// The pull request step, done, having signed the merged head's CI `result`.
        fn shipped(&self, result: &str) -> StepState {
            use crate::pulls::{MergedPullRequest, PullRequestCheck};
            let mut e = Evidence::new(
                EvidenceKind::Task,
                "belton-devbox",
                self.key.public(),
                self.key.public(),
                2,
            );
            e.pull_request = Some(MergedPullRequest {
                number: 2836,
                head: "e8bf51e8".into(),
                checks: vec![PullRequestCheck {
                    name: "CI / test".into(),
                    required: true,
                    result: result.into(),
                    millis: None,
                }],
            });
            let output = format!("the pull request's CI decided: `test`: {result}");
            StepState::Done {
                peer: "belton-devbox".into(),
                evidence: Some(e.sign(&output, &self.key)),
                output,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        }

        fn run(&self, review: StepState, ship: StepState) -> RunRecord {
            let states = BTreeMap::from([("review".to_owned(), review), ("ship".to_owned(), ship)]);
            let mut run = RunRecord::new("boss", "x", self.text, &self.plan, &states, 0);
            run.peer_ids
                .insert("belton-devbox".into(), self.key.public().to_string());
            run
        }
    }

    fn verdicts(run: &RunRecord) -> Vec<Verdict> {
        run.claim_results().iter().map(|r| r.verdict).collect()
    }

    /// Issue #3833: a first push whose `changed` timed out leaves every claim whose work runs
    /// tests to its pull request's CI, whatever the work's own check is called: pending while
    /// the step runs, unverified when its pull request closes unmerged or merges without that
    /// CI passing. Work whose checks run no tests keeps its proof, as does work whose pull
    /// request opened without a timeout.
    #[test]
    fn a_first_push_timeout_leaves_the_claims_of_tested_work_to_the_pull_requests_ci() {
        use crate::pulls::{MergedPullRequest, PullRequestCheck};
        let text = "claim: C-1 the parser handles empty input\n\
                    claim: C-2 the code is formatted\n\
                    work @worker:repo verify=test claims=C-1 Fix the parser\n\
                    style after work @worker:repo apply=work verify=fmt claims=C-2 Format it\n\
                    review after style @worker:repo apply=style verify=changed Review it\n\
                    ship after review pr @worker:repo Ship it";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let signed = |name: &str, command: &str| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 1);
            let mut check = task_evidence(&key, "", true).checks.remove(0);
            (check.name, check.command) = (name.into(), command.into());
            e.checks.push(check);
            done("done", Some(e.sign("done", &key)), true)
        };
        let shipped = |ci: Option<&str>| {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 2);
            let mut check = task_evidence(&key, "", false).checks.remove(0);
            (check.name, check.command) = ("changed".into(), "built-in changed".into());
            (check.exit_code, check.timed_out_to_ci) = (None, true);
            e.checks.push(check);
            e.pull_request = ci.map(|result| MergedPullRequest {
                number: 7,
                head: "abc".into(),
                checks: vec![PullRequestCheck {
                    name: "CI / test".into(),
                    required: true,
                    result: result.into(),
                    millis: None,
                }],
            });
            e.sign("ended", &key)
        };
        let running = |warning: Option<&str>| StepState::Running {
            peer: "worker".into(),
            progress: Some(crate::protocol::Progress {
                opening_warning: warning.map(Into::into),
                ..crate::protocol::Progress::new(
                    crate::protocol::Phase::PullRequest,
                    "waiting for CI",
                )
            }),
        };
        let closed = StepState::Failed {
            peer: Some("worker".into()),
            error: "Pull request #7 was closed without being merged".into(),
            machine_stop: None,
            judged: None,
            evidence: Some(shipped(None)),
            verified: true,
            model: None,
            note: None,
        };
        let warning = "`changed` timed out on this worker; CI decides.";
        for (ship, tested) in [
            (running(None), Verdict::Proven),
            (running(Some(warning)), Verdict::Pending),
            (closed, Verdict::Unverified),
            (
                done("merged", Some(shipped(Some("FAILURE"))), true),
                Verdict::Unverified,
            ),
            (
                done("merged", Some(shipped(Some("SUCCESS"))), true),
                Verdict::Proven,
            ),
        ] {
            let shown = format!("{ship:?}");
            let states = BTreeMap::from([
                ("work".to_owned(), signed("test", "cargo test")),
                ("style".to_owned(), signed("fmt", "cargo fmt --check")),
                ("review".to_owned(), signed("changed", "built-in changed")),
                ("ship".to_owned(), ship),
            ]);
            let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
            assert_eq!(verdicts(&run), [tested, Verdict::Proven], "{shown}");
        }
    }

    #[test]
    fn a_check_that_fails_without_the_change_is_proven_by_the_merged_heads_passing_ci() {
        let d = Deferred::new();
        let run = d.run(d.review(true), d.shipped("SUCCESS"));
        assert_eq!(verdicts(&run), vec![Verdict::Proven; 2]);
        // The tracker's finish closes a run's own issue when the run passed.
        assert!(run.passed());
        assert_eq!(
            run.verdict_line(),
            "PASS: 2/2 claims proven, 2/2 steps done"
        );
        let report = run.render_markdown();
        assert!(
            report.contains(
                "- `test` failed on belton-devbox without the change too; the merged head's CI \
                 passed (PR #2836)\n"
            ),
            "{report}"
        );
    }

    #[test]
    fn a_check_that_fails_without_the_change_is_pending_or_unverified_without_passing_ci() {
        let d = Deferred::new();
        let line = |run: &RunRecord, decided: &str| {
            let report = run.render_markdown();
            let line =
                format!("- `test` failed on belton-devbox without the change too; {decided}");
            assert!(report.contains(&line), "{report}");
        };
        let failed = d.run(d.review(true), d.shipped("FAILURE"));
        assert_eq!(verdicts(&failed), vec![Verdict::Unverified; 2]);
        assert!(!failed.passed());
        line(
            &failed,
            "the merged head's CI didn't pass (PR #2836), so it stays unverified\n",
        );

        let running = StepState::Running {
            peer: "belton-devbox".into(),
            progress: None,
        };
        let pending = d.run(d.review(true), running);
        assert_eq!(verdicts(&pending), vec![Verdict::Pending; 2]);
        assert!(!pending.passed());
        line(
            &pending,
            "the pull request's CI decides once its pull request step ends\n",
        );
        let waiting = d.run(d.review(true), StepState::Waiting);
        assert_eq!(verdicts(&waiting), vec![Verdict::Pending; 2]);

        // CI's result only in the pull request step's output text proves nothing.
        let mut unsigned = d.shipped("SUCCESS");
        if let StepState::Done { evidence, .. } = &mut unsigned {
            *evidence = None;
        }
        let unsigned = d.run(d.review(true), unsigned);
        assert_eq!(verdicts(&unsigned), vec![Verdict::Unverified; 2]);
        line(
            &unsigned,
            "no pull request step signed its merged head's CI, so it stays unverified\n",
        );
    }

    #[test]
    fn a_check_that_fails_only_with_the_change_stays_unverified_whatever_ci_says() {
        let d = Deferred::new();
        for result in ["SUCCESS", "FAILURE"] {
            let run = d.run(d.review(false), d.shipped(result));
            assert_eq!(verdicts(&run), vec![Verdict::Unverified; 2], "{result}");
            assert!(!run.passed());
            assert!(!run.render_markdown().contains("without the change too"));
        }
    }

    /// #2853: in a folder's `work1 -> ship1 -> work2 -> ship2`, only `ship2`'s CI decides for
    /// `work2`'s deferred check: `ship1`'s passing CI never tested that work.
    #[test]
    fn a_deferred_check_is_decided_only_by_the_pull_request_that_ships_its_work() {
        let text = "claim: C-1 the first part works\n\
                    claim: C-2 the second part works\n\
                    work1 @belton-devbox:repo verify=fmt,test claims=C-1 Do one\n\
                    ship1 after work1 pr @belton-devbox:repo Ship one\n\
                    work2 after ship1 @belton-devbox:repo verify=fmt,test claims=C-2 Do two\n\
                    ship2 after work2 pr @belton-devbox:repo Ship two";
        let d = Deferred {
            key: SecretKey::generate(),
            text,
            plan: Plan::parse(text).unwrap(),
        };
        let run = |ship2: StepState| {
            let states = BTreeMap::from([
                ("work1".to_owned(), d.review(true)),
                ("ship1".to_owned(), d.shipped("SUCCESS")),
                ("work2".to_owned(), d.review(true)),
                ("ship2".to_owned(), ship2),
            ]);
            let mut run = RunRecord::new("boss", "x", text, &d.plan, &states, 0);
            run.peer_ids
                .insert("belton-devbox".into(), d.key.public().to_string());
            run
        };
        let running = run(StepState::Running {
            peer: "belton-devbox".into(),
            progress: None,
        });
        assert_eq!(verdicts(&running), vec![Verdict::Proven, Verdict::Pending]);
        assert!(!running.passed());
        let failed = run(d.shipped("FAILURE"));
        assert_eq!(
            verdicts(&failed),
            vec![Verdict::Proven, Verdict::Unverified]
        );
        assert!(!failed.passed());
        assert!(failed.render_markdown().contains(
            "- `test` failed on belton-devbox without the change too; the merged head's CI \
                 didn't pass (PR #2836), so it stays unverified\n"
        ));
        assert!(run(d.shipped("SUCCESS")).passed());
    }

    /// #1894: on Azure Repos a merged pull request's checks are its Azure Pipelines builds, so
    /// the run report calls them CI checks, as it does a merged GitHub pull request's.
    #[test]
    fn the_run_report_lists_a_merged_pull_requests_ci_checks_on_any_host() {
        use crate::pulls::{MergedPullRequest, PullRequestCheck};
        let text = "impl @worker:repo Fix the parser\n\
                    ship after impl pr @worker:repo Fix the parser";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        // A GitHub check run, and an Azure Pipelines build of a blocking build validation.
        for name in ["CI / test", "Build (CI)"] {
            let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 2);
            e.pull_request = Some(MergedPullRequest {
                number: 7,
                head: "abc1234".into(),
                checks: vec![PullRequestCheck {
                    name: name.into(),
                    required: true,
                    result: "SUCCESS".into(),
                    millis: None,
                }],
            });
            let states = BTreeMap::from([
                (
                    "impl".to_owned(),
                    done("fixed", Some(task_evidence(&key, "fixed", true)), true),
                ),
                (
                    "ship".to_owned(),
                    done("merged", Some(e.sign("merged", &key)), true),
                ),
            ]);
            let report = RunRecord::new("boss", "x", text, &plan, &states, 0).render_markdown();
            assert!(
                report.contains(
                    "No claims; CI checks are recorded with the pull request step below.\n"
                ),
                "{report}"
            );
            assert!(
                report.contains(&format!(
                    "- CI checks for pull request #7 merged at `abc1234`:\n  - `{name}` \
                     (required): SUCCESS\n"
                )),
                "{report}"
            );
            assert!(!report.contains("GitHub checks"), "{report}");
        }
    }

    #[test]
    fn the_run_report_and_the_card_warn_about_a_check_that_fails_without_the_change_alike() {
        let text = "impl @worker verify=fmt,claims,clippy Fix it";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let check = |name: &str, passed: bool, fails_without_change: bool| CheckResult {
            name: name.into(),
            command: format!("run {name}"),
            exit_code: Some(if passed { 0 } else { 1 }),
            passed,
            fails_without_change,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1_230_300,
            output: "boom".into(),
            cost: None,
        };
        let mut e = Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 1);
        e.attempts = 1;
        e.checks = vec![
            check("fmt", true, false),
            check("claims", false, true),
            check("clippy", false, false),
        ];
        let why = "it fails on this worker without the change too, so the pull request's CI \
                   decides";
        // The card shows the step's result, which ends with the worker's summary.
        let card = format!("Fixed.\n\n---\n{}", e.summary_deferring(true));
        assert!(
            card.contains("- ✅ `fmt`: passed (exit 0, 1230.3s)\n"),
            "{card}"
        );
        assert!(
            card.contains(&format!("- ⚠️ `claims`: failed (exit 1, 1230.3s); {why}\n")),
            "{card}"
        );
        assert!(
            card.contains("- ❌ `clippy`: FAILED (exit 1, 1230.3s)\n"),
            "{card}"
        );

        let mut states = BTreeMap::new();
        let signed = e.clone().sign(&card, &key);
        states.insert("impl".to_owned(), done(&card, Some(signed), true));
        let report = RunRecord::new("boss", "x", text, &plan, &states, 0).render_markdown();
        assert!(
            report.contains("  - ✅ `fmt` (`run fmt`): exit 0 in 1230.3s\n"),
            "{report}"
        );
        assert!(
            report.contains(&format!(
                "  - ⚠️ `claims` (`run claims`): exit 1 in 1230.3s; {why}\n"
            )),
            "{report}"
        );
        assert!(
            report.contains("  - ❌ `clippy` (`run clippy`): exit 1 in 1230.3s\n"),
            "{report}"
        );

        // A failed step's check blocked it: no CI decided, on the card or in the report.
        let card = e.summary_deferring(false);
        let signed = e.sign(&card, &key);
        states.insert(
            "impl".to_owned(),
            StepState::Failed {
                peer: Some("worker".into()),
                error: card.clone(),
                evidence: Some(signed),
                verified: true,
                model: None,
                note: None,
                machine_stop: None,
                judged: None,
            },
        );
        let report = RunRecord::new("boss", "x", text, &plan, &states, 0).render_markdown();
        let alone = "; it fails on this worker without the change too\n";
        assert!(
            card.contains(&format!("(exit 1, 1230.3s){alone}")),
            "{card}"
        );
        assert!(
            report.contains(&format!("exit 1 in 1230.3s{alone}")),
            "{report}"
        );
        assert!(!report.contains("CI decides"), "{report}");
    }

    #[test]
    fn runs_are_saved_listed_reported_and_reverified() {
        let text = "claim: C-1 tests pass\nimpl @worker verify=test claims=C-1 Fix it";
        let plan = Plan::parse(text).unwrap();
        let key = SecretKey::generate();
        let mut states = BTreeMap::new();
        states.insert(
            "impl".to_owned(),
            done("fixed", Some(task_evidence(&key, "fixed", true)), true),
        );
        let mut run = RunRecord::new("boss", &key.public().to_string(), text, &plan, &states, 0);
        run.peer_ids
            .insert("worker".into(), key.public().to_string());
        assert!(run.passed());
        let dir = tempfile::tempdir().unwrap();
        let report = run.save(dir.path()).unwrap();
        let md = std::fs::read_to_string(&report).unwrap();
        assert!(md.contains("PASS: 1/1 claims proven"), "{md}");
        assert!(
            md.contains("| C-1 | tests pass | ✅ proven | impl |"),
            "{md}"
        );
        assert!(md.contains("signature ✓ verified"));
        assert!(
            md.contains("✅ `test` (`cargo test`): exit 0 in 1.5s"),
            "{md}"
        );

        let listed = RunRecord::list(dir.path()).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].passed && listed[0].id == run.id);
        let loaded = RunRecord::load(dir.path(), &run.id).unwrap();
        assert_eq!(loaded, run);
        let checks = loaded.verify(Some(&dir.path().join(&run.id)));
        assert!(checks[0].1.is_ok(), "{checks:?}");

        // Someone edits the stored result: re-verification catches it.
        let mut tampered = loaded.clone();
        if let StepState::Done { output, .. } = &mut tampered.steps[0].state {
            *output = "fixed (trust me)".into();
        }
        assert!(tampered.verify(None)[0].1.is_err());

        // A boss can't vouch with evidence that isn't the step's: a key it made up
        // signing as "worker", evidence requested by someone else, or old evidence.
        let forger = SecretKey::generate();
        let mut forged = loaded.clone();
        if let StepState::Done { evidence, .. } = &mut forged.steps[0].state {
            *evidence = Some(task_evidence(&forger, "fixed", true));
        }
        forged.boss_id = forger.public().to_string();
        let err = forged.verify(None)[0].1.as_ref().unwrap_err().to_string();
        assert!(err.contains("but worker is"), "{err}");
        let (rechecked, _) = forged.reverified(None);
        assert!(forged.passed(), "the stored flags claim a pass");
        assert!(!rechecked.passed(), "re-verification decides the verdict");

        let mut foreign = loaded.clone();
        foreign.boss_id = forger.public().to_string();
        let err = foreign.verify(None)[0].1.as_ref().unwrap_err().to_string();
        assert!(err.contains("not by this run's boss"), "{err}");
        let mut later = loaded.clone();
        later.started_unix = later.finished_unix + 3_600;
        later.finished_unix += 3_600;
        let err = later.verify(None)[0].1.as_ref().unwrap_err().to_string();
        assert!(err.contains("outside this run"), "{err}");
    }

    #[test]
    fn a_runs_graph_gives_each_step_its_kind_links_model_checks_and_status() {
        let text = "model: gpt-5.1\n\
                    impl @worker:app model=claude-sonnet-5.5 verify=test Fix it\n\
                    review after impl #qa:app apply=impl verify=test Check it\n\
                    lead after impl team @alice Hand it down\n\
                    ok after review approve @me Sign it off\n\
                    ship after ok pr @worker:app Open it\n\
                    late after ship @worker Write it up";
        let plan = Plan::parse(text).unwrap();
        let mut states = BTreeMap::new();
        states.insert("impl".to_owned(), done("fixed", None, false));
        states.insert(
            "review".to_owned(),
            StepState::Running {
                peer: "qa1".into(),
                progress: Some(crate::protocol::Progress {
                    text: "running the tests".into(),
                    ..Default::default()
                }),
            },
        );
        states.insert(
            "lead".to_owned(),
            StepState::WaitingForPeer {
                progress: crate::protocol::Progress {
                    phase: crate::protocol::Phase::PeerPaused,
                    text: "alice is paused".into(),
                    ..Default::default()
                },
            },
        );
        states.insert(
            "ship".to_owned(),
            StepState::failed(Some("worker".into()), "boom".into()),
        );
        states.insert(
            "late".to_owned(),
            StepState::Skipped {
                reason: "ship failed".into(),
            },
        );
        let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
        let graph = run.graph();
        let shape: Vec<String> = graph
            .iter()
            .map(|g| {
                format!(
                    "{} {} {} after={} apply={}",
                    g.id,
                    g.kind,
                    g.status,
                    g.after.join(","),
                    if g.apply.is_empty() {
                        "-".to_owned()
                    } else {
                        g.apply.join(",")
                    },
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                "impl model done after= apply=-",
                "review squad running after=impl apply=impl",
                "lead team paused after=impl apply=-",
                "ok approval waiting after=review apply=-",
                "ship pr failed after=ok apply=-",
                "late model skipped after=ship apply=-",
            ]
        );
        assert_eq!(graph[0].target, "@worker:app");
        assert_eq!(graph[0].model.as_deref(), Some("claude-sonnet-5.5"));
        assert_eq!(graph[0].checks, ["test"]);
        assert_eq!(graph[1].activity.as_deref(), Some("running the tests"));
        assert_eq!(graph[2].activity.as_deref(), Some("alice is paused"));
        let json = serde_json::to_value(&graph[1]).unwrap();
        assert_eq!(json["kind"], "squad");
        assert_eq!(json["apply"], "impl");
        assert_eq!(json["checks"], serde_json::json!(["test"]));
    }

    /// Issue #2620: the page's graph gives each step its status in the closed set, which
    /// tells a step its timeout stopped and one whose peer went away apart from one that
    /// failed, and a paused step apart from a skipped one; a run's summary rolls its steps up
    /// worst first, in words.
    #[test]
    fn a_runs_graph_and_summary_use_the_closed_set_of_statuses() {
        let text = "a @w Do a\nb @w Do b\nc @w Do c\nd @w Do d\ne @w Do e\nf after e @w Do f";
        let plan = Plan::parse(text).unwrap();
        let timed_out = crate::plan::TimedOut {
            timeout: 600,
            ran: None,
            waited: None,
        };
        let mut states = BTreeMap::new();
        states.insert("a".to_owned(), done("fine", None, false));
        states.insert(
            "b".to_owned(),
            StepState::failed(Some("w".into()), timed_out.to_string()),
        );
        let mut gone = StepState::failed(Some("w".into()), "w is not connected".into());
        if let StepState::Failed { machine_stop, .. } = &mut gone {
            *machine_stop = Some("w is not connected".into());
        }
        states.insert("c".to_owned(), gone);
        states.insert(
            "d".to_owned(),
            StepState::WaitingForPeer {
                progress: crate::protocol::Progress::new(
                    crate::protocol::Phase::PeerPaused,
                    "w is paused",
                ),
            },
        );
        states.insert("e".to_owned(), StepState::failed(None, "boom".into()));
        states.insert(
            "f".to_owned(),
            StepState::Skipped {
                reason: "e failed".into(),
            },
        );
        let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
        let shown: Vec<String> = run
            .graph()
            .iter()
            .map(|g| format!("{} {} {}", g.id, g.status, g.state.key()))
            .collect();
        assert_eq!(
            shown,
            [
                "a done done",
                "b failed timed_out",
                "c failed lost_contact",
                "d paused paused",
                "e failed failed",
                "f skipped skipped",
            ]
        );
        let summary = serde_json::to_value(run.summary()).unwrap();
        assert_eq!(summary["state"]["worst"], "failed");
        assert_eq!(
            summary["state"]["text"],
            "1 failed · 1 timed out · 1 lost contact · 1 paused · 1 skipped · 1 done"
        );
    }

    /// Issue #4013: a step waiting for the member that holds its branch waits in the page's graph
    /// and in the run's summary, also once its progress was saved and read again; it isn't paused.
    #[test]
    fn a_step_waiting_for_its_branchs_member_waits_in_its_runs_graph_and_isnt_paused() {
        let text = "ship @w Do it";
        let plan = Plan::parse(text).unwrap();
        let shown = |waiting: serde_json::Value| {
            let progress = serde_json::json!({
                "phase": "peer_paused", "text": "waiting for w", "waiting": waiting,
            });
            let progress = serde_json::from_value(progress).unwrap();
            let states =
                BTreeMap::from([("ship".to_owned(), StepState::WaitingForPeer { progress })]);
            let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
            let summary = serde_json::to_value(run.summary()).unwrap();
            format!("{}, {}", run.graph()[0].status, summary["state"]["worst"])
        };
        assert_eq!(shown("holder".into()), "waiting, \"waiting\"");
        assert_eq!(shown(serde_json::Value::Null), "paused, \"paused\"");
    }

    /// Issue #2309: the page's graph of a run gives a fan-in step every step whose work it
    /// applies, in order, as a list (one step's stays its name), and the run's report says it
    /// started from the first one's commit with the others' work merged onto it.
    #[test]
    fn a_runs_graph_and_report_give_every_step_a_fan_in_applies() {
        let text = "core @worker:app Write the core\n\
                    tests @worker:app Write the tests\n\
                    docs @worker:app Write the docs\n\
                    join after core,tests,docs @worker:app apply=core,tests,docs Join them\n\
                    review after join @worker:app apply=join Review it";
        let plan = Plan::parse(text).unwrap();
        let states = BTreeMap::new();
        let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
        let graph = run.graph();
        let json = |id: &str| {
            let step = graph.iter().find(|g| g.id == id).unwrap();
            serde_json::to_value(step).unwrap()
        };
        assert_eq!(
            json("join")["apply"],
            serde_json::json!(["core", "tests", "docs"])
        );
        assert_eq!(json("review")["apply"], "join");
        assert_eq!(json("core").get("apply"), None);
        let report = run.render_markdown();
        assert!(
            report.contains(
                "- Applied the commit of step core, with the work of steps tests and docs merged \
                 onto it\n"
            ),
            "{report}"
        );
        assert!(
            report.contains("- Applied the commit of step join\n"),
            "{report}"
        );
    }

    #[test]
    fn a_workiq_steps_report_says_work_iq_answered_it_and_why_it_has_no_evidence() {
        let text = "ask @workiq agent=sales:1 What changed?\n\
                    notes after ask @worker Write the notes";
        let plan = Plan::parse(text).unwrap();
        let mut states = BTreeMap::new();
        let answer = StepState::Done {
            peer: "workiq:sales:1".into(),
            output: "The launch moved to May.".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        states.insert("ask".to_owned(), answer);
        states.insert("notes".to_owned(), done("written", None, false));
        let run = RunRecord::new("boss", "x", text, &plan, &states, 0);
        let md = run.render_markdown();
        assert!(
            md.contains("\n### ask (Work IQ) on workiq:sales:1: done\n"),
            "{md}"
        );
        assert!(
            md.contains(
                "\n- No evidence: an answer from Microsoft 365 Copilot is context, never proof\n"
            ),
            "{md}"
        );
        // Neither its plan's default provider's, nor put down to a peer's older version.
        let ask = md.split("### ask").nth(1).unwrap();
        let ask = ask.split("### notes").next().unwrap();
        assert!(
            !ask.contains("copilot →") && !ask.contains("older version"),
            "{ask}"
        );
        // A peer's step without evidence reads as before.
        assert!(
            md.contains("\n### notes (copilot → @worker) on worker: done\n"),
            "{md}"
        );
        assert!(
            md.contains("\n- No evidence (the peer runs an older version)\n"),
            "{md}"
        );
    }

    #[test]
    fn tasks_on_their_own_keep_what_proves_them_as_one_step_runs() {
        use crate::agent::Delivered;
        use crate::llm::{LlmTask, Provider};
        let key = SecretKey::generate();
        let task = LlmTask::new(Provider::Copilot, "Fix the\nparser")
            .in_share("app")
            .with_checks(vec!["test".into()], Some(2));
        let delivered = Delivered {
            ok: true,
            output: "fixed".into(),
            evidence: Some(task_evidence(&key, "fixed", true)),
            patch: None,
            verified: true,
            refused: false,
            stopped: None,
            model: Some("claude-sonnet-5.5".into()),
            usage: None,
            round: None,
            model_refused: None,
            quota_refused: false,
            timing: Vec::new(),
            answer: None,
        };
        assert!(RunRecord::worth_keeping(&task, &delivered));
        let mut run = RunRecord::for_task(
            "boss",
            &key.public().to_string(),
            "worker",
            &task,
            delivered,
            0,
        );
        run.peer_ids
            .insert("worker".into(), key.public().to_string());
        assert!(run.passed(), "{}", run.verdict_line());
        // The record and its report name the model that did the work.
        assert!(
            matches!(&run.steps[0].state, StepState::Done { model: Some(m), .. } if m == "claude-sonnet-5.5")
        );
        assert!(
            run.render_markdown()
                .contains("- Model: `claude-sonnet-5.5`"),
            "{}",
            run.render_markdown()
        );
        assert_eq!(run.title(), "test passes after: Fix the parser");
        assert_eq!(run.summary().title, run.title());
        assert_eq!(
            run.plan_text,
            "claim: T-1 test passes after: Fix the parser\n\
             task @worker:app using copilot verify=test claims=T-1 attempts=2 Fix the parser"
        );
        assert!(run.verify(None)[0].1.is_ok());
        // Only keys that signed something are signers, by their allowlist name.
        run.peer_ids
            .insert("idle".into(), SecretKey::generate().public().to_string());
        assert_eq!(
            run.signers(),
            [("worker".to_owned(), key.public().to_string())]
        );

        // A question answered without checks or a commit isn't kept.
        let question = LlmTask::new(Provider::Copilot, "What does it do?");
        let answer = Delivered {
            ok: true,
            output: "It parses.".into(),
            evidence: Some(
                Evidence::new(EvidenceKind::Task, "worker", key.public(), key.public(), 2)
                    .sign("It parses.", &key),
            ),
            patch: None,
            verified: true,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            quota_refused: false,
            timing: Vec::new(),
            answer: None,
        };
        assert!(!RunRecord::worth_keeping(&question, &answer));
        // Without checks, a run's title is its task.
        let plan = Plan::parse("a @worker Summarize   the README").unwrap();
        let run = RunRecord::new("boss", "x", "", &plan, &BTreeMap::new(), 0);
        assert_eq!(run.title(), "Summarize the README");
    }

    #[test]
    fn utc_formats_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(utc(1_794_786_000), "2026-11-15 23:40:00");
    }
}
