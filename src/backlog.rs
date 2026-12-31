//! A boss's backlog for one GitHub repository. Reading status starts the planning
//! clocks, but never calls a model or starts a plan.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::plan::Problem;
use crate::plan::waits::Running;
use crate::plan_draft::Available;
use crate::profile::Profile;
use crate::store::{FileLock, write_atomic_private};
use crate::tracker::{Item, Need, Tracker, TrackerConfig, ready_items};

pub(crate) mod follow;
pub(crate) mod scheduler;

use follow::Live;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Priority,
    Severity,
    Kind,
    Age,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    pub paused: bool,
    pub order: Order,
    pub manual: Vec<u64>,
    pub next: Vec<u64>,
    #[serde(deserialize_with = "set_size")]
    pub set_size: usize,
    pub gap_secs: u64,
    pub wait_for_release: bool,
    pub grace_secs: u64,
    pub auto_draft: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            paused: false,
            order: Order::Priority,
            manual: Vec::new(),
            next: Vec::new(),
            set_size: 5,
            gap_secs: 60,
            wait_for_release: false,
            grace_secs: 45 * 60,
            auto_draft: true,
        }
    }
}

fn check_size(size: usize) -> Result<()> {
    ensure!(
        (1..=10).contains(&size),
        "backlog set size must be between 1 and 10"
    );
    Ok(())
}

fn set_size<'de, D: serde::Deserializer<'de>>(input: D) -> Result<usize, D::Error> {
    let size = usize::deserialize(input)?;
    check_size(size).map_err(serde::de::Error::custom)?;
    Ok(size)
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        check_size(self.set_size)?;
        for list in [&self.next, &self.manual] {
            ensure!(!list.contains(&0), "expected a positive issue number");
        }
        Ok(())
    }
}

/// A partial edit, applied to the latest settings under the backlog lock.
#[derive(Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub enabled: Option<bool>,
    pub paused: Option<bool>,
    pub order: Option<Order>,
    pub manual: Option<Vec<u64>>,
    pub next: Option<Vec<u64>>,
    pub set_size: Option<usize>,
    pub gap_secs: Option<u64>,
    pub wait_for_release: Option<bool>,
    pub grace_secs: Option<u64>,
    pub auto_draft: Option<bool>,
}

impl Change {
    pub fn save(self, profile: &Profile, config: &TrackerConfig) -> Result<Settings> {
        ensure!(self != Self::default(), "give a backlog setting to change");
        Backlogs::update(profile, config, |run| {
            let old = &mut run.settings;
            let enabled = self.enabled.unwrap_or(old.enabled);
            let paused = self.paused.unwrap_or(enabled && old.paused);
            ensure!(!paused || enabled, "turn the backlog on before pausing it");
            *old = Settings {
                enabled,
                paused,
                order: self.order.unwrap_or(old.order),
                manual: self
                    .manual
                    .unwrap_or_else(|| std::mem::take(&mut old.manual)),
                next: self.next.unwrap_or_else(|| std::mem::take(&mut old.next)),
                set_size: self.set_size.unwrap_or(old.set_size),
                gap_secs: self.gap_secs.unwrap_or(old.gap_secs),
                wait_for_release: self.wait_for_release.unwrap_or(old.wait_for_release),
                grace_secs: self.grace_secs.unwrap_or(old.grace_secs),
                auto_draft: self.auto_draft.unwrap_or(old.auto_draft),
            };
            Ok(old.clone())
        })
    }
}

/// The plan check uses static strings for its problem codes and fixes. Keep the
/// decision fields typed, and preserve the rest of the answer for display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub error: bool,
    pub code: Option<String>,
    pub message: String,
    #[serde(flatten)]
    pub details: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyPlan {
    pub text: String,
    pub check: Vec<Finding>,
    pub approved: bool,
}

impl ReadyPlan {
    pub(crate) fn from_plan_check(text: String, mut answer: serde_json::Value) -> Result<Self> {
        Ok(Self {
            text,
            check: serde_json::from_value(answer["problems"].take())?,
            approved: false,
        })
    }

    pub fn check(text: String, available: &Available) -> Result<Self> {
        let problems = available.check(&text);
        Self::checked(text, &problems)
    }

    /// For a draft that already came back with its plan check.
    pub fn checked(text: String, problems: &[Problem]) -> Result<Self> {
        Ok(Self {
            text,
            check: serde_json::from_value(serde_json::to_value(problems)?)?,
            approved: false,
        })
    }

    fn refusal(&self) -> Option<&str> {
        if self.text.trim().is_empty() {
            return Some("the plan is empty");
        }
        self.check.iter().find_map(|problem| {
            (problem.error
                || matches!(
                    problem.code.as_deref(),
                    Some("unproven-claim" | "unchecked-claim")
                )
                || problem.message.contains("will end unverified"))
            .then_some(problem.message.as_str())
        })
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub settings: Settings,
    plans: BTreeMap<u64, ReadyPlan>,
    /// The [`Source::sha256`] of each plan approved without a person. It can start only
    /// while its issue still reads the same.
    #[serde(default)]
    sources: BTreeMap<u64, String>,
    grace_started_unix: BTreeMap<u64, u64>,
    refused: BTreeMap<u64, String>,
    current: Vec<u64>,
    #[serde(default)]
    runs: BTreeMap<u64, String>,
    #[serde(default)]
    watching: BTreeSet<u64>,
    #[serde(default)]
    since_unix: Option<u64>,
    #[serde(default)]
    drafting: Option<u64>,
    last_start_unix: Option<u64>,
    finished: BTreeMap<u64, Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_released: Option<Released>,
}

/// The last set that counted as released, and the version it is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    pub version: String,
    pub items: Vec<u64>,
}

/// The issue a draft was written from.
pub(crate) struct Source {
    /// Changes with each edit, rename and comment, even an edit that was undone.
    pub(crate) sha256: String,
    /// Someone who wrote part of it and can't write to the repository.
    pub(crate) outsider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Failed(String),
}

impl Run {
    pub fn plan(&self, number: u64) -> Option<&ReadyPlan> {
        self.plans.get(&number)
    }

    /// An edit always needs fresh approval. An automatic draft that fails the
    /// check is kept for inspection, not tried again on each look.
    pub fn save_plan(&mut self, number: u64, mut plan: ReadyPlan, automatic: bool) {
        self.clear_draft(number);
        self.refused.remove(&number);
        self.sources.remove(&number);
        plan.approved = false;
        if automatic {
            match plan.refusal() {
                Some(why) => self.refuse_draft(number, why.to_owned()),
                None => plan.approved = true,
            }
        }
        self.plans.insert(number, plan);
    }

    /// Saves an automatic draft that passes the check as approved only when people who can
    /// write to the repository wrote all of its issue. Otherwise the owner decides.
    pub(crate) fn save_draft(&mut self, number: u64, plan: ReadyPlan, source: Source) {
        self.save_plan(number, plan, true);
        let Some(plan) = self.plans.get_mut(&number).filter(|p| p.approved) else {
            return;
        };
        if let Some(login) = source.outsider {
            plan.approved = false;
            self.refuse_draft(
                number,
                format!(
                    "the drafted plan for #{number} waits for your approval: it read text from \
                     {login}, who can't write to the repository"
                ),
            );
        } else {
            self.sources.insert(number, source.sha256);
        }
    }

    /// Whether item `number`'s plan was approved without a person and its issue, as read
    /// `now`, isn't what it was drafted from.
    fn outdated(&self, number: u64, now: Option<&Source>) -> bool {
        self.sources.get(&number).is_some_and(|drafted_from| {
            now.is_none_or(|now| now.outsider.is_some() || now.sha256 != *drafted_from)
        })
    }

    fn discard_draft(&mut self, number: u64) {
        self.plans.remove(&number);
        self.sources.remove(&number);
    }

    pub fn approve(&mut self, number: u64, expected_text: &str) -> Result<()> {
        let plan = self
            .plans
            .get_mut(&number)
            .context("no plan for this item")?;
        ensure!(
            plan.text == expected_text,
            "the plan changed; review it again"
        );
        if let Some(why) = plan.refusal() {
            bail!("{why}");
        }
        plan.approved = true;
        self.clear_draft(number);
        self.refused.remove(&number);
        self.sources.remove(&number);
        Ok(())
    }

    /// [`Self::approve`]s what a person was shown, which may name peers by their shown-as
    /// names.
    pub fn approve_shown(
        &mut self,
        number: u64,
        text: &str,
        names: &crate::peer_names::Names,
    ) -> Result<()> {
        if self.plan(number).is_some_and(|plan| plan.text == text) {
            return self.approve(number, text);
        }
        self.approve(number, &names.real_targets(text))
    }

    pub fn refuse_draft(&mut self, number: u64, why: String) {
        self.clear_draft(number);
        self.refused.insert(number, why);
    }

    /// Keeps a plan that couldn't start for its owner to change or approve again.
    fn refuse_start(&mut self, number: u64, why: String) {
        if let Some(plan) = self.plans.get_mut(&number) {
            plan.approved = false;
        }
        self.sources.remove(&number);
        self.refuse_draft(number, why);
    }

    fn clear_draft(&mut self, number: u64) {
        if self.drafting == Some(number) {
            self.drafting = None;
        }
    }

    pub fn outcome(&self, number: u64) -> Option<&Outcome> {
        self.finished.get(&number)
    }

    pub fn run_id(&self, number: u64) -> Option<&str> {
        self.runs.get(&number).map(String::as_str)
    }

    pub fn needs_you(&self) -> BTreeMap<u64, &str> {
        let mut items = BTreeMap::new();
        for (&number, outcome) in &self.finished {
            if let Outcome::Failed(why) = outcome {
                items.insert(number, why.as_str());
            }
        }
        items.extend(self.refused.iter().map(|(&n, why)| (n, why.as_str())));
        items
    }

    pub fn finish(&mut self, number: u64, outcome: Outcome) -> Result<()> {
        ensure!(
            self.current.contains(&number) && !self.finished.contains_key(&number),
            "item #{number} isn't running"
        );
        self.finished.insert(number, outcome);
        self.free_slots();
        Ok(())
    }

    fn free_slots(&mut self) {
        if !self.settings.wait_for_release {
            self.current.retain(|n| !self.finished.contains_key(n));
        }
    }

    fn awaiting_release(&self) -> bool {
        !self.current.is_empty() && self.current.iter().all(|n| self.finished.contains_key(n))
    }

    pub fn released(&mut self, version: &str) -> Result<()> {
        ensure!(self.awaiting_release(), "no finished set awaits release");
        self.last_released = Some(Released {
            version: version.to_owned(),
            items: std::mem::take(&mut self.current),
        });
        Ok(())
    }
}

/// One file per boss, keyed by host and repository, not by the board or tracker slot.
#[derive(Default, Serialize, Deserialize)]
pub struct Backlogs(BTreeMap<String, Run>);

impl Backlogs {
    fn key(config: &TrackerConfig) -> String {
        format!("{}/{}", config.host, config.repo).to_ascii_lowercase()
    }

    pub fn load(profile: &Profile) -> Result<Self> {
        let path = profile.dir.join("backlogs.json");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let runs: Self = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing {}", path.display()))?;
        for run in runs.0.values() {
            run.settings.validate()?;
        }
        Ok(runs)
    }

    pub fn get(&self, config: &TrackerConfig) -> Option<&Run> {
        self.0.get(&Self::key(config))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Run)> {
        self.0.iter()
    }

    pub fn update<T>(
        profile: &Profile,
        config: &TrackerConfig,
        change: impl FnOnce(&mut Run) -> Result<T>,
    ) -> Result<T> {
        Self::update_key(profile, Self::key(config), change)
    }

    fn update_key<T>(
        profile: &Profile,
        key: String,
        change: impl FnOnce(&mut Run) -> Result<T>,
    ) -> Result<T> {
        let path = profile.dir.join("backlogs.json");
        let _lock = FileLock::acquire(&path)?;
        let mut runs = Self::load(profile)?;
        let run = runs.0.entry(key).or_default();
        let before = run.clone();
        let result = change(run)?;
        run.settings.validate()?;
        run.free_slots();
        if *run != before {
            write_atomic_private(&path, &serde_json::to_vec_pretty(&runs)?)?;
        }
        Ok(result)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub settings: Settings,
    pub current: Vec<u64>,
    pub awaiting_release: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_released: Option<Released>,
    pub next: Vec<Next>,
    pub waiting: Vec<Waiting>,
    pub needs_you: BTreeMap<u64, String>,
}

impl Status {
    /// When time alone next changes what waits.
    fn deadline(&self) -> u64 {
        let until = |waiting: &Waiting| match waiting.reason {
            Wait::Person { until_unix } => until_unix,
            Wait::Gap { until_unix } => Some(until_unix),
            _ => None,
        };
        self.waiting
            .iter()
            .filter_map(until)
            .min()
            .unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Next {
    pub number: u64,
    pub title: String,
    pub action: Action,
    #[serde(skip)]
    folded: Vec<u64>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Start,
    Draft,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Waiting {
    pub number: u64,
    pub title: String,
    #[serde(flatten)]
    pub reason: Wait,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Wait {
    Off,
    Paused,
    BlockedBy { issues: Vec<Need> },
    Person { until_unix: Option<u64> },
    Approval,
    Drafting,
    DraftRefused { why: String },
    Set,
    Combined { items: usize },
    Release,
    Gap { until_unix: u64 },
}

/// A named list promotes an issue once, at its first position.
fn positions(list: &[u64]) -> HashMap<u64, usize> {
    list.iter()
        .copied()
        .enumerate()
        .rev()
        .map(|(i, n)| (n, i))
        .collect()
}

fn label_rank(order: Order, labels: &[String]) -> usize {
    let ranks: &[&str] = match order {
        Order::Severity => &["sev1", "sev2", "sev3", "sev4"],
        Order::Kind => &["bug", "enhancement", "documentation"],
        _ => return 0,
    };
    ranks
        .iter()
        .position(|rank| {
            labels.iter().any(|label| {
                label.eq_ignore_ascii_case(rank)
                    || (order == Order::Severity
                        && label
                            .get(..3)
                            .is_some_and(|s| s.eq_ignore_ascii_case("sev"))
                        && label[3..].strip_prefix(['-', ' ']) == Some(&rank[3..]))
            })
        })
        .unwrap_or(ranks.len())
}

impl Run {
    fn status(
        &mut self,
        mut items: Vec<(u64, &Item)>,
        board: &HashMap<u64, &Item>,
        profile: &Profile,
        config: &TrackerConfig,
        live: &Live,
        now: u64,
    ) -> Result<Status> {
        let settings = &self.settings;
        let next = positions(&settings.next);
        let manual = positions(&settings.manual);
        // ready_items already sorted by priority, severity, kind and opening time.
        if settings.order != Order::Priority {
            items.sort_by_cached_key(|&(number, item)| {
                let rank = match settings.order {
                    Order::Manual => manual.get(&number).copied().unwrap_or(usize::MAX),
                    order => label_rank(order, &item.labels),
                };
                let opened = item
                    .created
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
                (rank, opened.is_none(), opened, number)
            });
        }
        if !next.is_empty() {
            items.sort_by_key(|(number, _)| next.get(number).copied().unwrap_or(usize::MAX));
        }
        let mut status = Status {
            settings: settings.clone(),
            current: self.current.clone(),
            awaiting_release: self.awaiting_release(),
            last_released: self.last_released.clone(),
            next: Vec::new(),
            waiting: Vec::new(),
            needs_you: self
                .needs_you()
                .into_iter()
                .map(|(n, why)| (n, why.to_owned()))
                .collect(),
        };
        let gap = self
            .last_start_unix
            .map(|last| last.saturating_add(settings.gap_secs));
        let mut slots = settings.set_size.saturating_sub(self.current.len());
        let mut planning = slots;
        let mut covered = BTreeSet::new();
        for (number, item) in items {
            if self.current.contains(&number) || self.finished.contains_key(&number) {
                continue;
            }
            let plan = self.plans.get(&number).filter(|p| p.approved);
            let approved = plan.is_some();
            let mut folded = match plan {
                Some(plan) => plan.folded(profile, config, number, board, live),
                None => Vec::new(),
            };
            let issues: Vec<_> = std::iter::once(item)
                .chain(folded.iter().filter_map(|n| board.get(n).copied()))
                .flat_map(|item| &item.needs)
                .filter(|need| {
                    need.source == "blocked_by" && need.state.as_deref() != Some("closed")
                })
                .cloned()
                .collect();
            // The plan works on a failed item again, so that item takes a place too.
            folded.retain(|n| self.finished.get(n) != Some(&Outcome::Passed));
            let reason = if let Some(why) = self.refused.get(&number) {
                Wait::DraftRefused { why: why.clone() }
            } else if !issues.is_empty() {
                Wait::BlockedBy { issues }
            } else if !settings.enabled {
                Wait::Off
            } else if settings.paused {
                Wait::Paused
            } else if status.awaiting_release {
                Wait::Release
            } else if self.drafting == Some(number) {
                Wait::Drafting
            } else if !approved && self.plans.contains_key(&number) {
                // A person's saved edit is never replaced by a later automatic draft.
                Wait::Approval
            } else if slots == 0
                || (planning == 0 && !approved)
                || covered.contains(&number)
                || folded
                    .iter()
                    .any(|n| self.current.contains(n) || covered.contains(n))
            {
                Wait::Set
            } else if folded.len() >= slots {
                Wait::Combined {
                    items: 1 + folded.len(),
                }
            } else if let Some(until_unix) = gap.filter(|until| *until > now) {
                Wait::Gap { until_unix }
            } else {
                // Limit the planning window, but a person still planning an item
                // doesn't occupy a start slot ahead of an approved plan.
                planning = planning.saturating_sub(1);
                let until_unix = (!approved).then(|| {
                    self.grace_started_unix
                        .entry(number)
                        .or_insert(now)
                        .saturating_add(settings.grace_secs)
                });
                if approved || (settings.auto_draft && until_unix.is_some_and(|until| now >= until))
                {
                    slots -= 1 + folded.len();
                    covered.insert(number);
                    covered.extend(folded.iter().copied());
                    status.next.push(Next {
                        number,
                        folded,
                        title: item.title.clone(),
                        action: if approved {
                            Action::Start
                        } else {
                            Action::Draft
                        },
                    });
                    continue;
                }
                Wait::Person {
                    until_unix: until_unix.filter(|_| settings.auto_draft),
                }
            };
            status.waiting.push(Waiting {
                number,
                title: item.title.clone(),
                reason,
            });
        }
        Ok(status)
    }
}

impl Tracker {
    /// Take a fresh board snapshot outside the store lock. Re-read the owner's settings,
    /// approvals and the current set under the lock before making a decision.
    async fn with_backlog<T>(
        &self,
        profile: &Profile,
        live: &Live,
        now: u64,
        change: impl FnOnce(&mut Run, Status) -> Result<T>,
    ) -> Result<T> {
        let items = self.backlog_items().await?;
        self.decide(profile, &items, live, now, None, change)
    }

    fn decide<T>(
        &self,
        profile: &Profile,
        items: &[Item],
        live: &Live,
        now: u64,
        journal: Option<&follow::Journal>,
        change: impl FnOnce(&mut Run, Status) -> Result<T>,
    ) -> Result<T> {
        let on_board = self.board.is_some();
        let ready = ready_items(items, on_board, &self.config.repo, &live.running, now);
        let by_number: HashMap<_, _> = items.iter().filter_map(|i| Some((i.number?, i))).collect();
        let mut seen = BTreeSet::new();
        let ordered = ready
            .iter()
            .filter(|i| seen.insert(i.number))
            .filter_map(|i| Some((i.number, *by_number.get(&i.number)?)))
            .collect();
        Backlogs::update(profile, &self.config, |run| {
            if let Some(journal) = journal {
                run.watching.extend(
                    items
                        .iter()
                        .filter(|i| i.ready_to_plan(on_board))
                        .filter_map(|i| i.number),
                );
                // Another plan may work on an item that an approved plan includes.
                for (&number, plan) in run.plans.iter().filter(|(_, p)| p.approved) {
                    let folded = plan.folded(profile, &self.config, number, &by_number, live);
                    run.watching.extend(folded);
                }
                run.follow(profile, journal)?;
            }
            let status = run.status(ordered, &by_number, profile, &self.config, live, now)?;
            change(run, status)
        })
    }

    pub async fn backlog_status(
        &self,
        profile: &Profile,
        running: &[Running],
        now: u64,
    ) -> Result<Status> {
        let live = Live::of(running);
        self.backlog_status_of(profile, &live, now).await
    }

    /// [`Tracker::backlog_status`] as the running boss sees it.
    pub(crate) async fn backlog_status_of(
        &self,
        profile: &Profile,
        live: &Live,
        now: u64,
    ) -> Result<Status> {
        self.with_backlog(profile, live, now, |_, status| Ok(status))
            .await
    }

    /// Reserve one start durably before handing its approved text to the plan runner.
    /// A draft is a separate action: it must be checked and saved first.
    pub async fn reserve_backlog_plan(
        &self,
        profile: &Profile,
        running: &[Running],
        now: u64,
    ) -> Result<Option<(u64, String)>> {
        self.with_backlog(profile, &Live::of(running), now, |run, status| {
            let Some(next) = status.next.first().filter(|n| n.action == Action::Start) else {
                return Ok(None);
            };
            Ok(Some((next.number, run.reserve(next, now, None)?)))
        })
        .await
    }
}

impl Run {
    fn reserve(&mut self, next: &Next, now: u64, source: Option<&Source>) -> Result<String> {
        let number = next.number;
        ensure!(
            !self.outdated(number, source),
            "item #{number}'s issue isn't confirmed unchanged since its plan was drafted"
        );
        let plan = &self.plans[&number];
        ensure!(plan.approved, "item #{number} needs approval");
        if let Some(why) = plan.refusal() {
            bail!("can't start item #{number}: {why}");
        }
        self.current.push(number);
        for n in &next.folded {
            self.finished.remove(n);
            self.current.push(*n);
        }
        self.last_start_unix = Some(now);
        self.grace_started_unix.remove(&number);
        Ok(plan.text.clone())
    }
}
