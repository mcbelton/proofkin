//! Antivirus's share of the processors while a profile's checks run (issue #2268). Defender on
//! Windows and endpoint agents on Linux scan the files builds write, and nothing showed what
//! that cost. While a check runs, Proofkin reads the antivirus's processes in the process list
//! as the check starts and as it ends ([`Watch`]): two cheap looks, nothing in between. What they
//! used meanwhile, with the check's own processor time and the checks running at once, is kept
//! for each profile whose worktrees, clones or shared folders hold the check's folder: its last
//! [`KEPT`] checks, in `check-slots/antivirus.json` of the Proofkin home that every agent on the
//! machine shares. `proofkin doctor` shows their share of the processors ([`last_checks`]).
//!
//! When `proofkin setup work-drive` moves a profile's work folders, it keeps the profile's last
//! checks as those before the move ([`record_move`]). Once [`MEASURED_AFTER`] of its checks ran
//! since, the machine's report says what antivirus kept busy for each check running, before and
//! since ([`move_report`]), and its boss's capacity check suggests a higher task budget if the
//! move freed processors for more tasks (see [`crate::capacity::after_moves`]).
//!
//! Only the program watches its checks (see [`watch_checks`]): the library alone, and so its
//! tests, keeps nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::{Os, OsFacts, ProcessTime, SystemFacts};
use crate::profile::Profile;
use crate::protocol::{ChecksUse, WorkMove};

/// How many of a profile's last checks are kept.
pub const KEPT: usize = 10;
/// The file in the Proofkin home's `check-slots` folder.
const FILE: &str = "antivirus.json";
/// How many of a profile's checks since its work folders moved measure the move again.
pub const MEASURED_AFTER: usize = 3;
/// How long the machine reports a move once measured, in milliseconds: a day.
const REPORTED_FOR_MS: u64 = 24 * 3_600_000;

/// The processes of the antivirus or endpoint agent on `os` whose processor time counts: on
/// Windows Defender's (its scanning engine, Defender for Endpoint's sensor, its data loss
/// prevention and its network detection); on Linux those of Defender for Endpoint, CrowdStrike
/// Falcon, SentinelOne, Sophos, Trend Micro Deep Security, Carbon Black, Elastic and ClamAV.
pub fn names(os: Os) -> &'static [&'static str] {
    match os {
        Os::Windows => &["MsMpEng", "MsSense", "MpDlpService", "SenseNdr"],
        Os::Linux | Os::Wsl => &[
            "wdavdaemon",
            "falcon-sensor",
            "s1-agent",
            "s1-scanner",
            "sophos_threat_detector",
            "ds_agent",
            "cbagentd",
            "elastic-endpoint",
            "clamd",
            "clamonacc",
        ],
        Os::MacOs | Os::Other => &[],
    }
}

/// One check, as the antivirus's processes saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// When it ended, in Unix milliseconds.
    pub at_ms: u64,
    /// How long it ran, in milliseconds.
    pub millis: u64,
    /// The machine's logical processors.
    pub processors: u32,
    /// The processor time each antivirus process used meanwhile, in milliseconds, by name:
    /// empty when none ran.
    #[serde(default)]
    pub antivirus: BTreeMap<String, u64>,
    /// The processor time the check's own processes used, where the platform measured it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_cpu_ms: Option<u64>,
    /// How many checks ran on the machine at once meanwhile, itself among them: the mean of a
    /// look as it started and one as it ended. Older records say none (#2268).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<u32>,
}

impl Window {
    /// The processor time antivirus used during it, in milliseconds.
    fn antivirus_ms(&self) -> u64 {
        self.antivirus
            .values()
            .fold(0, |all, used| all.saturating_add(*used))
    }
}

/// What a machine's checks kept, by profile.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    profiles: BTreeMap<String, Vec<Window>>,
    /// The last move of each profile's work folders (#2268).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    moves: BTreeMap<String, Moved>,
}

/// A move of a profile's work folders by `proofkin setup work-drive`: when, its last checks
/// before it, and, once its checks since measured it again, when that was and the task budget
/// the machine's report then had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Moved {
    at_ms: u64,
    before: Vec<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    measured: Option<Measured>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Measured {
    at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    budget: Option<u32>,
}

/// What antivirus used of the processors during a profile's last checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// How many checks.
    pub checks: usize,
    /// Their time in all, in milliseconds.
    pub millis: u64,
    /// The processor time the machine had meanwhile: their time on each of its processors.
    pub processor_millis: u64,
    /// The machine's logical processors, at the last check.
    pub processors: u32,
    /// The processor time each antivirus process used during them, in milliseconds.
    pub used: BTreeMap<String, u64>,
    /// The processor time the checks themselves used, and those checks' time, of the checks
    /// that measured it.
    pub checks_cpu: Option<(u64, u64)>,
}

impl Share {
    /// Over `windows`; none without one.
    pub fn of(windows: &[Window]) -> Option<Self> {
        let last = windows.last()?;
        let mut share = Self {
            checks: windows.len(),
            millis: 0,
            processor_millis: 0,
            processors: last.processors,
            used: BTreeMap::new(),
            checks_cpu: None,
        };
        for window in windows {
            share.millis = share.millis.saturating_add(window.millis);
            share.processor_millis = share
                .processor_millis
                .saturating_add(window.millis.saturating_mul(u64::from(window.processors)));
            for (name, used) in &window.antivirus {
                let total = share.used.entry(name.clone()).or_default();
                *total = total.saturating_add(*used);
            }
            if let Some(cpu) = window.check_cpu_ms {
                let (all, millis) = share.checks_cpu.get_or_insert((0, 0));
                *all = all.saturating_add(cpu);
                *millis = millis.saturating_add(window.millis);
            }
        }
        Some(share)
    }

    /// Whether any antivirus process ran during them.
    pub fn seen(&self) -> bool {
        !self.used.is_empty()
    }

    fn total(&self) -> u64 {
        self.used
            .values()
            .fold(0, |all, used| all.saturating_add(*used))
    }

    /// Its share of the machine's processors during them, in whole percent.
    pub fn percent(&self) -> u32 {
        match self.processor_millis {
            0 => 0,
            all => (self.total() as f64 * 100.0 / all as f64).round() as u32,
        }
    }

    /// How many processors it kept busy, on average.
    pub fn busy(&self) -> f64 {
        busy(self.total(), self.millis)
    }

    /// How many processors the checks themselves kept busy, on average, where measured.
    pub fn checks_busy(&self) -> Option<f64> {
        self.checks_cpu.map(|(cpu, millis)| busy(cpu, millis))
    }

    /// The antivirus processes that ran, most used first.
    pub fn names(&self) -> Vec<&str> {
        self.by_use().into_iter().map(|(name, _)| name).collect()
    }

    /// The processors each kept busy, on average, most first: `MsMpEng 6.8, MsSense 0.9`.
    pub fn by_process(&self) -> String {
        self.by_use()
            .into_iter()
            .map(|(name, used)| format!("{name} {:.1}", busy(used, self.millis)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn by_use(&self) -> Vec<(&str, u64)> {
        let mut used: Vec<(&str, u64)> = self
            .used
            .iter()
            .map(|(name, used)| (name.as_str(), *used))
            .collect();
        used.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        used
    }
}

/// `cpu` milliseconds of processor time over `millis` milliseconds, as processors kept busy.
fn busy(cpu: u64, millis: u64) -> f64 {
    match millis {
        0 => 0.0,
        millis => cpu as f64 / millis as f64,
    }
}

static WATCHING: AtomicBool = AtomicBool::new(false);
/// Whether keeping a move's measure failed in this process, as it says once.
static MEASURE_FAILED: AtomicBool = AtomicBool::new(false);

/// Makes this process watch the antivirus while its checks run, and keep what it used for the
/// profiles the checks belong to (see [`Watch`]). The program does this when it starts.
pub fn watch_checks() {
    WATCHING.store(true, Ordering::Relaxed);
}

/// The antivirus's processes as a check started.
pub(crate) struct Watch {
    facts: Arc<dyn OsFacts + Send + Sync>,
    home: PathBuf,
    dir: PathBuf,
    names: &'static [&'static str],
    started: Instant,
    at_start: Vec<ProcessTime>,
    /// The checks running on the machine as it started.
    checks_at_start: usize,
}

impl Watch {
    /// Reads the antivirus's processes as a check starts in `dir`, if this process watches its
    /// checks (see [`watch_checks`]) and its OS has an antivirus to watch. `home` is the
    /// Proofkin home whose profiles the check may belong to.
    pub(crate) async fn begin(home: Option<&Path>, dir: &Path) -> Option<Self> {
        if !WATCHING.load(Ordering::Relaxed) {
            return None;
        }
        Self::begin_with(Arc::new(SystemFacts), home?, dir).await
    }

    /// [`Watch::begin`] on the OS `facts` tell of, whether this process watches or not.
    pub(crate) async fn begin_with(
        facts: Arc<dyn OsFacts + Send + Sync>,
        home: &Path,
        dir: &Path,
    ) -> Option<Self> {
        let names = names(facts.os());
        if names.is_empty() {
            return None;
        }
        let (look, slots) = (facts.clone(), home.to_path_buf());
        let (at_start, checks_at_start) = tokio::task::spawn_blocking(move || {
            (look.process_times(names), checks_running(&slots))
        })
        .await
        .ok()?;
        Some(Self {
            facts,
            home: home.to_path_buf(),
            dir: dir.to_path_buf(),
            names,
            started: Instant::now(),
            at_start,
            checks_at_start,
        })
    }

    /// Reads them again as the check ends, and keeps what they used meanwhile, with the
    /// check's own processor time `check_cpu_ms`, for the profiles whose folders hold the
    /// check's.
    pub(crate) async fn end(self, check_cpu_ms: Option<u64>) {
        let kept = tokio::task::spawn_blocking(move || self.keep(check_cpu_ms)).await;
        match kept {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("could not keep what antivirus used during a check: {e:#}"),
            Err(e) => eprintln!("could not keep what antivirus used during a check: {e}"),
        }
    }

    fn keep(self, check_cpu_ms: Option<u64>) -> Result<()> {
        let millis = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let at_end = self.facts.process_times(self.names);
        let Some(processors) = self.facts.processors() else {
            return Ok(());
        };
        let checks = (self.checks_at_start + checks_running(&self.home)).div_ceil(2);
        let window = Window {
            at_ms: crate::check_history::now_ms(),
            millis,
            processors,
            antivirus: used(&self.at_start, &at_end),
            check_cpu_ms,
            checks: Some(u32::try_from(checks.max(1)).unwrap_or(u32::MAX)),
        };
        keep(&self.home, &self.dir, window)
    }
}

/// The checks holding a slot of the Proofkin home `home` now: none where it can't tell.
fn checks_running(home: &Path) -> usize {
    crate::check_slots::running(home).map_or(0, |(_, checks)| checks)
}

/// What each antivirus process used between two looks at them: one seen at both, the time
/// between them; one that started between them, all of its time; one that ended between them
/// still counts as seen.
fn used(start: &[ProcessTime], end: &[ProcessTime]) -> BTreeMap<String, u64> {
    let mut used: BTreeMap<String, u64> = start
        .iter()
        .map(|process| (process.name.clone(), 0))
        .collect();
    for process in end {
        let before = start
            .iter()
            .find(|earlier| earlier.pid == process.pid && earlier.name == process.name)
            .map_or(0, |earlier| earlier.cpu_ms);
        let total = used.entry(process.name.clone()).or_default();
        *total = total.saturating_add(process.cpu_ms.saturating_sub(before));
    }
    used
}

/// Keeps `window` for each profile of the Proofkin home `home` whose worktrees, clones or
/// shared folders hold `dir`, with its last [`KEPT`] checks, and forgets profiles no longer
/// there.
pub fn keep(home: &Path, dir: &Path, window: Window) -> Result<()> {
    let root = home.join("profiles");
    let profiles = Profile::list_in(&root);
    let owners: Vec<&String> = profiles
        .iter()
        .filter(|name| {
            folders_of(&root, name)
                .iter()
                .any(|folder| holds(folder, dir))
        })
        .collect();
    if owners.is_empty() {
        return Ok(());
    }
    let path = home.join("check-slots").join(FILE);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut kept = read(&path)?;
    kept.profiles.retain(|name, _| profiles.contains(name));
    kept.moves.retain(|name, _| profiles.contains(name));
    for owner in owners {
        let windows = kept.profiles.entry(owner.clone()).or_default();
        windows.push(window.clone());
        let extra = windows.len().saturating_sub(KEPT);
        windows.drain(..extra);
    }
    crate::store::write_atomic(&path, &serde_json::to_vec(&kept)?)
}

/// What antivirus used of the processors during `profile`'s last checks on this machine, as
/// the Proofkin home `home` kept them; none before any was measured.
pub fn last_checks(home: &Path, profile: &str) -> Result<Option<Share>> {
    let kept = read(&home.join("check-slots").join(FILE))?;
    Ok(kept
        .profiles
        .get(profile)
        .and_then(|windows| Share::of(windows)))
}

/// Keeps `profile`'s last checks, as the Proofkin home `home` kept them, as those from before
/// its work folders moved at `at_ms` (#2268), for its checks since to measure the move again
/// (see [`move_report`]): what antivirus and the checks kept busy during them. None, keeping
/// nothing, before any of its checks was measured.
pub fn record_move(home: &Path, profile: &str, at_ms: u64) -> Result<Option<ChecksUse>> {
    let path = home.join("check-slots").join(FILE);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut kept = read(&path)?;
    let Some(before) = kept
        .profiles
        .get(profile)
        .filter(|windows| !windows.is_empty())
        .cloned()
    else {
        return Ok(None);
    };
    let used = use_of(&before);
    let moved = Moved {
        at_ms,
        before,
        measured: None,
    };
    kept.moves.insert(profile.to_owned(), moved);
    crate::store::write_atomic(&path, &serde_json::to_vec(&kept)?)?;
    Ok(Some(used))
}

/// What the last move of a profile's work folders on this machine changed, as the Proofkin
/// home `home` kept it (#2268): once [`MEASURED_AFTER`] of its checks ran since, what antivirus
/// and the checks kept busy before and since, with the machine's task budget, `budget`, as
/// they first had (kept then, so that a budget changed since doesn't change it), for
/// [`REPORTED_FOR_MS`]. None before and after, and without a move.
pub(crate) fn move_report(home: &Path, budget: Option<u32>, now_ms: u64) -> Option<WorkMove> {
    let path = home.join("check-slots").join(FILE);
    // Read every time the machine reports: an unreadable file reports nothing, quietly.
    let kept: Kept = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let (profile, moved) = kept.moves.iter().max_by_key(|(_, moved)| moved.at_ms)?;
    let since: Vec<Window> = kept
        .profiles
        .get(profile)?
        .iter()
        .filter(|window| window.at_ms > moved.at_ms)
        .cloned()
        .collect();
    if since.len() < MEASURED_AFTER {
        return None;
    }
    let measured = match moved.measured {
        Some(measured) => measured,
        None => match measure(&path, profile, moved.at_ms, budget, now_ms) {
            Ok(measured) => measured,
            Err(error) => {
                // Said once: the machine reports every second.
                if !MEASURE_FAILED.swap(true, Ordering::Relaxed) {
                    eprintln!("could not keep the measure of a move of work folders: {error:#}");
                }
                return None;
            }
        },
    };
    if now_ms.saturating_sub(measured.at_ms) > REPORTED_FOR_MS {
        return None;
    }
    Some(WorkMove {
        at_ms: moved.at_ms,
        budget: measured.budget,
        before: use_of(&moved.before),
        after: use_of(&since),
    })
}

/// Keeps, for `profile`'s move at `at_ms`, that its checks since measured it at `now_ms`
/// under the task budget `budget`, unless another agent kept it first: what is kept.
fn measure(
    path: &Path,
    profile: &str,
    at_ms: u64,
    budget: Option<u32>,
    now_ms: u64,
) -> Result<Measured> {
    let _lock = crate::store::FileLock::acquire(path)?;
    let mut kept = read(path)?;
    let moved = kept
        .moves
        .get_mut(profile)
        .filter(|moved| moved.at_ms == at_ms)
        .context("the work folders moved again")?;
    if let Some(measured) = moved.measured {
        return Ok(measured);
    }
    let measured = Measured {
        at_ms: now_ms,
        budget,
    };
    moved.measured = Some(measured);
    crate::store::write_atomic(path, &serde_json::to_vec(&kept)?)?;
    Ok(measured)
}

/// What antivirus and the checks themselves kept busy of the processors during `windows`:
/// antivirus's processor time shared among the checks running at once (one, as older records
/// don't say), and the checks' own where measured, over the checks' time.
pub(crate) fn use_of(windows: &[Window]) -> ChecksUse {
    let mut millis = 0u64;
    let mut antivirus = 0u64;
    let (mut own, mut measured) = (0u64, 0u64);
    for window in windows {
        millis = millis.saturating_add(window.millis);
        let running = u64::from(window.checks.unwrap_or(1).max(1));
        antivirus = antivirus.saturating_add(window.antivirus_ms() / running);
        if let Some(cpu) = window.check_cpu_ms {
            own = own.saturating_add(cpu);
            measured = measured.saturating_add(window.millis);
        }
    }
    let per = |cpu: u64, millis: u64| {
        (millis > 0).then(|| u32::try_from(cpu.saturating_mul(1000) / millis).unwrap_or(u32::MAX))
    };
    ChecksUse {
        checks: u32::try_from(windows.len()).unwrap_or(u32::MAX),
        antivirus: per(antivirus, millis).unwrap_or(0),
        own: per(own, measured),
    }
}

fn read(path: &Path) -> Result<Kept> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            eprintln!("ignoring invalid {}: {e}", path.display());
            Kept::default()
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Kept::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// The folders a profile's checks run in: its worktrees, its clones and its shared folders.
fn folders_of(root: &Path, name: &str) -> Vec<PathBuf> {
    let Ok(profile) = Profile::open_in(root, name) else {
        return Vec::new();
    };
    let mut folders = vec![profile.worktrees_dir(), profile.repos_dir()];
    if let Ok(store) = profile.shares() {
        folders.extend(store.shares.into_iter().map(|share| share.path));
    }
    folders.retain(|folder| !folder.as_os_str().is_empty());
    folders
}

/// Whether `dir` is `folder` or in it, as this machine compares paths (in any case on
/// Windows), with links and short names followed as far as each exists.
fn holds(folder: &Path, dir: &Path) -> bool {
    comparable(dir).starts_with(comparable(folder))
}

fn comparable(path: &Path) -> PathBuf {
    let path = super::plain(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
    // A shared folder's path is kept canonical: a check in it named through a link or a short
    // name (`C:\Users\RUNNER~1` for `C:\Users\runneradmin`) is still in it.
    let path = super::locate(&SystemFacts, &path).path;
    match cfg!(windows) {
        true => PathBuf::from(path.to_string_lossy().to_lowercase()),
        false => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_folders::fake::Fake;

    /// A Proofkin home with profiles `p` and `q`.
    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for name in ["p", "q"] {
            let profile = Profile::open_in(&home.path().join("profiles"), name).unwrap();
            profile.save().unwrap();
        }
        home
    }

    fn profile(home: &Path, name: &str) -> Profile {
        Profile::open_in(&home.join("profiles"), name).unwrap()
    }

    /// #2268: while a check runs, Proofkin reads the antivirus's processes as it starts and as
    /// it ends, and keeps what they used meanwhile (one that started meanwhile counts all its
    /// time, one that ended still counts as seen), with the check's own processor time, for the
    /// profile whose worktrees hold the check's folder: not for another profile, nor for a
    /// check outside every profile's folders. Doctor reads it back as the profile's share.
    #[tokio::test]
    async fn a_checks_antivirus_use_is_kept_for_the_profile_whose_folders_hold_it() {
        let home = home();
        let dir = profile(home.path(), "p")
            .worktrees_dir()
            .join("app")
            .join("boss")
            .join("1");
        let facts = Arc::new(Fake::new(Os::Windows));
        facts.set_processes(&[
            (10, "MsMpEng", 1_000),
            (11, "SenseNdr", 50),
            (12, "explorer", 9),
        ]);
        let watch = Watch::begin_with(facts.clone(), home.path(), &dir)
            .await
            .unwrap();
        facts.set_processes(&[
            (10, "MsMpEng", 5_000),
            (13, "MsSense", 300),
            (12, "explorer", 99),
        ]);
        watch.end(Some(800)).await;

        let share = last_checks(home.path(), "p").unwrap().unwrap();
        assert_eq!(share.checks, 1);
        assert_eq!(share.processors, 16);
        assert_eq!(
            share.used,
            BTreeMap::from([
                ("MsMpEng".to_owned(), 4_000),
                ("MsSense".to_owned(), 300),
                ("SenseNdr".to_owned(), 0),
            ])
        );
        assert_eq!(share.checks_cpu.map(|(cpu, _)| cpu), Some(800));
        assert_eq!(last_checks(home.path(), "q").unwrap(), None);
        let file = home.path().join("check-slots").join(FILE);
        assert_eq!(
            read(&file).unwrap().profiles["p"][0].checks,
            Some(1),
            "it ran alone"
        );

        let elsewhere = home.path().join("elsewhere");
        let watch = Watch::begin_with(facts.clone(), home.path(), &elsewhere)
            .await
            .unwrap();
        watch.end(None).await;
        assert_eq!(last_checks(home.path(), "p").unwrap().unwrap().checks, 1);
        assert_eq!(last_checks(home.path(), "q").unwrap(), None);

        let mac = Arc::new(Fake::new(Os::MacOs));
        assert!(
            Watch::begin_with(mac, home.path(), &dir).await.is_none(),
            "no antivirus to watch on macOS"
        );
    }

    /// #2268: a check in a profile's clones or shared folder counts for it too; each profile
    /// keeps only its last checks; and the file forgets a profile that is gone.
    #[test]
    fn each_profile_keeps_its_last_checks_in_its_folders_and_forgets_removed_ones() {
        let home = home();
        let window = |at_ms| Window {
            at_ms,
            millis: 1_000,
            processors: 8,
            antivirus: BTreeMap::from([("wdavdaemon".to_owned(), 100)]),
            check_cpu_ms: None,
            checks: None,
        };
        let p = profile(home.path(), "p");
        for at in 0..KEPT as u64 + 3 {
            keep(home.path(), &p.worktrees_dir().join("app"), window(at)).unwrap();
        }
        let file = home.path().join("check-slots").join(FILE);
        let ats: Vec<u64> = read(&file).unwrap().profiles["p"]
            .iter()
            .map(|w| w.at_ms)
            .collect();
        assert_eq!(ats, (3..KEPT as u64 + 3).collect::<Vec<_>>());
        let share = last_checks(home.path(), "p").unwrap().unwrap();
        assert_eq!((share.checks, share.percent()), (KEPT, 1));

        let q = profile(home.path(), "q");
        let shared = home.path().join("src").join("app");
        std::fs::create_dir_all(&shared).unwrap();
        q.update_shares(|store| {
            store.add("app", &shared, crate::llm::Access::ReadOnly)?;
            Ok(())
        })
        .unwrap();
        keep(home.path(), &shared.join("crates"), window(100)).unwrap();
        keep(home.path(), &q.repos_dir().join("app"), window(101)).unwrap();
        assert_eq!(last_checks(home.path(), "q").unwrap().unwrap().checks, 2);

        std::fs::remove_dir_all(home.path().join("profiles").join("p")).unwrap();
        keep(home.path(), &q.worktrees_dir(), window(102)).unwrap();
        let kept = read(&file).unwrap();
        assert_eq!(kept.profiles.keys().collect::<Vec<_>>(), ["q"]);
        assert_eq!(kept.profiles["q"].len(), 3);
    }

    /// #2268: when `proofkin setup work-drive` moves a profile's work folders, its last checks
    /// are kept as those before the move. Once 3 of its checks ran since, the machine reports
    /// what antivirus kept busy for each check running, before and since (its processor time
    /// shared among the checks running at once, one where an older record doesn't say), and
    /// what the checks kept busy themselves, with the task budget the machine had then, kept
    /// though the budget changes, for a day. Nothing is kept before any check was measured,
    /// and nothing reported before 3 checks since; another profile's checks don't count.
    #[test]
    fn a_move_is_measured_again_by_the_checks_since_and_reported_for_a_day() {
        let home = home();
        let dir = profile(home.path(), "p").worktrees_dir().join("app");
        assert_eq!(record_move(home.path(), "p", 10).unwrap(), None);
        let window = |at_ms, antivirus_ms, checks| Window {
            at_ms,
            millis: 60_000,
            processors: 16,
            antivirus: BTreeMap::from([("MsMpEng".to_owned(), antivirus_ms)]),
            check_cpu_ms: Some(120_000),
            checks: Some(checks),
        };
        // Before: antivirus kept 3 processors busy while 2 checks ran, 1.5 for each.
        for at in [100, 200] {
            keep(home.path(), &dir, window(at, 180_000, 2)).unwrap();
        }
        let before = record_move(home.path(), "p", 1_000).unwrap().unwrap();
        let after = ChecksUse {
            checks: 3,
            antivirus: 200,
            own: Some(2_000),
        };
        assert_eq!(
            before,
            ChecksUse {
                checks: 2,
                antivirus: 1_500,
                own: Some(2_000),
            }
        );
        assert_eq!(move_report(home.path(), Some(4), 2_000), None);
        for at in [1_100, 1_200] {
            keep(home.path(), &dir, window(at, 12_000, 1)).unwrap();
        }
        let other = profile(home.path(), "q").worktrees_dir().join("app");
        keep(home.path(), &other, window(1_250, 12_000, 1)).unwrap();
        assert_eq!(move_report(home.path(), Some(4), 2_000), None, "2 since");
        let older = Window {
            checks: None,
            ..window(1_300, 12_000, 1)
        };
        keep(home.path(), &dir, older).unwrap();
        let report = WorkMove {
            at_ms: 1_000,
            budget: Some(4),
            before,
            after,
        };
        assert_eq!(move_report(home.path(), Some(4), 2_000), Some(report));
        assert_eq!(move_report(home.path(), Some(6), 3_000), Some(report));
        let a_day_on = 2_000 + REPORTED_FOR_MS + 1;
        assert_eq!(move_report(home.path(), Some(6), a_day_on), None);
    }
}
