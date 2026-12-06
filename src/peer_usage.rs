//! What each peer's tasks used of this agent's accounts, and the caps its owner sets them
//! (#1212).
//!
//! A peer allowed to delegate runs tasks with this agent's model accounts. Each task this
//! agent runs for a peer is recorded in `<profile>/peer-usage.json`, by requester and by the
//! day it was admitted (this machine's date): one task, its model use as its provider
//! reported it (see [`Usage`]: tokens, premium requests, cost) and the time it took. About
//! three months of days are kept ([`KEPT_DAYS`]).
//!
//! The owner can cap a requester per day and per month (this machine's calendar), in tasks,
//! in tokens (read and written) and in GitHub Copilot premium requests ([`Caps`]). A task
//! past a cap is refused before it runs, with the cap as the reason, and the owner is told
//! once per cap and day or month. Tasks still running count toward the task caps; model use
//! counts once a task has finished, so tasks running when a requester reaches a cap on model
//! use may still go past it.
//!
//! Every 7 days the agent sums up the week before for its owner
//! ([`UsageBook::weekly_summary`]).
//!
//! The agent, the web UI and the CLI all write the file: writes are atomic, and changes hold
//! its lock (see [`crate::store`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result};
use chrono::{Datelike, Days, NaiveDate};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::llm::{Usage, thousands};

/// How many days of usage the file keeps: about three months, so this month's and the last
/// month's are always there.
pub const KEPT_DAYS: u64 = 92;

/// The days a summary sums up, and how often one is due.
pub const SUMMARY_DAYS: u64 = 7;

const DAY: &str = "%Y-%m-%d";

/// Today, by this machine's clock: the day tasks admitted now count for.
pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// `day` as the file keys it ("2025-05-01"): keys sort as their days do.
pub fn day_key(day: NaiveDate) -> String {
    day.format(DAY).to_string()
}

fn parse_day(key: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(key, DAY).ok()
}

fn days_before(day: NaiveDate, n: u64) -> NaiveDate {
    day.checked_sub_days(Days::new(n)).unwrap_or(NaiveDate::MIN)
}

fn days_after(day: NaiveDate, n: u64) -> NaiveDate {
    day.checked_add_days(Days::new(n)).unwrap_or(NaiveDate::MAX)
}

fn first_of_month(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// `n` of `unit`, for people: "1 task", "1,200 tasks".
fn count(n: u64, unit: &str) -> String {
    format!("{} {unit}{}", thousands(n), if n == 1 { "" } else { "s" })
}

/// How long tasks took, for people: "40 seconds", "12 minutes", "2 hours 5 minutes".
pub fn time_words(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    if seconds < 60 {
        return count(seconds, "second");
    }
    let minutes = (seconds + 30) / 60;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => count(minutes, "minute"),
        (hours, 0) => count(hours, "hour"),
        (hours, minutes) => format!("{} {}", count(hours, "hour"), count(minutes, "minute")),
    }
}

/// The usage file: each requester's caps and what it used, and when the last weekly
/// summary was made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    /// By the requester's endpoint id.
    #[serde(default)]
    pub peers: BTreeMap<String, Requester>,
    /// The day of the last weekly summary ("2025-05-01"); none yet: the first only starts
    /// the week.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summarized: Option<String>,
}

impl Ledger {
    /// The file at `path`; empty if there is none yet.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        writeln!(bytes)?;
        crate::store::write_atomic(path, &bytes)
    }

    /// Loads, changes and saves the file under its lock, so the agent, the web UI and the
    /// CLI don't overwrite each other's changes.
    fn update<T>(path: &Path, change: impl FnOnce(&mut Ledger) -> Result<T>) -> Result<T> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut ledger = Self::load(path)?;
        let out = change(&mut ledger)?;
        ledger.save(path)?;
        Ok(out)
    }

    /// `peer`'s caps and what it used, if it has either.
    pub fn requester(&self, peer: &EndpointId) -> Option<&Requester> {
        self.peers.get(&peer.to_string())
    }
}

/// One requester's caps and what it used, by day.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requester {
    /// Its name on the allowlist when its last task ran or its caps were set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Caps::is_empty")]
    pub caps: Caps,
    /// What it used, by the day its tasks were admitted ("2025-05-01").
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub days: BTreeMap<String, Spent>,
}

impl Requester {
    /// What it used from `first` through `last`.
    pub fn between(&self, first: NaiveDate, last: NaiveDate) -> Spent {
        let (first, last) = (day_key(first), day_key(last));
        let mut total = Spent::default();
        if first <= last {
            for (_, spent) in self.days.range(first..=last) {
                total.add(spent);
            }
        }
        total
    }

    /// What it used on `day`.
    pub fn on(&self, day: NaiveDate) -> Spent {
        self.between(day, day)
    }

    /// What it used in `day`'s month, through `day`.
    pub fn month_to(&self, day: NaiveDate) -> Spent {
        self.between(first_of_month(day), day)
    }

    /// What it used in the 7 days through `day`.
    pub fn week_to(&self, day: NaiveDate) -> Spent {
        self.between(days_before(day, SUMMARY_DAYS - 1), day)
    }

    /// Its name, or the start of its endpoint id `key` if it has none.
    fn label(&self, key: &str) -> String {
        if self.name.is_empty() {
            key.chars().take(10).collect()
        } else {
            self.name.clone()
        }
    }
}

/// What tasks used: how many ran, their model use as their providers reported it, and the
/// time they took.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spent {
    #[serde(default)]
    pub tasks: u64,
    #[serde(default, skip_serializing_if = "Usage::is_empty")]
    pub usage: Usage,
    #[serde(default)]
    pub duration_ms: u64,
}

impl Spent {
    fn add(&mut self, other: &Spent) {
        self.tasks = self.tasks.saturating_add(other.tasks);
        self.usage = self.usage.plus(&other.usage);
        self.duration_ms = self.duration_ms.saturating_add(other.duration_ms);
    }

    /// The tokens its models read and wrote (those read from a prompt cache are among those
    /// read).
    pub fn tokens(&self) -> u64 {
        let read = self.usage.input_tokens.unwrap_or(0);
        read.saturating_add(self.usage.output_tokens.unwrap_or(0))
    }

    /// The GitHub Copilot premium requests it used.
    pub fn requests(&self) -> f64 {
        self.usage.premium_requests.unwrap_or(0.0)
    }

    /// Whether it ran nothing and used nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// For people: "3 tasks · 12,345 tokens in (10,000 cached), 678 tokens out · 4 minutes",
    /// or "no tasks".
    pub fn describe(&self) -> String {
        if self.is_empty() {
            return "no tasks".to_owned();
        }
        let mut parts = vec![count(self.tasks, "task")];
        if !self.usage.is_empty() {
            parts.push(self.usage.describe());
        }
        if self.duration_ms > 0 {
            parts.push(time_words(self.duration_ms));
        }
        parts.join(" · ")
    }
}

/// What a requester may use of this agent's accounts, per day and per month (this
/// machine's calendar): in tasks, in tokens (read and written) and in GitHub Copilot
/// premium requests. None: no cap. A cap of 0 refuses every task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks_per_day: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks_per_month: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_day: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_month: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_per_day: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_per_month: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Period {
    Day,
    Month,
}

impl Period {
    fn words(self) -> &'static str {
        match self {
            Period::Day => "a day",
            Period::Month => "a month",
        }
    }

    fn until(self) -> &'static str {
        match self {
            Period::Day => "tomorrow",
            Period::Month => "next month",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Measure {
    Tasks,
    Tokens,
    Requests,
}

impl Measure {
    fn unit(self) -> &'static str {
        match self {
            Measure::Tasks => "task",
            Measure::Tokens => "token",
            Measure::Requests => "premium request",
        }
    }

    /// Whether `spent`, with `running` tasks not finished yet, reaches `cap`.
    fn reaches(self, spent: &Spent, running: u64, cap: u64) -> bool {
        match self {
            Measure::Tasks => spent.tasks.saturating_add(running) >= cap,
            Measure::Tokens => spent.tokens() >= cap,
            Measure::Requests => spent.requests() >= cap as f64,
        }
    }
}

fn cap_words(cap: u64, measure: Measure, period: Period) -> String {
    format!("{} {}", count(cap, measure.unit()), period.words())
}

impl Caps {
    fn each(&self) -> [(Option<u64>, Measure, Period); 6] {
        [
            (self.tasks_per_day, Measure::Tasks, Period::Day),
            (self.tasks_per_month, Measure::Tasks, Period::Month),
            (self.tokens_per_day, Measure::Tokens, Period::Day),
            (self.tokens_per_month, Measure::Tokens, Period::Month),
            (self.requests_per_day, Measure::Requests, Period::Day),
            (self.requests_per_month, Measure::Requests, Period::Month),
        ]
    }

    /// Whether it caps nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// For people: "10 tasks a day, 1,000,000 tokens a month", or "none".
    pub fn describe(&self) -> String {
        let caps = self
            .each()
            .into_iter()
            .filter_map(|(cap, measure, period)| Some(cap_words(cap?, measure, period)))
            .collect::<Vec<_>>();
        if caps.is_empty() {
            "none".to_owned()
        } else {
            caps.join(", ")
        }
    }

    /// The first cap `requester` reaches on `today`, with its tasks admitted and not
    /// finished yet (`running`, the day each was admitted): the cap in words, and its period.
    fn reached(
        &self,
        requester: &Requester,
        running: &[NaiveDate],
        today: NaiveDate,
    ) -> Option<(String, Period)> {
        let month = first_of_month(today);
        let (spent_today, spent_month) = (requester.on(today), requester.month_to(today));
        let running_today = running.iter().filter(|day| **day == today).count() as u64;
        let running_month = running
            .iter()
            .filter(|day| (month..=today).contains(*day))
            .count() as u64;
        self.each().into_iter().find_map(|(cap, measure, period)| {
            let cap = cap?;
            let (spent, running) = match period {
                Period::Day => (&spent_today, running_today),
                Period::Month => (&spent_month, running_month),
            };
            measure
                .reaches(spent, running, cap)
                .then(|| (cap_words(cap, measure, period), period))
        })
    }
}

/// Sets the caps of `peer` (named `name` on the allowlist) in the usage file at `path`.
/// They apply to its next task.
pub fn set_caps(path: &Path, peer: &EndpointId, name: &str, caps: Caps) -> Result<()> {
    Ledger::update(path, |ledger| {
        let requester = ledger.peers.entry(peer.to_string()).or_default();
        requester.caps = caps;
        if !name.is_empty() {
            requester.name = name.to_owned();
        }
        ledger
            .peers
            .retain(|_, requester| !requester.days.is_empty() || !requester.caps.is_empty());
        Ok(())
    })
}

/// Adds `spent` to what `peer` (named `name`) used on `day`, and forgets days older than
/// [`KEPT_DAYS`] before it.
fn record(path: &Path, peer: &EndpointId, name: &str, day: NaiveDate, spent: &Spent) -> Result<()> {
    Ledger::update(path, |ledger| {
        let requester = ledger.peers.entry(peer.to_string()).or_default();
        if !name.is_empty() {
            requester.name = name.to_owned();
        }
        requester.days.entry(day_key(day)).or_default().add(spent);
        let oldest = day_key(days_before(day, KEPT_DAYS));
        for requester in ledger.peers.values_mut() {
            requester
                .days
                .retain(|key, _| key.as_str() > oldest.as_str());
        }
        ledger
            .peers
            .retain(|_, requester| !requester.days.is_empty() || !requester.caps.is_empty());
        Ok(())
    })
}

/// Why a requester's task was refused: the cap it reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapReached {
    /// The cap in words: "10 tasks a day".
    pub cap: String,
    /// When it lifts: "tomorrow" or "next month".
    pub until: &'static str,
    /// Whether to tell the owner: the first refusal for this cap that day or month.
    pub tell: bool,
}

/// An agent's usage file, and the tasks it runs for peers now: it admits their tasks within
/// their caps and records what they used.
#[derive(Debug)]
pub struct UsageBook {
    path: PathBuf,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// Tasks admitted and not finished yet, by requester: the day each was admitted.
    running: HashMap<EndpointId, Vec<NaiveDate>>,
    /// The caps the owner was told a requester reached, with the day or month they were
    /// reached for.
    told: HashSet<(EndpointId, String)>,
}

impl State {
    fn release(&mut self, peer: &EndpointId, day: NaiveDate) {
        if let Some(days) = self.running.get_mut(peer) {
            if let Some(at) = days.iter().position(|d| *d == day) {
                days.swap_remove(at);
            }
            if days.is_empty() {
                self.running.remove(peer);
            }
        }
    }
}

impl UsageBook {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What the file says now.
    pub fn read(&self) -> Result<Ledger> {
        Ledger::load(&self.path)
    }

    /// Admits a task from `peer` (named `name` on the allowlist) on `today` if its caps
    /// allow one more: the admission, which records the task once it finishes, or the cap
    /// it reached. Fails if the file can't be read.
    pub fn admit(
        self: &Arc<Self>,
        peer: &EndpointId,
        name: &str,
        today: NaiveDate,
    ) -> Result<std::result::Result<Admitted, CapReached>> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ledger = Ledger::load(&self.path)?;
        if let Some(requester) = ledger.requester(peer) {
            let running = state
                .running
                .get(peer)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if let Some((cap, period)) = requester.caps.reached(requester, running, today) {
                let since = match period {
                    Period::Day => today,
                    Period::Month => first_of_month(today),
                };
                let tell = state
                    .told
                    .insert((*peer, format!("{cap} from {}", day_key(since))));
                return Ok(Err(CapReached {
                    cap,
                    until: period.until(),
                    tell,
                }));
            }
        }
        state.running.entry(*peer).or_default().push(today);
        Ok(Ok(Admitted {
            book: self.clone(),
            peer: *peer,
            name: name.to_owned(),
            day: today,
            done: false,
        }))
    }

    /// The summary of who used how much of this agent's accounts, if one is due on `today`:
    /// every 7 days, of the 7 days before. The first look only starts the week, and a week
    /// in which no peer ran a task has no summary.
    pub fn weekly_summary(&self, today: NaiveDate) -> Result<Option<String>> {
        if !summary_due(&Ledger::load(&self.path)?, today) {
            return Ok(None);
        }
        Ledger::update(&self.path, |ledger| {
            if !summary_due(ledger, today) {
                return Ok(None);
            }
            let first = ledger.summarized.is_none();
            ledger.summarized = Some(day_key(today));
            if first {
                return Ok(None);
            }
            let (from, to) = (days_before(today, SUMMARY_DAYS), days_before(today, 1));
            let mut used = ledger
                .peers
                .iter()
                .map(|(key, requester)| (requester.label(key), requester.between(from, to)))
                .filter(|(_, spent)| !spent.is_empty())
                .collect::<Vec<_>>();
            if used.is_empty() {
                return Ok(None);
            }
            used.sort_by(|a, b| b.1.tasks.cmp(&a.1.tasks).then_with(|| a.0.cmp(&b.0)));
            let each = used
                .iter()
                .map(|(name, spent)| format!("{name}: {}", spent.describe()))
                .collect::<Vec<_>>();
            Ok(Some(format!(
                "In the last {SUMMARY_DAYS} days, peers' tasks used your accounts: {}",
                each.join("; ")
            )))
        })
    }
}

/// Whether a weekly summary is due on `today`: 7 days or more after the last one, or none
/// was made yet.
fn summary_due(ledger: &Ledger, today: NaiveDate) -> bool {
    ledger
        .summarized
        .as_deref()
        .and_then(parse_day)
        .is_none_or(|last| today >= days_after(last, SUMMARY_DAYS))
}

/// A task admitted within its requester's caps. It counts toward their task caps while it
/// runs; [`Admitted::finish`] records what it used, and dropping it unfinished (the task was
/// refused after all) forgets it.
#[derive(Debug)]
pub struct Admitted {
    book: Arc<UsageBook>,
    peer: EndpointId,
    name: String,
    day: NaiveDate,
    done: bool,
}

impl Admitted {
    /// Records the task for the day it was admitted: one more task, what its models used
    /// (`usage`, as its provider reported it) and how long it took.
    pub fn finish(mut self, usage: Option<&Usage>, duration_ms: u64) -> Result<()> {
        self.done = true;
        // Held until it is recorded, so the task never counts as neither running nor run.
        let mut state = self
            .book
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.release(&self.peer, self.day);
        let spent = Spent {
            tasks: 1,
            usage: usage.cloned().unwrap_or_default(),
            duration_ms,
        };
        record(&self.book.path, &self.peer, &self.name, self.day, &spent)
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        if !self.done {
            self.book
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .release(&self.peer, self.day);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> EndpointId {
        iroh::SecretKey::generate().public()
    }

    fn day(text: &str) -> NaiveDate {
        parse_day(text).unwrap()
    }

    fn usage(input: u64, output: u64, requests: f64) -> Usage {
        Usage {
            input_tokens: Some(input),
            output_tokens: Some(output),
            premium_requests: Some(requests),
            ..Usage::default()
        }
    }

    #[test]
    fn a_task_cap_counts_running_tasks_and_tells_the_owner_once() {
        let dir = tempfile::tempdir().unwrap();
        let book = Arc::new(UsageBook::new(dir.path().join("peer-usage.json")));
        let (bob, carol) = (peer(), peer());
        let today = day("2025-05-14");
        let caps = Caps {
            tasks_per_day: Some(2),
            ..Caps::default()
        };
        set_caps(book.path(), &bob, "bob", caps).unwrap();
        let first = book.admit(&bob, "bob", today).unwrap().unwrap();
        let second = book.admit(&bob, "bob", today).unwrap().unwrap();
        // Two run: the third is refused, and its owner is told the first time only.
        let refused = book.admit(&bob, "bob", today).unwrap().unwrap_err();
        let reached = CapReached {
            cap: "2 tasks a day".into(),
            until: "tomorrow",
            tell: true,
        };
        assert_eq!(refused, reached);
        assert!(!book.admit(&bob, "bob", today).unwrap().unwrap_err().tell);
        // Another requester has no cap; a task refused after its admission isn't counted.
        drop(book.admit(&carol, "carol", today).unwrap().unwrap());
        drop(second);
        let third = book.admit(&bob, "bob", today).unwrap().unwrap();
        first.finish(Some(&usage(1_000, 50, 1.0)), 90_000).unwrap();
        third.finish(None, 1_500).unwrap();
        let ledger = book.read().unwrap();
        let used = ledger.requester(&bob).unwrap().on(today);
        assert_eq!(
            (used.tasks, used.tokens(), used.duration_ms),
            (2, 1_050, 91_500)
        );
        assert_eq!(
            used.describe(),
            "2 tasks · 1,000 tokens in, 50 tokens out, 1 premium request · 2 minutes"
        );
        assert!(ledger.requester(&carol).is_none());
        // Recorded, they still count; the cap lifts the next day.
        assert!(book.admit(&bob, "bob", today).unwrap().is_err());
        assert!(book.admit(&bob, "bob", day("2025-05-15")).unwrap().is_ok());
    }

    #[test]
    fn caps_on_model_use_count_what_finished_tasks_used_by_day_and_month() {
        let dir = tempfile::tempdir().unwrap();
        let book = Arc::new(UsageBook::new(dir.path().join("peer-usage.json")));
        let bob = peer();
        let caps = Caps {
            tokens_per_month: Some(1_000),
            requests_per_day: Some(2),
            ..Caps::default()
        };
        set_caps(book.path(), &bob, "bob", caps).unwrap();
        assert_eq!(
            caps.describe(),
            "1,000 tokens a month, 2 premium requests a day"
        );
        let may_30 = day("2025-05-30");
        let task = book.admit(&bob, "bob", may_30).unwrap().unwrap();
        task.finish(Some(&usage(400, 100, 2.0)), 1_000).unwrap();
        let refused = book.admit(&bob, "bob", may_30).unwrap().unwrap_err();
        assert_eq!(
            (refused.cap.as_str(), refused.until),
            ("2 premium requests a day", "tomorrow")
        );
        // Tasks running don't count toward a cap on model use until they finish.
        let may_31 = day("2025-05-31");
        let one = book.admit(&bob, "bob", may_31).unwrap().unwrap();
        let two = book.admit(&bob, "bob", may_31).unwrap().unwrap();
        one.finish(Some(&usage(300, 100, 0.0)), 1_000).unwrap();
        two.finish(Some(&usage(100, 50, 0.0)), 1_000).unwrap();
        let refused = book.admit(&bob, "bob", may_31).unwrap().unwrap_err();
        assert_eq!(
            (refused.cap.as_str(), refused.until),
            ("1,000 tokens a month", "next month")
        );
        assert!(book.admit(&bob, "bob", day("2025-06-01")).unwrap().is_ok());
    }

    #[test]
    fn the_weekly_summary_says_who_used_how_much_once_a_week() {
        let dir = tempfile::tempdir().unwrap();
        let book = Arc::new(UsageBook::new(dir.path().join("peer-usage.json")));
        let (bob, carol) = (peer(), peer());
        // The first look only starts the week.
        assert_eq!(book.weekly_summary(day("2025-05-01")).unwrap(), None);
        for (who, name, on, ms) in [
            (&bob, "bob", "2025-05-02", 120_000),
            (&bob, "bob", "2025-05-07", 30_000),
            (&carol, "carol", "2025-05-05", 5_000),
        ] {
            let task = book.admit(who, name, day(on)).unwrap().unwrap();
            task.finish(None, ms).unwrap();
        }
        assert_eq!(book.weekly_summary(day("2025-05-07")).unwrap(), None);
        assert_eq!(
            book.weekly_summary(day("2025-05-08")).unwrap().as_deref(),
            Some(
                "In the last 7 days, peers' tasks used your accounts: bob: 2 tasks · 3 minutes; \
                 carol: 1 task · 5 seconds"
            )
        );
        // Not again that week, nor after a week without tasks.
        assert_eq!(book.weekly_summary(day("2025-05-08")).unwrap(), None);
        assert_eq!(book.weekly_summary(day("2025-05-15")).unwrap(), None);
    }
}
