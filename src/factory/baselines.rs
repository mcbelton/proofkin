//! Time-saved baselines (#3049): how long a Factory release's work takes without the agent,
//! as its owner set it. Each release may have one, and one per skill its tasks are of. A
//! baseline is either entered (a duration the owner names) or measured: the median duration of
//! comparable tasks the owner chose, done without the agent, as their runs recorded them. Each
//! says who set it and when. Proofkin never estimates one, and never assumes a default: a task
//! with no baseline has no time saved, which reads as unknown (see [`crate::factory::work`]).
//!
//! They are kept in `<factory>/agents/<name>/baselines.json`, written under the agent's lock.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::factory::release::{RELEASE_FILE, Version};
use crate::factory::store::{FactoryStore, now, read_json, validate_agent_name, write_json};
use crate::factory::work::{Gap, GapKind, Window};
use crate::factory::{invalid, not_found};
use crate::plan::StepState;
use crate::run_ledger::RunLedger;
use crate::runs::{RunRecord, StepRecord};
use crate::store::FileLock;

/// The file an agent's baselines are kept in, in its folder.
pub const FILE: &str = "baselines.json";

/// An agent's baselines, by release version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Baselines {
    pub releases: BTreeMap<String, ReleaseBaselines>,
}

/// A release's baselines: its own, and its skills'.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReleaseBaselines {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<Baseline>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, Baseline>,
}

/// A baseline, who set it and when (RFC 3339).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    #[serde(flatten)]
    pub source: Source,
    pub by: String,
    pub at: String,
}

impl Baseline {
    /// How long the work takes without the agent.
    pub fn duration_ms(&self) -> u64 {
        match &self.source {
            Source::Entered { duration_ms } => *duration_ms,
            Source::Measured { median_ms, .. } => *median_ms,
        }
    }
}

/// Where a baseline's duration comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Source {
    /// The owner entered it.
    Entered { duration_ms: u64 },
    /// The median of the durations of comparable tasks the owner chose, done without the agent.
    Measured {
        median_ms: u64,
        tasks: Vec<MeasuredTask>,
    },
}

/// A comparable task a measured baseline comes from: its run, its step, and how long it took.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuredTask {
    pub run: String,
    pub step: String,
    pub duration_ms: u64,
}

/// What a baseline is for: the release, or one of its skills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum Scope {
    Release,
    Skill { skill: String },
}

/// The baseline a task's time saved is measured against, and what it is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Used {
    #[serde(flatten)]
    pub scope: Scope,
    pub baseline: Baseline,
}

impl Baselines {
    /// The baseline for a task of release `version`, of `skill` when its kind is a skill: that
    /// skill's baseline if it has one, else the release's. None when neither is set.
    pub fn pick(&self, version: &str, skill: Option<&str>) -> Option<Used> {
        let release = self.releases.get(version)?;
        skill
            .and_then(|skill| {
                release.skills.get(skill).map(|baseline| Used {
                    scope: Scope::Skill {
                        skill: skill.to_owned(),
                    },
                    baseline: baseline.clone(),
                })
            })
            .or_else(|| {
                release.release.as_ref().map(|baseline| Used {
                    scope: Scope::Release,
                    baseline: baseline.clone(),
                })
            })
    }
}

/// Where agent `agent`'s baselines are kept.
pub fn path(store: &FactoryStore, agent: &str) -> PathBuf {
    store.agent_dir(agent).join(FILE)
}

/// Agent `agent`'s baselines: none set when it has none. One that can't be read is an error.
pub fn load(store: &FactoryStore, agent: &str) -> Result<Baselines> {
    validate_agent_name(agent)?;
    Ok(read_json(&path(store, agent))?.unwrap_or_default())
}

/// Sets release `agent@version`'s baseline, or its skill `skill`'s, to `source`, as `by` set it
/// now. Refused for a release the factory doesn't have, a zero duration, or a measured one
/// whose median isn't its tasks'.
pub fn set(
    store: &FactoryStore,
    agent: &str,
    version: &str,
    skill: Option<&str>,
    source: Source,
    by: &str,
) -> Result<Baselines> {
    check_release(store, agent, version)?;
    let skill = skill.map(check_skill).transpose()?;
    match &source {
        Source::Entered { duration_ms: 0 } => return Err(invalid("a baseline can't be zero")),
        Source::Entered { .. } => {}
        Source::Measured { median_ms, tasks } => {
            let durations: Vec<u64> = tasks.iter().map(|t| t.duration_ms).collect();
            if median(&durations) != Some(*median_ms) || *median_ms == 0 {
                return Err(invalid(
                    "a measured baseline is the median of its tasks' durations, none of them zero",
                ));
            }
        }
    }
    let baseline = Baseline {
        source,
        by: by.to_owned(),
        at: now(),
    };
    update(store, agent, |all| {
        let release = all.releases.entry(version.to_owned()).or_default();
        match skill {
            Some(skill) => {
                release.skills.insert(skill, baseline);
            }
            None => release.release = Some(baseline),
        }
    })
}

/// Clears release `agent@version`'s baseline, or its skill `skill`'s. Clearing one that isn't
/// set changes nothing.
pub fn clear(
    store: &FactoryStore,
    agent: &str,
    version: &str,
    skill: Option<&str>,
) -> Result<Baselines> {
    check_release(store, agent, version)?;
    let skill = skill.map(check_skill).transpose()?;
    update(store, agent, |all| {
        if let Some(release) = all.releases.get_mut(version) {
            match &skill {
                Some(skill) => {
                    release.skills.remove(skill);
                }
                None => release.release = None,
            }
            if release.release.is_none() && release.skills.is_empty() {
                all.releases.remove(version);
            }
        }
    })
}

/// A measured baseline for agent `agent`, or its skill `skill`, from `tasks` (run, step) in
/// `runs_dir`: each a step that finished, done without the agent, whose run recorded how long
/// it took, and for a skill one whose first own skill it is, as [`comparable`] lists them.
pub fn measure(
    runs_dir: &Path,
    agent: &str,
    skill: Option<&str>,
    tasks: &[(String, String)],
) -> Result<Source> {
    if tasks.is_empty() {
        return Err(invalid("a measured baseline needs at least one task"));
    }
    let mut seen = BTreeSet::new();
    let mut measured = Vec::new();
    for (run, step) in tasks {
        if !seen.insert((run, step)) {
            return Err(invalid(format!("task {run}:{step} is named twice")));
        }
        let record = RunRecord::load(runs_dir, run).map_err(|e| not_found(format!("{e:#}")))?;
        let Some(found) = record.steps.iter().find(|s| &s.step.id == step) else {
            return Err(not_found(format!("run {run} has no step '{step}'")));
        };
        let StepState::Done { .. } = &found.state else {
            return Err(invalid(format!("step '{step}' of run {run} didn't finish")));
        };
        if done_with(agent, found) {
            return Err(invalid(format!(
                "step '{step}' of run {run} was done with {agent}: a baseline is work done \
                 without it"
            )));
        }
        if let Some(skill) = skill {
            let first = crate::factory::work::own_skills_of(&record)
                .and_then(|all| all.get(step).and_then(|own| own.first().cloned()));
            if first.as_deref() != Some(skill) {
                return Err(invalid(format!(
                    "step '{step}' of run {run} isn't a task of skill {skill}: a skill's \
                     baseline is measured from that skill's work"
                )));
            }
        }
        let duration_ms = recorded_ms(RunLedger::load(runs_dir, run).as_ref(), run, step)
            .ok_or_else(|| {
                invalid(format!(
                    "run {run} didn't record how long step '{step}' took"
                ))
            })?;
        measured.push(MeasuredTask {
            run: run.clone(),
            step: step.clone(),
            duration_ms,
        });
    }
    let durations: Vec<u64> = measured.iter().map(|t| t.duration_ms).collect();
    Ok(Source::Measured {
        median_ms: median(&durations).expect("at least one task"),
        tasks: measured,
    })
}

/// Whether step `step` was done with agent `agent`: any of its releases, named by the step or by
/// its evidence (a deployed worker's).
fn done_with(agent: &str, step: &StepRecord) -> bool {
    let named = |name: Option<&str>| name.is_some_and(|name| name.split('@').next() == Some(agent));
    let evidence = match &step.state {
        StepState::Done { evidence, .. } | StepState::Failed { evidence, .. } => evidence.as_ref(),
        _ => None,
    };
    named(step.step.agent.as_deref()) || named(evidence.and_then(|e| e.agent.as_deref()))
}

/// The most comparable tasks [`comparable`] lists.
pub const COMPARABLE_LIMIT: usize = 200;

/// How many characters of a comparable task's words are listed.
const WORDS: usize = 120;

/// A task the owner may measure a baseline from: a model step that finished, done without the
/// agent, and how long it took in its run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Comparable {
    pub run: String,
    pub step: String,
    /// Its run's plan ID in the web UI, when it had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<u64>,
    /// The first line of the step's own words, cut short.
    pub text: String,
    /// The first skill the step names itself, which makes it a task of that kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill: Option<String>,
    pub ended_unix_ms: u64,
    pub duration_ms: u64,
}

/// The comparable work in a window, newest first, and the median of the durations listed.
/// What couldn't be read is named: the list may miss work it holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ComparableWork {
    pub tasks: Vec<Comparable>,
    pub median_ms: Option<u64>,
    /// How many more there were than the [`COMPARABLE_LIMIT`] listed.
    pub omitted: usize,
    pub gaps: Vec<Gap>,
}

/// The work in `runs_dir` that ended in `window` and could be a baseline for agent `agent`'s
/// tasks, of skill `skill` when one is named (its first own skill): each model step that
/// finished without the agent and whose run recorded how long it took, as [`measure`] takes
/// them.
pub fn comparable(
    runs_dir: &Path,
    agent: &str,
    skill: Option<&str>,
    window: Window,
) -> ComparableWork {
    let mut found = ComparableWork::default();
    let entries = match std::fs::read_dir(runs_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return found,
        Err(e) => {
            found.gaps.push(Gap {
                kind: GapKind::RunsDir,
                id: None,
                why: format!("reading {}: {e}", runs_dir.display()),
            });
            return found;
        }
    };
    let mut tasks = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        if crate::factory::work::started_ms(&id).is_some_and(|ms| ms >= window.end_unix_ms) {
            continue;
        }
        let record = match RunRecord::load(runs_dir, &id) {
            Ok(record) => record,
            Err(e) => {
                found.gaps.push(Gap {
                    kind: GapKind::Run,
                    id: Some(id),
                    why: format!("{e:#}"),
                });
                continue;
            }
        };
        let finished: Vec<&StepRecord> = record
            .steps
            .iter()
            .filter(|s| matches!(crate::runs::step_kind(&s.step), "model" | "squad"))
            .filter(|s| matches!(s.state, StepState::Done { .. }) && !done_with(agent, s))
            .collect();
        if finished.is_empty() {
            continue;
        }
        // When each ended: as its evidence says, else as its ledger does, else with its run.
        let ledger = RunLedger::load(runs_dir, &id);
        let candidates: Vec<(&StepRecord, u64)> = finished
            .into_iter()
            .map(|s| {
                let execs = crate::factory::work::executions(ledger.as_ref(), &id, &s.step.id);
                (s, crate::factory::work::ended_ms(s, &execs, &record))
            })
            .filter(|(_, ended)| window.contains(*ended))
            .collect();
        if candidates.is_empty() {
            continue;
        }
        let own_skills = crate::factory::work::own_skills_of(&record);
        let Some(ledger) = ledger else {
            found.gaps.push(Gap {
                kind: GapKind::Ledger,
                id: Some(id),
                why: "its ledger can't be read: how long its steps took isn't known".into(),
            });
            continue;
        };
        for (s, ended) in candidates {
            let first = own_skills
                .as_ref()
                .and_then(|all| all.get(&s.step.id))
                .and_then(|own| own.first().cloned());
            if skill.is_some() && first.as_deref() != skill {
                continue;
            }
            // Only its time in this run: a step a resumed run reused took none here.
            let Some(duration_ms) = ledger
                .steps
                .get(&s.step.id)
                .and_then(|l| l.time.get(&id))
                .map(|t| t.wall_ms)
                .filter(|ms| *ms > 0)
            else {
                continue;
            };
            let words = if s.step.brief.is_empty() {
                &s.step.prompt
            } else {
                &s.step.brief
            };
            let line = words.lines().next().unwrap_or_default().trim();
            let mut text: String = line.chars().take(WORDS).collect();
            if line.chars().count() > WORDS {
                text.push('…');
            }
            tasks.push(Comparable {
                run: id.clone(),
                step: s.step.id.clone(),
                plan: record.plan,
                text,
                skill: first,
                ended_unix_ms: ended,
                duration_ms,
            });
        }
    }
    tasks.sort_by(|a, b| {
        b.ended_unix_ms
            .cmp(&a.ended_unix_ms)
            .then_with(|| (&a.run, &a.step).cmp(&(&b.run, &b.step)))
    });
    found.omitted = tasks.len().saturating_sub(COMPARABLE_LIMIT);
    tasks.truncate(COMPARABLE_LIMIT);
    let durations: Vec<u64> = tasks.iter().map(|t| t.duration_ms).collect();
    found.median_ms = median(&durations);
    found.tasks = tasks;
    found.gaps.sort();
    found
}

/// How long step `step` took in run `run`, as its ledger recorded it; none when it didn't.
fn recorded_ms(ledger: Option<&RunLedger>, run: &str, step: &str) -> Option<u64> {
    ledger
        .and_then(|ledger| ledger.steps.get(step)?.time.get(run).map(|t| t.wall_ms))
        .filter(|ms| *ms > 0)
}

/// The median of `values`: the middle one, or the mean of the middle two. None when empty.
pub(crate) fn median(values: &[u64]) -> Option<u64> {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let n = sorted.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(sorted[n / 2]),
        _ => Some(((u128::from(sorted[n / 2 - 1]) + u128::from(sorted[n / 2])) / 2) as u64),
    }
}

pub(crate) fn check_release(store: &FactoryStore, agent: &str, version: &str) -> Result<()> {
    validate_agent_name(agent).map_err(|e| invalid(format!("{e:#}")))?;
    version
        .parse::<Version>()
        .map_err(|e| invalid(format!("{e:#}")))?;
    if !store
        .release_dir(agent, version)
        .join(RELEASE_FILE)
        .is_file()
    {
        return Err(not_found(format!("{agent} has no release {version}")));
    }
    Ok(())
}

pub(crate) fn check_skill(skill: &str) -> Result<String> {
    crate::profile::validate_name(skill)
        .map_err(|_| invalid(format!("invalid skill name {skill:?}")))?;
    Ok(skill.to_owned())
}

fn update(
    store: &FactoryStore,
    agent: &str,
    change: impl FnOnce(&mut Baselines),
) -> Result<Baselines> {
    let _lock = FileLock::acquire(&store.state_path(agent))?;
    let file = path(store, agent);
    let mut all: Baselines = read_json(&file)?.unwrap_or_default();
    change(&mut all);
    write_json(&file, &all)?;
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory::RefusalKind;

    fn store_with_release() -> (tempfile::TempDir, FactoryStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = FactoryStore::new(dir.path().join("factory"));
        let release = store.release_dir("fin", "1.0.0");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join(RELEASE_FILE), "{}").unwrap();
        (dir, store)
    }

    fn kind(r: Result<Baselines>) -> RefusalKind {
        crate::factory::refusal_kind(&r.unwrap_err()).expect("a refusal")
    }

    #[test]
    fn a_skill_baseline_wins_over_the_release_one_and_none_is_never_a_default() {
        let (_dir, store) = store_with_release();
        // Nothing set: no baseline, not a zero one.
        let none = load(&store, "fin").unwrap();
        assert_eq!(none.pick("1.0.0", None), None);
        assert_eq!(none.pick("1.0.0", Some("review")), None);

        set(
            &store,
            "fin",
            "1.0.0",
            None,
            Source::Entered {
                duration_ms: 60_000,
            },
            "alice",
        )
        .unwrap();
        set(
            &store,
            "fin",
            "1.0.0",
            Some("review"),
            Source::Entered {
                duration_ms: 90_000,
            },
            "bob",
        )
        .unwrap();
        let all = load(&store, "fin").unwrap();
        let skill = all.pick("1.0.0", Some("review")).unwrap();
        assert_eq!(
            skill.scope,
            Scope::Skill {
                skill: "review".into()
            }
        );
        assert_eq!(skill.baseline.duration_ms(), 90_000);
        assert_eq!(skill.baseline.by, "bob");
        // Another skill, or no skill, falls back to the release's.
        let release = all.pick("1.0.0", Some("triage")).unwrap();
        assert_eq!(release.scope, Scope::Release);
        assert_eq!(release.baseline.duration_ms(), 60_000);
        assert_eq!(release.baseline.by, "alice");
        assert_eq!(all.pick("1.0.0", None).unwrap().scope, Scope::Release);
        // Another release's tasks have none.
        assert_eq!(all.pick("1.1.0", Some("review")), None);

        // Cleared, the skill falls back, then nothing is left.
        clear(&store, "fin", "1.0.0", Some("review")).unwrap();
        let all = load(&store, "fin").unwrap();
        assert_eq!(
            all.pick("1.0.0", Some("review")).unwrap().scope,
            Scope::Release
        );
        clear(&store, "fin", "1.0.0", None).unwrap();
        assert_eq!(load(&store, "fin").unwrap(), Baselines::default());
    }

    #[test]
    fn baselines_are_refused_for_an_unknown_release_a_zero_or_a_median_that_isnt_its_tasks() {
        let (_dir, store) = store_with_release();
        let entered = |ms| Source::Entered { duration_ms: ms };
        assert_eq!(
            kind(set(&store, "fin", "2.0.0", None, entered(5), "alice")),
            RefusalKind::NotFound
        );
        assert_eq!(
            kind(set(&store, "fin", "1.0.0", None, entered(0), "alice")),
            RefusalKind::Invalid
        );
        assert_eq!(
            kind(set(
                &store,
                "fin",
                "1.0.0",
                Some("a b"),
                entered(5),
                "alice"
            )),
            RefusalKind::Invalid
        );
        let task = |ms| MeasuredTask {
            run: "r".into(),
            step: "s".into(),
            duration_ms: ms,
        };
        let wrong = Source::Measured {
            median_ms: 7,
            tasks: vec![task(10), task(30)],
        };
        assert_eq!(
            kind(set(&store, "fin", "1.0.0", None, wrong, "alice")),
            RefusalKind::Invalid
        );
        let right = Source::Measured {
            median_ms: 20,
            tasks: vec![task(10), task(30)],
        };
        set(&store, "fin", "1.0.0", None, right, "alice").unwrap();
        assert_eq!(median(&[3, 1, 2]), Some(2));
        assert_eq!(median(&[]), None);
    }

    /// Runs r1, r2 and r3, each with step a done by hand, b done with fin, c not done and d
    /// done by hand with skill review; their ledgers record a, b and d took 40, 10 and 20 s.
    fn runs_with_work() -> (tempfile::TempDir, PathBuf) {
        use crate::plan::Plan;
        use crate::run_ledger::{Split, StepLedger};
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let text = "a @x Write it by hand\nb @x agent=fin@1.0.0 Write it\nc @x Not done\n\
                    d @x skill=review Review it by hand";
        let plan = Plan::parse(text).unwrap();
        let done = StepState::Done {
            peer: "x".into(),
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
        let states = BTreeMap::from([
            ("a".to_owned(), done.clone()),
            ("b".to_owned(), done.clone()),
            ("d".to_owned(), done),
        ]);
        for (id, ms) in [("r1", 40_000), ("r2", 10_000), ("r3", 20_000)] {
            let mut record = RunRecord::new("me", "id", text, &plan, &states, 1);
            record.id = id.into();
            record.save(&runs).unwrap();
            let mut ledger = RunLedger {
                run: id.into(),
                ..RunLedger::default()
            };
            for step in ["a", "b", "d"] {
                let mut s = StepLedger::default();
                s.time.insert(
                    id.into(),
                    Split {
                        wall_ms: ms,
                        ..Split::default()
                    },
                );
                ledger.steps.insert(step.into(), s);
            }
            std::fs::write(
                RunLedger::path(&runs, id),
                serde_json::to_vec(&ledger).unwrap(),
            )
            .unwrap();
        }
        (dir, runs)
    }

    #[test]
    fn a_measured_baseline_is_the_median_of_chosen_tasks_done_without_the_agent() {
        let (_dir, runs) = runs_with_work();
        let named = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(r, s)| (r.to_string(), s.to_string()))
                .collect()
        };
        let source = measure(
            &runs,
            "fin",
            None,
            &named(&[("r1", "a"), ("r2", "a"), ("r3", "a")]),
        )
        .unwrap();
        let Source::Measured { median_ms, tasks } = &source else {
            panic!("{source:?}");
        };
        assert_eq!(*median_ms, 20_000);
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].duration_ms, 40_000);

        let refused = |list: &[(&str, &str)]| {
            let e = measure(&runs, "fin", None, &named(list)).unwrap_err();
            (crate::factory::refusal_kind(&e).unwrap(), format!("{e:#}"))
        };
        let (kind, why) = refused(&[("r1", "b")]);
        assert_eq!(kind, RefusalKind::Invalid);
        assert!(why.contains("done with fin"), "{why}");
        assert_eq!(refused(&[("r1", "c")]).0, RefusalKind::Invalid);
        assert_eq!(refused(&[("r1", "a"), ("r1", "a")]).0, RefusalKind::Invalid);
        assert_eq!(refused(&[("r9", "a")]).0, RefusalKind::NotFound);
        assert_eq!(refused(&[]).0, RefusalKind::Invalid);
    }

    /// #3049: a skill's measured baseline takes only that skill's work, as comparable work
    /// lists it: a step of another skill, or of none, is refused.
    #[test]
    fn a_skills_measured_baseline_takes_only_that_skills_work() {
        let (_dir, runs) = runs_with_work();
        let one = |run: &str, step: &str| vec![(run.to_owned(), step.to_owned())];
        let source = measure(&runs, "fin", Some("review"), &one("r3", "d")).unwrap();
        let Source::Measured { median_ms, .. } = source else {
            panic!("{source:?}");
        };
        assert_eq!(median_ms, 20_000);
        for (skill, step) in [("review", "a"), ("triage", "d")] {
            let e = measure(&runs, "fin", Some(skill), &one("r1", step)).unwrap_err();
            assert_eq!(crate::factory::refusal_kind(&e), Some(RefusalKind::Invalid));
            let why = format!("{e:#}");
            assert!(
                why.contains(&format!("isn't a task of skill {skill}")),
                "{why}"
            );
        }
    }

    /// #3049: a finished step without evidence ended when its ledger says it did, not when its
    /// run finished: one done before midnight in a run that finished the next day is that
    /// day's comparable work, not the next's.
    #[test]
    fn comparable_work_ends_a_step_when_its_ledger_says_not_when_its_run_did() {
        use crate::plan::Plan;
        use crate::run_ledger::{Execution, Split, StepLedger};
        const T: u64 = 1_800_000_000_000;
        const HOUR: u64 = 3_600_000;
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let text = "a @x Write it by hand";
        let plan = Plan::parse(text).unwrap();
        let done = StepState::Done {
            peer: "x".into(),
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
        let states = BTreeMap::from([("a".to_owned(), done)]);
        let mut record = RunRecord::new("me", "id", text, &plan, &states, T / 1000);
        record.id = "late".into();
        record.finished_unix = (T + 25 * HOUR) / 1000;
        record.save(&runs).unwrap();
        let mut step = StepLedger::default();
        step.time.insert(
            "late".into(),
            Split {
                wall_ms: HOUR,
                ..Split::default()
            },
        );
        step.executions.push(Execution {
            run: "late".into(),
            task: Some(1),
            member: "x".into(),
            ended_unix_ms: Some(T + 23 * HOUR),
            ..Execution::default()
        });
        let mut ledger = RunLedger {
            run: "late".into(),
            ..RunLedger::default()
        };
        ledger.steps.insert("a".into(), step);
        std::fs::write(
            RunLedger::path(&runs, "late"),
            serde_json::to_vec(&ledger).unwrap(),
        )
        .unwrap();

        let first = comparable(&runs, "fin", None, Window::new(T, T + 24 * HOUR).unwrap());
        assert_eq!(first.tasks.len(), 1, "{first:?}");
        assert_eq!(first.tasks[0].ended_unix_ms, T + 23 * HOUR);
        let next = Window::new(T + 24 * HOUR, T + 48 * HOUR).unwrap();
        assert!(comparable(&runs, "fin", None, next).tasks.is_empty());
    }

    /// #3049: the work an owner may measure a baseline from is each model step that finished
    /// in the window without the agent and recorded its time, of the skill asked for, newest
    /// first, with its median; a run whose ledger can't be read is named, not skipped quietly.
    #[test]
    fn comparable_work_lists_steps_done_without_the_agent_in_the_window_with_their_median() {
        use crate::plan::Plan;
        use crate::run_ledger::{Split, StepLedger};
        const T: u64 = 1_800_000_000_000;
        const MIN: u64 = 60_000;
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path().join("runs");
        let text = "a @x skill=summarize Summarize the report\n\
                    b @x Write it by hand\n\
                    c @x agent=fin@1.0.0 skill=summarize Summarize it\n\
                    d @x Fail\n\
                    e @x No time";
        let plan = Plan::parse(text).unwrap();
        let done = StepState::Done {
            peer: "x".into(),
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
        let failed = StepState::Failed {
            peer: Some("x".into()),
            error: "no".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
            judged: None,
        };
        let save = |id: &str, ended_ms: u64, times: &[(&str, u64)], ledger: bool| {
            let states = BTreeMap::from(
                [
                    ("a", &done),
                    ("b", &done),
                    ("c", &done),
                    ("d", &failed),
                    ("e", &done),
                ]
                .map(|(step, state)| (step.to_owned(), state.clone())),
            );
            let mut record = RunRecord::new("me", "id", text, &plan, &states, T / 1000 - 600);
            record.id = id.into();
            record.finished_unix = ended_ms / 1000;
            record.save(&runs).unwrap();
            if !ledger {
                return;
            }
            let mut l = RunLedger {
                run: id.into(),
                ..RunLedger::default()
            };
            for (step, ms) in times {
                let mut s = StepLedger::default();
                s.time.insert(
                    id.into(),
                    Split {
                        wall_ms: *ms,
                        ..Split::default()
                    },
                );
                l.steps.insert((*step).into(), s);
            }
            std::fs::write(RunLedger::path(&runs, id), serde_json::to_vec(&l).unwrap()).unwrap();
        };
        let all = [
            ("a", 40 * MIN),
            ("b", 10 * MIN),
            ("c", 5 * MIN),
            ("d", 3 * MIN),
        ];
        save("h1", T + 60 * MIN, &all, true);
        save("h2", T + 120 * MIN, &[("a", 20 * MIN)], true);
        save("old", T - 60 * MIN, &all, true);
        save("blind", T + 30 * MIN, &[], false);
        let window = Window::new(T, T + 24 * 60 * MIN).unwrap();
        let listed = |work: &ComparableWork| -> Vec<(String, String, u64)> {
            work.tasks
                .iter()
                .map(|t| (t.run.clone(), t.step.clone(), t.duration_ms / MIN))
                .collect()
        };
        let row = |run: &str, step: &str, minutes: u64| (run.to_owned(), step.to_owned(), minutes);

        let work = comparable(&runs, "fin", None, window);
        assert_eq!(
            listed(&work),
            [row("h2", "a", 20), row("h1", "a", 40), row("h1", "b", 10)],
            "not the agent's, the failed, the untimed or the earlier run's"
        );
        assert_eq!(work.median_ms, Some(20 * MIN));
        assert_eq!(work.tasks[1].text, "Summarize the report");
        assert_eq!(work.tasks[1].skill.as_deref(), Some("summarize"));
        assert_eq!(work.tasks[2].skill, None);
        assert_eq!(work.omitted, 0);
        let gaps: Vec<_> = work
            .gaps
            .iter()
            .map(|g| (g.kind, g.id.as_deref()))
            .collect();
        assert_eq!(gaps, [(GapKind::Ledger, Some("blind"))]);

        let summaries = comparable(&runs, "fin", Some("summarize"), window);
        assert_eq!(listed(&summaries), [row("h2", "a", 20), row("h1", "a", 40)]);
        assert_eq!(summaries.median_ms, Some(30 * MIN));
        let none = comparable(&runs, "fin", Some("triage"), window);
        assert!(none.tasks.is_empty());
        assert_eq!(none.median_ms, None, "no work, no median: never zero");

        // What it lists, a measured baseline takes; a step with no recorded time it refuses.
        let picked = [("h2".to_owned(), "a".to_owned()), ("h1".into(), "a".into())];
        let Source::Measured { median_ms, .. } = measure(&runs, "fin", None, &picked).unwrap()
        else {
            panic!("measured");
        };
        assert_eq!(Some(median_ms), summaries.median_ms);
        let e = measure(&runs, "fin", None, &[("h1".into(), "e".into())]).unwrap_err();
        assert_eq!(crate::factory::refusal_kind(&e), Some(RefusalKind::Invalid));
        assert!(format!("{e:#}").contains("didn't record how long"), "{e:#}");
    }
}
