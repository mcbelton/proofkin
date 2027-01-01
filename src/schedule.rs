//! Scheduled plans: a plan (or a playbook with its values) the agent runs on its own
//! at set times, e.g. a nightly `learn`, a weekday-morning review of what changed, or
//! an hourly end-to-end check through a peer. Every run is a normal evidence run.
//!
//! When to run, in the agent's local time:
//!
//! - `every 30m`, `every 2h`, `every 1d` (at most every 5 minutes);
//! - `daily 09:00` (or `every day at 09:00`);
//! - `weekdays 08:30` (Monday to Friday), `weekends 10:00`;
//! - `mon,wed,fri 17:00`.
//!
//! If the clock skips a scheduled time, the slot moves to the first valid minute
//! after the gap that day. If the clock repeats a time, only the first occurrence counts.
//! The UI and CLI check plans before saving. An unknown peer is an error; an
//! allowlisted peer being offline is a warning. Each run checks the plan again.
//! A plan with a step that waits for a person is saved only once that is confirmed
//! (see [`person_waits`]).
//!
//! A schedule skips each slot that falls due while its previous run is still going.
//! It runs next at the first scheduled slot after that run ends. A late start doesn't
//! shift the slots. If the agent missed one or more slots while off, it runs the
//! schedule once at startup.
//! A due run that can't start (e.g. its peer is offline) is tried again every two
//! minutes for an hour, then recorded as missed.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Datelike, Local, NaiveTime, TimeZone, Weekday};
use serde::{Deserialize, Serialize};

use crate::profile::name_ok;

/// Origin of a scheduled plan in Tasks and saved evidence.
pub(crate) const VIA: &str = "Schedule";

/// The shortest interval between runs.
pub const MIN_INTERVAL_MINUTES: u64 = 5;

/// Local slot and its offset on that date, for the CLI and activity feed.
pub const DISPLAY_TIME: &str = "%a %Y-%m-%d %H:%M UTC%:z";

/// The agent's IANA zone, when the system names it. A copied zone file or a
/// custom POSIX rule has no name; the offsets still come from `Local`.
#[cfg(unix)]
pub fn local_zone_name() -> Option<String> {
    let zone = std::env::var("TZ").ok().or_else(|| {
        std::fs::read_link("/etc/localtime")
            .ok()
            .and_then(|path| path.into_os_string().into_string().ok())
            .or_else(|| std::fs::read_to_string("/etc/timezone").ok())
    })?;
    iana_name(&zone, |name| {
        ["/usr/share/zoneinfo", "/lib/zoneinfo", "/etc/zoneinfo"]
            .iter()
            .any(|dir| Path::new(dir).join(name).is_file())
    })
}

/// The IANA name in `zone`, a `TZ` value or a zone file's path, if the system's zone
/// database `has` it. A POSIX rule can look like a name: `UTC-2` is two hours ahead of UTC.
#[cfg(any(unix, test))]
fn iana_name(zone: &str, has: impl Fn(&str) -> bool) -> Option<String> {
    let zone = zone.trim().trim_start_matches(':');
    let name = zone.rsplit("zoneinfo/").next()?;
    (!name.is_empty()
        && !name.starts_with('/')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-/".contains(&b))
        && has(name))
    .then(|| name.to_owned())
}

#[cfg(windows)]
type HostTimeZone = unsafe extern "C" fn(*mut u16, i32, *mut i32) -> i32;

/// ICU's `ucal_getHostTimeZone`. Windows has the DLL only since Windows 10 1903, so it is
/// loaded when first needed: linking to it would keep every command from starting without it.
#[cfg(windows)]
fn host_time_zone() -> Option<HostTimeZone> {
    use std::ffi::{c_char, c_void};
    use std::sync::OnceLock;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
    static FOUND: OnceLock<Option<HostTimeZone>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        // Windows adds the extension.
        let dll: Vec<u16> = "icu\0".encode_utf16().collect();
        // SAFETY: both names end in NUL. The library is never freed, so the function stays.
        let found = unsafe {
            let icu = LoadLibraryExW(
                dll.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if icu.is_null() {
                return None;
            }
            GetProcAddress(icu, c"ucal_getHostTimeZone".as_ptr())
        };
        // SAFETY: ICU's function has this signature.
        (!found.is_null())
            .then(|| unsafe { std::mem::transmute::<*mut c_void, HostTimeZone>(found) })
    })
}

/// Windows' ICU maps its time zone ID to an IANA name.
#[cfg(windows)]
pub fn local_zone_name() -> Option<String> {
    let host_time_zone = host_time_zone()?;
    let mut name = [0; 128];
    let mut status = 0;
    // ICU's host-zone detection is not thread safe.
    static DETECT: Mutex<()> = Mutex::new(());
    let _guard = DETECT.lock().unwrap();
    // SAFETY: ICU writes at most capacity UTF-16 units and sets the error code.
    let len = unsafe { host_time_zone(name.as_mut_ptr(), name.len() as i32, &mut status) };
    if status > 0 || len <= 0 {
        return None;
    }
    String::from_utf16(name.get(..len as usize)?)
        .ok()
        .filter(|name| name != "Etc/Unknown")
}

const HELP: &str =
    "use e.g. 'every 30m', 'every 2h', 'daily 09:00', 'weekdays 08:30' or 'mon,fri 17:00'";

/// When a schedule runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum When {
    /// Slots spaced this many minutes apart.
    Every(u64),
    /// At a time of day, on some weekdays (none listed: every day).
    At { days: Vec<Weekday>, time: NaiveTime },
}

fn interval(text: &str) -> Result<u64> {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let (n, unit) = text.split_at(digits);
    let n: u64 = n
        .parse()
        .map_err(|_| anyhow!("{text:?} is not an interval; {HELP}"))?;
    let minutes = match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => n,
        "h" | "hr" | "hrs" | "hour" | "hours" => n.saturating_mul(60),
        "d" | "day" | "days" => n.saturating_mul(24 * 60),
        _ => bail!("unknown unit in {text:?}; {HELP}"),
    };
    if minutes < MIN_INTERVAL_MINUTES {
        bail!("schedules run at most every {MIN_INTERVAL_MINUTES} minutes");
    }
    if minutes > 366 * 24 * 60 {
        bail!("schedules run at least once a year");
    }
    Ok(minutes)
}

fn days(text: &str) -> Result<Vec<Weekday>> {
    use Weekday::*;
    Ok(match text {
        "day" | "daily" => Vec::new(),
        "weekday" | "weekdays" => vec![Mon, Tue, Wed, Thu, Fri],
        "weekend" | "weekends" => vec![Sat, Sun],
        list => {
            let mut days = Vec::new();
            for day in list.split(',').filter(|d| !d.is_empty()) {
                let day: Weekday = day
                    .parse()
                    .map_err(|_| anyhow!("{day:?} is not a day of the week; {HELP}"))?;
                if !days.contains(&day) {
                    days.push(day);
                }
            }
            if days.is_empty() {
                bail!("no days in {list:?}; {HELP}");
            }
            // The same days in another order are the same schedule.
            days.sort_by_key(Weekday::num_days_from_monday);
            days
        }
    })
}

impl When {
    pub fn parse(text: &str) -> Result<Self> {
        let lower = text.trim().to_ascii_lowercase();
        let words: Vec<&str> = lower
            .split_whitespace()
            .filter(|w| !matches!(*w, "every" | "at" | "on"))
            .collect();
        let time = |t: &str| {
            NaiveTime::parse_from_str(t, "%H:%M")
                .map_err(|_| anyhow!("{t:?} is not a time like 09:00; {HELP}"))
        };
        match words.as_slice() {
            [n, unit] if n.chars().all(|c| c.is_ascii_digit()) => {
                Ok(When::Every(interval(&format!("{n}{unit}"))?))
            }
            [one] if one.starts_with(|c: char| c.is_ascii_digit()) && !one.contains(':') => {
                Ok(When::Every(interval(one)?))
            }
            [t] => Ok(When::At {
                days: Vec::new(),
                time: time(t)?,
            }),
            // Only join words in a day list when separated by a comma.
            [prefix @ .., _, t] if prefix.iter().all(|word| word.ends_with(',')) => Ok(When::At {
                days: days(&words[..words.len() - 1].concat())?,
                time: time(t)?,
            }),
            _ => bail!("can't read {text:?}; {HELP}"),
        }
    }

    /// The first time to run strictly after `after`.
    pub fn next_after<Tz: TimeZone>(&self, after: &DateTime<Tz>) -> DateTime<Tz> {
        match self {
            When::Every(minutes) => after.clone() + chrono::Duration::minutes(*minutes as i64),
            When::At { days, time } => {
                let tz = after.timezone();
                let today = after.date_naive();
                for offset in 0..=8 {
                    let date = today + chrono::Duration::days(offset);
                    if !days.is_empty() && !days.contains(&date.weekday()) {
                        continue;
                    }
                    // Resolve the day's one slot before testing whether it has passed.
                    let local = date.and_time(*time);
                    let slot = (0..)
                        .map(|m| local + chrono::Duration::minutes(m))
                        .take_while(|t| t.date() == date)
                        .find_map(|t| tz.from_local_datetime(&t).earliest());
                    if let Some(at) = slot
                        && at > *after
                    {
                        return at;
                    }
                }
                after.clone() + chrono::Duration::days(1)
            }
        }
    }
}

fn yes() -> bool {
    true
}

/// How long after a failed start (e.g. a peer still reconnecting) a due run is tried again.
pub const RETRY_SECS: i64 = 120;
/// How long a due run that can't start is retried before it is counted as missed.
pub const GRACE_SECS: i64 = 3600;

/// The latest slot skipped while the preceding run still held the schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedRun {
    pub due_unix: i64,
    pub reason: String,
}

/// A saved evidence run on this schedule's card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentRun {
    pub id: String,
    pub started_unix: i64,
    pub status: String,
}

/// The last interval slot through `at`, even after many slots away.
fn interval_slot(anchor: i64, minutes: u64, at: i64) -> i64 {
    at - (at - anchor) % (minutes as i64 * 60)
}

/// A plan the agent runs on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub name: String,
    /// Its own id: one removed and added again under its name, even within a second, is
    /// another. Empty when an older release added it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// When to run (see the module docs).
    pub when: String,
    /// The plan text to run.
    pub plan: String,
    /// Where the plan came from (a file or a playbook), for listings.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    pub created_unix: i64,
    /// When its slots count from: a resume, a change, a miss or the last skipped slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_unix: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_unix: Option<i64>,
    /// Reserved before launch. Older running schedules have only the start second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run_id: Option<String>,
    /// The last run's verdict, or why it didn't run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    /// For runs without claims. Older schedules have only the verdict text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_all_steps_done: Option<bool>,
    /// The last run's evidence run id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    /// Newest first. A later start, skip or missed slot doesn't clear these links.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_runs: Vec<RecentRun>,
    /// Kept separately so the actual run retains its restart link, verdict and evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_skip: Option<SkippedRun>,
    /// A due run couldn't start: try again at this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_unix: Option<i64>,
}

/// A validation error the schedule dialog can associate with a field.
#[derive(Debug)]
pub(crate) enum ScheduleInputError {
    Name(String),
    When(anyhow::Error),
}

impl std::fmt::Display for ScheduleInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name(message) => f.write_str(message),
            Self::When(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ScheduleInputError {}

impl Schedule {
    /// A new, enabled schedule; fails unless the name, `when` and the plan are valid.
    pub fn new(name: &str, when: &str, plan: &str, source: &str) -> Result<Self> {
        if !name_ok(name) {
            bail!(ScheduleInputError::Name(
                "Use letters, digits, '-', '_' or '.' in the schedule's name. \
                 Use at most 64 characters and don't start with a dot."
                    .to_owned()
            ));
        }
        When::parse(when).map_err(ScheduleInputError::When)?;
        crate::plan::Plan::parse(plan).context("the scheduled plan is invalid")?;
        Ok(Self {
            name: name.to_owned(),
            id: uuid::Uuid::new_v4().simple().to_string(),
            when: when.trim().to_owned(),
            plan: plan.to_owned(),
            source: source.to_owned(),
            enabled: true,
            created_unix: Local::now().timestamp(),
            anchor_unix: None,
            last_run_unix: None,
            active_run_id: None,
            last_result: None,
            last_all_steps_done: None,
            last_run_id: None,
            recent_runs: Vec::new(),
            last_skip: None,
            retry_unix: None,
        })
    }

    fn key(&self) -> Key {
        (self.name.clone(), self.created_unix, self.id.clone())
    }

    fn next_slot<Tz: TimeZone>(&self, when: &When, zone: &Tz) -> Option<DateTime<Tz>> {
        if !self.enabled {
            return None;
        }
        let anchor = self.anchor_unix.unwrap_or(self.created_unix);
        let started = self.last_run_unix.unwrap_or(anchor).max(anchor);
        // A late tick or a catch-up run consumes all slots through its start, without
        // moving the interval to the time the agent happened to start the run.
        let since = match when {
            When::Every(minutes) => interval_slot(anchor, *minutes, started),
            When::At { .. } => started,
        };
        Some(when.next_after(&zone.timestamp_opt(since, 0).single()?))
    }

    /// When it runs next (`None` when disabled or `when` is invalid).
    pub fn next_run(&self) -> Option<DateTime<Local>> {
        self.next_slot(&When::parse(&self.when).ok()?, &Local)
    }

    /// Consume every slot through `now` that this run held, remembering the latest.
    fn skip_due<Tz: TimeZone>(&mut self, now: &DateTime<Tz>) -> bool {
        let Ok(when) = When::parse(&self.when) else {
            return false;
        };
        let Some(mut due) = self
            .next_slot(&when, &now.timezone())
            .filter(|due| due <= now)
        else {
            return false;
        };
        let due_unix = match when {
            When::Every(minutes) => interval_slot(due.timestamp(), minutes, now.timestamp()),
            When::At { .. } => loop {
                let next = when.next_after(&due);
                if next > *now {
                    break due.timestamp();
                }
                due = next;
            },
        };
        self.anchor_unix = Some(due_unix);
        self.last_skip = Some(SkippedRun {
            due_unix,
            reason: "the run before was still going".into(),
        });
        true
    }

    /// Its next `n` run times.
    pub fn next_runs(&self, n: usize) -> Vec<DateTime<Local>> {
        let Ok(when) = When::parse(&self.when) else {
            return Vec::new();
        };
        let Some(mut at) = self.next_slot(&when, &Local) else {
            return Vec::new();
        };
        let mut runs = vec![at];
        while runs.len() < n {
            at = when.next_after(&at);
            runs.push(at);
        }
        runs
    }

    pub fn due(&self, now: &DateTime<Local>) -> bool {
        self.next_run().is_some_and(|next| next <= *now)
            && self.retry_unix.is_none_or(|retry| retry <= now.timestamp())
    }

    /// Sets when it runs, counting from now.
    pub fn set_when(&mut self, when: &str) -> Result<()> {
        When::parse(when)?;
        self.when = when.trim().to_owned();
        self.anchor_unix = Some(Local::now().timestamp());
        self.retry_unix = None;
        Ok(())
    }

    /// Sets the plan it runs; fails unless the plan is valid.
    pub fn set_plan(&mut self, plan: &str) -> Result<()> {
        crate::plan::Plan::parse(plan).context("the scheduled plan is invalid")?;
        self.plan = plan.to_owned();
        Ok(())
    }

    /// Pauses it, or resumes it counting from now (a paused time is not caught up).
    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled && !self.enabled {
            self.anchor_unix = Some(Local::now().timestamp());
        }
        self.enabled = enabled;
        self.retry_unix = None;
    }

    /// Puts a saved run first in its history. Both the evidence save and the scheduler's finish
    /// can record the same run.
    fn remember_run(&mut self, id: String, started_unix: i64, status: &str) {
        self.recent_runs.retain(|run| run.id != id);
        self.recent_runs.insert(
            0,
            RecentRun {
                id,
                started_unix,
                status: status.to_owned(),
            },
        );
        self.recent_runs.truncate(5);
    }

    /// Keeps the last run's evidence link before a start clears it. Older releases saved only
    /// `last_run_id`, without a history.
    fn remember_last_run(&mut self) {
        let (Some(id), Some(started_unix)) = (self.last_run_id.clone(), self.last_run_unix) else {
            return;
        };
        if self.recent_runs.iter().any(|run| run.id == id) {
            return;
        }
        // An older release kept the link when a later slot couldn't start, but not its verdict.
        let status = self
            .last_status()
            .filter(|status| matches!(*status, "passed" | "unverified" | "failed" | "cancelled"))
            .unwrap_or("unknown");
        self.remember_run(id, started_unix, status);
    }

    /// Older releases saved a run that proved nothing as passed in its history. The verdict
    /// that tells them apart is kept only for the last run.
    fn correct_last_run(&mut self) {
        if self.last_status() == Some("unverified")
            && let Some(id) = &self.last_run_id
            && let Some(run) = self.recent_runs.iter_mut().find(|run| run.id == *id)
        {
            run.status = "unverified".into();
        }
    }

    /// Corrects the runs an older release called passed though they proved nothing, from their
    /// records in `runs_dir`: one whose record is gone is `unknown`, not passed.
    fn correct_history(&mut self, runs_dir: &Path) {
        let last = match self.last_status() {
            Some("passed" | "unverified") => self.last_run_id.clone(),
            _ => None,
        };
        for run in &mut self.recent_runs {
            // The last run's own verdict tells what it was (see `correct_last_run`).
            if run.status != "passed" || last.as_ref() == Some(&run.id) {
                continue;
            }
            let status = match crate::runs::RunRecord::load(runs_dir, &run.id) {
                Ok(record) if !record.claims.is_empty() => continue,
                Ok(record) => {
                    let outcome = Outcome::from_run(&record);
                    claimless_status(&outcome.verdict, outcome.all_steps_done)
                }
                Err(_) => None,
            };
            run.status = status.unwrap_or("unknown").into();
        }
    }

    /// The last run's state: `running`, `passed` (every claim proven), `unverified` (its steps
    /// are done, but its plan has no claims), `failed`, `not-run` (it couldn't start), `missed`
    /// or `cancelled`.
    pub fn last_status(&self) -> Option<&'static str> {
        let r = self.last_result.as_deref()?;
        Some(if r == "running" {
            "running"
        } else if r.starts_with("PASS") {
            "passed"
        } else if r.starts_with("FAIL") {
            "failed"
        } else if let Some(status) = claimless_status(r, self.last_all_steps_done) {
            status
        } else if r.starts_with("missed") {
            "missed"
        } else if r.starts_with("cancelled") || r.starts_with("CANCELLED:") {
            "cancelled"
        } else {
            "not-run"
        })
    }
}

/// The status of a run without claims, or none for the verdict of any other: `unverified` when
/// all its steps are done, as nothing proves that they did their work, else `failed`.
pub(crate) fn claimless_status(
    verdict: &str,
    all_steps_done: Option<bool>,
) -> Option<&'static str> {
    let checked_pull = verdict.starts_with("no claims; pull request #");
    if !checked_pull && !verdict.starts_with("NO CLAIMS") {
        return None;
    }
    let done = all_steps_done.unwrap_or_else(|| {
        // Older checked pull requests have their own success verdict without a count.
        checked_pull || verdict_steps_done(verdict) == Some(true)
    });
    Some(if done { "unverified" } else { "failed" })
}

fn verdict_steps_done(verdict: &str) -> Option<bool> {
    let count = verdict
        .strip_prefix("NO CLAIMS:")?
        .split_whitespace()
        .next()?;
    let (done, total) = count.split_once('/')?;
    if !done
        .bytes()
        .chain(total.bytes())
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let total = total.parse::<usize>().ok()?;
    Some(total > 0 && done.parse::<usize>().ok()? == total)
}

/// A step of a scheduled plan that needs a decision in each run, and what to know of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepWait {
    pub step: String,
    pub warning: String,
}

/// The decisions each run of a scheduled plan needs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonWaits {
    /// The steps that wait for a person: the schedule skips its slots meanwhile.
    pub waits: Vec<StepWait>,
    /// The owner's sign-offs that go to the boss's model instead.
    pub delegated: Vec<StepWait>,
}

/// The steps of `plan` that wait for a person when boss `profile` runs it, by the settings as
/// saved now and the folders that connected `peers` share: sign-offs, and pull requests whose
/// merge is left to the owner. A sign-off the boss's model answers is listed apart. Both go by
/// the rules a run uses ([`crate::owner_keeps`] and [`crate::plan::delegable`]).
pub(crate) fn person_waits(
    plan: &crate::plan::Plan,
    profile: &crate::profile::Profile,
    peers: &[crate::agent::PeerInfo],
    squads: &crate::plan::SquadStore,
) -> PersonWaits {
    use crate::owner_keeps::{Settings, Who, who_merges, who_signs_off};
    use crate::plan::{Target, ancestors, delegable};

    let sign_offs = Settings::of_sign_offs(profile, plan, &[], peers, Some(squads));
    let owner_merges = |step| {
        let settings = Settings::of_merge(profile, plan, step, peers, squads);
        who_merges(&settings, step).who == Who::Owner
    };
    let mut found = PersonWaits::default();
    for step in &plan.steps {
        let id = &step.id;
        let wait = if step.approve {
            if who_signs_off(&sign_offs, plan, step).who == Who::Boss
                && delegable(plan, step, &ancestors(plan, id))
            {
                found.delegated.push(StepWait {
                    step: id.clone(),
                    warning: format!("the sign-off in step {id} goes to the boss's model"),
                });
                continue;
            }
            match &step.target {
                Target::Peer(name) if name != "me" => format!("{name}'s sign-off in step {id}"),
                _ => format!("your sign-off in step {id}"),
            }
        } else if step.pr && owner_merges(step) {
            format!("you to merge the pull request of step {id}")
        } else if step.pr && step.merge_hold {
            format!("you to release the held merge in step {id}")
        } else {
            continue;
        };
        found.waits.push(StepWait {
            step: id.clone(),
            warning: format!(
                "each run waits for {wait}, and the schedule skips its slots meanwhile"
            ),
        });
    }
    found
}

/// When a schedule runs, for display: `{"every_minutes": 30}` or
/// `{"days": ["mon", ...], "time": "09:00"}` (no days: every day).
pub fn when_parts(when: &str) -> Option<serde_json::Value> {
    Some(match When::parse(when).ok()? {
        When::Every(minutes) => serde_json::json!({ "every_minutes": minutes }),
        When::At { days, time } => serde_json::json!({
            "days": days.iter().map(|d| d.to_string().to_ascii_lowercase()).collect::<Vec<_>>(),
            "time": time.format("%H:%M").to_string(),
        }),
    })
}

/// The first `n` times a new schedule running `when` would run after `from`.
pub fn upcoming(when: &str, from: &DateTime<Local>, n: usize) -> Result<Vec<DateTime<Local>>> {
    let when = When::parse(when)?;
    let mut at = *from;
    Ok((0..n)
        .map(|_| {
            at = when.next_after(&at);
            at
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleStore {
    #[serde(default)]
    pub schedules: Vec<Schedule>,
    /// Whether the past runs of its schedules tell `unverified` from `passed`. Older releases
    /// didn't, and leave this out: their runs are corrected as they are loaded.
    #[serde(default)]
    tells_unverified: bool,
}

impl Default for ScheduleStore {
    fn default() -> Self {
        Self {
            schedules: Vec::new(),
            tells_unverified: true,
        }
    }
}

impl ScheduleStore {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut store: Self =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        // The profile's runs are beside its schedules.
        let runs_dir = (!store.tells_unverified).then(|| path.with_file_name("runs"));
        for schedule in &mut store.schedules {
            schedule.correct_last_run();
            if let Some(runs_dir) = &runs_dir {
                schedule.correct_history(runs_dir);
            }
        }
        store.tells_unverified = true;
        Ok(store)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    /// Loads the store at `path`, changes it with `change` and saves it, holding its
    /// lock, so changes from the agent, the web UI and the CLI never overwrite each other.
    pub fn update<T>(
        path: &Path,
        change: impl FnOnce(&mut ScheduleStore) -> Result<T>,
    ) -> Result<T> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut store = Self::load(path)?;
        let out = change(&mut store)?;
        store.save(path)?;
        Ok(out)
    }

    /// Adds `schedule`, replacing one of the same name.
    pub fn add(&mut self, schedule: Schedule) {
        self.schedules.retain(|s| s.name != schedule.name);
        self.schedules.push(schedule);
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.schedules.len();
        self.schedules.retain(|s| s.name != name);
        self.schedules.len() != before
    }

    pub fn get(&self, name: &str) -> Option<&Schedule> {
        self.schedules.iter().find(|s| s.name == name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Schedule> {
        self.schedules.iter_mut().find(|s| s.name == name)
    }
}

/// How a run ended, without keeping its step outputs on the schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub verdict: String,
    pub run_id: Option<String>,
    pub all_steps_done: Option<bool>,
}

impl Outcome {
    pub fn from_run(run: &crate::runs::RunRecord) -> Self {
        Self {
            verdict: run.verdict_line(),
            run_id: Some(run.id.clone()),
            all_steps_done: run.claims.is_empty().then(|| {
                !run.steps.is_empty()
                    && run
                        .steps
                        .iter()
                        .all(|s| matches!(s.state, crate::plan::StepState::Done { .. }))
            }),
        }
    }
}

/// Kept alongside the plan run's id so a run that goes on after the agent restarts is
/// still that schedule's (see [`Scheduler::adopt`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleLink {
    pub name: String,
    /// The schedule's `id`: one removed and added again under its name is another. Empty for
    /// a schedule an older release added, which `created_unix` alone tells apart.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub created_unix: i64,
    /// When the scheduler started this run: the schedule's `last_run_unix` while it runs.
    pub run_unix: i64,
}

impl ScheduleLink {
    /// The run `schedule` is starting, as [`Launch`] is given it.
    pub fn of(schedule: &Schedule) -> Self {
        Self {
            name: schedule.name.clone(),
            id: schedule.id.clone(),
            created_unix: schedule.created_unix,
            run_unix: schedule.last_run_unix.unwrap_or_default(),
        }
    }

    fn key(&self) -> Key {
        (self.name.clone(), self.created_unix, self.id.clone())
    }

    /// Records how this run ended on its schedule in the store at `path`, if that still records
    /// it as running, or as ended in the same evidence run: never on one that replaced it.
    pub fn record(&self, path: &Path, outcome: &Outcome) -> Result<()> {
        self.record_for(path, outcome.run_id.as_deref(), outcome)
    }

    // The scheduler also knows the launch id when no evidence was saved (e.g. a panic)
    // or the launcher saves its evidence under a separate id.
    fn record_for(&self, path: &Path, run_id: Option<&str>, outcome: &Outcome) -> Result<()> {
        let ended = Local::now();
        ScheduleStore::update(path, |store| {
            let schedule = store.get_mut(&self.name).filter(|s| {
                let recorded = s.last_run_id.is_some() && s.last_run_id == outcome.run_id;
                self.is_of(s, run_id) && (s.last_result.as_deref() == Some("running") || recorded)
            });
            if let Some(s) = schedule {
                // A slot can fall due between the last tick and the run's end.
                s.skip_due(&ended);
                s.active_run_id = None;
                s.last_result = Some(outcome.verdict.clone());
                s.last_all_steps_done = outcome.all_steps_done;
                s.last_run_id = outcome.run_id.clone();
                if let (Some(id), Some(status)) = (&outcome.run_id, s.last_status()) {
                    s.remember_run(id.clone(), self.run_unix, status);
                }
            }
            Ok(())
        })
    }

    /// `schedule` is the one that started this run, and still records it as running.
    fn runs_in(&self, schedule: &Schedule, run_id: &str) -> bool {
        self.is_of(schedule, Some(run_id)) && schedule.last_result.as_deref() == Some("running")
    }

    /// The launch matches. Only older running schedules lack the id; after completion
    /// `record_for` checks the saved evidence id instead.
    fn is_of(&self, schedule: &Schedule, run_id: Option<&str>) -> bool {
        schedule.key() == self.key()
            && schedule.last_run_unix == Some(self.run_unix)
            && (schedule.active_run_id.is_none() || schedule.active_run_id.as_deref() == run_id)
    }
}

/// The last result of a schedule whose run didn't go on as its own after the agent restarted
/// (see [`Scheduler::release_unheld`]).
pub const NOT_RESUMED: &str = "cancelled: the run didn't go on after the restart";

/// A run to await, until it ends with its [`Outcome`].
pub type Run = Pin<Box<dyn Future<Output = Outcome> + Send>>;

/// Starts one schedule's plan: checks it (peers, folders, checks...) and returns
/// the run to await, or why it can't start now. The schedule is given as of this run: its
/// `active_run_id` and `last_run_unix` identify the start (see [`ScheduleLink::of`]).
pub type Launch = Arc<dyn Fn(Schedule) -> Result<Run> + Send + Sync>;

/// One schedule, not another of its name: its name, `created_unix` and `id`.
type Key = (String, i64, String);

/// A reservation blocks other starts, but only a launched run (with its start time)
/// can skip slots. A failed launch must leave them available for retry.
type RunningSet = Arc<Mutex<HashMap<Key, Option<i64>>>>;

/// Removes a schedule from the running set however its run ends (even a panic).
struct Running {
    set: RunningSet,
    key: Key,
}

impl Running {
    /// Holds schedule `key` as running, unless it runs already.
    fn hold(set: &RunningSet, key: Key) -> Option<Self> {
        let mut running = set.lock().unwrap();
        let std::collections::hash_map::Entry::Vacant(slot) = running.entry(key.clone()) else {
            return None;
        };
        slot.insert(None);
        Some(Self {
            set: set.clone(),
            key,
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.key);
    }
}

/// Starts schedules when they are due (or on request), one run per schedule at a
/// time, and records each run's start and verdict in the store.
#[derive(Clone)]
pub struct Scheduler {
    path: PathBuf,
    launch: Launch,
    running: RunningSet,
    changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Runs that fell due before this were missed while the agent was off: their
    /// grace period counts from here, so peers have time to reconnect.
    started_unix: i64,
}

impl Scheduler {
    pub fn new(path: PathBuf, launch: Launch) -> Self {
        Self {
            path,
            launch,
            running: Arc::default(),
            changed: None,
            started_unix: Local::now().timestamp(),
        }
    }

    /// Calls `changed` whenever the scheduler records a start, verdict, skip, retry or miss.
    pub fn on_change(mut self, changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.changed = Some(changed);
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A run of a schedule named `name` is going, the one of that name now or one it replaced.
    pub fn is_running(&self, name: &str) -> bool {
        self.running.lock().unwrap().keys().any(|(n, ..)| n == name)
    }

    /// A run of `schedule` itself is going (not of one it replaced under its name).
    pub fn is_running_schedule(&self, schedule: &Schedule) -> bool {
        self.running.lock().unwrap().contains_key(&schedule.key())
    }

    /// Checks for due schedules every `tick`, the first time after one `tick` (so
    /// peers have reconnected). The store is read each time, so schedules added or
    /// changed while the agent runs are picked up.
    pub fn spawn(&self, tick: Duration) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + tick, tick);
            loop {
                ticks.tick().await;
                this.run_due(&Local::now());
            }
        })
    }

    /// Skips slots held by a running schedule and starts every other enabled schedule
    /// due at `now`, returning the names started. A run that can't start (e.g. its peer is
    /// offline) is tried again every [`RETRY_SECS`] for [`GRACE_SECS`], then
    /// counted as missed.
    pub fn run_due(&self, now: &DateTime<Local>) -> Vec<String> {
        let Ok(store) = ScheduleStore::load(&self.path) else {
            return Vec::new();
        };
        let mut started = Vec::new();
        for s in store.schedules.into_iter().filter(|s| s.due(now)) {
            if self.is_running_schedule(&s) {
                let key = s.key();
                let skipped = ScheduleStore::update(&self.path, |store| {
                    let Some(Some(start)) = self.running.lock().unwrap().get(&key).copied() else {
                        return Ok(false);
                    };
                    Ok(store.get_mut(&s.name).is_some_and(|current| {
                        current.key() == key
                            && current.last_run_unix == Some(start)
                            && current.skip_due(now)
                    }))
                });
                match skipped {
                    Ok(true) => self.notify(),
                    Ok(false) => {}
                    Err(e) => eprintln!("could not record skipped run of '{}': {e:#}", s.name),
                }
                continue;
            }
            let at = now.timestamp();
            let due_unix = s
                .next_run()
                .map_or(at, |t| t.timestamp())
                .max(self.started_unix);
            let could_not_start = |s: &mut Schedule, e: &anyhow::Error| {
                s.last_skip = None;
                s.last_all_steps_done = None;
                // This slot has no evidence. The previous run still has its own history link.
                s.last_run_id = None;
                if at - due_unix > GRACE_SECS {
                    s.last_result = Some(format!("missed: {e:#}"));
                    s.anchor_unix = Some(at);
                    s.retry_unix = None;
                } else {
                    s.last_result = Some(format!("not run yet (trying again): {e:#}"));
                    s.retry_unix = Some(at + RETRY_SECS);
                }
            };
            if let Ok(true) = self.start(&s, now, |s| s.due(now), could_not_start) {
                started.push(s.name);
            }
        }
        started
    }

    /// Runs schedule `name` now (enabled or not); fails if it is running or can't start.
    pub fn trigger(&self, name: &str) -> Result<()> {
        let store = ScheduleStore::load(&self.path)?;
        let schedule = store
            .get(name)
            .cloned()
            .with_context(|| format!("no schedule named '{name}'"))?;
        if self.is_running_schedule(&schedule) {
            bail!("schedule '{name}' is already running");
        }
        if !self.start(&schedule, &Local::now(), |_| true, |_, _| {})? {
            bail!("schedule '{name}' is already running, or was just removed or replaced");
        }
        Ok(())
    }

    /// Takes up `run`, identified by the checkpoint's `link` and `run_id`, before
    /// ticks or Run now can start the schedule again: the schedule is held as running until
    /// the run ends, and its verdict is recorded as any run's. Refused, leaving the schedule
    /// free and the run unrecorded, when the store can't be read or its schedule of that name
    /// isn't `link`'s or no longer records that run as running (it was removed, replaced or
    /// its run ended).
    pub fn adopt(&self, link: &ScheduleLink, run_id: &str, run: Run) -> Result<()> {
        let store = ScheduleStore::load(&self.path)?;
        if !store
            .get(&link.name)
            .is_some_and(|s| link.runs_in(s, run_id))
        {
            bail!(
                "schedule '{}' doesn't wait for this run any more",
                link.name
            );
        }
        let guard = Running::hold(&self.running, link.key())
            .with_context(|| format!("schedule '{}' is already running", link.name))?;
        self.finish(guard, link.clone(), run_id.to_owned(), run);
        self.notify();
        Ok(())
    }

    /// Ends the record of each schedule still recorded as running that no run holds, once at
    /// start after [`Self::adopt`] took up the runs that went on: its run didn't go on after the
    /// restart as this schedule's (an older release kept it without its link, its record
    /// couldn't be read or it couldn't go on), so it says so, with why when `lost` has its run.
    /// `lost` gives the link, run id and reason. A released schedule has no evidence run.
    pub fn release_unheld(&self, lost: &[(ScheduleLink, String, String)]) {
        let mut released = false;
        let result = ScheduleStore::update(&self.path, |store| {
            for s in &mut store.schedules {
                if s.last_result.as_deref() != Some("running") || self.is_running_schedule(s) {
                    continue;
                }
                let why = lost.iter().find(|(link, id, _)| link.runs_in(s, id));
                s.last_result = Some(match why {
                    Some((_, _, why)) => format!("{NOT_RESUMED}: {why}"),
                    None => NOT_RESUMED.to_owned(),
                });
                s.active_run_id = None;
                s.last_run_id = None;
                released = true;
            }
            Ok(())
        });
        match result {
            Ok(()) if released => self.notify(),
            Ok(()) => {}
            Err(e) => eprintln!("could not release the schedules no run holds: {e:#}"),
        }
    }

    /// Starts `schedule`. False, with nothing started or recorded, when it runs already or, as
    /// the store has it now, it was removed or replaced or isn't `ready` any more. It is
    /// recorded as running before it is launched, so a run that goes on after a restart finds
    /// its schedule waiting for it, and isn't launched when that can't be saved. When the launch
    /// fails, its record is put back with `failed`'s changes while the schedule is still held:
    /// they never land on a run started meanwhile.
    fn start(
        &self,
        schedule: &Schedule,
        now: &DateTime<Local>,
        ready: impl FnOnce(&Schedule) -> bool,
        failed: impl FnOnce(&mut Schedule, &anyhow::Error),
    ) -> Result<bool> {
        let name = &schedule.name;
        let Some(guard) = Running::hold(&self.running, schedule.key()) else {
            return Ok(false);
        };
        let run_id = crate::runs::new_run_id();
        let marked = ScheduleStore::update(&self.path, |store| {
            let current = store
                .get_mut(name)
                .filter(|s| s.key() == schedule.key() && ready(s));
            Ok(current.map(|s| {
                s.remember_last_run();
                let before = s.clone();
                s.last_run_unix = Some(now.timestamp());
                s.active_run_id = Some(run_id.clone());
                s.last_result = Some("running".into());
                s.last_all_steps_done = None;
                s.last_run_id = None;
                s.last_skip = None;
                s.retry_unix = None;
                (before, s.clone())
            }))
        })
        .with_context(|| format!("could not record that schedule '{name}' starts"))
        .inspect_err(|e| eprintln!("{e:#}"))?;
        let Some((before, starting)) = marked else {
            return Ok(false);
        };
        let link = ScheduleLink::of(&starting);
        let run = match (self.launch)(starting) {
            Ok(run) => run,
            Err(e) => {
                let put_back = ScheduleStore::update(&self.path, |store| {
                    if let Some(s) = store.get_mut(name).filter(|s| link.runs_in(s, &run_id)) {
                        s.last_run_unix = before.last_run_unix;
                        s.active_run_id = before.active_run_id;
                        s.last_result = before.last_result;
                        s.last_all_steps_done = before.last_all_steps_done;
                        s.last_run_id = before.last_run_id;
                        s.last_skip = before.last_skip;
                        s.retry_unix = before.retry_unix;
                        failed(s, &e);
                    }
                    Ok(())
                });
                if let Err(e) = put_back {
                    eprintln!("could not record schedule '{name}': {e:#}");
                }
                drop(guard);
                self.notify();
                return Err(e);
            }
        };
        self.notify();
        self.finish(guard, link, run_id, run);
        Ok(true)
    }

    /// Awaits `run` (one it started, or one [`Self::adopt`] took up), records its verdict and
    /// evidence run id on the schedule `link` names if that still records this run as running
    /// (never on one that replaced it), then frees the schedule and says it changed.
    fn finish(&self, guard: Running, link: ScheduleLink, run_id: String, run: Run) {
        self.running
            .lock()
            .unwrap()
            .insert(link.key(), Some(link.run_unix));
        let this = self.clone();
        tokio::spawn(async move {
            use futures_util::FutureExt;
            let outcome = std::panic::AssertUnwindSafe(run)
                .catch_unwind()
                .await
                .unwrap_or_else(|_| Outcome {
                    verdict: "cancelled: the run stopped unexpectedly".into(),
                    run_id: None,
                    all_steps_done: None,
                });
            if let Err(e) = link.record_for(&this.path, Some(&run_id), &outcome) {
                eprintln!("could not record schedule '{}': {e:#}", link.name);
            }
            drop(guard);
            this.notify();
        });
    }

    fn notify(&self) {
        if let Some(changed) = &self.changed {
            changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, LocalResult, NaiveDate, NaiveDateTime, Timelike, Utc};

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    /// Which steps wait for a person, and which sign-offs go to the boss's model, by the
    /// profile's settings and what the plan keeps for its owner.
    #[test]
    fn a_plans_waits_for_a_person_follow_its_options_and_the_profiles_settings() {
        use crate::profile::{PlanMerge, Profile};

        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let listed = |text: &str, delegate_signoffs: bool, plan_merge: PlanMerge| {
            profile.set_delegate_signoffs(delegate_signoffs).unwrap();
            profile.set_plan_merge(plan_merge).unwrap();
            let plan = crate::plan::Plan::parse(text).unwrap();
            let found = person_waits(&plan, &profile, &[], &Default::default());
            let warnings = |steps: Vec<StepWait>| -> Vec<String> {
                steps.into_iter().map(|wait| wait.warning).collect()
            };
            (warnings(found.waits), warnings(found.delegated))
        };
        let waits = |what: &str| {
            let warning =
                format!("each run waits for {what}, and the schedule skips its slots meanwhile");
            (vec![warning], Vec::new())
        };
        let none = (Vec::new(), Vec::new());
        let (owner, auto) = (PlanMerge::Owner, PlanMerge::Auto);

        let mine = "work @w Do it\nconfirm after work approve @me Good?";
        let yours = waits("your sign-off in step confirm");
        assert_eq!(listed(mine, false, auto), yours);
        assert_eq!(
            listed(mine, true, auto),
            (
                Vec::new(),
                vec!["the sign-off in step confirm goes to the boss's model".to_owned()]
            )
        );
        for kept in [
            "work @w Do it\nconfirm after work approve @me delegate=off Good?",
            "delegate: off\nwork @w Do it\nconfirm after work approve @me Good?",
            "draft @w Propose a mail\nconfirm after draft approve @me Send it?\n\
             send after confirm @workiq apply=draft",
        ] {
            assert_eq!(listed(kept, true, auto), yours, "{kept}");
        }
        assert_eq!(
            listed(
                "work @w Do it\nconfirm after work approve @carol Good?",
                true,
                auto
            ),
            waits("carol's sign-off in step confirm")
        );

        let ship = |option: &str| format!("work @w:app Do it\nship after work pr @w:app{option}");
        let merge = waits("you to merge the pull request of step ship");
        assert_eq!(listed(&ship(" merge=owner"), true, auto), merge);
        assert_eq!(listed(&ship(""), true, owner), merge);
        assert_eq!(
            listed(&ship(" merge=hold"), true, auto),
            waits("you to release the held merge in step ship")
        );
        assert_eq!(listed(&ship(""), true, auto), none);
        assert_eq!(listed("work @w Do it", false, owner), none);
    }

    /// Issue #4620: with a boss that merges and signs off by itself, a scheduled plan waits for
    /// its owner where its project or a repository keeps either, or a setting can't be read, and
    /// its sign-off isn't said to go to the boss's model. Work in another repository doesn't.
    #[test]
    fn a_scheduled_plan_waits_for_its_owner_where_a_project_or_repository_keeps_it() {
        use crate::owner_keeps::tests::{free_boss, set_project, set_repo, setting};

        let dir = tempfile::tempdir().unwrap();
        let profile = free_boss(dir.path());
        let peers = [crate::project::tests::peer(
            "w",
            &[("web", "acme/web"), ("app", "acme/app")],
        )];
        let waits = |project: &str, folder: &str| {
            let text = format!(
                "{project}work @w:{folder} Do it\nok after work approve @me Good?\n\
                 ship after ok pr @w:{folder}"
            );
            let plan = crate::plan::Plan::parse(&text).unwrap();
            let found = person_waits(&plan, &profile, &peers, &Default::default());
            let steps =
                |waits: Vec<StepWait>| waits.into_iter().map(|w| w.step).collect::<Vec<_>>();
            (steps(found.waits), steps(found.delegated))
        };
        let kept = (vec!["ok".to_owned(), "ship".to_owned()], Vec::new());
        let free = (Vec::new(), vec!["ok".to_owned()]);
        let shop = "project: shop\n";

        set_project(&profile, setting(true));
        assert_eq!(waits(shop, "web"), kept);
        assert_eq!(waits("", "web"), free);
        set_project(&profile, setting(false));
        assert_eq!(waits(shop, "web"), free);
        set_repo(&profile, setting(true));
        assert_eq!(waits("", "web"), kept);
        assert_eq!(waits("", "app"), free);
        std::fs::write(profile.projects_path(), "{").unwrap();
        assert_eq!(waits(shop, "app"), kept);
    }

    #[test]
    fn a_schedule_without_claims_uses_step_states_and_keeps_cancellation() {
        use crate::plan::{Plan, StepState};
        use crate::runs::RunRecord;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let text = "one @worker Check one\ntwo @worker Check two";
        let plan = Plan::parse(text).unwrap();
        let done = StepState::Done {
            peer: "worker".into(),
            output: "ok".into(),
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
        let skipped = StepState::Skipped {
            reason: "not needed".into(),
        };
        let cancelled = StepState::Cancelled {
            peer: None,
            by: "boss".into(),
            why: None,
        };
        for (second, expected) in [
            (done.clone(), "unverified"),
            (StepState::failed(None, "check failed".into()), "failed"),
            (skipped, "failed"),
            (cancelled, "cancelled"),
        ] {
            let states = [("one".into(), done.clone()), ("two".into(), second)].into();
            let run = RunRecord::new("boss", "id", text, &plan, &states, 0);
            let mut schedule = Schedule::new("smoke", "every 1h", text, "").unwrap();
            schedule.last_run_unix = Some(schedule.created_unix);
            schedule.last_result = Some("running".into());
            assert_eq!(schedule.last_status(), Some("running"));
            let link = ScheduleLink::of(&schedule);
            let mut store = ScheduleStore::default();
            store.add(schedule);
            store.save(&path).unwrap();
            link.record(&path, &Outcome::from_run(&run)).unwrap();
            let mut saved = ScheduleStore::load(&path).unwrap().schedules.remove(0);
            assert_eq!(saved.last_result, Some(run.verdict_line()));
            assert_eq!(saved.last_status(), Some(expected), "{states:?}");
            assert_eq!(saved.recent_runs[0].status, expected, "{states:?}");
            if expected != "cancelled" {
                // A conflicting count must not override the recorded step states.
                let count = if expected == "failed" { "2/2" } else { "1/2" };
                saved.last_result = Some(format!("NO CLAIMS: {count} steps done"));
                assert_eq!(saved.last_status(), Some(expected), "{states:?}");
            }
        }
    }

    #[test]
    fn older_schedules_without_claims_are_unverified_only_for_a_complete_nonempty_count() {
        let mut schedule = Schedule::new("smoke", "every 1h", "check @worker Check", "").unwrap();
        for (count, expected) in [
            ("12/12", "unverified"),
            ("0/1", "failed"),
            ("1/2", "failed"),
            ("2/1", "failed"),
            ("0/0", "failed"),
            ("bad/bad", "failed"),
            ("+1/1", "failed"),
            ("", "failed"),
        ] {
            schedule.last_result = Some(format!(
                "NO CLAIMS: {count} steps done (add claim: lines to prove something)"
            ));
            assert_eq!(schedule.last_status(), Some(expected), "{count}");
        }
        // A pull request merged with its checks passed proves no claim either.
        schedule.last_result =
            Some("no claims; pull request #7 merged at abc with its checks passed".into());
        for (all_steps_done, expected) in [
            (None, "unverified"),
            (Some(true), "unverified"),
            (Some(false), "failed"),
        ] {
            schedule.last_all_steps_done = all_steps_done;
            assert_eq!(schedule.last_status(), Some(expected), "{all_steps_done:?}");
        }
    }

    #[test]
    fn a_saved_run_an_older_release_called_passed_loads_as_unverified_without_claims() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        for (verdict, expected) in [
            ("NO CLAIMS: 1/1 steps done", "unverified"),
            ("PASS: 1/1 claims proven, 1/1 steps done", "passed"),
        ] {
            let mut old = Schedule::new("smoke", "every 1h", "check @worker Check", "").unwrap();
            let ran_unix = old.created_unix;
            old.last_run_unix = Some(ran_unix);
            old.last_result = Some(verdict.into());
            old.last_run_id = Some("run-2".into());
            old.remember_run("run-1".into(), ran_unix, "failed");
            old.remember_run("run-2".into(), ran_unix, "passed");
            let mut store = ScheduleStore::default();
            store.add(old);
            store.save(&path).unwrap();
            let saved = ScheduleStore::load(&path).unwrap().schedules.remove(0);
            assert_eq!(saved.last_status(), Some(expected));
            assert_eq!(saved.recent_runs[0].status, expected);
            assert_eq!(saved.recent_runs[1].status, "failed");
        }
    }

    /// Issue #4569: each past run an older release called passed gets its status from its saved
    /// record, not only the last one, once: what this release saves isn't corrected again.
    #[test]
    fn past_runs_an_older_release_called_passed_are_corrected_from_their_records_once() {
        use crate::plan::{Plan, StepState};
        use crate::runs::RunRecord;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let runs = dir.path().join("runs");
        let done = StepState::Done {
            peer: "worker".into(),
            output: "ok".into(),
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
        let mut old = Schedule::new("smoke", "every 1h", "check @worker Check", "").unwrap();
        let ran_unix = old.created_unix;
        for (id, text) in [
            (
                "run-claimed",
                "claim: C-1 it works\none @worker claims=C-1 Check",
            ),
            ("run-claimless", "one @worker Check"),
        ] {
            let plan = Plan::parse(text).unwrap();
            let states = [("one".into(), done.clone())].into();
            let mut run = RunRecord::new("boss", "id", text, &plan, &states, 0);
            run.id = id.into();
            run.save(&runs).unwrap();
            old.remember_run(id.into(), ran_unix, "passed");
        }
        old.remember_run("run-gone".into(), ran_unix, "passed");
        old.remember_run("run-failed".into(), ran_unix, "failed");
        old.remember_run("run-last".into(), ran_unix, "passed");
        old.last_run_unix = Some(ran_unix);
        old.last_result = Some("PASS: 1/1 claims proven, 1/1 steps done".into());
        old.last_run_id = Some("run-last".into());
        let store = serde_json::json!({ "schedules": [old] });
        std::fs::write(&path, store.to_string()).unwrap();

        let statuses = || {
            let saved = ScheduleStore::load(&path).unwrap().schedules.remove(0);
            let runs = saved.recent_runs.into_iter();
            runs.map(|run| (run.id, run.status)).collect::<Vec<_>>()
        };
        let expected = [
            ("run-last", "passed"),
            ("run-failed", "failed"),
            ("run-gone", "unknown"),
            ("run-claimless", "unverified"),
            ("run-claimed", "passed"),
        ]
        .map(|(id, status)| (id.to_owned(), status.to_owned()));
        assert_eq!(statuses(), expected);

        ScheduleStore::update(&path, |_| Ok(())).unwrap();
        std::fs::remove_dir_all(&runs).unwrap();
        assert_eq!(statuses(), expected);
    }

    #[test]
    fn a_posix_rule_that_looks_like_a_zone_isnt_named() {
        let named = |zone: &str| {
            iana_name(zone, |name| {
                ["America/New_York", "Etc/GMT+5", "UTC"].contains(&name)
            })
        };
        for (zone, name) in [
            (":America/New_York", "America/New_York"),
            ("/usr/share/zoneinfo/America/New_York", "America/New_York"),
            ("Etc/GMT+5\n", "Etc/GMT+5"),
            ("UTC", "UTC"),
        ] {
            assert_eq!(named(zone).as_deref(), Some(name), "{zone:?}");
        }
        for rule in ["UTC-2", "EST5EDT4", "", ":/etc/localtime"] {
            assert_eq!(named(rule), None, "{rule:?}");
        }
    }

    #[test]
    fn an_invalid_schedule_name_explains_the_schedule_rules_not_profiles() {
        for bad in ["qa bad name", ".hidden", "", &"x".repeat(65)] {
            let err =
                Schedule::new(bad, "daily 09:00", "note @worker Read README.md", "").unwrap_err();
            let message = format!("{err:#}");
            assert!(
                message.contains("Use letters, digits, '-', '_' or '.' in the schedule's name")
            );
            assert!(!message.contains("profile"), "{message}");
        }
        Schedule::new("qa-1_a.b", "daily 09:00", "note @worker Read README.md", "").unwrap();
    }

    #[test]
    fn when_reads_intervals_times_and_days() {
        use Weekday::*;
        let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap();
        assert_eq!(When::parse("every 30m").unwrap(), When::Every(30));
        assert_eq!(When::parse("Every 2 hours").unwrap(), When::Every(120));
        assert_eq!(When::parse("1d").unwrap(), When::Every(1440));
        let daily = When::At {
            days: vec![],
            time: nine,
        };
        assert_eq!(When::parse("daily 09:00").unwrap(), daily);
        assert_eq!(When::parse("every day at 09:00").unwrap(), daily);
        assert_eq!(When::parse("09:00").unwrap(), daily);
        assert_eq!(
            When::parse("weekdays 09:00").unwrap(),
            When::At {
                days: vec![Mon, Tue, Wed, Thu, Fri],
                time: nine
            }
        );
        assert_eq!(
            When::parse("every mon,fri at 09:00").unwrap(),
            When::At {
                days: vec![Mon, Fri],
                time: nine
            }
        );
        assert_eq!(
            When::parse("fri,mon 09:00").unwrap(),
            When::parse("mon,fri 09:00").unwrap(),
            "the order the days are written in doesn't matter"
        );
        assert_eq!(
            When::parse("mon, wed 17:00").unwrap(),
            When::parse("mon,wed 17:00").unwrap()
        );
        assert_eq!(
            When::parse("every mon,  wed, fri at 09:00").unwrap(),
            When::parse("mon,wed,fri 09:00").unwrap()
        );
        for bad in [
            "mon wed 17:00",
            "every 2m",
            "every 30s",
            "daily 25:00",
            "funday 09:00",
            "",
            "now",
        ] {
            assert!(When::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn next_run_follows_the_last_run() {
        // 2026-11-20 is a Friday.
        let friday_noon = at("2026-11-20T12:00:00Z");
        assert_eq!(
            When::parse("every 30m").unwrap().next_after(&friday_noon),
            at("2026-11-20T12:30:00Z")
        );
        let daily = When::parse("daily 09:00").unwrap();
        assert_eq!(daily.next_after(&friday_noon), at("2026-11-21T09:00:00Z"));
        assert_eq!(
            daily.next_after(&at("2026-11-20T08:59:00Z")),
            at("2026-11-20T09:00:00Z")
        );
        assert_eq!(
            When::parse("weekdays 09:00")
                .unwrap()
                .next_after(&friday_noon),
            at("2026-11-23T09:00:00Z"),
            "skips the weekend"
        );
        assert_eq!(
            When::parse("sun 18:30").unwrap().next_after(&friday_noon),
            at("2026-11-22T18:30:00Z")
        );
    }

    // Berlin's 2026 transitions, independent of the test machine's local zone.
    #[derive(Clone, Copy)]
    struct Berlin2026;

    impl TimeZone for Berlin2026 {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Self
        }

        fn offset_from_local_date(&self, date: &NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_utc_date(&self, date: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let winter = FixedOffset::east_opt(3600).unwrap();
            let summer = FixedOffset::east_opt(7200).unwrap();
            match (local.month(), local.day(), local.hour()) {
                (3, 29, 2) => LocalResult::None,
                (10, 25, 2) => LocalResult::Ambiguous(summer, winter),
                t if ((3, 29, 3)..(10, 25, 2)).contains(&t) => LocalResult::Single(summer),
                _ => LocalResult::Single(winter),
            }
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            let summer = ((3, 29, 1)..(10, 25, 1)).contains(&(utc.month(), utc.day(), utc.hour()));
            FixedOffset::east_opt(if summer { 7200 } else { 3600 }).unwrap()
        }
    }

    #[test]
    fn a_time_in_the_spring_gap_runs_once_at_the_first_valid_minute() {
        let daily = When::parse("daily 02:30").unwrap();
        let before = Berlin2026.with_ymd_and_hms(2026, 3, 28, 2, 30, 0).unwrap();
        let run = daily.next_after(&before);
        assert_eq!(run.to_rfc3339(), "2026-03-29T03:00:00+02:00");
        assert_eq!(
            daily.next_after(&run).to_rfc3339(),
            "2026-03-30T02:30:00+02:00"
        );
        assert_eq!(When::parse("sun 02:30").unwrap().next_after(&before), run);
    }

    #[test]
    fn a_repeated_autumn_time_runs_only_at_its_first_occurrence() {
        let daily = When::parse("daily 02:30").unwrap();
        let before = Berlin2026.with_ymd_and_hms(2026, 10, 24, 2, 30, 0).unwrap();
        let run = daily.next_after(&before);
        assert_eq!(run.to_rfc3339(), "2026-10-25T02:30:00+02:00");
        assert_eq!(
            daily.next_after(&run).to_rfc3339(),
            "2026-10-26T02:30:00+01:00"
        );
    }

    #[test]
    fn an_overlapping_run_skips_the_adjusted_clock_change_slot_only_once() {
        for (month, day, slot, offset) in [(3, 29, "03:00", "+02:00"), (10, 25, "02:30", "+01:00")]
        {
            let mut schedule =
                Schedule::new("nightly", "daily 02:30", "check @worker Check", "").unwrap();
            let when = When::parse(&schedule.when).unwrap();
            let start = Berlin2026
                .with_ymd_and_hms(2026, month, day - 1, 2, 30, 0)
                .unwrap();
            schedule.created_unix = start.timestamp() - 3600;
            schedule.last_run_unix = Some(start.timestamp());
            let due = schedule.next_slot(&when, &Berlin2026).unwrap();
            assert_eq!(
                due.to_rfc3339(),
                format!("2026-{month:02}-{day}T{slot}:00+02:00")
            );
            assert!(!schedule.skip_due(&(due - chrono::Duration::seconds(1))));
            assert!(schedule.skip_due(&due));
            let end = Berlin2026
                .with_ymd_and_hms(2026, month, day, 4, 0, 0)
                .unwrap();
            assert!(!schedule.skip_due(&end));
            assert_eq!(
                schedule.last_skip.as_ref().unwrap().due_unix,
                due.timestamp()
            );
            assert_eq!(
                schedule.next_slot(&when, &Berlin2026).unwrap().to_rfc3339(),
                format!("2026-{month:02}-{}T02:30:00{offset}", day + 1)
            );
        }
    }

    #[tokio::test]
    async fn the_scheduler_runs_due_schedules_once_at_a_time_and_records_verdicts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let plan = "check @worker Report the health of the service";
        let mut store = ScheduleStore::default();
        let mut hourly = Schedule::new("hourly", "every 1h", plan, "plan.txt").unwrap();
        hourly.created_unix -= 2 * 3600;
        let mut off = hourly.clone();
        off.name = "off".into();
        off.enabled = false;
        let mut offline = hourly.clone();
        offline.name = "offline".into();
        offline.created_unix += 30 * 60; // due half an hour ago: well inside the grace period
        let mut downtime = offline.clone();
        downtime.name = "offline-long".into();
        downtime.created_unix -= 2 * 86400; // fell due while the agent was off
        let mut boom = hourly.clone();
        boom.name = "boom".into();
        boom.enabled = false;
        let nightly_hour = (Local::now().hour() + 12) % 24;
        let nightly =
            Schedule::new("nightly", &format!("daily {nightly_hour:02}:00"), plan, "").unwrap();
        for s in [hourly, off, offline, downtime, boom, nightly] {
            store.add(s);
        }
        store.save(&path).unwrap();
        assert!(Schedule::new("bad", "every 1h", "not a plan", "").is_err());
        assert!(Schedule::new("../x", "every 1h", plan, "").is_err());

        let (release, wait) = tokio::sync::watch::channel(false);
        let launch: Launch = Arc::new(move |s: Schedule| {
            if s.name.starts_with("offline") {
                bail!("worker is not connected");
            }
            let mut wait = wait.clone();
            Ok(Box::pin(async move {
                wait.wait_for(|go| *go).await.unwrap();
                if s.name == "boom" {
                    panic!("the run panics");
                }
                Outcome {
                    verdict: format!("PASS: ran {}", s.name),
                    run_id: Some(format!("run-{}", s.name)),
                    all_steps_done: None,
                }
            }))
        });
        let scheduler = Scheduler::new(path.clone(), launch);
        let now = Local::now();
        assert_eq!(
            scheduler.run_due(&now),
            ["hourly"],
            "only due, enabled ones that can start"
        );
        let saved = ScheduleStore::load(&path).unwrap();
        let hourly = saved.get("hourly").unwrap();
        assert_eq!(hourly.last_status(), Some("running"));
        assert!(!hourly.due(&now), "next run is an hour later");
        assert!(scheduler.trigger("hourly").is_err(), "already running");
        assert!(scheduler.trigger("missing").is_err());

        // A due run that can't start is tried again later, then counted as missed.
        let offline = saved.get("offline").unwrap().clone();
        assert!(
            offline
                .last_result
                .as_deref()
                .unwrap()
                .starts_with("not run yet (trying again): worker is not connected")
        );
        assert!(offline.last_run_unix.is_none(), "it didn't run");
        assert!(!offline.due(&(now + chrono::Duration::seconds(60))));
        assert!(offline.due(&(now + chrono::Duration::seconds(RETRY_SECS + 1))));
        let downtime = saved.get("offline-long").unwrap();
        assert_eq!(
            downtime.last_status(),
            Some("not-run"),
            "its peers get time to reconnect after a restart"
        );
        let later = now + chrono::Duration::hours(2);
        assert!(
            scheduler.run_due(&later).is_empty(),
            "hourly is still running (no overlap); offline can't start"
        );
        let offline = ScheduleStore::load(&path)
            .unwrap()
            .get("offline")
            .unwrap()
            .clone();
        assert_eq!(offline.last_status(), Some("missed"), "over an hour late");
        assert_eq!(
            offline.next_run().unwrap().timestamp(),
            later.timestamp() + 3600,
            "counts from the miss"
        );
        let err = scheduler.trigger("offline").unwrap_err().to_string();
        assert!(err.contains("not connected"), "Run now says why: {err}");

        // A run that panics still frees its schedule.
        scheduler.trigger("boom").unwrap();
        release.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while scheduler.is_running("hourly") || scheduler.is_running("boom") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = ScheduleStore::load(&path).unwrap();
        let hourly = saved.get("hourly").unwrap();
        assert_eq!(hourly.last_result.as_deref(), Some("PASS: ran hourly"));
        assert_eq!(
            (hourly.last_status(), hourly.last_run_id.as_deref()),
            (Some("passed"), Some("run-hourly"))
        );
        let mut cancelled = hourly.clone();
        cancelled.last_result = Some("CANCELLED: 1/2 claims proven, 1/2 steps done".into());
        assert_eq!(cancelled.last_status(), Some("cancelled"));
        assert_eq!(
            saved.get("boom").unwrap().last_status(),
            Some("cancelled"),
            "not stuck at running"
        );
        assert!(saved.get("nightly").unwrap().last_run_unix.is_none());

        // Pausing and resuming counts from the resume, without a made-up last run.
        ScheduleStore::update(&path, |store| {
            let s = store.get_mut("off").unwrap();
            s.set_enabled(true);
            Ok(())
        })
        .unwrap();
        let off = ScheduleStore::load(&path)
            .unwrap()
            .get("off")
            .unwrap()
            .clone();
        assert!(off.last_run_unix.is_none() && !off.due(&Local::now()));
        assert_eq!(off.next_runs(3).len(), 3);
        assert_eq!(when_parts("weekdays 08:30").unwrap()["days"][0], "mon");
        assert_eq!(when_parts("every 2h").unwrap()["every_minutes"], 120);
        let from = Local::now();
        let next = upcoming("every 2h", &from, 3).unwrap();
        assert_eq!(
            next.iter()
                .map(|t| t.timestamp() - from.timestamp())
                .collect::<Vec<_>>(),
            [7200, 14400, 21600]
        );
        assert!(upcoming("every 1m", &from, 3).is_err());
    }

    #[tokio::test]
    async fn a_schedule_keeps_its_five_latest_saved_runs_once_each() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let mut store = ScheduleStore::default();
        store.add(Schedule::new("smoke", "every 1h", "check @worker Check", "").unwrap());
        store.save(&path).unwrap();
        let file = path.clone();
        let launch: Launch = Arc::new(move |s| {
            let outcome = Outcome {
                verdict: if s.recent_runs.is_empty() {
                    "FAIL: first".into()
                } else {
                    "PASS: later".into()
                },
                run_id: s.active_run_id.clone(),
                all_steps_done: None,
            };
            ScheduleLink::of(&s).record(&file, &outcome)?;
            Ok(Box::pin(async move { outcome }))
        });
        let scheduler = Scheduler::new(path.clone(), launch);
        let mut ids = Vec::new();
        for n in 0..6 {
            scheduler.trigger("smoke").unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while scheduler.is_running("smoke") {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let s = ScheduleStore::load(&path).unwrap().schedules.remove(0);
            ids.insert(0, s.last_run_id.unwrap());
            ids.truncate(5);
            let recent: Vec<_> = s.recent_runs.iter().map(|run| run.id.as_str()).collect();
            assert_eq!(recent, ids);
            let expected = if n == 0 { "failed" } else { "passed" };
            assert_eq!(s.recent_runs[0].status, expected);
        }

        let saved = || ScheduleStore::load(&path).unwrap().schedules.remove(0);
        let previous = saved();
        let offline = Scheduler::new(path.clone(), Arc::new(|_| bail!("worker is offline")));
        assert!(offline.run_due(&previous.next_run().unwrap()).is_empty());
        let retry = saved();
        assert_eq!(retry.last_status(), Some("not-run"));
        assert_eq!(retry.last_run_id, None);
        assert_eq!(retry.recent_runs, previous.recent_runs);
    }

    #[tokio::test]
    async fn a_schedule_from_an_older_release_keeps_its_last_run_when_the_next_one_starts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        for (last_result, status) in [
            ("PASS: 1/1 claims proven", "passed"),
            ("NO CLAIMS: 0/1 steps done", "failed"),
            ("NO CLAIMS: 1/1 steps done", "unverified"),
            ("not run yet (trying again): worker is offline", "unknown"),
        ] {
            for online in [false, true] {
                let mut old =
                    Schedule::new("smoke", "every 1h", "check @worker Check", "").unwrap();
                let ran_unix = old.created_unix;
                old.last_run_unix = Some(ran_unix);
                old.last_result = Some(last_result.into());
                old.last_run_id = Some("run-old".into());
                let due = old.next_run().unwrap();
                let old = serde_json::to_value(&old).unwrap();
                assert!(
                    old.get("recent_runs").is_none(),
                    "as an older release saved it"
                );
                let store = serde_json::json!({ "schedules": [old] });
                std::fs::write(&path, store.to_string()).unwrap();

                let launch: Launch = Arc::new(move |_| {
                    if !online {
                        bail!("worker is offline");
                    }
                    Ok(Box::pin(std::future::pending()))
                });
                let scheduler = Scheduler::new(path.clone(), launch);
                assert_eq!(scheduler.run_due(&due).len(), usize::from(online));
                let saved = ScheduleStore::load(&path).unwrap().schedules.remove(0);
                assert_eq!(saved.last_run_id, None);
                let kept = RecentRun {
                    id: "run-old".into(),
                    started_unix: ran_unix,
                    status: status.into(),
                };
                assert_eq!(saved.recent_runs, [kept], "{last_result}, online: {online}");
            }
        }
    }

    /// A schedule removed and added again within a second is another: a run of the old one
    /// neither holds the new one nor is recorded on it, and it can't start in the old one's
    /// place. A schedule and a run's link an older release kept, without ids, still go together.
    #[tokio::test]
    async fn a_schedule_replaced_within_a_second_is_another_and_older_links_still_match() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let plan = "check @worker Report the health of the service";
        let mut old = Schedule::new("nightly", "every 1h", plan, "").unwrap();
        old.created_unix = 1_700_000_000;
        let mut new = Schedule::new("nightly", "every 1h", plan, "").unwrap();
        new.created_unix = old.created_unix;
        let mut legacy = old.clone();
        legacy.name = "legacy".into();
        legacy.last_run_unix = Some(old.created_unix);
        legacy.last_result = Some("running".into());
        let mut legacy = serde_json::to_value(&legacy).unwrap();
        legacy.as_object_mut().unwrap().remove("id").unwrap();
        let store = serde_json::json!({ "schedules": [old, legacy] });
        std::fs::write(&path, store.to_string()).unwrap();

        let (release, wait) = tokio::sync::watch::channel(false);
        let ends = move |id: String| -> Run {
            let mut wait = wait.clone();
            Box::pin(async move {
                wait.wait_for(|go| *go).await.unwrap();
                Outcome {
                    verdict: "PASS: 1/1 claims proven".into(),
                    run_id: Some(format!("run-{id}")),
                    all_steps_done: None,
                }
            })
        };
        let launched = ends.clone();
        let launch: Launch = Arc::new(move |s: Schedule| Ok(launched(s.id)));
        let scheduler = Scheduler::new(path.clone(), launch);
        let link: ScheduleLink = serde_json::from_value(serde_json::json!({
            "name": "legacy", "created_unix": old.created_unix, "run_unix": old.created_unix,
        }))
        .unwrap();
        scheduler
            .adopt(&link, "run-legacy", ends("legacy".into()))
            .unwrap();

        scheduler.trigger("nightly").unwrap();
        ScheduleStore::update(&path, |store| {
            store.add(new.clone());
            Ok(())
        })
        .unwrap();
        assert!(scheduler.is_running_schedule(&old) && !scheduler.is_running_schedule(&new));
        let stale = scheduler.start(&old, &Local::now(), |_| true, |_, _| {});
        assert!(!stale.unwrap(), "the store has another schedule now");
        let saved = |name: &str| {
            let store = ScheduleStore::load(&path).unwrap();
            store.get(name).unwrap().clone()
        };
        assert_eq!(saved("nightly"), new, "nothing of the old one's run");
        scheduler.trigger("nightly").unwrap();
        release.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while scheduler.is_running("nightly") || scheduler.is_running("legacy") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            saved("nightly").last_run_id,
            Some(format!("run-{}", new.id))
        );
        assert_eq!(saved("legacy").last_run_id.as_deref(), Some("run-legacy"));
    }

    /// A schedule is saved as running before its run is launched, so the run's link finds it
    /// waiting after a restart, and nothing is launched when that can't be saved. A tick that
    /// loses a due schedule to Run now is skipped, leaving the live run's record, and a tick's
    /// failed start is recorded before Run now can start the schedule.
    #[tokio::test]
    async fn a_start_is_saved_before_it_launches_and_never_overwrites_a_live_run() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let mut due = Schedule::new("hourly", "every 1h", "check @worker Check", "").unwrap();
        due.created_unix -= 2 * 3600;
        let mut store = ScheduleStore::default();
        store.add(due.clone());
        store.save(&path).unwrap();
        let saved = |path: &Path| {
            let store = ScheduleStore::load(path).unwrap();
            store.get("hourly").unwrap().clone()
        };

        let (release, wait) = tokio::sync::watch::channel(false);
        let online = Arc::new(Mutex::new(false));
        let launches = Arc::new(Mutex::new(0));
        let me = Arc::new(std::sync::OnceLock::<Scheduler>::new());
        let launch: Launch = {
            let (path, online, launches, me) =
                (path.clone(), online.clone(), launches.clone(), me.clone());
            Arc::new(move |s: Schedule| {
                *launches.lock().unwrap() += 1;
                let id = s.active_run_id.as_deref().expect("reserved before launch");
                let stored = saved(&path);
                assert_eq!(stored.active_run_id.as_deref(), Some(id), "saved first");
                assert!(ScheduleLink::of(&s).runs_in(&stored, id));
                if !*online.lock().unwrap() {
                    let run_now = me.get().unwrap().trigger("hourly").unwrap_err();
                    assert!(run_now.to_string().contains("already running"));
                    // A tick during a slow launch must not consume a slot if the launch fails.
                    let later = s.next_run().unwrap();
                    assert!(me.get().unwrap().run_due(&later).is_empty());
                    bail!("worker is not connected");
                }
                let mut wait = wait.clone();
                Ok(Box::pin(async move {
                    wait.wait_for(|go| *go).await.unwrap();
                    Outcome {
                        verdict: "PASS: 1/1 claims proven".into(),
                        run_id: Some("run-1".into()),
                        all_steps_done: None,
                    }
                }))
            })
        };
        let scheduler = Scheduler::new(path.clone(), launch.clone());
        assert!(me.set(scheduler.clone()).is_ok());
        let now = Local::now();
        assert!(scheduler.run_due(&now).is_empty());
        let failed = saved(&path);
        assert_eq!(failed.last_status(), Some("not-run"), "{failed:?}");
        assert_eq!(failed.last_run_unix, None, "it didn't run");
        assert_eq!(failed.active_run_id, None);
        assert_eq!(failed.retry_unix, Some(now.timestamp() + RETRY_SECS));
        assert_eq!(failed.next_run(), due.next_run(), "still due for retry");

        *online.lock().unwrap() = true;
        scheduler.trigger("hourly").unwrap();
        let running = saved(&path);
        assert_eq!(running.last_status(), Some("running"));
        // The tick read the schedule as due before Run now started it.
        let tick = || scheduler.start(&due, &now, |s| s.due(&now), |_, _| panic!("no failure"));
        assert!(!tick().unwrap(), "held by the live run");
        assert_eq!(saved(&path), running);
        release.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while scheduler.is_running("hourly") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!tick().unwrap(), "not due any more");
        assert_eq!(saved(&path).last_run_id.as_deref(), Some("run-1"));
        assert_eq!(saved(&path).active_run_id, None);
        assert_eq!(*launches.lock().unwrap(), 2);

        let unwritable = Scheduler::new(path.join("schedules.json"), launch);
        assert!(unwritable.start(&due, &now, |_| true, |_, _| {}).is_err());
        assert!(!unwritable.is_running("hourly"));
        assert_eq!(*launches.lock().unwrap(), 2, "not launched unsaved");
    }

    /// A run that went on after a restart holds its own schedule, not another one running the
    /// same plan, before ticks or Run now can start it again; its end, a cancellation too, is
    /// recorded on that schedule alone. A link to a schedule that was replaced, or whose run
    /// already ended, leaves it free; a schedule without one (an older release's run) is free
    /// too, and at start its record says its run didn't go on after the restart, with why when
    /// it is known; and a schedule that replaces one keeps its own record when the old run ends.
    #[tokio::test]
    async fn a_run_that_went_on_after_a_restart_holds_its_own_schedule_until_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.json");
        let plan = "check @worker Report the health of the service";
        let ran_unix = Local::now().timestamp() - 2 * 3600;
        let mut store = ScheduleStore::default();
        for name in ["nightly", "hourly", "ended", "replaced", "swapped"] {
            let mut s = Schedule::new(name, "every 1h", plan, "").unwrap();
            s.created_unix -= 3 * 3600;
            s.last_run_unix = Some(ran_unix);
            s.last_result = Some(if name == "ended" {
                "PASS: 1/1 claims proven".into()
            } else {
                "running".into()
            });
            store.add(s);
        }
        store.save(&path).unwrap();
        let link = |name: &str| ScheduleLink::of(store.get(name).unwrap());

        let (release, wait) = tokio::sync::watch::channel(false);
        let ends = |verdict: String, run_id: &str| -> Run {
            let (mut wait, run_id) = (wait.clone(), run_id.to_owned());
            Box::pin(async move {
                wait.wait_for(|go| *go).await.unwrap();
                Outcome {
                    verdict,
                    run_id: Some(run_id),
                    all_steps_done: None,
                }
            })
        };
        let launches = wait.clone();
        let launch: Launch = Arc::new(move |s: Schedule| {
            let mut wait = launches.clone();
            Ok(Box::pin(async move {
                wait.wait_for(|go| *go).await.unwrap();
                Outcome {
                    verdict: format!("PASS: ran {}", s.name),
                    run_id: Some(format!("run-{}", s.name)),
                    all_steps_done: None,
                }
            }))
        });
        let told = Arc::new(Mutex::new(0));
        let counter = told.clone();
        let scheduler = Scheduler::new(path.clone(), launch)
            .on_change(Arc::new(move || *counter.lock().unwrap() += 1));

        let cancelled = "CANCELLED: 0/1 claims proven, 0/1 steps done".to_owned();
        scheduler
            .adopt(
                &link("nightly"),
                "run-nightly",
                ends(cancelled.clone(), "run-nightly"),
            )
            .unwrap();
        assert_eq!(*told.lock().unwrap(), 1, "Schedules are told");
        let again = scheduler.adopt(&link("nightly"), "run-x", ends(cancelled.clone(), "run-x"));
        assert!(again.unwrap_err().to_string().contains("already running"));
        let ended = scheduler.adopt(
            &link("ended"),
            "run-ended",
            ends("PASS".into(), "run-ended"),
        );
        assert!(ended.is_err(), "its run ended before the restart");
        let older = ScheduleLink {
            created_unix: link("replaced").created_unix - 1,
            ..link("replaced")
        };
        assert!(
            scheduler
                .adopt(&older, "run-old", ends("PASS".into(), "run-old"))
                .is_err(),
            "a run of the schedule it replaced"
        );
        let earlier = ScheduleLink {
            run_unix: ran_unix - 3600,
            ..link("replaced")
        };
        assert!(
            scheduler
                .adopt(&earlier, "run-old", ends("PASS".into(), "run-old"))
                .is_err(),
            "not its last run"
        );
        scheduler
            .adopt(
                &link("swapped"),
                "run-stale",
                ends("FAIL: stale".into(), "run-stale"),
            )
            .unwrap();
        let held = |name: &str| {
            let store = ScheduleStore::load(&path).unwrap();
            scheduler.is_running_schedule(store.get(name).unwrap())
        };
        assert!(held("nightly") && held("swapped"));
        assert!(!held("hourly") && !held("ended") && !held("replaced"));
        // At start, the schedules still recorded as running that no run holds are released,
        // with why when their run couldn't go on.
        let why = "its plan no longer reads";
        scheduler.release_unheld(&[
            (link("replaced"), "run-replaced".into(), why.into()),
            (link("nightly"), "run-nightly".into(), why.into()),
        ]);
        let saved = ScheduleStore::load(&path).unwrap();
        let last = |name: &str| saved.get(name).unwrap().last_result.clone();
        assert_eq!(last("hourly").as_deref(), Some(NOT_RESUMED));
        assert_eq!(last("replaced"), Some(format!("{NOT_RESUMED}: {why}")));
        assert_eq!(last("ended").as_deref(), Some("PASS: 1/1 claims proven"));
        assert_eq!(
            last("nightly").as_deref(),
            Some("running"),
            "held: not released"
        );
        assert_eq!(last("swapped").as_deref(), Some("running"));
        assert_eq!(
            saved.get("hourly").unwrap().last_status(),
            Some("cancelled")
        );
        assert!(!held("hourly") && held("nightly"));
        let err = scheduler.trigger("nightly").unwrap_err().to_string();
        assert!(err.contains("already running"), "{err}");

        // "swapped" is removed and added again while its old run goes on.
        ScheduleStore::update(&path, |store| {
            store.add(Schedule::new("swapped", "every 1h", plan, "").unwrap());
            Ok(())
        })
        .unwrap();
        assert!(!held("swapped") && scheduler.is_running("swapped"));
        assert_eq!(
            scheduler.run_due(&Local::now()),
            ["hourly", "ended", "replaced"],
            "only the schedules no run holds"
        );
        release.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while ["nightly", "hourly", "ended", "replaced", "swapped"]
                .iter()
                .any(|name| scheduler.is_running(name))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = ScheduleStore::load(&path).unwrap();
        let nightly = saved.get("nightly").unwrap();
        assert_eq!(nightly.last_result.as_deref(), Some(cancelled.as_str()));
        assert_eq!(
            (nightly.last_status(), nightly.last_run_id.as_deref()),
            (Some("cancelled"), Some("run-nightly"))
        );
        assert_eq!(nightly.last_run_unix, Some(ran_unix));
        let hourly = saved.get("hourly").unwrap();
        assert_eq!(
            (hourly.last_result.as_deref(), hourly.last_run_id.as_deref()),
            (Some("PASS: ran hourly"), Some("run-hourly"))
        );
        let swapped = saved.get("swapped").unwrap();
        assert_eq!(
            (
                swapped.last_result.as_deref(),
                swapped.last_run_id.as_deref()
            ),
            (None, None),
            "the old run's end isn't the new schedule's"
        );
    }
}
