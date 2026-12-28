//! How long passing steps in a folder ran, across members (#4402). The ledger has the
//! timings and outcomes, but deliberately keeps no prompts. Match it to the saved plan
//! steps by run and step id to get their folders and classify them just like a new plan.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::Deserialize;

use super::Step;
use crate::run_ledger::{
    Execution, RunLedger, StepEnd, StepLedger, TaskEnd, read_at_most, too_many_values,
};
use crate::runs::index::COARSE;

/// Fewer passing steps than this give no estimate.
pub const MIN_SAMPLES: usize = 10;
const WINDOW: usize = 40;
/// The most run ledgers a measurement looks back through, newest first: a role with few
/// passing steps would otherwise read every run there is.
const LEDGERS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Code,
    Docs,
    Review,
    Join,
    Ship,
}

impl Role {
    pub const ALL: [Self; 5] = [Self::Code, Self::Docs, Self::Review, Self::Join, Self::Ship];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Docs => "docs",
            Self::Review => "review",
            Self::Join => "join",
            Self::Ship => "ship",
        }
    }
}

/// The role whose times apply to this step, before or after plan preparation.
pub fn role(step: &Step) -> Option<Role> {
    step.share.as_ref()?;
    if step.pr {
        return Some(Role::Ship);
    }
    if !step.runs_model() {
        return None;
    }
    let name = step.id.split(['-', '_', '.']).next()?;
    Some(if step.fans_in() {
        Role::Join
    } else if step.is_review() {
        Role::Review
    } else if name.eq_ignore_ascii_case("docs") {
        Role::Docs
    } else {
        Role::Code
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Times {
    pub median_ms: u64,
    pub p90_ms: u64,
    pub count: usize,
}

impl Times {
    fn of(recent: Vec<(u64, u64)>) -> Option<Self> {
        let count = recent.len();
        if count < MIN_SAMPLES {
            return None;
        }
        let mut times: Vec<_> = recent.into_iter().map(|(_, ms)| ms).collect();
        times.sort_unstable();
        Some(Self {
            median_ms: times[(count - 1) / 2].midpoint(times[count / 2]),
            p90_ms: times[(9 * count).div_ceil(10) - 1],
            count,
        })
    }
}

/// A measured time in milliseconds rounded up to a five-minute `timeout=` in seconds.
pub fn round_up_secs(ms: u64) -> u64 {
    // A task can finish before the timeout's first tick. `timeout=0m` is not valid.
    (ms.div_ceil(300_000).max(1) * 300).min(super::parsing::MAX_TIMEOUT)
}

// Skip the outputs and evidence in run.json.
#[derive(Deserialize)]
struct Record {
    id: String,
    steps: Vec<SavedStep>,
}

#[derive(Deserialize)]
struct SavedStep {
    step: Step,
}

/// The time `task`'s timeout counted. For old ledgers, unclocked work and tasks taken up again
/// after a boss restart (which starts their clock afresh), approximate it from the execution's
/// awake, non-wait parts.
fn clocked(task: &Execution) -> Option<u64> {
    let split = &task.split;
    match task.counted_ms {
        Some(ms) if !task.resumed_after_restart => Some(ms),
        _ => split
            .model_ms
            .checked_add(split.ci_ms)?
            .checked_add(split.other_ms),
    }
}

/// The passing task's end and the time its work took. A task that went on from the placement
/// before it did only the rest of the work, so the placements it went on from count too: else a
/// step cut short by its timeout would pass as a short one. An earlier placement whose work it
/// didn't go on from doesn't count, nor does a step reused on resume.
fn passed(run: &str, step: &StepLedger) -> Option<(u64, u64)> {
    let (task, earlier) = step.executions.split_last()?;
    if step.ended != Some(StepEnd::Done) || task.run != run || task.end != Some(TaskEnd::Finished) {
        return None;
    }
    let mut ms = clocked(task)?;
    if ms == 0 && (task.counted_ms.is_none() || task.resumed_after_restart) {
        return None;
    }
    let mut after = task;
    for before in earlier.iter().rev() {
        if !after.continues {
            break;
        }
        ms = ms.checked_add(clocked(before)?)?;
        after = before;
    }
    Some((task.ended_unix_ms.unwrap_or(task.placed_unix_ms), ms))
}

pub(crate) type History = BTreeMap<String, BTreeMap<Role, Times>>;

struct Sample {
    folder: String,
    role: Role,
    time: (u64, u64),
}

type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    meta.is_file()
        .then_some((meta.modified().ok()?, meta.len()))
}

struct Cached {
    stamps: [Stamp; 2],
    samples: Arc<Vec<Sample>>,
}

// Keep only the small, prompt-free result of each read across drafts and checks: by runs
// folder, those of the runs its last measurement could look at.
type Reads = BTreeMap<String, Cached>;
static CACHE: Mutex<BTreeMap<PathBuf, Reads>> = Mutex::new(BTreeMap::new());

/// Run `id`'s passing steps, read again only when its files change. `now` is a time before
/// `metrics` was read.
fn samples(dir: &Path, id: &str, metrics: Stamp, now: SystemTime) -> Option<Arc<Vec<Sample>>> {
    let path = dir.join(id).join("run.json");
    let stamps = [metrics, stamp(&path)?];
    if let Some(cached) = CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(dir)
        .and_then(|reads| reads.get(id))
        && cached.stamps == stamps
    {
        return Some(cached.samples.clone());
    }
    let ledger = RunLedger::load(dir, id).filter(|l| l.run == id)?;
    let bytes = read_at_most(&path).ok()??;
    if too_many_values(&bytes) {
        return None;
    }
    let record = serde_json::from_slice::<Record>(&bytes).ok()?;
    if record.id != id {
        return None;
    }
    let samples = Arc::new(
        record
            .steps
            .into_iter()
            .filter_map(|SavedStep { step }| {
                Some(Sample {
                    role: role(&step)?,
                    folder: step.share?,
                    time: passed(id, ledger.steps.get(&step.id)?)?,
                })
            })
            .collect::<Vec<_>>(),
    );
    // A file written just now can change again with the same stamp, on a disk with coarse times.
    let settled =
        |&(modified, _): &Stamp| now.duration_since(modified).is_ok_and(|age| age > COARSE);
    if stamps.iter().all(settled) {
        let cached = Cached {
            stamps,
            samples: samples.clone(),
        };
        CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(dir.to_owned())
            .or_default()
            .insert(id.to_owned(), cached);
    }
    Some(samples)
}

/// Read once for all requested folders and roles. Runs can overlap: order by the ledger's
/// last write, not the run's start, and keep the last 40 passes by task completion time, of
/// those in the newest [`LEDGERS`].
pub(crate) fn measure<'a>(
    runs_dir: &Path,
    wanted: impl IntoIterator<Item = (&'a str, Role)>,
) -> History {
    let mut windows = BTreeMap::<_, BTreeMap<Role, Vec<(u64, u64)>>>::new();
    for (folder, role) in wanted {
        windows.entry(folder).or_default().entry(role).or_default();
    }
    if windows.is_empty() {
        return History::new();
    }
    let now = SystemTime::now();
    let mut runs: Vec<_> = std::fs::read_dir(runs_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let id = entry.file_name().into_string().ok()?;
            let metrics = stamp(&RunLedger::path(runs_dir, &id))?;
            Some((metrics, id))
        })
        .collect();
    runs.sort_unstable_by_key(|&((modified, _), _)| std::cmp::Reverse(modified));
    runs.truncate(LEDGERS);
    if let Some(reads) = CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(runs_dir)
    {
        let kept: BTreeSet<&str> = runs.iter().map(|(_, id)| id.as_str()).collect();
        reads.retain(|id, _| kept.contains(id.as_str()));
    }
    for (metrics, id) in runs {
        if let Ok(written) = metrics.0.duration_since(SystemTime::UNIX_EPOCH)
            && windows.values().flat_map(BTreeMap::values).all(|recent| {
                recent.len() == WINDOW
                    && Duration::from_millis(recent[WINDOW - 1].0) > written + COARSE
            })
        {
            break;
        }
        let Some(saved) = samples(runs_dir, &id, metrics, now) else {
            continue;
        };
        for sample in saved.iter() {
            if let Some(recent) = windows
                .get_mut(sample.folder.as_str())
                .and_then(|roles| roles.get_mut(&sample.role))
            {
                let at = recent.partition_point(|&(end, _)| end >= sample.time.0);
                if at < WINDOW {
                    recent.insert(at, sample.time);
                    recent.truncate(WINDOW);
                }
            }
        }
    }
    let mut history = History::new();
    for (folder, roles) in windows {
        let measured: BTreeMap<_, _> = roles
            .into_iter()
            .filter_map(|(role, recent)| Some((role, Times::of(recent)?)))
            .collect();
        if !measured.is_empty() {
            history.insert(folder.to_owned(), measured);
        }
    }
    history
}

/// The last 40 passing steps per role in `folder`, omitting roles below [`MIN_SAMPLES`].
pub fn for_folder(dir: &Path, folder: &str) -> BTreeMap<Role, Times> {
    measure(dir, Role::ALL.map(|role| (folder, role)))
        .remove(folder)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::plan::Plan;
    use crate::read_counts::Counts;
    use crate::run_ledger::{Split, StepKind, VERSION};

    const MIN: u64 = 60_000;
    const PLAN: &str = "\
        patch #devs:app Fix the parser\n\
        docs-api #devs:app Document it\n\
        combine after patch,docs-api #devs:app apply=patch,docs-api Review the combined work\n\
        audit after combine #devs:app apply=combine Review the patch\n\
        ship-first after audit pr #devs:app";

    /// Save the step definitions alongside the ledger. Give each step a distinct duration,
    /// with extra time on the wall clock that the timeout doesn't count.
    fn fixture(dir: &Path, n: u64, text: &str, edit: impl FnOnce(&mut RunLedger)) {
        let id = format!("run-{n:03}");
        let plan = Plan::parse(text).unwrap();
        let mut ledger = RunLedger {
            version: VERSION,
            run: id.clone(),
            ..Default::default()
        };
        let mut steps = Vec::new();
        for (i, step) in plan.steps.iter().enumerate() {
            steps.push(serde_json::json!({ "step": step }));
            let ms = (n + i as u64 * 10) * MIN;
            let split = Split {
                wall_ms: ms + 100 * MIN,
                slot_ms: 10 * MIN,
                plan_waits_ms: 20 * MIN,
                member_ms: 30 * MIN,
                checks_ms: 40 * MIN,
                checks: BTreeMap::from([("test".into(), 40 * MIN)]),
                asleep_ms: 50 * MIN,
                other_ms: 500,
                model_ms: if step.pr { 0 } else { ms - 500 },
                ci_ms: if step.pr { ms - 500 } else { 0 },
            };
            let task = Execution {
                run: id.clone(),
                member: format!("peer-{}", n % 2),
                end: Some(TaskEnd::Finished),
                ended_unix_ms: Some(n * 1_000 * MIN + ms),
                split,
                ..Default::default()
            };
            let entry = StepLedger {
                kind: if step.pr {
                    StepKind::PullRequest
                } else {
                    StepKind::Model
                },
                ended: Some(StepEnd::Done),
                time: BTreeMap::from([(id.clone(), task.split.clone())]),
                executions: vec![task],
                ..Default::default()
            };
            ledger.steps.insert(step.id.clone(), entry);
        }
        edit(&mut ledger);
        fs::create_dir(dir.join(&id)).unwrap();
        let record = serde_json::json!({ "id": id, "steps": steps });
        let written = Duration::from_millis((n * 1000 + n + 50) * MIN);
        for (path, bytes) in [
            (dir.join(&id).join("run.json"), record.to_string()),
            (
                RunLedger::path(dir, &id),
                serde_json::to_string(&ledger).unwrap(),
            ),
        ] {
            fs::write(&path, bytes).unwrap();
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + written).unwrap();
        }
    }

    #[test]
    fn plans_and_saved_steps_use_the_same_five_folder_roles() {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=10 {
            fixture(dir.path(), n, PLAN, |_| {});
        }
        let times = for_folder(dir.path(), "app");
        let plan = Plan::parse(PLAN).unwrap();
        let roles = [Role::Code, Role::Docs, Role::Join, Role::Review, Role::Ship];
        for (i, expected) in roles.into_iter().enumerate() {
            assert_eq!(role(&plan.steps[i]), Some(expected));
            let extra = i as u64 * 10 * MIN;
            assert_eq!(
                times[&expected],
                Times {
                    median_ms: extra + 5 * MIN + MIN / 2,
                    p90_ms: extra + 9 * MIN,
                    count: 10,
                }
            );
        }
        for (line, expected) in [
            ("join-api @dev:app Combine it", Some(Role::Code)),
            ("review-api @dev:app Inspect it", Some(Role::Review)),
            ("api-review @dev:app Inspect it", Some(Role::Review)),
            ("audit @dev:app review the patch", Some(Role::Review)),
            ("fix @dev:app Reviewers need a button", Some(Role::Code)),
            ("docs @dev:app Document it", Some(Role::Docs)),
            ("docsify @dev:app Fix it", Some(Role::Code)),
            ("ask @dev Explain it", None),
            ("review approve @me Accept it?", None),
            ("docs team @dev:app Write it", None),
            ("join @workiq Find the mail", None),
            ("review online @dev", None),
        ] {
            let plan = Plan::parse(line).unwrap();
            assert_eq!(role(&plan.steps[0]), expected, "{line}");
        }
    }

    #[test]
    fn ten_passes_in_one_folder_are_needed_and_only_the_passing_task_counts() {
        let dir = tempfile::tempdir().unwrap();
        let runs = dir.path();
        assert!(for_folder(runs, "app").is_empty());
        let work = "patch @dev:app Fix it";
        for n in 2..=10 {
            fixture(runs, n, work, |ledger| {
                if n == 9 {
                    // Its clock started afresh when the boss restarted; its split went on.
                    let step = ledger.steps.get_mut("patch").unwrap();
                    step.executions[0].resumed_after_restart = true;
                    step.executions[0].counted_ms = Some(MIN);
                }
            });
        }
        fixture(runs, 11, "patch @dev:web Fix it", |_| {});
        for (n, ended, end) in [
            (12, StepEnd::Failed, TaskEnd::Finished),
            (13, StepEnd::Failed, TaskEnd::Failed),
            (14, StepEnd::Failed, TaskEnd::TimedOut),
            (15, StepEnd::Cancelled, TaskEnd::Cancelled),
        ] {
            fixture(runs, n, work, |ledger| {
                let step = ledger.steps.get_mut("patch").unwrap();
                step.ended = Some(ended);
                step.executions[0].end = Some(end);
            });
        }
        fixture(runs, 16, work, |ledger| {
            ledger.resumes = Some("run-009".into());
            ledger.steps.get_mut("patch").unwrap().executions[0].run = "run-009".into();
        });
        fixture(runs, 17, work, |_| {});
        fs::write(RunLedger::path(runs, "run-017"), "{").unwrap();
        fixture(runs, 18, work, |_| {});
        fs::remove_file(RunLedger::path(runs, "run-018")).unwrap();
        assert!(for_folder(runs, "app").is_empty());
        fixture(runs, 1, work, |ledger| {
            let step = ledger.steps.get_mut("patch").unwrap();
            step.executions[0].counted_ms = Some(MIN);
            step.executions[0].split.other_ms += 30 * MIN;
            step.executions[0].split.wall_ms += 30 * MIN;
            let mut earlier = step.executions[0].clone();
            earlier.end = Some(TaskEnd::TimedOut);
            earlier.counted_ms = Some(91 * MIN);
            earlier.split.model_ms += 90 * MIN;
            earlier.split.wall_ms += 90 * MIN;
            step.executions.insert(0, earlier);
        });
        let times = for_folder(runs, "app");
        assert_eq!(times[&Role::Code].count, 10);
        assert_eq!(times[&Role::Code].p90_ms, 9 * MIN);
        fs::write(RunLedger::path(runs, "run-001"), "{").unwrap();
        assert!(for_folder(runs, "app").is_empty());
        assert_eq!(round_up_secs(9 * MIN), 600);
        assert_eq!(round_up_secs(10 * MIN), 600);
        assert_eq!(round_up_secs(10 * MIN + 1), 900);
    }

    /// Issue #4402: a step that timed out and passed as it went on from that work took both
    /// placements' time, across runs and past a member that refused it. A task that started
    /// over took its own.
    #[test]
    fn a_pass_that_went_on_from_earlier_placements_counts_their_time_too() {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=20 {
            let goes_on = n <= 10;
            let folder = if goes_on { "app" } else { "web" };
            let text = format!("work @dev:{folder} Do it\nship after work pr @dev:{folder}");
            fixture(dir.path(), n, &text, |ledger| {
                let tasks = &mut ledger.steps.get_mut("ship").unwrap().executions;
                tasks[0].continues = goes_on;
                let earlier = |run: &str, end, minutes: u64, continues| Execution {
                    run: run.into(),
                    end: Some(end),
                    counted_ms: Some(minutes * MIN),
                    continues,
                    ..Default::default()
                };
                let mut unclocked = earlier("before", TaskEnd::Moved, 0, true);
                unclocked.counted_ms = None;
                unclocked.split.ci_ms = 30 * MIN;
                unclocked.split.checks_ms = 400 * MIN;
                tasks.splice(
                    0..0,
                    [
                        earlier("before", TaskEnd::TimedOut, 500, true),
                        earlier("before", TaskEnd::TimedOut, 90, false),
                        unclocked,
                        earlier("before", TaskEnd::Refused, 0, true),
                    ],
                );
            });
        }
        let p90 = |folder| for_folder(dir.path(), folder)[&Role::Ship].p90_ms;
        assert_eq!(p90("app"), (90 + 30 + 19) * MIN);
        assert_eq!(p90("web"), 29 * MIN);
    }

    /// Issue #4402: a role with few passes, or none, reads no more than the newest ledgers, and
    /// each once until its files change.
    #[test]
    fn a_role_with_few_passes_reads_only_the_newest_ledgers_and_each_once() {
        let dir = tempfile::tempdir().unwrap();
        let newest = LEDGERS as u64 + 20;
        for n in 1..=newest {
            let step = if n <= 20 { "docs" } else { "patch" };
            fixture(dir.path(), n, &format!("{step} @dev:app Do it"), |_| {});
        }
        let read = || {
            let before = Counts::now();
            let roles: Vec<_> = for_folder(dir.path(), "app").into_keys().collect();
            (roles, Counts::now().since(before).files)
        };
        let every = 2 * LEDGERS as u64;
        assert_eq!(read(), (vec![Role::Code], every));
        assert_eq!(read(), (vec![Role::Code], 0));

        // One written just now can still change unseen, so it is read each time.
        let path = RunLedger::path(dir.path(), &format!("run-{newest:03}"));
        fs::write(&path, fs::read(&path).unwrap()).unwrap();
        assert_eq!(read(), (vec![Role::Code], 2));
        assert_eq!(read(), (vec![Role::Code], 2));
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        assert_eq!(read(), (vec![Role::Code], 2));
        assert_eq!(read(), (vec![Role::Code], 0));
    }

    #[test]
    fn the_last_forty_passes_per_role_need_no_older_ledgers() {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=1000 {
            fixture(dir.path(), n, PLAN, |_| {});
        }
        let before = Counts::now();
        let times = for_folder(dir.path(), "app");
        assert_eq!(Counts::now().since(before).files, 80);
        assert_eq!(
            times[&Role::Code],
            Times {
                median_ms: 980 * MIN + MIN / 2,
                p90_ms: 996 * MIN,
                count: 40,
            }
        );
        let before = Counts::now();
        assert_eq!(for_folder(dir.path(), "app"), times);
        assert_eq!(Counts::now().since(before).files, 0);
    }
}
