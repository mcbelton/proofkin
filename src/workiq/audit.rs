//! The Work IQ audit log and call budgets (docs/work-iq.md, section 9).
//!
//! Every call through [`Client::call_tool_in`](super::client::Client::call_tool_in), done,
//! failed or refused, is one JSON line in `<profile>/workiq-audit.jsonl`. Like the task audit
//! log (`crate::audit`) it is append only, written behind a lock, and a write error only
//! warns. The query is not stored, only its SHA-256 and length.
//!
//! The log is also where usage comes from: a call counts for the day it was made (the local
//! date) and for its run. A call over a budget is refused before it is sent. The stand-in's
//! calls (purpose `stand-in`), and the Inbox's (purpose `inbox`, see [`crate::inbox::sources`]),
//! count toward the stand-in's own daily budget instead of the profile's. Searches for people
//! (purpose `people-search`) and checks of the people a mail goes to (purpose `people-check`)
//! each count toward one of their own.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use anyhow::{Result, bail};
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::client::{Class, RequestIds, ToolResult, WorkIqError, WorkIqErrorKind};
use super::content::{Audience, summarize, summarize_ask};
use crate::profile::{Profile, WorkIqBudget};

/// The audit file's name in a profile's folder.
pub const FILE: &str = "workiq-audit.jsonl";

const LOCAL: &str = "local";
const REFUSED: &str = "refused";
const STAND_IN: &str = "stand-in";
const INBOX: &str = "inbox";

const PEOPLE_SEARCH: &str = "people-search";
const PEOPLE_CHECK: &str = "people-check";

/// Which daily budget counts a call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Daily {
    Profile,
    StandIn,
    People,
    Checks,
}

impl Daily {
    /// The budget for a call of purpose `purpose`, as the audit file names it.
    fn of(purpose: &str) -> Self {
        match purpose {
            STAND_IN | INBOX => Daily::StandIn,
            PEOPLE_SEARCH => Daily::People,
            PEOPLE_CHECK => Daily::Checks,
            _ => Daily::Profile,
        }
    }
}

/// The stand-in's daily Work IQ budget, in calls (docs/stand-in.md): its own, apart from the
/// profile's budget for plans.
pub const DEFAULT_STANDIN_CALLS_PER_DAY: u32 = 600;

/// The most searches for people a day, as the owner types a name in Chat: apart from the
/// profile's budget, so suggestions can't use up the calls its other work needs.
const PEOPLE_SEARCHES_PER_DAY: u32 = 100;

/// The most checks a day of the people a mail to code owners goes to: apart from the searches,
/// so neither can use up the other's.
const PEOPLE_CHECKS_PER_DAY: u32 = 500;

/// Appends are serialized across clients of the same process.
static FILE_LOCK: Mutex<()> = Mutex::new(());

/// The time, injectable so tests can pass a day.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Local>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Local> {
        Local::now()
    }
}

/// What a call is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    /// A step of a run; the run's budget counts it.
    Step {
        run: String,
        step: String,
    },
    KnowledgeImport,
    /// `proofkin spec import --from`: a spec read from a SharePoint or OneDrive document.
    SpecImport,
    /// A Word or PDF file the owner picks from Microsoft 365 to attach to a message (#1840).
    Attachment,
    /// A task of a peer or a worker, through this agent's Work IQ gateway.
    Gateway,
    Doctor,
    /// A question from the owner's Work IQ conversation.
    ChatAsk,
    /// A change the owner signed off and made from an action in Chat, or a read it needs
    /// (see [`crate::chat_actions`]).
    ChatAction,
    /// A search for people in the owner's organization as they type a name in Chat. Its own
    /// daily budget counts it, not the profile's.
    PeopleSearch,
    /// A check, just before a mail to code owners is sent, that someone it goes to is still a
    /// member of the organization (see [`crate::approval_messages`]). Its own daily budget
    /// counts it.
    PeopleCheck,
    /// A command the owner ran.
    Command,
    /// A notice in Microsoft 365 (docs/work-iq.md, section 7). For a plan's sign-off,
    /// includes its run (whose budget counts it) and step.
    Notice {
        run: Option<String>,
        step: Option<String>,
    },
    /// A message that asks code owners for their approval, or its test to the owner (see
    /// [`crate::approval_messages`]).
    ApprovalMessage,
    /// The stand-in's calls (docs/stand-in.md): its reads, and its Teams status message. Its
    /// own daily budget counts them, not the profile's.
    StandIn,
    /// The Inbox's reads of the owner's Teams and mail (see [`crate::inbox::sources`]), and its
    /// daily digest to the owner (see [`crate::inbox::digest`]): the stand-in's own daily
    /// budget counts them, the reads within the Inbox's share of it.
    Inbox,
}

impl Purpose {
    /// Its name, as the audit file records it.
    pub fn name(&self) -> &'static str {
        match self {
            Purpose::Step { .. } => "step",
            Purpose::KnowledgeImport => "knowledge-import",
            Purpose::SpecImport => "spec-import",
            Purpose::Attachment => "attachment",
            Purpose::Gateway => "gateway",
            Purpose::Doctor => "doctor",
            Purpose::ChatAsk => "chat-ask",
            Purpose::ChatAction => "chat-action",
            Purpose::PeopleSearch => PEOPLE_SEARCH,
            Purpose::PeopleCheck => PEOPLE_CHECK,
            Purpose::Command => "command",
            Purpose::Notice { .. } => "notice",
            Purpose::ApprovalMessage => "approval-message",
            Purpose::StandIn => STAND_IN,
            Purpose::Inbox => INBOX,
        }
    }

    fn run(&self) -> Option<&str> {
        match self {
            Purpose::Step { run, .. } => Some(run),
            Purpose::Notice { run, .. } => run.as_deref(),
            _ => None,
        }
    }

    fn step(&self) -> Option<&str> {
        match self {
            Purpose::Step { step, .. } => Some(step),
            Purpose::Notice { step, .. } => step.as_deref(),
            _ => None,
        }
    }
}

/// Why a call is made and for whom it is made.
#[derive(Debug, Clone)]
pub struct CallContext {
    pub purpose: Purpose,
    pub audience: Audience,
    /// The peer's name; `None` for the owner and its own workers.
    pub peer: Option<String>,
    /// For another person's peer: that person's GitHub account, as the allowlist names it
    /// (see [`crate::trust::TrustedPeer::other_person`]); each answer is audited with it.
    pub account: Option<String>,
}

impl CallContext {
    pub fn local(purpose: Purpose) -> Self {
        CallContext {
            purpose,
            audience: Audience::Local,
            peer: None,
            account: None,
        }
    }

    /// A call for a command the owner runs.
    pub fn command() -> Self {
        Self::local(Purpose::Command)
    }

    /// A call for `peer`, who may receive the content with these labels.
    pub fn peer(name: &str, labels: Vec<String>, purpose: Purpose) -> Self {
        CallContext {
            purpose,
            audience: Audience::peer(labels),
            peer: Some(name.to_owned()),
            account: None,
        }
    }

    /// The call is for another person's peer, whose account is `account`.
    pub fn for_account(mut self, account: Option<String>) -> Self {
        self.account = account;
        self
    }
}

/// One line of the audit file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix time in milliseconds when the call began.
    pub ts_ms: i64,
    pub tool: String,
    /// `step`, `knowledge-import`, `spec-import`, `gateway`, `doctor`, `chat-ask`,
    /// `chat-action`, `people-search`, `people-check`, `command`, `notice`, `approval-message`,
    /// `stand-in` or `inbox`.
    pub purpose: String,
    /// The run a step (or a plan's sign-off notice) belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    /// `local`, or the peer's name.
    pub audience: String,
    /// For another person's peer: their GitHub account (see [`CallContext::account`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub query_sha256: String,
    pub query_chars: usize,
    /// `ok`, `refused`, `cancelled`, or the error's class (`throttled`, `denied-by-policy`, ...).
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withheld: Option<usize>,
    /// The sensitivity labels of the results (`unlabeled` for none, `unknown` for a result
    /// without label information).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    pub duration_ms: u64,
}

impl Entry {
    fn new(at: DateTime<Local>, tool: &str, context: &CallContext, query: &str) -> Self {
        Entry {
            ts_ms: at.timestamp_millis(),
            tool: tool.to_owned(),
            purpose: context.purpose.name().to_owned(),
            run: context.purpose.run().map(str::to_owned),
            step: context.purpose.step().map(str::to_owned),
            audience: context.peer.clone().unwrap_or_else(|| LOCAL.to_owned()),
            account: context.account.clone(),
            query_sha256: data_encoding::HEXLOWER.encode(&Sha256::digest(query.as_bytes())),
            query_chars: query.chars().count(),
            outcome: String::new(),
            results: None,
            withheld: None,
            labels: Vec::new(),
            request_id: None,
            ms_request_id: None,
            client_request_id: None,
            correlation_id: None,
            duration_ms: 0,
        }
    }

    fn set_ids(&mut self, ids: &RequestIds) {
        self.request_id = ids.request_id.clone();
        self.ms_request_id = ids.ms_request_id.clone();
        self.client_request_id = ids.client_request_id.clone();
        self.correlation_id = ids.correlation_id.clone();
    }
}

/// The text the call asks, whose hash is logged.
fn query_of(arguments: &Value) -> String {
    // A change keeps its path's SHA-256, never the path.
    for key in [
        "query",
        "question",
        "intent",
        "parentUrl",
        "entityUrl",
        "actionUrl",
    ] {
        if let Some(Value::String(text)) = arguments.get(key) {
            return text.clone();
        }
    }
    arguments.to_string()
}

fn class_name(class: &Class) -> &'static str {
    match class {
        Class::SignInAgain => "sign-in-again",
        Class::Consent => "consent",
        Class::DeniedByPolicy => "denied-by-policy",
        Class::Billing => "billing",
        Class::Throttled(_) => "throttled",
        Class::Transient => "transient",
        Class::UncertainChange => "uncertain-change",
        Class::Tool => "tool",
        Class::OverBudget => "over-budget",
    }
}

/// Reads the entries of an audit file, oldest first. Unreadable lines are skipped.
pub fn read(path: &Path) -> std::io::Result<Vec<Entry>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(std::io::BufReader::new(file)
        .lines()
        .map_while(std::result::Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect())
}

/// Calls made on a day and in a run, from the log. Refused calls were not sent and don't count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub day: NaiveDate,
    pub today: u32,
    /// The calls of the run asked about.
    pub run: Option<u32>,
}

/// The day's use, with the runs that made calls that day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub day: NaiveDate,
    pub today: u32,
    pub runs: BTreeMap<String, u32>,
    pub budget: WorkIqBudget,
}

impl Report {
    pub fn describe(&self, profile: &str) -> String {
        let mut text = format!(
            "profile '{profile}': Work IQ use on {} (local date)\n  calls today    {} of {}\n  \
             calls per run  at most {}\n",
            self.day,
            self.today,
            self.budget.per_day(),
            self.budget.per_run(),
        );
        for (run, count) in &self.runs {
            text.push_str(&format!(
                "  run {run}  {count} of {}\n",
                self.budget.per_run()
            ));
        }
        text
    }
}

#[derive(Default)]
struct InFlight {
    total: u32,
    per_run: HashMap<String, u32>,
    /// The stand-in's and the Inbox's calls, which the stand-in's own budget counts.
    stand_in: u32,
    people: u32,
    checks: u32,
}

impl InFlight {
    fn on(&mut self, daily: Daily) -> &mut u32 {
        match daily {
            Daily::Profile => &mut self.total,
            Daily::StandIn => &mut self.stand_in,
            Daily::People => &mut self.people,
            Daily::Checks => &mut self.checks,
        }
    }
}

/// A profile's Work IQ audit log and budgets.
pub struct Audit {
    path: PathBuf,
    profile: String,
    budget: WorkIqBudget,
    /// The stand-in's daily budget, in calls.
    stand_in_per_day: u32,
    clock: Arc<dyn Clock>,
    in_flight: Mutex<InFlight>,
}

impl Audit {
    pub fn new(path: PathBuf, profile: &str, budget: WorkIqBudget) -> Self {
        Audit {
            path,
            profile: profile.to_owned(),
            budget,
            stand_in_per_day: DEFAULT_STANDIN_CALLS_PER_DAY,
            clock: Arc::new(SystemClock),
            in_flight: Mutex::new(InFlight::default()),
        }
    }

    /// The log and budgets of `profile`.
    pub fn for_profile(profile: &Profile) -> Self {
        Self::new(
            profile.dir.join(FILE),
            &profile.name,
            profile.config.workiq_budget.clone().unwrap_or_default(),
        )
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the stand-in's daily budget to `calls_per_day` calls (by default
    /// [`DEFAULT_STANDIN_CALLS_PER_DAY`]).
    pub fn with_standin_budget(mut self, calls_per_day: u32) -> Self {
        self.stand_in_per_day = calls_per_day;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn budget(&self) -> &WorkIqBudget {
        &self.budget
    }

    /// The calls made today, and by `run`, on the profile's budget: not the stand-in's, the
    /// Inbox's, the searches for people or the checks of a mail's people.
    pub fn usage(&self, run: Option<&str>) -> Usage {
        self.usage_on(self.clock.now().date_naive(), run, Daily::Profile)
    }

    /// The stand-in's own daily budget, in calls.
    pub fn standin_per_day(&self) -> u32 {
        self.stand_in_per_day
    }

    /// The stand-in's and the Inbox's calls today, with those under way: the stand-in's own
    /// daily budget counts them.
    pub fn standin_today(&self) -> u32 {
        let held = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stand_in;
        self.usage_on(self.clock.now().date_naive(), None, Daily::StandIn)
            .today
            .saturating_add(held)
    }

    /// The calls made on `day`, and by `run`, that the budget `daily` counts.
    fn usage_on(&self, day: NaiveDate, run: Option<&str>, daily: Daily) -> Usage {
        let mut usage = Usage {
            day,
            today: 0,
            run: run.map(|_| 0),
        };
        let counted = |e: &&Entry| e.outcome != REFUSED && Daily::of(&e.purpose) == daily;
        for entry in self.entries().iter().filter(counted) {
            if entry_day(entry) == Some(day) {
                usage.today += 1;
            }
            if entry.run.is_some() && entry.run.as_deref() == run {
                usage.run = usage.run.map(|count| count + 1);
            }
        }
        usage
    }

    /// Today's use against the profile's budgets, for `proofkin workiq usage`: without the
    /// stand-in's and the Inbox's calls, the searches for people and the checks of a mail's
    /// people, which other budgets count.
    pub fn report(&self) -> Result<Report> {
        let day = self.clock.now().date_naive();
        let mut report = Report {
            day,
            today: 0,
            runs: BTreeMap::new(),
            budget: self.budget.clone(),
        };
        let counted = |e: &&Entry| e.outcome != REFUSED && Daily::of(&e.purpose) == Daily::Profile;
        for entry in read(&self.path)?.iter().filter(counted) {
            if entry_day(entry) == Some(day) {
                report.today += 1;
                if let Some(run) = &entry.run {
                    *report.runs.entry(run.clone()).or_default() += 1;
                }
            }
        }
        Ok(report)
    }

    fn entries(&self) -> Vec<Entry> {
        read(&self.path).unwrap_or_else(|e| {
            eprintln!(
                "warning: could not read Work IQ audit log {}: {e}",
                self.path.display()
            );
            Vec::new()
        })
    }

    /// Starts a call: refuses it, recording that, when a budget is used up; otherwise holds
    /// its place until the returned [`Pending`] is finished or dropped.
    // `WorkIqError` is the client's one error type, returned as is by every call.
    #[allow(clippy::result_large_err)]
    pub fn begin(
        &self,
        context: &CallContext,
        tool: &str,
        arguments: &Value,
    ) -> std::result::Result<Pending<'_>, WorkIqError> {
        let now = self.clock.now();
        let mut entry = Entry::new(now, tool, context, &query_of(arguments));
        let run = context.purpose.run();
        let daily = Daily::of(context.purpose.name());
        let refusal = {
            let mut held = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let usage = self.usage_on(now.date_naive(), run, daily);
            let run_held = run.map_or(0, |r| held.per_run.get(r).copied().unwrap_or(0));
            let people = match daily {
                Daily::People => Some((PEOPLE_SEARCHES_PER_DAY, "searches for people")),
                Daily::Checks => Some((PEOPLE_CHECKS_PER_DAY, "checks of a mail's people")),
                Daily::Profile | Daily::StandIn => None,
            };
            let refusal = if daily == Daily::StandIn {
                (usage.today + held.stand_in >= self.stand_in_per_day).then(|| {
                    format!(
                        "the stand-in's daily Work IQ budget of {} calls is used up for {}, so \
                         the call was not sent",
                        self.stand_in_per_day, usage.day
                    )
                })
            } else if let Some((limit, what)) = people {
                (usage.today + *held.on(daily) >= limit).then(|| {
                    format!(
                        "the daily budget of {limit} {what} is used up for {}, so the call was \
                         not sent",
                        usage.day
                    )
                })
            } else if usage.today + held.total >= self.budget.per_day() {
                Some(format!(
                    "the daily Work IQ budget of {} calls is used up for {}, so the call was not \
                     sent; raise it with `proofkin workiq budget --per-day <calls> --profile {}`",
                    self.budget.per_day(),
                    usage.day,
                    self.profile
                ))
            } else if run.is_some() && usage.run.unwrap_or(0) + run_held >= self.budget.per_run() {
                Some(format!(
                    "the Work IQ budget of {} calls per run is used up for run {}, so the call \
                     was not sent; raise it with `proofkin workiq budget --per-run <calls> \
                     --profile {}`",
                    self.budget.per_run(),
                    run.unwrap_or_default(),
                    self.profile
                ))
            } else {
                None
            };
            if refusal.is_none() {
                *held.on(daily) += 1;
                if let Some(run) = run {
                    *held.per_run.entry(run.to_owned()).or_default() += 1;
                }
            }
            refusal
        };
        if let Some(message) = refusal {
            entry.outcome = REFUSED.to_owned();
            self.append(&entry);
            return Err(WorkIqError::new(
                WorkIqErrorKind::Budget,
                Class::OverBudget,
                message,
                RequestIds::default(),
            ));
        }
        Ok(Pending {
            audit: self,
            entry,
            audience: context.audience.clone(),
            run: run.map(str::to_owned),
            daily,
            started: Instant::now(),
        })
    }

    fn release(&self, run: Option<&str>, daily: Daily) {
        let mut held = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = held.on(daily);
        *count = count.saturating_sub(1);
        if let Some(count) = run.and_then(|run| held.per_run.get_mut(run)) {
            *count = count.saturating_sub(1);
        }
    }

    /// Appends `entry`; failures are reported but never fail the call.
    fn append(&self, entry: &Entry) {
        let _guard = FILE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            let mut line = serde_json::to_vec(entry)?;
            line.push(b'\n');
            file.write_all(&line)
        })();
        if let Err(e) = result {
            eprintln!(
                "warning: could not write Work IQ audit log {}: {e}",
                self.path.display()
            );
        }
    }
}

fn entry_day(entry: &Entry) -> Option<NaiveDate> {
    Local
        .timestamp_millis_opt(entry.ts_ms)
        .single()
        .map(|time| time.date_naive())
}

/// A call that was allowed: written to the log when finished, or, if its future is dropped
/// first, as `cancelled`.
pub struct Pending<'a> {
    audit: &'a Audit,
    entry: Entry,
    audience: Audience,
    run: Option<String>,
    /// The daily budget that holds its place.
    daily: Daily,
    started: Instant,
}

impl Pending<'_> {
    /// Count a private directory read without recording any part of the service reply,
    /// including its request IDs or error details.
    pub(super) fn finish_private(mut self, ok: bool) {
        self.entry.outcome = if ok { "ok" } else { "error" }.to_owned();
    }

    /// Records how the call ended.
    pub fn finish(mut self, result: &Result<ToolResult>) {
        match result {
            Ok(done) => {
                let (answer, status) = done.answer_with_status();
                let outcome = if let Some(status @ 400..) = status {
                    let error =
                        WorkIqError::entity(&self.entry.tool, status, &answer, done.ids.clone());
                    class_name(&error.class)
                } else {
                    "ok"
                };
                self.entry.outcome = outcome.to_owned();
                self.entry.set_ids(&done.ids);
                let summary = if self.entry.tool == "ask" {
                    summarize_ask(done, &self.audience)
                } else {
                    summarize(done, &self.audience)
                };
                if let Some(summary) = summary {
                    self.entry.results = Some(summary.results);
                    self.entry.withheld = Some(summary.withheld);
                    self.entry.labels = summary.labels;
                }
            }
            Err(error) => match error.downcast_ref::<WorkIqError>() {
                Some(failure) => {
                    self.entry.outcome = class_name(&failure.class).to_owned();
                    self.entry.set_ids(&failure.ids);
                }
                None => self.entry.outcome = "error".to_owned(),
            },
        }
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.entry.outcome.is_empty() {
            self.entry.outcome = "cancelled".to_owned();
        }
        self.entry.duration_ms = self.started.elapsed().as_millis() as u64;
        self.audit.release(self.run.as_deref(), self.daily);
        self.audit.append(&self.entry);
    }
}

/// Changes the budgets in `profile.json`; a limit that is `None` keeps its value.
pub fn set_budget(
    profile: &mut Profile,
    per_day: Option<u32>,
    per_run: Option<u32>,
) -> Result<WorkIqBudget> {
    if per_day.is_none() && per_run.is_none() {
        bail!("give --per-day and/or --per-run");
    }
    if per_day == Some(0) || per_run == Some(0) {
        bail!("a budget must allow at least one call");
    }
    let mut budget = profile.config.workiq_budget.clone().unwrap_or_default();
    budget.calls_per_day = per_day.or(budget.calls_per_day);
    budget.calls_per_run = per_run.or(budget.calls_per_run);
    profile.config.workiq_budget = Some(budget.clone());
    profile.save()?;
    Ok(budget)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::profile::Profile;

    #[test]
    fn a_fetch_call_is_audited_without_result_counts() {
        let root = tempfile::tempdir().unwrap();
        let audit = Audit::new(root.path().join(FILE), "alice", WorkIqBudget::default());
        let result = ToolResult {
            content: Vec::new(),
            structured_content: Some(json!({
                "results": [{ "data": { "displayName": "Inbox" }, "statusCode": 200 }],
            })),
            is_error: false,
            ids: RequestIds::default(),
        };
        audit
            .begin(
                &CallContext::local(Purpose::Gateway),
                "fetch",
                &json!({ "entityUrls": ["/me/mailFolders/inbox"] }),
            )
            .unwrap()
            .finish(&Ok(result));

        let log = std::fs::read_to_string(audit.path()).unwrap();
        let entry: Value = serde_json::from_str(&log).unwrap();
        assert_eq!(entry["tool"], "fetch");
        assert_eq!(entry["outcome"], "ok");
        assert!(entry.get("results").is_none());
        assert!(entry.get("withheld").is_none());
    }

    #[test]
    fn budgets_are_saved_in_profile_json_and_a_limit_left_out_keeps_its_value() {
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(root.path(), "alice").unwrap();
        assert_eq!(Audit::for_profile(&profile).budget().per_day(), 200);
        assert_eq!(Audit::for_profile(&profile).budget().per_run(), 25);

        set_budget(&mut profile, Some(50), None).unwrap();
        let budget = set_budget(&mut profile, None, Some(5)).unwrap();
        assert_eq!((budget.per_day(), budget.per_run()), (50, 5));

        let saved = Profile::open_in(root.path(), "alice").unwrap();
        let audit = Audit::for_profile(&saved);
        assert_eq!(
            (audit.budget().per_day(), audit.budget().per_run()),
            (50, 5)
        );
        assert_eq!(audit.path(), saved.dir.join(FILE));

        assert!(set_budget(&mut profile, Some(0), None).is_err());
        assert!(set_budget(&mut profile, None, None).is_err());
    }

    /// Searches for people have a daily budget of their own: they never use up the profile's
    /// calls, and still run once those are used up.
    #[test]
    fn people_searches_have_their_own_daily_budget_apart_from_the_profiles() {
        let root = tempfile::tempdir().unwrap();
        let budget = WorkIqBudget {
            calls_per_day: Some(1),
            calls_per_run: None,
        };
        let audit = Audit::new(root.path().join(FILE), "alice", budget);
        let call = |purpose: Purpose| {
            audit
                .begin(&CallContext::local(purpose), "fetch", &json!({}))
                .map(|pending| pending.finish_private(true))
                .map_err(Box::new)
        };

        for _ in 1..PEOPLE_SEARCHES_PER_DAY {
            call(Purpose::PeopleSearch).unwrap();
        }
        assert_eq!(audit.report().unwrap().today, 0);
        call(Purpose::ChatAction).unwrap();
        assert!(call(Purpose::ChatAction).is_err());
        call(Purpose::PeopleSearch).unwrap();
        let refused = call(Purpose::PeopleSearch).unwrap_err();
        assert_eq!(refused.class, Class::OverBudget);
        assert!(refused.message.contains("searches for people"));
        assert_eq!(audit.usage(None).today, 1);
        assert_eq!(audit.standin_today(), 0);
    }

    /// #4783: checks of the people a mail goes to and searches for people have a daily budget
    /// each, so neither uses up the other's, nor the profile's.
    #[test]
    fn checks_of_a_mails_people_and_searches_dont_use_up_each_others_budget() {
        for (one, limit, other) in [
            (
                Purpose::PeopleCheck,
                PEOPLE_CHECKS_PER_DAY,
                Purpose::PeopleSearch,
            ),
            (
                Purpose::PeopleSearch,
                PEOPLE_SEARCHES_PER_DAY,
                Purpose::PeopleCheck,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let audit = Audit::new(root.path().join(FILE), "alice", WorkIqBudget::default());
            let (used, free) = (CallContext::local(one), CallContext::local(other));
            let begin = |call| audit.begin(call, "fetch", &json!({})).map_err(Box::new);

            let held: Vec<_> = (0..limit).map(|_| begin(&used).unwrap()).collect();
            assert_eq!(begin(&used).err().unwrap().class, Class::OverBudget);
            begin(&free).unwrap().finish_private(true);
            assert_eq!(audit.report().unwrap().today, 0);
            drop(held);
        }
    }

    /// The stand-in's calls count toward its own daily budget, not the profile's: over it, a
    /// stand-in call is refused, saying which budget is used up, and recorded as refused, while
    /// the profile's calls go on until their own budget is used up. `usage` and `report`
    /// (`proofkin workiq usage`) leave the stand-in's calls out.
    #[test]
    fn the_stand_in_has_its_own_daily_work_iq_budget() {
        let root = tempfile::tempdir().unwrap();
        let budget = WorkIqBudget {
            calls_per_day: Some(1),
            calls_per_run: None,
        };
        let audit = Audit::new(root.path().join(FILE), "alice", budget).with_standin_budget(2);
        let call = |purpose: Purpose| -> std::result::Result<(), Box<WorkIqError>> {
            let result = ToolResult {
                content: Vec::new(),
                structured_content: Some(json!({"results": [{"statusCode": 200, "data": {}}]})),
                is_error: false,
                ids: RequestIds::default(),
            };
            let arguments = json!({"entityUrls": ["/me/mailboxSettings"]});
            audit
                .begin(&CallContext::local(purpose), "fetch", &arguments)
                .map_err(Box::new)?
                .finish(&Ok(result));
            Ok(())
        };

        call(Purpose::StandIn).unwrap();
        call(Purpose::StandIn).unwrap();
        let refused = call(Purpose::StandIn).unwrap_err();
        assert_eq!(refused.class, Class::OverBudget);
        let day = audit.usage(None).day;
        assert_eq!(
            refused.message,
            format!(
                "the stand-in's daily Work IQ budget of 2 calls is used up for {day}, so the call \
                 was not sent"
            )
        );
        call(Purpose::Command).unwrap();
        let refused = call(Purpose::Command).unwrap_err();
        assert_eq!(refused.class, Class::OverBudget);
        assert!(
            refused
                .message
                .starts_with("the daily Work IQ budget of 1 calls is used up"),
            "{}",
            refused.message
        );

        assert_eq!(audit.usage(None).today, 1);
        assert_eq!(audit.report().unwrap().today, 1);
        let entries: Vec<(String, String)> = read(audit.path())
            .unwrap()
            .into_iter()
            .map(|entry| (entry.purpose, entry.outcome))
            .collect();
        let expected = [
            ("stand-in", "ok"),
            ("stand-in", "ok"),
            ("stand-in", "refused"),
            ("command", "ok"),
            ("command", "refused"),
        ]
        .map(|(purpose, outcome)| (purpose.to_owned(), outcome.to_owned()));
        assert_eq!(entries, expected);
    }
}
