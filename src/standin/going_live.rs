//! Going live in a place after practicing there, and staying live (see docs/stand-in.md and
//! #1845). Where the stand-in practices (see [`super::practice`]), the owner grades each
//! answer it would have given, and each grade is an eval case of the place. A place's
//! [`Score`] is how many of its answers were graded, and the share that passed: those graded
//! good or with small edits. The owner's grade decides: nothing measures the edit.
//!
//! **Go live** is offered once a place meets the bar the owner set (see [`GoLive`]: at least
//! 10 graded, 80% of them passed, by default), and needs Teams replies on, as posting anywhere
//! does: under either, setting the place live is refused, saying what is missing (see
//! [`check_going_live`]). Going live in one place leaves the others as they are.
//!
//! **Staying live.** When one of the stand-in's topics changes (its settings, or the
//! knowledge it answers from), the eval cases of each place that uses it and isn't paused are
//! run again through Try it, as a batch, keeping nothing of Try it's (see [`rerun_changed`]):
//! its latest [`MAX_RUN_CASES`], by grade time. A case passes when the stand-in still answers
//! a question graded good or with small edits, and still doesn't answer one graded wrong.
//! Each run's results are kept in `standin/eval-runs.jsonl` (see [`Run`]). A live place whose
//! cases pass under the bar's share goes back to practice, keeping why for the owner: the
//! run, its share passed and the cases that failed (see [`SentBack`]). A place where the
//! model failed or didn't answer in time on a case has no run and stays as it is: its cases
//! run again at the next look (see [`Reran`]). The agent looks for changed topics every few
//! minutes while the stand-in is on (see [`spawn`]), by a fingerprint of each topic kept in
//! `standin/topic-prints.json`, and runs a changed topic's cases once a look finds it as the
//! look before did: a topic that changes look after look, as FAQ entries are saved while the
//! owner grades, runs once it settles, not at each look.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::channels::same_id;
use super::listening::{Listed, Place, PlaceStatus};
use super::practice::{self, EvalCase, Grade};
use super::{Asker, Asking, Audience, Decision, GoLive, Owner, StandIn, Topic, away, log};
use crate::llm::{Executor, LlmTask, Provider, Ran, TaskContext};
use crate::profile::Profile;
use crate::store::write_atomic_private;

/// The file of the eval runs, in the folder of the stand-in's log.
pub const RUNS_FILE: &str = "eval-runs.jsonl";
/// The file of the fingerprints of the topics as their eval cases last ran, in the folder of
/// the stand-in's log.
pub const PRINTS_FILE: &str = "topic-prints.json";
/// The most eval runs kept: past it, the oldest go.
pub const MAX_RUNS: usize = 500;
/// The most eval cases of a place a run takes: its latest, by grade time.
pub const MAX_RUN_CASES: usize = 50;
/// How often the agent looks for changed topics.
const LOOK_EVERY: Duration = Duration::from_secs(300);

/// Whether `a` and `b` name the same place, their IDs compared in any case.
pub fn same_place(a: &Listed, b: &Listed) -> bool {
    match (a, b) {
        (Listed::Chat(a), Listed::Chat(b)) | (Listed::Team(a), Listed::Team(b)) => same_id(a, b),
        (
            Listed::Channel { team, channel },
            Listed::Channel {
                team: other_team,
                channel: other_channel,
            },
        ) => same_id(team, other_team) && same_id(channel, other_channel),
        _ => false,
    }
}

/// Whether `passed` of `total` reach `share` percent: never with none.
pub fn passes(passed: u32, total: u32, share: u8) -> bool {
    total > 0 && u64::from(passed) * 100 >= u64::from(share) * u64::from(total)
}

/// `passed` of `total` in whole percent, rounded down; none with none.
fn percent(passed: u32, total: u32) -> Option<u32> {
    (total > 0).then(|| u32::try_from(u64::from(passed) * 100 / u64::from(total)).unwrap_or(100))
}

/// A place's score: how many of its answers the owner graded, and how many of them passed,
/// graded good or with small edits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Score {
    pub graded: u32,
    pub passed: u32,
}

impl Score {
    /// The score of the place `place` by the eval cases `cases` (see [`practice::cases`]).
    pub fn of(cases: &[EvalCase], place: &Listed) -> Self {
        let mut score = Self::default();
        let here = cases
            .iter()
            .filter(|case| case.place.as_ref().is_some_and(|at| same_place(at, place)));
        for case in here {
            score.graded += 1;
            if case.grade != Grade::Wrong {
                score.passed += 1;
            }
        }
        score
    }

    /// The share passed, in whole percent rounded down; none with nothing graded.
    pub fn share(&self) -> Option<u32> {
        percent(self.passed, self.graded)
    }

    /// What the place lacks to meet `bar`, each in words: empty once it meets it.
    pub fn missing(&self, bar: &GoLive) -> Vec<String> {
        let mut missing = Vec::new();
        let least = bar.least_graded();
        if self.graded < least {
            missing.push(format!(
                "at least {least} graded answers, and it has {}",
                self.graded
            ));
        }
        let share = bar.share_passed();
        if let Some(now) = self
            .share()
            .filter(|_| !passes(self.passed, self.graded, share))
        {
            missing.push(format!(
                "at least {share}% of them passed (good or small edits), and {now}% did"
            ));
        }
        missing
    }

    /// The score in words: "12 graded, 11 passed (91%)".
    pub fn describe(&self) -> String {
        match self.share() {
            Some(share) => format!("{} graded, {} passed ({share}%)", self.graded, self.passed),
            None => "nothing graded yet".to_owned(),
        }
    }
}

/// Each place the owner listed whose messages the stand-in can read, with how it answers
/// there: the chats, the teams, and the channels looked up, with their IDs.
pub fn places(standin: &StandIn) -> Vec<(Listed, Place)> {
    let chats = standin.chats.iter().map(|c| Listed::Chat(c.id.clone()));
    let teams = standin.teams.iter().map(|t| Listed::Team(t.id.clone()));
    let channels = standin.channels.iter().filter_map(|c| {
        let (team, channel) = (c.team_id.clone()?, c.channel_id.clone()?);
        Some(Listed::Channel { team, channel })
    });
    chats
        .chain(teams)
        .chain(channels)
        .filter_map(|listed| {
            let place = standin.listed_place(&listed).ok()?;
            Some((listed, place))
        })
        .collect()
}

/// A place the owner set live that can't go live yet, and why, in words: the error
/// [`check_going_live`] fails with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotLive {
    pub place: Listed,
    pub why: String,
}

impl std::fmt::Display for NotLive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for NotLive {}

/// Checks that each place `after`, `profile`'s stand-in as changed, has live and `before`
/// didn't may go live: Teams replies are on, and its score meets the bar (see [`Score`] and
/// [`GoLive`]). One that went live forgets why a run sent it back to practice, if one did.
/// Fails with a [`NotLive`] for the first that can't, saying what is missing: the change is
/// then refused, and nothing is saved. A place listed anew, set live at once, is checked too.
pub fn check_going_live(profile: &Profile, before: &StandIn, after: &mut StandIn) -> Result<()> {
    let was_live = places(before)
        .into_iter()
        .filter(|(_, place)| place.status == PlaceStatus::Live)
        .map(|(listed, _)| listed)
        .collect::<Vec<_>>();
    let gone: Vec<(Listed, Place)> = places(after)
        .into_iter()
        .filter(|(listed, place)| {
            place.status == PlaceStatus::Live && !was_live.iter().any(|was| same_place(was, listed))
        })
        .collect();
    if gone.is_empty() {
        return Ok(());
    }
    let cases = practice::cases(profile)?;
    let p = &profile.name;
    for (listed, place) in gone {
        let name = place.name.as_deref().unwrap_or("the place");
        if !after.teams_replies {
            return Err(NotLive {
                place: listed,
                why: format!(
                    "{name} can't go live while Teams replies are off: the stand-in posts \
                     nothing anywhere until you turn them on (proofkin standin teams replies on \
                     --profile {p})"
                ),
            }
            .into());
        }
        let score = Score::of(&cases, &listed);
        let missing = score.missing(&after.go_live);
        if !missing.is_empty() {
            return Err(NotLive {
                place: listed,
                why: format!(
                    "{name} can't go live yet: it needs {}. Grade more of its answers in the \
                     queue, keep practicing, or change the bar (proofkin standin go-live \
                     --profile {p})",
                    missing.join("; and ")
                ),
            }
            .into());
        }
        after
            .sent_back
            .retain(|sent| !same_place(&sent.place, &listed));
    }
    Ok(())
}

/// An eval case that failed in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    /// The case's ID: its question's in the stand-in's log.
    pub id: String,
    /// The question.
    pub question: String,
    /// What the stand-in should have decided.
    pub expected: Decision,
    /// What it decided.
    pub got: Decision,
}

/// Why a run of a live place's eval cases sent it back to practice: the run, when, the
/// changed topics that started it, its share passed against the bar, and the cases that
/// failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentBack {
    /// The place.
    pub place: Listed,
    /// The run's ID (see [`Run`]).
    pub run: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The changed topics the place uses that started the run.
    pub topics: Vec<String>,
    /// How many of its cases passed.
    pub passed: u32,
    /// How many ran.
    pub total: u32,
    /// The share passed it fell under, in percent.
    pub bar: u8,
    /// The cases that failed.
    pub failed: Vec<Failed>,
}

impl SentBack {
    /// Why, in words, with each failed case's question.
    pub fn describe(&self) -> String {
        let share = percent(self.passed, self.total).unwrap_or_default();
        let mut text = format!(
            "back in practice since {}: run {} of its eval cases, after a change to {}, passed \
             {} of {} ({share}%), under {}%",
            log::time(self.at),
            self.run,
            topics_shown(&self.topics),
            self.passed,
            self.total,
            self.bar
        );
        for failed in &self.failed {
            text.push_str(&format!(
                "\n  failed {}: {:?}: expected {}, got {}",
                failed.id,
                failed.question,
                failed.expected.name(),
                failed.got.name()
            ));
        }
        text
    }
}

/// `topics` in words: "the topic a" or "the topics a, b".
fn topics_shown(topics: &[String]) -> String {
    match topics {
        [one] => format!("the topic {one}"),
        many => format!("the topics {}", many.join(", ")),
    }
}

/// An eval case as a run ran it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseRun {
    /// The case's ID.
    pub id: String,
    /// The question.
    pub question: String,
    /// What the stand-in should decide.
    pub expected: Decision,
    /// What it decided.
    pub got: Decision,
    /// The topic it routed the question to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// Whether it passed: an answer where one was expected, none where it wasn't.
    pub passed: bool,
    /// Why it decided so: the last of its reasons.
    pub reason: String,
}

/// A run of a place's eval cases after a topic it uses changed: when, where, which topics,
/// the place's status then, each case's result, and whether it sent the place back to
/// practice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// Its ID: 8 hexadecimal digits.
    pub id: String,
    /// When it ran, in seconds since the Unix epoch.
    pub at: u64,
    /// The changed topics the place uses that started it.
    pub topics: Vec<String>,
    /// The place.
    pub place: Listed,
    /// The place in words.
    pub name: String,
    /// The place's status when it ran.
    pub status: PlaceStatus,
    /// Each case's result, in the order they were graded.
    pub results: Vec<CaseRun>,
    /// How many passed.
    pub passed: u32,
    /// How many ran.
    pub total: u32,
    /// How many eval cases the place had: more than ran when it had over [`MAX_RUN_CASES`].
    #[serde(default)]
    pub cases: u32,
    /// The share passed the place must reach to stay live, in percent.
    pub bar: u8,
    /// Whether it sent the place, live, back to practice.
    pub sent_back: bool,
}

impl Run {
    /// The run on one line, as the agent's log shows it: never a question's text.
    pub fn line(&self) -> String {
        let share = percent(self.passed, self.total).unwrap_or_default();
        let then = if self.sent_back {
            format!(", under {}%: it practices there again", self.bar)
        } else {
            String::new()
        };
        let ran = if self.cases > self.total {
            format!("the latest {} of the {} eval cases", self.total, self.cases)
        } else {
            format!("the {} eval cases", self.total)
        };
        format!(
            "stand-in: ran {ran} of {} again after a change to {}: {} passed ({share}%){then}",
            self.name,
            topics_shown(&self.topics),
            self.passed
        )
    }

    /// The run as `proofkin standin place evals` shows it: its line, then each case.
    pub fn describe(&self) -> String {
        let mut text = format!("{} {}: {}\n", self.id, log::time(self.at), self.line());
        for case in &self.results {
            let result = if case.passed { "passed" } else { "failed" };
            text.push_str(&format!(
                "  {result} {}: {:?}: expected {}, got {}\n",
                case.id,
                case.question,
                case.expected.name(),
                case.got.name()
            ));
        }
        text
    }
}

/// The eval runs of `profile`: `standin/eval-runs.jsonl`.
pub fn runs_path(profile: &Profile) -> PathBuf {
    profile.standin_log_path().with_file_name(RUNS_FILE)
}

/// The fingerprints of `profile`'s topics: `standin/topic-prints.json`.
fn prints_path(profile: &Profile) -> PathBuf {
    profile.standin_log_path().with_file_name(PRINTS_FILE)
}

/// The runs in the file at `path`, oldest first: none without the file. A line that isn't a
/// run (cut off by a crash) is skipped.
fn read_runs(path: &Path) -> Result<Vec<Run>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// The eval runs of `profile`'s places, oldest first (see [`Run`]).
pub fn runs(profile: &Profile) -> Result<Vec<Run>> {
    read_runs(&runs_path(profile))
}

/// Keeps `run` among `profile`'s eval runs, the last [`MAX_RUNS`] of them, under the lock of
/// the stand-in's folder, owner-only.
fn keep_run(profile: &Profile, run: &Run) -> Result<()> {
    let path = runs_path(profile);
    let _lock = log::lock(&path)?;
    let mut runs = read_runs(&path)?;
    runs.push(run.clone());
    let extra = runs.len().saturating_sub(MAX_RUNS);
    let mut text = String::new();
    for run in &runs[extra..] {
        text.push_str(&serde_json::to_string(run)?);
        text.push('\n');
    }
    write_atomic_private(&path, text.as_bytes())
}

/// A new run ID: 8 hexadecimal digits.
fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_owned()
}

/// The fingerprint of `topic` of `profile`: of its settings, but its sources' bookkeeping, and
/// of the knowledge it answers from, so a source read again to the same text isn't a change.
fn print_of(profile: &Profile, topic: &Topic) -> String {
    let settings = Topic {
        sources: Vec::new(),
        ..topic.clone()
    };
    let mut text = serde_json::to_string(&settings).unwrap_or_default();
    let kb = profile.knowledge();
    for name in &topic.knowledge {
        text.push_str(&format!("\n\0{name}\0"));
        match kb.read_if_exists(name) {
            Ok(Some(known)) => text.push_str(&known),
            Ok(None) => text.push_str("(none)"),
            Err(e) => text.push_str(&format!("(unreadable: {e:#})")),
        }
    }
    crate::evidence::sha256_hex(text.as_bytes())
}

/// The topics' fingerprints, each by the topic's name in lowercase: as their eval cases last
/// ran, and, for a topic changed since, as the last look found it. A changed topic's cases run
/// once a look finds it as the look before did: until then, it is still changing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Prints {
    /// As their eval cases last ran, or as the first look found them.
    #[serde(default)]
    ran: BTreeMap<String, String>,
    /// For a topic changed since, as the last look found it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    seen: BTreeMap<String, String>,
}

/// The topics' fingerprints (see [`Prints`]): none before the first look.
fn read_prints(profile: &Profile) -> Result<Option<Prints>> {
    let path = prints_path(profile);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Keeps `prints` as the topics' fingerprints, owner-only.
fn save_prints(profile: &Profile, prints: &Prints) -> Result<()> {
    let path = prints_path(profile);
    let _lock = log::lock(&path)?;
    let text = serde_json::to_string_pretty(prints)?;
    write_atomic_private(&path, text.as_bytes())
}

/// A place whose eval cases must run again: the place, the changed topics it uses, its latest
/// eval cases (at most [`MAX_RUN_CASES`], oldest grade first), and how many it has.
struct DuePlace {
    listed: Listed,
    place: Place,
    topics: Vec<String>,
    cases: Vec<EvalCase>,
    count: u32,
}

/// The places whose eval cases must run again: each place that isn't paused, uses one of the
/// topics changed, and has eval cases; and the topics' fingerprints to keep once they ran.
struct Due {
    places: Vec<DuePlace>,
    prints: Prints,
}

/// What `profile`'s stand-in `standin` must run again: the topics whose fingerprint changed
/// since their eval cases last ran (a topic added since counts as changed; on the first look,
/// none does), once a look finds it as the look before did, and the places that use them. A
/// topic that changed since the look before is still changing: it waits for the next look.
fn due(profile: &Profile, standin: &StandIn) -> Result<Due> {
    let old = read_prints(profile)?;
    let mut prints = Prints::default();
    let mut changed = Vec::new();
    for topic in &standin.topics {
        let key = topic.name.to_lowercase();
        let print = print_of(profile, topic);
        if let Some(old) = old.as_ref().filter(|old| old.ran.get(&key) != Some(&print)) {
            if old.seen.get(&key) != Some(&print) {
                if let Some(ran) = old.ran.get(&key) {
                    prints.ran.insert(key.clone(), ran.clone());
                }
                prints.seen.insert(key, print);
                continue;
            }
            changed.push(topic.name.clone());
        }
        prints.ran.insert(key, print);
    }
    if changed.is_empty() {
        return Ok(Due {
            places: Vec::new(),
            prints,
        });
    }
    let cases = practice::cases(profile)?;
    let mut places = Vec::new();
    for (listed, place) in self::places(standin) {
        if place.status == PlaceStatus::Paused {
            continue;
        }
        let used: Vec<String> = standin
            .topics_in(&place)
            .into_iter()
            .filter(|topic| changed.contains(&topic.name))
            .map(|topic| topic.name.clone())
            .collect();
        let mut here: Vec<EvalCase> = cases
            .iter()
            .filter(|case| {
                case.place
                    .as_ref()
                    .is_some_and(|at| same_place(at, &listed))
            })
            .cloned()
            .collect();
        if !used.is_empty() && !here.is_empty() {
            here.sort_by_key(|case| case.at);
            let count = u32::try_from(here.len()).unwrap_or(u32::MAX);
            let latest = here.split_off(here.len().saturating_sub(MAX_RUN_CASES));
            places.push(DuePlace {
                listed,
                place,
                topics: used,
                cases: latest,
                count,
            });
        }
    }
    Ok(Due { places, prints })
}

/// Who asks the eval cases: someone in the owner's organization, as only they get answers;
/// none when it isn't known.
fn eval_asker(owner: &Owner) -> Option<Asker> {
    let organization = owner.organization.clone()?;
    let address = format!("eval-case@{organization}");
    Some(Asker {
        id: address.clone(),
        name: "Eval case".to_owned(),
        email: Some(address),
        bot: false,
        organization: Some(organization),
    })
}

/// What a look for changed topics ran (see [`rerun_changed`]): the runs, and each place whose
/// eval cases couldn't run because the model failed or didn't answer in time, in words, never
/// a question. Such a place has no run, stays as it is, and runs again at the next look.
#[derive(Debug, Default)]
pub struct Reran {
    pub runs: Vec<Run>,
    pub not_run: Vec<String>,
}

/// An executor that runs each call on `inner`, counting the calls made and those the model
/// answered: one that failed, or that timed out and was dropped, isn't answered.
struct Watched<'a> {
    inner: &'a dyn Executor,
    made: AtomicUsize,
    answered: AtomicUsize,
}

impl Watched<'_> {
    /// How many calls the model hasn't answered so far.
    fn unanswered(&self) -> usize {
        let made = self.made.load(Ordering::SeqCst);
        made.saturating_sub(self.answered.load(Ordering::SeqCst))
    }
}

#[async_trait::async_trait]
impl Executor for Watched<'_> {
    fn providers(&self) -> Vec<Provider> {
        self.inner.providers()
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> Result<Ran> {
        self.made.fetch_add(1, Ordering::SeqCst);
        let ran = self.inner.execute(task, ctx).await;
        if ran.is_ok() {
            self.answered.fetch_add(1, Ordering::SeqCst);
        }
        ran
    }
}

/// Runs the eval cases of each place of `due` again, through Try it with `asking`, as an
/// asker in the owner's organization, whoever the stand-in's audience allows: the cases check
/// what it answers there, not who may ask. Keeps each run, and sends each live place whose
/// cases pass under the bar back to practice, keeping why. A place where the model failed or
/// didn't answer in time on a case has no run and isn't sent back: a model outage says
/// nothing of its answers. Returns what ran, and the topics of the places that didn't, to
/// run again at the next look.
async fn run_due(
    profile: &Profile,
    standin: &StandIn,
    due: Due,
    asking: &Asking<'_>,
    now: u64,
) -> Result<(Reran, Vec<String>)> {
    if due.places.is_empty() {
        return Ok((Reran::default(), Vec::new()));
    }
    let owner = Owner::of(profile);
    let Some(asker) = eval_asker(&owner) else {
        bail!(
            "the eval cases can't run: your organization isn't known, as your Work IQ account \
             has no address (proofkin workiq login --profile {})",
            profile.name
        );
    };
    let trying = StandIn {
        audience: Audience::default(),
        ..standin.clone()
    };
    let watched = Watched {
        inner: asking.executor,
        made: AtomicUsize::new(0),
        answered: AtomicUsize::new(0),
    };
    let asking = Asking {
        executor: &watched,
        provider: asking.provider,
        model: asking.model.clone(),
        effort: asking.effort.clone(),
        instructions: asking.instructions,
        agent: asking.agent.clone(),
        timeout: asking.timeout,
        images: asking.images,
    };
    let bar = standin.go_live.share_passed();
    let mut reran = Reran::default();
    let mut retry = Vec::new();
    'places: for DuePlace {
        listed,
        place,
        topics,
        cases,
        count,
    } in due.places
    {
        let name = place.name.clone().unwrap_or_default();
        let mut results = Vec::new();
        for case in &cases {
            let unanswered = watched.unanswered();
            let trial = trying
                .ask_in(profile, asker.clone(), &case.question, &place, &asking)
                .await;
            if watched.unanswered() > unanswered {
                reran.not_run.push(format!(
                    "the eval cases of {name} didn't run: the model failed or didn't answer in \
                     time"
                ));
                retry.extend(topics);
                continue 'places;
            }
            let judged = trial.judgment;
            let got = judged.decision;
            let passed = match case.expected {
                Decision::Answer => got == Decision::Answer,
                _ => got != Decision::Answer,
            };
            results.push(CaseRun {
                id: case.id.clone(),
                question: case.question.clone(),
                expected: case.expected,
                got,
                topic: judged.topic,
                passed,
                reason: judged.reason,
            });
        }
        let total = u32::try_from(results.len()).unwrap_or(u32::MAX);
        let passed = u32::try_from(results.iter().filter(|r| r.passed).count()).unwrap_or(0);
        let mut run = Run {
            id: new_id(),
            at: now,
            topics,
            place: listed.clone(),
            name,
            status: place.status,
            results,
            passed,
            total,
            cases: count,
            bar,
            sent_back: false,
        };
        if place.status == PlaceStatus::Live && !passes(passed, total, bar) {
            run.sent_back = send_back(profile, &run)?;
        }
        keep_run(profile, &run)?;
        reran.runs.push(run);
    }
    Ok((reran, retry))
}

/// `prints` with the topics `retry` still changed, as this look found them, so their cases
/// run at the next look.
fn without(mut prints: Prints, retry: &[String]) -> Prints {
    for topic in retry {
        let key = topic.to_lowercase();
        if let Some(print) = prints.ran.remove(&key) {
            prints.seen.insert(key, print);
        }
    }
    prints
}

/// Sends the place of `run` back to practice, keeping why, unless the owner changed its
/// status since: whether it did.
fn send_back(profile: &Profile, run: &Run) -> Result<bool> {
    let failed = run
        .results
        .iter()
        .filter(|case| !case.passed)
        .map(|case| Failed {
            id: case.id.clone(),
            question: case.question.clone(),
            expected: case.expected,
            got: case.got,
        })
        .collect();
    let why = SentBack {
        place: run.place.clone(),
        run: run.id.clone(),
        at: run.at,
        topics: run.topics.clone(),
        passed: run.passed,
        total: run.total,
        bar: run.bar,
        failed,
    };
    let keys = ["chats", "teams", "channels", "sent_back"];
    let (_, sent) = StandIn::update_keys(&profile.standin_path(), &keys, |standin| {
        let live = standin
            .listed_place(&run.place)
            .is_ok_and(|place| place.status == PlaceStatus::Live);
        if !live {
            return Ok(false);
        }
        standin.set_place_status(&run.place, PlaceStatus::Practice)?;
        standin
            .sent_back
            .retain(|sent| !same_place(&sent.place, &run.place));
        standin.sent_back.push(why);
        Ok(true)
    })?;
    Ok(sent)
}

/// Runs again, with `asking`, the eval cases of the places of `profile`'s stand-in that use a
/// topic changed since they last ran (see the module's documentation), while the stand-in is
/// on, once the look before found the topic as it is now, and keeps the topics' fingerprints
/// once they ran: those of a place the model failed on stay changed, to run again at the next
/// look. Returns what ran.
pub async fn rerun_changed(profile: &Profile, asking: &Asking<'_>, now: u64) -> Result<Reran> {
    let standin = StandIn::load(&profile.standin_path())?;
    if !standin.enabled {
        return Ok(Reran::default());
    }
    let due = due(profile, &standin)?;
    let prints = due.prints.clone();
    let (reran, retry) = run_due(profile, &standin, due, asking, now).await?;
    save_prints(profile, &without(prints, &retry))?;
    Ok(reran)
}

/// [`rerun_changed`] with what answers for the stand-in (see [`StandIn::answerer`]): on
/// `running` when it runs that provider, or else started with the Node bridge `bridge` only
/// when there is something to run, and stopped after.
pub async fn rerun_changed_with_model(
    profile: &Profile,
    running: Option<&dyn Executor>,
    bridge: PathBuf,
    now: u64,
) -> Result<Reran> {
    let standin = StandIn::load(&profile.standin_path())?;
    if !standin.enabled {
        return Ok(Reran::default());
    }
    let due = due(profile, &standin)?;
    let prints = due.prints.clone();
    if due.places.is_empty() {
        save_prints(profile, &prints)?;
        return Ok(Reran::default());
    }
    let answerer = standin.answerer(profile)?;
    let (reran, retry) = match running.filter(|r| r.providers().contains(&answerer.provider)) {
        Some(executor) => {
            let asking = answerer.asking(executor);
            run_due(profile, &standin, due, &asking, now).await?
        }
        None => {
            let (answerer, executor) = standin
                .started(profile, bridge)
                .await
                .map_err(|why| anyhow!("the eval cases can't run: {why}"))?;
            let asking = answerer.asking(executor.as_ref());
            let ran = run_due(profile, &standin, due, &asking, now).await;
            executor.stop().await;
            ran?
        }
    };
    save_prints(profile, &without(prints, &retry))?;
    Ok(reran)
}

/// Runs the eval cases of the places that use a changed topic in the background (see
/// [`rerun_changed_with_model`]), looking every five minutes, with the profile as saved then,
/// on `running` or a provider started with `bridge`, logging each run, and a failure or the
/// places whose cases didn't run once until it changes, to `log`.
pub fn spawn(
    profile: &Profile,
    running: Option<Arc<dyn Executor>>,
    bridge: PathBuf,
    log: away::Log,
) {
    let profile = profile.clone();
    tokio::spawn(async move {
        let mut failed = String::new();
        loop {
            let ran = match profile.reload() {
                Ok(current) => {
                    let now = crate::runs::unix_now();
                    rerun_changed_with_model(&current, running.as_deref(), bridge.clone(), now)
                        .await
                }
                Err(e) => Err(e.context("couldn't read the profile")),
            };
            match ran {
                Ok(reran) => {
                    for run in reran.runs {
                        log(&run.line());
                    }
                    let line = reran
                        .not_run
                        .iter()
                        .map(|why| format!("stand-in: {why}; they run again at the next look"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    if line != failed && !line.is_empty() {
                        log(&line);
                    }
                    failed = line;
                }
                Err(e) => {
                    let line = format!("stand-in: couldn't run the eval cases again: {e:#}");
                    if line != failed {
                        log(&line);
                        failed = line;
                    }
                }
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}

/// What `proofkin standin place list` adds for `standin`, `profile`'s stand-in: the bar to go
/// live, then each place's score and, for one in practice, whether it meets the bar, and
/// why a run sent it back, if one did.
pub fn describe_scores(profile: &Profile, standin: &StandIn) -> Result<String> {
    let places = places(standin);
    if places.is_empty() {
        return Ok(String::new());
    }
    let cases = practice::cases(profile)?;
    let bar = &standin.go_live;
    let mut text = format!("go live needs {}\n", bar.describe());
    for (listed, place) in places {
        let score = Score::of(&cases, &listed);
        let name = place.name.as_deref().unwrap_or_default();
        let mut line = format!(
            "  {name}: {}; {}",
            place.status.describe(),
            score.describe()
        );
        if place.status != PlaceStatus::Live {
            let missing = score.missing(bar);
            if missing.is_empty() {
                line.push_str("; it may go live");
            } else {
                line.push_str(&format!(
                    "; to go live, it needs {}",
                    missing.join("; and ")
                ));
            }
        }
        text.push_str(&line);
        text.push('\n');
        let why = standin
            .sent_back
            .iter()
            .find(|sent| same_place(&sent.place, &listed))
            .filter(|_| place.status == PlaceStatus::Practice);
        if let Some(why) = why {
            for line in why.describe().lines() {
                text.push_str(&format!("    {line}\n"));
            }
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::super::answers::{self, faq_entry};
    use super::super::tests::{NOW, profile, profile_with_topics, strings, topic};
    use super::super::{INSTRUCTIONS, MODEL_TIMEOUT, TopicMode};
    use super::*;
    use crate::standin::listening::{ListenedChat, Mode, PlaceTopics};

    /// The IDs of the group chats Design review and Onboarding.
    const DESIGN: &str = "19:design@thread.v2";
    const ONBOARDING: &str = "19:onboarding@thread.v2";

    /// A model asked each time, counting the times: it fails when `fails`, else it routes
    /// every question to no topic, so the stand-in doesn't answer it.
    #[derive(Default)]
    struct Model {
        fails: bool,
        asked: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Executor for Model {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _task: &LlmTask, _ctx: &TaskContext) -> Result<Ran> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            if self.fails {
                return Err(anyhow!("the model is down"));
            }
            Ok(Ran::new("```json\n{\"topic\": \"none\"}\n```", None))
        }
    }

    impl Model {
        fn asking(&self) -> Asking<'_> {
            Asking {
                executor: self,
                provider: Provider::Copilot,
                model: None,
                effort: None,
                instructions: &INSTRUCTIONS,
                agent: None,
                timeout: MODEL_TIMEOUT,
                images: &[],
            }
        }
    }

    /// The chat `id`, called `name`, answering any question from `topics`, with `status`.
    fn chat(id: &str, name: &str, topics: &[&str], status: PlaceStatus) -> ListenedChat {
        ListenedChat {
            id: id.to_owned(),
            name: name.to_owned(),
            mode: Mode::AnyQuestion,
            topics: Some(PlaceTopics::Picked(strings(topics))),
            status: Some(status),
            ..ListenedChat::default()
        }
    }

    /// An eval case of the chat `chat`, its question `n`, from the topic `topic`, graded
    /// `grade`.
    fn case(chat: &str, n: usize, topic: &str, grade: Grade) -> EvalCase {
        EvalCase {
            id: format!("{n:08x}"),
            at: NOW,
            place: Some(Listed::Chat(chat.to_owned())),
            topic: topic.to_owned(),
            question: format!("When does the {topic} work ship, question {n}?"),
            expected: grade.expected(),
            gist: "It ships on Friday.".to_owned(),
            grade,
        }
    }

    /// Keeps `cases` as `profile`'s eval cases, as grading keeps them.
    fn keep_cases(profile: &Profile, cases: &[EvalCase]) {
        let path = practice::cases_path(profile);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lines: Vec<String> = cases
            .iter()
            .map(|case| serde_json::to_string(case).unwrap())
            .collect();
        std::fs::write(path, lines.join("\n") + "\n").unwrap();
    }

    /// A place's score counts each of its graded answers once, and those graded good or with
    /// small edits as passed, wrong as not; another place's grades don't count. The owner's
    /// grade decides: an edited answer passes whatever the edit.
    #[test]
    fn the_score_counts_good_and_small_edits_as_passed_and_wrong_as_not() {
        let design = Listed::Chat(DESIGN.to_owned());
        let cases = [
            case(DESIGN, 1, "payments-release", Grade::Good),
            case(DESIGN, 2, "payments-release", Grade::SmallEdits),
            case(DESIGN, 3, "payments-release", Grade::Wrong),
            case(DESIGN, 4, "payments-release", Grade::Good),
            case(ONBOARDING, 5, "onboarding", Grade::Wrong),
        ];
        let score = Score::of(&cases, &design);
        assert_eq!(
            score,
            Score {
                graded: 4,
                passed: 3
            }
        );
        assert_eq!(score.share(), Some(75));
        assert_eq!(score.describe(), "4 graded, 3 passed (75%)");
        let upper = Listed::Chat(DESIGN.to_uppercase());
        assert_eq!(Score::of(&cases, &upper), score, "IDs in any case");
        let onboarding = Score::of(&cases, &Listed::Chat(ONBOARDING.to_owned()));
        assert_eq!((onboarding.graded, onboarding.passed), (1, 0));
        let none = Score::of(&[], &design);
        assert_eq!(
            (none.share(), none.describe().as_str()),
            (None, "nothing graded yet")
        );
    }

    /// Go live is refused, saying what is missing, under either part of the bar (too few
    /// graded, too small a share passed) and while Teams replies are off; once the place
    /// meets the bar with Teams replies on, it goes live, and the other places stay as they
    /// are. A place already live isn't checked again.
    #[test]
    fn going_live_is_refused_under_the_bar_and_while_teams_replies_are_off() {
        let dir = tempfile::tempdir().unwrap();
        let alice = profile(dir.path(), Some("Alice Smith"));
        let mut before = StandIn {
            topics: vec![topic("payments-release")],
            teams_replies: true,
            ..StandIn::default()
        };
        let practicing = |id, name| chat(id, name, &["payments-release"], PlaceStatus::Practice);
        before
            .set_listened_chats(vec![
                practicing(DESIGN, "Design review"),
                practicing(ONBOARDING, "Onboarding"),
            ])
            .unwrap();
        let design = Listed::Chat(DESIGN.to_owned());
        let going = |standin: &StandIn| {
            let mut after = standin.clone();
            after.set_place_status(&design, PlaceStatus::Live).unwrap();
            let result = check_going_live(&alice, standin, &mut after);
            (result, after)
        };
        let refused = |result: Result<()>| {
            let error = result.unwrap_err();
            let not_live = error.downcast_ref::<NotLive>().expect("a NotLive");
            assert_eq!(not_live.place, design);
            not_live.why.clone()
        };

        let goods: Vec<EvalCase> = (1..=9)
            .map(|n| case(DESIGN, n, "payments-release", Grade::Good))
            .collect();
        keep_cases(&alice, &goods);
        let why = refused(going(&before).0);
        assert!(
            why.starts_with(
                "the group chat \"Design review\" can't go live yet: it needs at \
                             least 10 graded answers, and it has 9."
            ),
            "{why}"
        );

        let mut graded = goods.clone();
        graded.extend((10..=12).map(|n| case(DESIGN, n, "payments-release", Grade::Wrong)));
        keep_cases(&alice, &graded);
        let why = refused(going(&before).0);
        assert!(
            why.contains("it needs at least 80% of them passed (good or small edits), and 75% did"),
            "{why}"
        );
        assert!(!why.contains("graded answers, and it has"), "{why}");

        graded.extend((13..=15).map(|n| case(DESIGN, n, "payments-release", Grade::SmallEdits)));
        graded.push(case(ONBOARDING, 16, "payments-release", Grade::Wrong));
        keep_cases(&alice, &graded);
        let off = StandIn {
            teams_replies: false,
            ..before.clone()
        };
        let why = refused(going(&off).0);
        assert!(
            why.contains("can't go live while Teams replies are off"),
            "{why}"
        );

        let (result, after) = going(&before);
        result.unwrap();
        let status = |standin: &StandIn, id: &str| {
            let place = standin.listed_place(&Listed::Chat(id.to_owned())).unwrap();
            place.status
        };
        assert_eq!(status(&after, DESIGN), PlaceStatus::Live);
        assert_eq!(status(&after, ONBOARDING), PlaceStatus::Practice);

        keep_cases(&alice, &[]);
        let mut again = after.clone();
        check_going_live(&alice, &after, &mut again).unwrap();
    }

    /// Alice's stand-in, on with Teams replies on, live in Design review, which answers from
    /// payments-release, and in Onboarding, which answers from onboarding; Design review has
    /// three eval cases, graded good, small edits and wrong, and Onboarding one.
    fn two_live_chats(dir: &Path) -> Profile {
        let account = profile(dir, Some("Alice Smith")).config.workiq;
        let mut alice = profile_with_topics(dir);
        alice.config.workiq = account;
        let knowledge = strings(&["onboarding"]);
        let about = "Onboarding new team members";
        let onboarding =
            Topic::new("onboarding", about, &knowledge, &[], &[], TopicMode::Answer).unwrap();
        let mut standin = StandIn {
            enabled: true,
            topics: vec![topic("payments-release"), onboarding],
            teams_replies: true,
            ..StandIn::default()
        };
        standin
            .set_listened_chats(vec![
                chat(
                    DESIGN,
                    "Design review",
                    &["payments-release"],
                    PlaceStatus::Live,
                ),
                chat(ONBOARDING, "Onboarding", &["onboarding"], PlaceStatus::Live),
            ])
            .unwrap();
        standin.save(&alice.standin_path()).unwrap();
        keep_cases(
            &alice,
            &[
                case(DESIGN, 1, "payments-release", Grade::Good),
                case(DESIGN, 2, "payments-release", Grade::SmallEdits),
                case(DESIGN, 3, "payments-release", Grade::Wrong),
                case(ONBOARDING, 4, "onboarding", Grade::Good),
            ],
        );
        alice
    }

    /// Changes the description of `alice`'s topic payments-release.
    fn change_payments_release(alice: &Profile, description: &str) {
        StandIn::update(&alice.standin_path(), |standin| {
            standin.topics[0].description = description.to_owned();
            Ok(())
        })
        .unwrap();
    }

    /// When a topic changes, the eval cases of each place that uses it run again through Try
    /// it, once the change settled, and each run is kept. A live place whose cases pass under
    /// the bar goes back to practice, keeping why: the run, its share passed and the cases
    /// that failed. Another live place that doesn't use the topic isn't run, and stays live;
    /// and on the first look, nothing counts as changed.
    #[tokio::test]
    async fn a_topic_change_that_fails_the_cases_sends_a_live_place_back_to_practice() {
        let dir = tempfile::tempdir().unwrap();
        let alice = two_live_chats(dir.path());
        let model = Model::default();
        let first = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        assert!(
            first.runs.is_empty(),
            "nothing changed before the first look"
        );
        assert_eq!(model.asked.load(Ordering::SeqCst), 0);

        change_payments_release(&alice, "The payments release, its dates");
        let changing = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        assert!(changing.runs.is_empty(), "it waits a look: {changing:?}");
        let reran = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        assert!(reran.not_run.is_empty(), "{:?}", reran.not_run);
        let runs = reran.runs;
        assert_eq!(
            runs.len(),
            1,
            "only the place that uses the topic: {runs:?}"
        );
        assert!(
            model.asked.load(Ordering::SeqCst) >= 3,
            "through Try it's model"
        );
        let run = &runs[0];
        assert_eq!(run.place, Listed::Chat(DESIGN.to_owned()));
        assert_eq!(run.topics, ["payments-release"]);
        assert_eq!((run.passed, run.total, run.bar), (1, 3, 80));
        assert!(run.sent_back);
        let got: Vec<(bool, bool)> = run
            .results
            .iter()
            .map(|r| (r.got == Decision::Answer, r.passed))
            .collect();
        assert_eq!(got, [(false, false), (false, false), (false, true)]);
        assert_eq!(super::runs(&alice).unwrap(), runs, "each run is kept");

        let saved = StandIn::load(&alice.standin_path()).unwrap();
        let status = |id: &str| {
            let place = saved.listed_place(&Listed::Chat(id.to_owned())).unwrap();
            place.status
        };
        assert_eq!(status(DESIGN), PlaceStatus::Practice);
        assert_eq!(status(ONBOARDING), PlaceStatus::Live);
        let [why] = saved.sent_back.as_slice() else {
            panic!("one place sent back: {:?}", saved.sent_back);
        };
        assert_eq!(
            (why.run.as_str(), why.passed, why.total),
            (run.id.as_str(), 1, 3)
        );
        let failed: Vec<&str> = why.failed.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(failed, ["00000001", "00000002"]);
        let shown = why.describe();
        assert!(
            shown.contains(
                "after a change to the topic payments-release, passed 1 of 3 (33%), \
                            under 80%"
            ),
            "{shown}"
        );
        let scores = describe_scores(&alice, &saved).unwrap();
        assert!(scores.contains(&format!("run {}", run.id)), "{scores}");

        let again = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        assert!(again.runs.is_empty(), "nothing changed since: {again:?}");
    }

    /// When the model fails on a place's eval cases after a topic changed, the place has no
    /// run and isn't sent back to practice: a model outage says nothing of its answers. The
    /// topic still counts as changed, so its cases run at the next look, once the model
    /// answers.
    #[tokio::test]
    async fn a_model_failure_in_the_rerun_sends_no_live_place_back_and_runs_again_later() {
        let dir = tempfile::tempdir().unwrap();
        let alice = two_live_chats(dir.path());
        let down = Model {
            fails: true,
            ..Model::default()
        };
        rerun_changed(&alice, &down.asking(), NOW).await.unwrap();
        change_payments_release(&alice, "The payments release, its dates");
        rerun_changed(&alice, &down.asking(), NOW).await.unwrap();

        let reran = rerun_changed(&alice, &down.asking(), NOW).await.unwrap();
        assert!(reran.runs.is_empty(), "{:?}", reran.runs);
        assert_eq!(down.asked.load(Ordering::SeqCst), 1, "stops at the first");
        assert_eq!(
            reran.not_run,
            [
                "the eval cases of the group chat \"Design review\" didn't run: the model \
                 failed or didn't answer in time"
            ]
        );
        assert!(super::runs(&alice).unwrap().is_empty(), "no run is kept");
        let saved = StandIn::load(&alice.standin_path()).unwrap();
        let design = saved
            .listed_place(&Listed::Chat(DESIGN.to_owned()))
            .unwrap();
        assert_eq!(design.status, PlaceStatus::Live);
        assert!(saved.sent_back.is_empty(), "{:?}", saved.sent_back);

        let model = Model::default();
        let reran = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        let [run] = reran.runs.as_slice() else {
            panic!("the place runs at the next look: {reran:?}");
        };
        assert_eq!(run.place, Listed::Chat(DESIGN.to_owned()));
        assert!(run.sent_back);
    }

    /// While FAQ entries are saved to a topic look after look, as grading with Save to topic
    /// does, the eval cases of the places that use it don't run: they run once, when a look
    /// finds the topic as the look before did. The run takes the place's latest
    /// [`MAX_RUN_CASES`] cases, by grade time, and says how many it has.
    #[tokio::test]
    async fn faq_saves_across_looks_run_a_places_latest_cases_once_the_topic_settles() {
        let dir = tempfile::tempdir().unwrap();
        let alice = two_live_chats(dir.path());
        let has = MAX_RUN_CASES + 5;
        // Newest grade first, so the latest are found by grade time, not by their order.
        let cases: Vec<EvalCase> = (1..=has)
            .rev()
            .map(|n| EvalCase {
                at: NOW + n as u64,
                ..case(DESIGN, n, "payments-release", Grade::Wrong)
            })
            .collect();
        keep_cases(&alice, &cases);
        let model = Model::default();
        rerun_changed(&alice, &model.asking(), NOW).await.unwrap();

        for n in 1..=3 {
            let faq = faq_entry(&format!("Question {n}?"), "On Friday.", "Alice Smith", NOW);
            answers::save(&alice, "payments-release", &faq).unwrap();
            let look = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
            assert!(look.runs.is_empty(), "still changing at save {n}: {look:?}");
        }
        assert_eq!(model.asked.load(Ordering::SeqCst), 0);

        let settled = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        let [run] = settled.runs.as_slice() else {
            panic!("one run once the topic settled: {settled:?}");
        };
        assert_eq!(run.place, Listed::Chat(DESIGN.to_owned()));
        let most = u32::try_from(MAX_RUN_CASES).unwrap();
        assert_eq!((run.passed, run.total, run.cases), (most, most, most + 5));
        let ran: Vec<&str> = run.results.iter().map(|r| r.id.as_str()).collect();
        let latest: Vec<String> = (6..=has).map(|n| format!("{n:08x}")).collect();
        assert_eq!(ran, latest, "the latest, oldest grade first");
        let line = run.line();
        let says = format!(
            "ran the latest {most} of the {} eval cases of the group chat \"Design review\"",
            most + 5
        );
        assert!(line.contains(&says), "{line}");

        let again = rerun_changed(&alice, &model.asking(), NOW).await.unwrap();
        assert!(again.runs.is_empty(), "{again:?}");
        assert_eq!(super::runs(&alice).unwrap().len(), 1, "one run in all");
    }
}
