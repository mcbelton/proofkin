//! A Factory release's [`work`](crate::factory::work) and its time-saved
//! [`baselines`](crate::factory::baselines) as the owner reads and sets them (#3049): which
//! release and which time window, the baseline the owner asks for, and the words
//! `proofkin factory work` and `proofkin factory baseline` print. The web UI's API
//! (`src/ui/factory_work.rs`) picks the release and window the same way.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::factory::baselines::{self, Baseline, ComparableWork, Scope, Source, Used};
use crate::factory::store::FactoryStore;
use crate::factory::work::{
    self, Activity, CheckOutcome, Count, GapKind, Kind, Metrics, Outcome, Purpose, Ref, ReleaseRef,
    Window,
};
use crate::factory::{conflict, invalid, metrics, not_found};
use crate::profile::Profile;

/// The window a release's work is read in when none is named.
pub const DEFAULT_SINCE: &str = "7d";

/// The window comparable work is listed in when none is named.
pub const COMPARABLE_SINCE: &str = "30d";

/// Release `version` of agent `agent`, or its active release when no version is named. Refused
/// for an agent or release the factory doesn't have, or no version and no active release.
pub fn release_of(store: &FactoryStore, agent: &str, version: Option<&str>) -> Result<ReleaseRef> {
    let state = crate::profile::validate_name(agent)
        .ok()
        .and_then(|_| store.state(agent).ok().flatten())
        .ok_or_else(|| not_found(format!("the factory has no agent '{agent}'")))?;
    let version = match version {
        Some(version) => version.to_owned(),
        None => state.active_version.ok_or_else(|| {
            conflict(format!(
                "{agent} has no active release: name one of its versions"
            ))
        })?,
    };
    baselines::check_release(store, agent, &version)?;
    Ok(ReleaseRef::new(agent, &version))
}

/// The window `since` (until now), or `from` to `to` (now when not named), each `7d`, `24h`,
/// `30m` before now, a date or an RFC 3339 time; `default_since` when none is named.
pub fn window_of(
    since: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
    default_since: &str,
    now: DateTime<Utc>,
) -> Result<Window> {
    let at = |text: &str, what: &str| {
        metrics::parse_since(text, now).map_err(|e| invalid(format!("{what}: {e:#}")))
    };
    let (start, end) = match (since, from, to) {
        (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
            return Err(invalid("give since, or from and to, not both"));
        }
        (None, None, Some(_)) => return Err(invalid("to needs from: the window's start")),
        (Some(since), None, None) => (at(since, "since")?, now),
        (None, Some(from), to) => (
            at(from, "from")?,
            to.map(|to| at(to, "to")).transpose()?.unwrap_or(now),
        ),
        (None, None, None) => (at(default_since, "since")?, now),
    };
    let ms = |t: DateTime<Utc>| u64::try_from(t.timestamp_millis()).unwrap_or(0);
    Window::new(ms(start), ms(end))
}

/// A release's baselines as they are shown: its own (none when it has none), and its skills'.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BaselinesView {
    pub release: ReleaseRef,
    pub baseline: Option<Baseline>,
    pub skills: BTreeMap<String, Baseline>,
}

/// Release `release`'s baselines (none set when it has none).
pub fn baselines_of(store: &FactoryStore, release: &ReleaseRef) -> Result<BaselinesView> {
    let mut all = baselines::load(store, &release.agent)?;
    let own = all.releases.remove(&release.version).unwrap_or_default();
    Ok(BaselinesView {
        release: release.clone(),
        baseline: own.release,
        skills: own.skills,
    })
}

/// A baseline as the owner asks for it: a duration they enter, or the comparable tasks (run and
/// step) they picked, done without the agent, whose median it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Entered { duration_ms: u64 },
    Measured { tasks: Vec<(String, String)> },
}

/// Sets release `release`'s baseline, or its skill `skill`'s, as `ask` says, as `by` set it.
pub fn set_baseline(
    profile: &Profile,
    release: &ReleaseRef,
    skill: Option<&str>,
    ask: Ask,
    by: &str,
) -> Result<BaselinesView> {
    let store = FactoryStore::of(profile);
    let source = match ask {
        Ask::Entered { duration_ms } => Source::Entered { duration_ms },
        Ask::Measured { tasks } => {
            baselines::measure(&profile.runs_dir(), &release.agent, skill, &tasks)?
        }
    };
    baselines::set(&store, &release.agent, &release.version, skill, source, by)?;
    baselines_of(&store, release)
}

/// Clears release `release`'s baseline, or its skill `skill`'s.
pub fn clear_baseline(
    store: &FactoryStore,
    release: &ReleaseRef,
    skill: Option<&str>,
) -> Result<BaselinesView> {
    baselines::clear(store, &release.agent, &release.version, skill)?;
    baselines_of(store, release)
}

/// A duration as the owner enters it: a number and a unit (s, m, h or d), such as `45m`.
pub fn parse_duration_ms(text: &str) -> Result<u64> {
    let text = text.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let (n, unit) = text.split_at(digits);
    let Ok(n) = n.parse::<u64>() else {
        bail!(invalid(format!(
            "{text:?} isn't a duration: give a number and a unit, such as 45m or 2h"
        )));
    };
    let unit_ms = match unit.trim() {
        "s" | "sec" | "secs" => 1_000,
        "m" | "min" | "mins" => 60_000,
        "h" | "hr" | "hrs" => 3_600_000,
        "d" | "day" | "days" => 86_400_000,
        _ => bail!(invalid(format!(
            "{text:?} needs a unit: s, m, h or d, such as 45m"
        ))),
    };
    match n.checked_mul(unit_ms) {
        Some(0) => bail!(invalid("a baseline can't be zero")),
        Some(ms) => Ok(ms),
        None => bail!(invalid(format!("{text:?} is too long"))),
    }
}

/// A task picked for a measured baseline as the command line names it: `RUN:STEP`.
pub fn parse_task(text: &str) -> Result<(String, String)> {
    match text.trim().split_once(':') {
        Some((run, step)) if !run.is_empty() && !step.is_empty() => {
            Ok((run.to_owned(), step.to_owned()))
        }
        _ => bail!(invalid(format!(
            "{text:?} isn't a task: give RUN:STEP, as `--comparable` lists them"
        ))),
    }
}

/// `ms` in words: `1h 5m`, `12m 30s`, `45s`, or `850ms` under a second.
pub fn ms_text(ms: u64) -> String {
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    let secs = ms / 1_000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if m > 0 {
        parts.push(format!("{m}m"));
    }
    if s > 0 && h == 0 {
        parts.push(format!("{s}s"));
    }
    if parts.is_empty() {
        parts.push(format!("{h}h"));
    }
    parts.join(" ")
}

/// Time saved in words: `12m saved`, or `5m more` when the task took longer than its baseline.
fn saved_text(ms: i64) -> String {
    if ms < 0 {
        format!("{} more", ms_text(ms.unsigned_abs()))
    } else {
        format!("{} saved", ms_text(ms.unsigned_abs()))
    }
}

/// A count's value, or `unknown`.
fn value(count: &Count) -> String {
    count
        .value
        .map_or_else(|| "unknown".to_owned(), |n| n.to_string())
}

/// What a count counted, in a line: a few of its refs.
fn refs_text(refs: &[Ref]) -> String {
    const SHOWN: usize = 5;
    let mut names: Vec<String> = refs.iter().take(SHOWN).map(ref_text).collect();
    if refs.len() > SHOWN {
        names.push(format!("and {} more", refs.len() - SHOWN));
    }
    names.join(", ")
}

/// A ref as the command line names it: `RUN:STEP` for a task, as `--tasks` takes them.
pub fn ref_text(r: &Ref) -> String {
    match r {
        Ref::Run { run } => format!("run {run}"),
        Ref::Plan { plan } => format!("plan {plan}"),
        Ref::Task {
            run,
            step,
            task: Some(task),
        } => format!("{run}:{step} (task {task})"),
        Ref::Task { run, step, .. } => format!("{run}:{step}"),
        Ref::Check { run, step, check } => format!("{run}:{step} check {check}"),
        Ref::Event { run, step, .. } => format!("{run}:{step}"),
        Ref::EvalRun {
            evaluation, case, ..
        } => format!("{evaluation} {case}"),
    }
}

/// A line for `label`: its count, and the evidence behind it when there is any.
fn count_line(out: &mut String, label: &str, count: &Count) {
    let _ = write!(out, "  {label}: {}", value(count));
    if !count.refs.is_empty() {
        let _ = write!(out, " ({})", refs_text(&count.refs));
    }
    out.push('\n');
}

fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Passed => "passed",
        Outcome::Failed => "failed",
        Outcome::TimedOut => "timed out",
        Outcome::LostContact => "lost contact",
        Outcome::NeedsYou => "needs you",
        Outcome::Cancelling => "cancelling",
        Outcome::Paused => "paused",
        Outcome::Running => "running",
        Outcome::Waiting => "waiting",
        Outcome::Cancelled => "cancelled",
        Outcome::Skipped => "skipped",
    }
}

fn check_name(outcome: CheckOutcome) -> &'static str {
    match outcome {
        CheckOutcome::Passed => "passed",
        CheckOutcome::Failed => "failed",
        CheckOutcome::FailsAnyway => "fails without the change too",
        CheckOutcome::TimedOut => "timed out",
        CheckOutcome::Stopped => "stopped by its machine",
    }
}

fn purpose_name(purpose: Purpose) -> &'static str {
    match purpose {
        Purpose::Production => "first tries",
        Purpose::AutomaticRetry => "automatic retries",
        Purpose::ManualRetry => "manual retries",
        Purpose::Evaluation => "evaluations",
        Purpose::Canary => "canaries",
        Purpose::Drift => "drift watches",
    }
}

fn kind_text(kind: &Kind) -> String {
    match kind {
        Kind::Skill(skill) => format!("skill {skill}"),
        Kind::Capability(agent) => format!("{agent}'s own work"),
    }
}

fn baseline_text(baseline: &Baseline) -> String {
    let how = match &baseline.source {
        Source::Entered { .. } => "entered".to_owned(),
        Source::Measured { tasks, .. } => format!(
            "the median of {} task{} done without the agent",
            tasks.len(),
            if tasks.len() == 1 { "" } else { "s" }
        ),
    };
    format!(
        "{}, {how}, by {} at {}",
        ms_text(baseline.duration_ms()),
        baseline.by,
        baseline.at
    )
}

/// The baseline a time-saved figure uses, in words: its skill's, or the release's own as the
/// fallback.
fn used_text(kind: Option<&Kind>, used: &Used) -> String {
    match (&used.scope, kind) {
        (Scope::Skill { skill }, _) => format!("skill {skill}'s baseline"),
        (Scope::Release, Some(Kind::Skill(skill))) => {
            format!("the release's baseline (skill {skill} has none)")
        }
        (Scope::Release, _) => "the release's baseline".to_owned(),
    }
}

fn stamp(ms: u64) -> String {
    DateTime::<Utc>::from_timestamp_millis(i64::try_from(ms).unwrap_or(i64::MAX))
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|| ms.to_string())
}

/// What `proofkin factory work` prints: the release's work in its window, unknowns as
/// unknown, each count with what it counted, and what couldn't be read.
pub fn work_text(m: &Metrics) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} from {} to {}: {}",
        m.release,
        stamp(m.window.start_unix_ms),
        stamp(m.window.end_unix_ms),
        match m.activity {
            Activity::Used => "used".to_owned(),
            Activity::Unused => format!(
                "unused: no recorded task in the {} run{} looked at",
                m.scanned.len(),
                if m.scanned.len() == 1 { "" } else { "s" }
            ),
            Activity::Unknown => {
                "unknown: no task found, but records that may hold some are missing".to_owned()
            }
        }
    );
    count_line(&mut out, "tasks", &m.tasks);
    for (purpose, count) in &m.purposes {
        count_line(&mut out, &format!("  {}", purpose_name(*purpose)), count);
    }
    out.push_str("  outcomes:\n");
    for (outcome, count) in &m.outcomes {
        if count.value != Some(0) {
            count_line(&mut out, &format!("  {}", outcome_name(*outcome)), count);
        }
    }
    out.push_str("  checks:\n");
    for (outcome, count) in &m.checks {
        if count.value != Some(0) {
            count_line(&mut out, &format!("  {}", check_name(*outcome)), count);
        }
    }
    for (kind, count) in &m.kinds {
        count_line(&mut out, &format!("kind {}", kind_text(kind)), count);
    }
    count_line(&mut out, "plans", &m.plans);
    count_line(&mut out, "runs", &m.runs);
    let _ = writeln!(
        out,
        "  repeated use (more than one plan): {}",
        match m.repeated_use {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        }
    );
    let d = &m.durations;
    let _ = writeln!(
        out,
        "  duration: {} in all, median {}",
        d.total_ms.map_or_else(|| "unknown".into(), ms_text),
        d.median_ms.map_or_else(|| "unknown".into(), ms_text),
    );
    let u = &m.usage;
    let mut used = Vec::new();
    if let Some(n) = u.recorded.input_tokens {
        used.push(format!("{n} input tokens"));
    }
    if let Some(n) = u.recorded.output_tokens {
        used.push(format!("{n} output tokens"));
    }
    if let Some(n) = u.recorded.premium_requests {
        used.push(format!("{n} premium requests"));
    }
    if let Some(cost) = u.recorded.cost_usd {
        used.push(format!("${cost:.2}"));
    }
    let _ = writeln!(
        out,
        "  usage: {}",
        if used.is_empty() {
            "none recorded".to_owned()
        } else {
            used.join(", ")
        },
    );
    count_line(&mut out, "  tasks that reported it", &u.reported);
    count_line(&mut out, "  tasks that said nothing", &u.unreported);
    out.push_str("  people stepped in:\n");
    let i = &m.interventions;
    count_line(&mut out, "  sign-offs", &i.sign_offs);
    count_line(&mut out, "  changes asked", &i.changes_asked);
    count_line(&mut out, "  manual retries", &i.manual_retries);
    count_line(&mut out, "  cancellations", &i.cancellations);
    count_line(&mut out, "  pauses", &i.pauses);
    count_line(&mut out, "  takeovers", &i.takeovers);
    out.push_str("  apart from production work:\n");
    for (purpose, counts) in &m.evaluations {
        let _ = writeln!(out, "    {}:", purpose_name(*purpose));
        count_line(&mut out, "    runs", &counts.runs);
        count_line(&mut out, "    passed", &counts.passed);
        count_line(&mut out, "    failed", &counts.failed);
        count_line(&mut out, "    not finished", &counts.unfinished);
    }
    let t = &m.time_saved;
    let baselines_unread = m.gaps.iter().any(|g| g.kind == GapKind::Baselines);
    let _ = writeln!(
        out,
        "  time saved: {}",
        match t.total_ms {
            Some(ms) => saved_text(ms),
            None if baselines_unread => "unknown: its baselines couldn't be read".to_owned(),
            None if m.tasks.value.is_none() => {
                "unknown: records that may hold more of its tasks couldn't be read".to_owned()
            }
            None if t.tasks.is_empty() => "unknown: the release has no baseline".to_owned(),
            None => "unknown: a passed task has no baseline or no recorded time".to_owned(),
        }
    );
    for saving in &t.tasks {
        let figure = saving
            .saved_ms
            .map_or_else(|| "unknown".to_owned(), saved_text);
        let against = match &saving.baseline {
            Some(used) => format!(
                "against {}: {}",
                used_text(saving.kind.as_ref(), used),
                ms_text(used.baseline.duration_ms())
            ),
            None if baselines_unread => "its baselines couldn't be read".to_owned(),
            None if saving.kind.is_none() => {
                "its skill isn't known, as its plan text couldn't be read".to_owned()
            }
            None => "no baseline for its skill or the release".to_owned(),
        };
        let _ = writeln!(out, "    {}: {figure}, {against}", ref_text(&saving.task));
    }
    if !m.gaps.is_empty() {
        out.push_str("  couldn't read:\n");
        for gap in &m.gaps {
            let _ = writeln!(out, "    {}", gap.why);
        }
    }
    out
}

/// What `proofkin factory baseline` prints for a release's baselines.
pub fn baselines_text(view: &BaselinesView) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} baselines:", view.release);
    let _ = writeln!(
        out,
        "  the release: {}",
        view.baseline.as_ref().map_or_else(
            || "none (its tasks' time saved is unknown)".into(),
            baseline_text
        )
    );
    for (skill, baseline) in &view.skills {
        let _ = writeln!(out, "  skill {skill}: {}", baseline_text(baseline));
    }
    if view.skills.is_empty() {
        out.push_str("  no skill has its own: a task of a skill uses the release's baseline\n");
    }
    out
}

/// What `proofkin factory baseline --comparable` prints: the work done without the agent the
/// owner may pick from, with its median.
pub fn comparable_text(release: &ReleaseRef, skill: Option<&str>, work: &ComparableWork) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Work done without {}{}: {} task{}, median {}",
        release.agent,
        skill.map(|s| format!(" of skill {s}")).unwrap_or_default(),
        work.tasks.len(),
        if work.tasks.len() == 1 { "" } else { "s" },
        work.median_ms.map_or_else(|| "unknown".into(), ms_text)
    );
    for t in &work.tasks {
        let _ = writeln!(
            out,
            "  {}:{}  {}  {}",
            t.run,
            t.step,
            ms_text(t.duration_ms),
            t.text
        );
    }
    if work.omitted > 0 {
        let _ = writeln!(out, "  and {} older ones not listed", work.omitted);
    }
    for gap in &work.gaps {
        let _ = writeln!(out, "  couldn't read: {}", gap.why);
    }
    out
}

/// `proofkin factory work`: release `version` (else the active one) of agent `name` in its
/// window.
pub fn print_work(
    profile: &Profile,
    name: &str,
    version: Option<&str>,
    window: (Option<&str>, Option<&str>, Option<&str>),
    json: bool,
) -> Result<()> {
    let store = FactoryStore::of(profile);
    let release = release_of(&store, name, version)?;
    let (since, from, to) = window;
    let window = window_of(since, from, to, DEFAULT_SINCE, Utc::now())?;
    let m = work::of(profile, &release, window);
    if json {
        println!("{}", serde_json::to_string_pretty(&m)?);
    } else {
        print!("{}", work_text(&m));
    }
    Ok(())
}

/// What `proofkin factory baseline` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaselineChange {
    Show,
    Set(Ask),
    Clear,
    /// List the comparable work in a window (since, from, to).
    Comparable(Option<String>, Option<String>, Option<String>),
}

/// `proofkin factory baseline`: shows, sets or clears release `version` (else the active one)
/// of agent `name`'s baseline, or its skill `skill`'s, or lists the comparable work; the text
/// it prints.
pub fn baseline(
    profile: &Profile,
    name: &str,
    version: Option<&str>,
    skill: Option<&str>,
    change: BaselineChange,
    json: bool,
) -> Result<String> {
    let store = FactoryStore::of(profile);
    let release = release_of(&store, name, version)?;
    let show = |view: &BaselinesView| -> Result<String> {
        Ok(if json {
            serde_json::to_string_pretty(view)? + "\n"
        } else {
            baselines_text(view)
        })
    };
    match change {
        BaselineChange::Show => show(&baselines_of(&store, &release)?),
        BaselineChange::Set(ask) => {
            show(&set_baseline(profile, &release, skill, ask, &profile.name)?)
        }
        BaselineChange::Clear => show(&clear_baseline(&store, &release, skill)?),
        BaselineChange::Comparable(since, from, to) => {
            let window = window_of(
                since.as_deref(),
                from.as_deref(),
                to.as_deref(),
                COMPARABLE_SINCE,
                Utc::now(),
            )?;
            let work = baselines::comparable(&profile.runs_dir(), name, skill, window);
            Ok(if json {
                serde_json::to_string_pretty(&work)? + "\n"
            } else {
                comparable_text(&release, skill, &work)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::RefusalKind;
    use crate::factory::baselines::Baselines;
    use crate::factory::release::tests::Fixture;
    use crate::factory::work::tests::{day, mixed, release};
    use crate::factory::work::{Gap, GapKind, aggregate};

    fn kind<T: std::fmt::Debug>(r: Result<T>) -> RefusalKind {
        crate::factory::refusal_kind(&r.unwrap_err()).expect("a refusal")
    }

    /// #3049: a window is since a time until now, or from one time to another, 7 days by
    /// default; asking for both, an end without a start, or a start after the end is refused.
    #[test]
    fn a_window_is_since_or_from_and_to_and_refused_when_it_cant_be_one() {
        let now = DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ms = |t: &str| {
            u64::try_from(DateTime::parse_from_rfc3339(t).unwrap().timestamp_millis()).unwrap()
        };
        let end = ms("2026-12-01T00:00:00Z");
        let w = window_of(None, None, None, DEFAULT_SINCE, now).unwrap();
        assert_eq!(
            (w.start_unix_ms, w.end_unix_ms),
            (ms("2026-11-24T00:00:00Z"), end)
        );
        let w = window_of(Some("24h"), None, None, DEFAULT_SINCE, now).unwrap();
        assert_eq!(w.start_unix_ms, ms("2026-11-30T00:00:00Z"));
        let w = window_of(None, Some("2026-11-01"), Some("2026-11-02"), "7d", now).unwrap();
        assert_eq!(
            (w.start_unix_ms, w.end_unix_ms),
            (ms("2026-11-01T00:00:00Z"), ms("2026-11-02T00:00:00Z"))
        );
        let w = window_of(None, Some("30d"), None, "7d", now).unwrap();
        assert_eq!(w.end_unix_ms, end, "until now");

        let refused = |since, from, to| kind(window_of(since, from, to, "7d", now));
        assert_eq!(refused(Some("1d"), Some("2d"), None), RefusalKind::Invalid);
        assert_eq!(refused(None, None, Some("1d")), RefusalKind::Invalid);
        assert_eq!(refused(None, Some("1d"), Some("2d")), RefusalKind::Invalid);
        assert_eq!(refused(Some("soon"), None, None), RefusalKind::Invalid);

        assert_eq!(parse_duration_ms("45m").unwrap(), 45 * 60_000);
        assert_eq!(parse_duration_ms("2h").unwrap(), 7_200_000);
        assert_eq!(parse_duration_ms("90s").unwrap(), 90_000);
        for bad in ["45", "m", "0m", "1.5h", "3w", "99999999999999999d"] {
            assert_eq!(kind(parse_duration_ms(bad)), RefusalKind::Invalid, "{bad}");
        }
        assert_eq!(
            parse_task("20261103-101500-ab12:2").unwrap(),
            ("20261103-101500-ab12".to_owned(), "2".to_owned())
        );
        for bad in ["run", ":2", "run:"] {
            assert_eq!(kind(parse_task(bad)), RefusalKind::Invalid, "{bad}");
        }
        assert_eq!(ms_text(850), "850ms");
        assert_eq!(ms_text(45_000), "45s");
        assert_eq!(ms_text(750_000), "12m 30s");
        assert_eq!(ms_text(3_900_000), "1h 5m");
        assert_eq!(ms_text(7_200_000), "2h");
    }

    /// #3049: without a version, the agent's active release is read; an agent with none, an
    /// unknown agent or an unknown release is refused.
    #[test]
    fn the_release_is_the_one_named_or_else_the_active_one() {
        let f = Fixture::new();
        assert_eq!(
            kind(release_of(&f.store, "nobody", None)),
            RefusalKind::NotFound
        );
        let passed = f.evaluated(|v| v["approvers"] = serde_json::json!(["me"]), false);
        f.release(&passed.id, None).unwrap();
        // Waiting for its approver: named, it is read; not named, there is no active one.
        assert_eq!(
            release_of(&f.store, "fin-analyst", Some("1.0.0")).unwrap(),
            ReleaseRef::new("fin-analyst", "1.0.0")
        );
        assert_eq!(
            kind(release_of(&f.store, "fin-analyst", None)),
            RefusalKind::Conflict
        );
        assert_eq!(
            kind(release_of(&f.store, "fin-analyst", Some("2.0.0"))),
            RefusalKind::NotFound
        );
        f.approve("1.0.0");
        assert_eq!(
            release_of(&f.store, "fin-analyst", None).unwrap().version,
            "1.0.0"
        );
    }

    /// #3049: `proofkin factory baseline` shows a release's baselines, enters one for the
    /// release and one for a skill, clears the skill's so its tasks fall back to the
    /// release's, lists comparable work with an unknown median when there is none, and
    /// refuses a zero, an unknown agent and a release it doesn't have.
    #[test]
    fn the_baseline_command_shows_sets_clears_and_lists_comparable_work() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "alice").unwrap();
        profile.save().unwrap();
        let f = Fixture::in_store(FactoryStore::of(&profile));
        let passed = f.evaluated(|v| v["approvers"] = serde_json::json!([]), false);
        f.release(&passed.id, None).unwrap();
        let run = |skill: Option<&str>, change: BaselineChange| {
            baseline(&profile, "fin-analyst", Some("1.0.0"), skill, change, false)
        };

        let shown = run(None, BaselineChange::Show).unwrap();
        assert!(
            shown.starts_with("fin-analyst@1.0.0 baselines:\n"),
            "{shown}"
        );
        assert!(
            shown.contains("  the release: none (its tasks' time saved is unknown)\n"),
            "{shown}"
        );
        let entered = |duration_ms| BaselineChange::Set(Ask::Entered { duration_ms });
        run(None, entered(parse_duration_ms("45m").unwrap())).unwrap();
        let shown = run(Some("review"), entered(20 * 60_000)).unwrap();
        assert!(
            shown.contains("  the release: 45m, entered, by alice at "),
            "{shown}"
        );
        assert!(
            shown.contains("  skill review: 20m, entered, by alice at "),
            "{shown}"
        );

        let shown = run(Some("review"), BaselineChange::Clear).unwrap();
        assert!(!shown.contains("skill review"), "{shown}");
        assert!(
            shown.contains("no skill has its own: a task of a skill uses the release's"),
            "{shown}"
        );
        let json = baseline(
            &profile,
            "fin-analyst",
            Some("1.0.0"),
            None,
            BaselineChange::Show,
            true,
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["baseline"]["duration_ms"], 45 * 60_000);
        assert_eq!(json["skills"], serde_json::json!({}));

        let listed = run(
            Some("review"),
            BaselineChange::Comparable(Some("30d".into()), None, None),
        )
        .unwrap();
        assert!(
            listed.starts_with(
                "Work done without fin-analyst of skill review: 0 tasks, median unknown\n"
            ),
            "{listed}"
        );

        assert_eq!(kind(run(None, entered(0))), RefusalKind::Invalid);
        assert_eq!(
            kind(baseline(
                &profile,
                "nobody",
                None,
                None,
                BaselineChange::Show,
                false
            )),
            RefusalKind::NotFound
        );
        assert_eq!(
            kind(baseline(
                &profile,
                "fin-analyst",
                Some("9.9.9"),
                None,
                BaselineChange::Show,
                false
            )),
            RefusalKind::NotFound
        );
    }

    /// #3049: the work's words keep timed out and lost contact apart from failed, name what
    /// each count counted, say unknown for what isn't known, and say which baseline each
    /// time-saved figure uses: its skill's, the release's as the fallback, or none.
    #[test]
    fn the_work_text_says_unknown_and_which_baseline_each_saving_uses() {
        let text = work_text(&aggregate(&release(), day(), &mixed()));
        for line in [
            "fin@1.0.0 from 2027-01-15T08:00:00Z to 2027-01-16T08:00:00Z: used\n",
            "  tasks: 10 (",
            "    failed: 2 (r1:b (task 12), r3:x (task 31))\n",
            "    timed out: 1 (r1:c (task 13))\n",
            "    lost contact: 1 (r1:d (task 14))\n",
            "  time saved: 18m saved\n",
            "    r1:a (task 11): 10m saved, against skill review's baseline: 20m\n",
            "    r4:x (task 41): 2m saved, against the release's baseline (skill triage has \
             none): 3m\n",
            "    r2:b (task 22): 2m saved, against the release's baseline: 3m\n",
            "    tasks that reported it: 2 (r1:a (task 11), r4:x (task 41))\n",
            "    tasks that said nothing: 8 (",
            "    evaluations:\n      runs: 3 (ev-own ",
            "    canaries:\n      runs: 1 (ev-canary ",
        ] {
            assert!(text.contains(line), "{line:?} in:\n{text}");
        }
        assert!(!text.contains("couldn't read"), "{text}");

        let mut records = mixed();
        records.baselines = Baselines::default();
        records.gaps.push(Gap {
            kind: GapKind::Run,
            id: Some("r9".into()),
            why: "run r9 can't be read".into(),
        });
        let text = work_text(&aggregate(&release(), day(), &records));
        for line in [
            "  tasks: unknown (",
            "    passed: unknown (",
            "  time saved: unknown: records that may hold more of its tasks couldn't be read\n",
            "    r1:a (task 11): unknown, no baseline for its skill or the release\n",
            "  couldn't read:\n    run r9 can't be read\n",
        ] {
            assert!(text.contains(line), "{line:?} in:\n{text}");
        }

        // Baselines that can't be read aren't missing ones; a release without any saved an
        // unknown time even when nothing passed, never none.
        let mut records = mixed();
        records.baselines = Baselines::default();
        records.gaps.push(Gap {
            kind: GapKind::Baselines,
            id: Some("fin".into()),
            why: "fin's baselines can't be read".into(),
        });
        let text = work_text(&aggregate(&release(), day(), &records));
        for line in [
            "  time saved: unknown: its baselines couldn't be read\n",
            "    r1:a (task 11): unknown, its baselines couldn't be read\n",
        ] {
            assert!(text.contains(line), "{line:?} in:\n{text}");
        }
        let mut records = mixed();
        records.baselines = Baselines::default();
        let quiet = Window::new(day().start_unix_ms, day().start_unix_ms + 60_000).unwrap();
        let text = work_text(&aggregate(&release(), quiet, &records));
        assert!(
            text.contains("  time saved: unknown: the release has no baseline\n"),
            "{text}"
        );
    }
}
