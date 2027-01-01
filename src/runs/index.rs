//! An index of a profile's saved runs (#3180): each run's summary as `GET /api/runs` answers
//! it (see [`RunSummary`]), read from its record once, then kept as runs change, so a request
//! reads no run record. Beside it the index keeps what the run lists `GET /api/state` answers
//! need of the run (#3364, see [`IndexedRun`]): the run it resumes, its automatic try, the
//! automatic resume the boss would make of it, and what superseding needs.
//!
//! [`RunRecord::save`] updates every index open on its runs folder when a run is saved, first
//! or again (when its state changes). A run folder made or removed some other way, such as by
//! another process, is found when the folder's modified time changes: only the new folders'
//! records are read then. A record saved again some other way is found in the background, at
//! most [`SWEEP_EVERY`] after it was: its modified time or size changed, so it is read again.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use super::{RunRecord, RunResume, RunSummary, newest_first};
use crate::resume::automatic::PendingResume;
use crate::tracker::RunFacts;

/// The indexes open now, for [`saved`] to update.
static OPEN: Mutex<Vec<Weak<RunIndex>>> = Mutex::new(Vec::new());

/// How coarse a file system's modified times may be: a folder changed again within this time
/// of its last change may keep the same modified time, so it is listed again until then.
pub(crate) const COARSE: Duration = Duration::from_secs(2);

/// How often, while runs are asked for, the index looks in the background for records saved
/// again some other way, such as by another process.
const SWEEP_EVERY: Duration = Duration::from_secs(10);

/// The saved runs of a runs folder, newest first (see [`RunIndex::runs`]).
pub struct RunIndex {
    dir: PathBuf,
    /// The folder's canonical path, once it exists, to know it by another path.
    canonical: OnceLock<PathBuf>,
    state: Mutex<State>,
    /// Set under the state lock once the initial read and any early saves are in place.
    built: OnceLock<()>,
    /// Held while the index is built or follows the folder: one at a time.
    reading: Mutex<()>,
    /// How many run records it read.
    reads: AtomicU64,
    /// [`SWEEP_EVERY`], in ms.
    sweep_every_ms: AtomicU64,
}

#[derive(Default)]
struct State {
    /// Each run by its folder's name.
    runs: BTreeMap<String, Entry>,
    /// Runs saved before the index was built: they replace what the build read.
    early: BTreeMap<String, Arc<IndexedRun>>,
    /// Folders whose record couldn't be read (being written, or not a run): tried again.
    unreadable: BTreeSet<String>,
    /// How many runs were saved since the index was opened.
    changes: u64,
    /// Counts each change of the runs it keeps, however it learned of it (see
    /// [`RunIndex::version`]).
    version: u64,
    listed: Option<Listed>,
    /// The runs newest first, until one changes.
    sorted: Option<Arc<Vec<RunSummary>>>,
    /// When the last look for records saved again some other way began.
    swept: Option<Instant>,
    /// Whether that look runs now.
    sweeping: bool,
}

/// A run as the index keeps it.
struct Entry {
    run: Arc<IndexedRun>,
    /// The change that last saved it (0: read from the folder).
    saved: u64,
    /// Its record as the index last knew it.
    stamp: Option<Stamp>,
}

/// What the index keeps of a saved run: its summary, and what the run lists `GET /api/state`
/// answers need of it (#3364), so they are worked out again from memory as runs change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedRun {
    pub summary: RunSummary,
    /// Which automatic try it is, when the boss resumed it by itself (see [`RunResume`]).
    pub automatic_try: Option<usize>,
    /// The automatic resume the boss makes of it while it has a pending ticket (see
    /// [`crate::resume::automatic::pending_of`]).
    pub auto_resume: Option<PendingResume>,
    /// What the tracker needs of it to find the runs later plans superseded (see
    /// [`crate::tracker::superseded_in`]).
    pub superseding: RunFacts,
    /// Issues a backlog can follow even if the entire plan ran between two passes.
    pub(crate) backlog: crate::backlog::follow::Saved,
    /// The merged pull of a version bump, for the next release's redraft.
    pub(crate) bump: Option<crate::pulls::retry::PullRef>,
    /// What its workers are told of the branches its steps left there (#4182).
    pub(crate) branches: crate::branch_needs::RunBranches,
}

impl IndexedRun {
    pub fn of(run: &RunRecord) -> Self {
        Self {
            summary: run.summary(),
            automatic_try: run.automatic_resume.as_ref().map(|a| a.try_number),
            auto_resume: crate::resume::automatic::pending_of(run),
            superseding: RunFacts::of(run),
            backlog: crate::backlog::follow::Saved::of(run),
            bump: crate::repo_lessons::release_flow::merged_bump(run),
            branches: crate::branch_needs::RunBranches::of(run),
        }
    }

    /// The run it resumes, as the run links read it (see [`RunRecord::saved_resumes`]).
    pub fn resume(&self) -> RunResume {
        RunResume {
            id: self.summary.id.clone(),
            resumes: self.summary.resumes.clone(),
            automatic_try: self.automatic_try,
        }
    }
}

/// A run record's modified time and size: when either changes, it was saved again.
type Stamp = (Option<SystemTime>, u64);

/// A run as read from its record, and the record's stamp before the read.
type Read = (Arc<IndexedRun>, Option<Stamp>);

/// When the runs folder was last listed, and its modified time then.
#[derive(Clone, Copy)]
struct Listed {
    modified: Option<SystemTime>,
    at: SystemTime,
}

impl Listed {
    fn now(dir: &Path) -> Self {
        Self {
            at: SystemTime::now(),
            modified: std::fs::metadata(dir).and_then(|m| m.modified()).ok(),
        }
    }

    /// Whether the folder may have changed since: its modified time did, or it was listed too
    /// soon after its last change to tell.
    fn stale(&self, modified: Option<SystemTime>) -> bool {
        match (self.modified, modified) {
            (Some(was), Some(now)) => was != now || self.at < was + COARSE,
            _ => true,
        }
    }
}

impl RunIndex {
    /// The index of the runs saved in `runs_dir`: the one open already, or a new one, read
    /// when first asked (see [`Self::build`]).
    pub fn open(runs_dir: &Path) -> Arc<Self> {
        let mut open = OPEN.lock().unwrap();
        open.retain(|index| index.strong_count() > 0);
        if let Some(index) = open
            .iter()
            .filter_map(Weak::upgrade)
            .find(|index| index.dir == runs_dir)
        {
            return index;
        }
        let index = Arc::new(Self {
            dir: runs_dir.to_path_buf(),
            canonical: OnceLock::new(),
            state: Mutex::default(),
            built: OnceLock::new(),
            reading: Mutex::new(()),
            reads: AtomicU64::new(0),
            sweep_every_ms: AtomicU64::new(SWEEP_EVERY.as_millis() as u64),
        });
        open.push(Arc::downgrade(&index));
        index
    }

    /// The saved runs, newest first, as [`RunRecord::list`] has them. It blocks: the first
    /// time it reads every run (see [`Self::build`]), and later the records of folders that
    /// appeared since. It starts the background look for records saved again some other way
    /// when one is due (see [`SWEEP_EVERY`]).
    pub fn runs(self: &Arc<Self>) -> Arc<Vec<RunSummary>> {
        self.follow();
        self.snapshot()
    }

    /// The same summaries without following the folder or starting a sweep. The web UI
    /// starts [`Self::build`] at startup; a detail request arriving then waits for it.
    pub(crate) fn snapshot(&self) -> Arc<Vec<RunSummary>> {
        self.built.wait();
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        state
            .sorted
            .get_or_insert_with(|| {
                let mut runs: Vec<RunSummary> = state
                    .runs
                    .values()
                    .map(|entry| entry.run.summary.clone())
                    .collect();
                newest_first(&mut runs);
                Arc::new(runs)
            })
            .clone()
    }

    /// Each saved run as the index keeps it, by its folder's name, followed as [`Self::runs`]
    /// follows them: it reads no record but those of folders that appeared since. With the
    /// index's version then (see [`Self::version`]).
    pub fn kept(self: &Arc<Self>) -> (u64, Vec<(String, Arc<IndexedRun>)>) {
        self.follow();
        let state = self.state.lock().unwrap();
        let runs = state
            .runs
            .iter()
            .map(|(name, entry)| (name.clone(), entry.run.clone()))
            .collect();
        (state.version, runs)
    }

    /// Which version of the runs it keeps, followed as [`Self::runs`] follows them: it changes
    /// each time a run is saved, a folder comes or goes, or a record saved again some other way
    /// is read again.
    pub fn version(self: &Arc<Self>) -> u64 {
        self.follow();
        self.state.lock().unwrap().version
    }

    /// How many run records it read.
    pub fn records_read(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    /// Builds the index if it isn't, follows the folder and starts the background look for
    /// records saved again when one is due (see [`Self::runs`]).
    fn follow(self: &Arc<Self>) {
        self.build();
        self.follow_folder();
        self.sweep_when_due();
    }

    /// Reads every run's record, once. It blocks, so callers run it off the async workers.
    pub fn build(&self) {
        let _reading = self.reading.lock().unwrap();
        if self.built.get().is_some() {
            return;
        }
        let listed = Listed::now(&self.dir);
        let mut runs = BTreeMap::new();
        let mut unreadable = BTreeSet::new();
        for name in folders(&self.dir) {
            match self.read(&name) {
                Some((run, stamp)) => {
                    runs.insert(name, Entry::read(run, stamp));
                }
                None => {
                    unreadable.insert(name);
                }
            }
        }
        let mut state = self.state.lock().unwrap();
        for (name, run) in std::mem::take(&mut state.early) {
            unreadable.remove(&name);
            let stamp = self.stamp(&name);
            runs.insert(name, Entry::read(run, stamp));
        }
        state.runs = runs;
        state.unreadable = unreadable;
        state.listed = Some(listed);
        state.changed();
        state.swept = Some(Instant::now());
        self.built.set(()).unwrap();
    }

    /// Follows the runs folder: drops the runs whose folder went and reads the records of new
    /// folders, when its modified time says it changed; and tries again the records it
    /// couldn't read.
    fn follow_folder(&self) {
        let _reading = self.reading.lock().unwrap();
        let (listed, since, unreadable) = {
            let state = self.state.lock().unwrap();
            (state.listed, state.changes, state.unreadable.clone())
        };
        let now = Listed::now(&self.dir);
        let folders = listed
            .is_none_or(|listed| listed.stale(now.modified))
            .then(|| folders(&self.dir));
        let new: Vec<String> = match &folders {
            Some(folders) => {
                let state = self.state.lock().unwrap();
                folders
                    .iter()
                    .filter(|name| !state.runs.contains_key(*name))
                    .cloned()
                    .collect()
            }
            None => unreadable.into_iter().collect(),
        };
        if folders.is_none() && new.is_empty() {
            return;
        }
        let read: Vec<(String, Option<Read>)> = new
            .into_iter()
            .map(|name| {
                let run = self.read(&name);
                (name, run)
            })
            .collect();
        let mut state = self.state.lock().unwrap();
        let mut changed = false;
        if let Some(folders) = &folders {
            // A run saved after the folder was listed stays.
            let before = state.runs.len();
            state
                .runs
                .retain(|name, entry| folders.contains(name) || entry.saved > since);
            changed |= state.runs.len() != before;
            state.unreadable.retain(|name| folders.contains(name));
            state.listed = Some(now);
        }
        for (name, run) in read {
            if state.runs.contains_key(&name) {
                continue;
            }
            match run {
                Some((run, stamp)) => {
                    state.unreadable.remove(&name);
                    state.runs.insert(name, Entry::read(run, stamp));
                    changed = true;
                }
                None => {
                    state.unreadable.insert(name);
                }
            }
        }
        // A folder whose record still can't be read changes no run.
        if changed {
            state.changed();
        }
    }

    /// Starts the background look for records saved again some other way (see [`Self::sweep`])
    /// when the last one began [`SWEEP_EVERY`] ago or more and has ended.
    fn sweep_when_due(self: &Arc<Self>) {
        let every = Duration::from_millis(self.sweep_every_ms.load(Ordering::Relaxed));
        {
            let mut state = self.state.lock().unwrap();
            if state.sweeping || state.swept.is_some_and(|at| at.elapsed() < every) {
                return;
            }
            state.sweeping = true;
            state.swept = Some(Instant::now());
        }
        let index = self.clone();
        std::thread::spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(|| index.sweep()));
            index.state.lock().unwrap().sweeping = false;
        });
    }

    /// Reads again each record whose modified time or size changed since the index last knew
    /// it: saved again some other way, such as by another process. A run saved or read again
    /// meanwhile keeps that.
    fn sweep(&self) {
        let known: Vec<(String, Option<Stamp>)> = {
            let state = self.state.lock().unwrap();
            state
                .runs
                .iter()
                .map(|(name, entry)| (name.clone(), entry.stamp))
                .collect()
        };
        let mut read = Vec::new();
        for (name, was) in known {
            let now = self.stamp(&name);
            if now.is_none() || now == was {
                continue;
            }
            // Being written, or no longer a run: the next look tries again.
            if let Some((run, stamp)) = self.read(&name) {
                read.push((name, was, run, stamp));
            }
        }
        if read.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let mut changed = false;
        for (name, was, run, stamp) in read {
            if let Some(entry) = state.runs.get_mut(&name)
                && entry.stamp == was
            {
                changed |= entry.run != run;
                entry.run = run;
                entry.stamp = stamp;
            }
        }
        if changed {
            state.changed();
        }
    }

    /// Run `name` was saved as `run`.
    fn put(&self, name: &str, run: Arc<IndexedRun>) {
        let stamp = self.stamp(name);
        let mut state = self.state.lock().unwrap();
        if self.built.get().is_none() {
            state.early.insert(name.to_owned(), run);
            return;
        }
        state.changes += 1;
        let saved = state.changes;
        state.unreadable.remove(name);
        state
            .runs
            .insert(name.to_owned(), Entry { run, saved, stamp });
        state.changed();
    }

    /// Run `name` as the index keeps it, and its record's stamp from before it was read: a
    /// save while it is read changes the stamp, so it is read again.
    fn read(&self, name: &str) -> Option<Read> {
        let stamp = self.stamp(name);
        self.reads.fetch_add(1, Ordering::Relaxed);
        RunRecord::load(&self.dir, name)
            .ok()
            .map(|run| (Arc::new(IndexedRun::of(&run)), stamp))
    }

    fn stamp(&self, name: &str) -> Option<Stamp> {
        let meta = std::fs::metadata(self.dir.join(name).join("run.json")).ok()?;
        Some((meta.modified().ok(), meta.len()))
    }

    /// Whether it indexes `dir`, which is `canonical` (once asked for).
    fn is_of(&self, dir: &Path, canonical: &mut Option<Option<PathBuf>>) -> bool {
        if self.dir == dir {
            return true;
        }
        let its = match self.canonical.get() {
            Some(its) => its,
            None => match std::fs::canonicalize(&self.dir) {
                Ok(its) => self.canonical.get_or_init(|| its),
                Err(_) => return false,
            },
        };
        canonical
            .get_or_insert_with(|| std::fs::canonicalize(dir).ok())
            .as_ref()
            == Some(its)
    }
}

impl State {
    /// The runs it keeps changed: they are sorted again when asked, and its version moves on.
    fn changed(&mut self) {
        self.sorted = None;
        self.version += 1;
    }
}

impl Entry {
    /// A run read from the folder.
    fn read(run: Arc<IndexedRun>, stamp: Option<Stamp>) -> Self {
        Self {
            run,
            saved: 0,
            stamp,
        }
    }
}

/// Run `run` was saved in `runs_dir`: the indexes open on that folder keep it.
pub(super) fn saved(runs_dir: &Path, run: &RunRecord) {
    let open: Vec<Arc<RunIndex>> = OPEN
        .lock()
        .unwrap()
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    let mut canonical = None;
    let open: Vec<_> = open
        .into_iter()
        .filter(|index| index.is_of(runs_dir, &mut canonical))
        .collect();
    // As [`RunRecord::list`] reads them: by a folder name that is a valid run id.
    if open.is_empty() || crate::profile::validate_name(&run.id).is_err() {
        return;
    }
    let kept = Arc::new(IndexedRun::of(run));
    for index in open {
        index.put(&run.id, kept.clone());
    }
}

/// The names of the folders in `dir`, as [`RunRecord::list`] reads them.
fn folders(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Plan, StepState};
    use crate::runs::search::{Filter, page};

    fn record(id: &str, plan: u64, resumes: Option<&str>, done: bool) -> RunRecord {
        let text = "work @worker Do it";
        let parsed = Plan::parse(text).unwrap();
        let state = if done {
            StepState::Done {
                peer: "worker".into(),
                output: "Done.".into(),
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            }
        } else {
            StepState::Waiting
        };
        let states = BTreeMap::from([("work".to_owned(), state)]);
        let mut run = RunRecord::new("boss", "id", text, &parsed, &states, plan * 60);
        run.id = id.into();
        run.plan = Some(plan);
        run.resumes = resumes.map(Into::into);
        run
    }

    fn ids(runs: &[RunSummary]) -> Vec<&str> {
        runs.iter().map(|run| run.id.as_str()).collect()
    }

    /// #3180: the index answers the runs `GET /api/runs` answered from its scan of every
    /// record (see [`RunRecord::list`]), the same records in the same order, whole or a page
    /// at a time: with no limit, with a limit and its cursor, and with a search.
    #[test]
    fn the_runs_index_answers_the_records_the_scan_did_with_and_without_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        for n in 1..=30u64 {
            let resumes = (n % 7 == 0).then(|| format!("run-{:03}", n - 1));
            record(
                &format!("run-{n:03}"),
                n % 4,
                resumes.as_deref(),
                n % 3 == 0,
            )
            .save(dir.path())
            .unwrap();
        }
        // A folder that isn't a run is left out by both.
        std::fs::create_dir_all(dir.path().join("stray")).unwrap();
        let index = RunIndex::open(dir.path());
        let scanned = RunRecord::list(dir.path()).unwrap();
        let indexed = index.runs();
        assert_eq!(*indexed, scanned);
        assert_eq!(indexed[0].id, "run-030");
        assert_eq!(
            indexed
                .iter()
                .find(|r| r.id == "run-006")
                .unwrap()
                .resumed_by,
            ["run-007"]
        );

        let words = Filter::of_query(Some("plan 2"), None, None, None, None, chrono::Utc::now());
        for filter in [Filter::default(), words.unwrap()] {
            for (before, limit) in [(None, None), (None, Some(20)), (Some("run-025"), Some(4))] {
                let ours = page(indexed.iter(), &filter, before, limit);
                let theirs = page(&scanned, &filter, before, limit);
                assert_eq!(
                    (&ours.runs, ours.total, &ours.next),
                    (&theirs.runs, theirs.total, &theirs.next),
                    "{filter:?} {before:?} {limit:?}"
                );
            }
        }
        let first = page(indexed.iter(), &Filter::default(), None, Some(20));
        assert_eq!((first.runs.len(), first.total), (20, 30));
        assert_eq!(first.next.as_deref(), Some("run-011"));
    }

    /// #3180: the index reads every record once, then follows the runs as they change without
    /// reading them again: a run saved after it is built is listed, a run saved again with
    /// another state shows that state, and a removed run's folder drops it; a folder another
    /// process made is read, its record alone.
    #[test]
    fn the_runs_index_follows_a_runs_creation_state_change_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        record("run-1", 1, None, false).save(dir.path()).unwrap();
        record("run-2", 2, None, false).save(dir.path()).unwrap();
        let index = RunIndex::open(dir.path());
        assert!(
            Arc::ptr_eq(&index, &RunIndex::open(dir.path())),
            "one per folder"
        );
        assert_eq!(ids(&index.runs()), ["run-2", "run-1"]);
        assert_eq!(index.reads.load(Ordering::Relaxed), 2);

        // Created.
        record("run-3", 3, Some("run-2"), false)
            .save(dir.path())
            .unwrap();
        let runs = index.runs();
        assert_eq!(ids(&runs), ["run-3", "run-2", "run-1"]);
        assert_eq!(runs[1].resumed_by, ["run-3"]);
        // Its state changed.
        let waiting = runs[0].state.clone();
        record("run-3", 3, Some("run-2"), true)
            .save(dir.path())
            .unwrap();
        let runs = index.runs();
        assert_eq!(runs[0].steps_done, 1);
        assert_ne!(runs[0].state, waiting);
        assert_eq!(runs[0], RunRecord::list(dir.path()).unwrap()[0]);
        assert_eq!(
            index.reads.load(Ordering::Relaxed),
            2,
            "saves read no record"
        );

        // Removed.
        std::fs::remove_dir_all(dir.path().join("run-2")).unwrap();
        let runs = index.runs();
        assert_eq!(ids(&runs), ["run-3", "run-1"]);
        assert!(runs[0].resumes.is_some() && runs.iter().all(|r| r.resumed_by.is_empty()));

        // Made where the index doesn't see the save: another process's run.
        let elsewhere = tempfile::tempdir().unwrap();
        record("run-4", 4, None, true)
            .save(elsewhere.path())
            .unwrap();
        let made = dir.path().join("run-4");
        std::fs::create_dir_all(&made).unwrap();
        std::fs::copy(
            elsewhere.path().join("run-4/run.json"),
            made.join("run.json"),
        )
        .unwrap();
        assert_eq!(ids(&index.runs()), ["run-4", "run-3", "run-1"]);
        assert_eq!(
            index.reads.load(Ordering::Relaxed),
            3,
            "only the new record was read"
        );
        assert_eq!(*index.runs(), RunRecord::list(dir.path()).unwrap());
    }

    /// #3180: a run saved while the index is not yet built isn't lost or left stale: it
    /// replaces what the build reads of it.
    #[test]
    fn a_run_saved_before_the_runs_index_is_built_shows_as_saved() {
        let dir = tempfile::tempdir().unwrap();
        let index = RunIndex::open(dir.path());
        record("run-1", 1, None, false).save(dir.path()).unwrap();
        record("run-1", 1, None, true).save(dir.path()).unwrap();
        let runs = index.runs();
        assert_eq!(ids(&runs), ["run-1"]);
        assert_eq!(runs[0].steps_done, 1);
    }

    /// #3180: a record another process saved again (no new folder: the runs folder's modified
    /// time doesn't change) shows as saved, from the background look for changed records; the
    /// records that didn't change aren't read again.
    #[test]
    fn the_runs_index_rereads_a_record_another_process_saved_again() {
        let dir = tempfile::tempdir().unwrap();
        record("run-1", 1, None, false).save(dir.path()).unwrap();
        record("run-2", 2, None, false).save(dir.path()).unwrap();
        let index = RunIndex::open(dir.path());
        assert_eq!(index.runs()[0].steps_done, 0);

        let elsewhere = tempfile::tempdir().unwrap();
        record("run-2", 2, None, true)
            .save(elsewhere.path())
            .unwrap();
        // Whole at once, as a save that writes and renames.
        let written = dir.path().join("run-2/run.json.new");
        std::fs::copy(elsewhere.path().join("run-2/run.json"), &written).unwrap();
        std::fs::rename(&written, dir.path().join("run-2/run.json")).unwrap();
        index.sweep_every_ms.store(0, Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(30);
        while index.runs()[0].steps_done == 0 {
            assert!(Instant::now() < deadline, "the rewrite never showed");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*index.runs(), RunRecord::list(dir.path()).unwrap());
        assert_eq!(
            index.reads.load(Ordering::Relaxed),
            3,
            "only the record saved again was read again"
        );
    }

    /// #3180: a folder whose record can't be read yet, such as a run still being written, is
    /// tried again on each request without sorting the runs again: no run changed.
    #[test]
    fn an_unreadable_folder_tried_again_keeps_the_sorted_runs() {
        let dir = tempfile::tempdir().unwrap();
        record("run-1", 1, None, false).save(dir.path()).unwrap();
        std::fs::create_dir_all(dir.path().join("run-2")).unwrap();
        let index = RunIndex::open(dir.path());
        let first = index.runs();
        assert_eq!(ids(&first), ["run-1"]);
        assert!(index.state.lock().unwrap().unreadable.contains("run-2"));
        let reads = index.reads.load(Ordering::Relaxed);
        assert!(Arc::ptr_eq(&first, &index.snapshot()));
        assert_eq!(index.records_read(), reads, "a snapshot retries no records");
        let again = index.runs();
        assert!(index.reads.load(Ordering::Relaxed) > reads, "tried again");
        assert!(Arc::ptr_eq(&first, &again), "not sorted again");
    }
}
