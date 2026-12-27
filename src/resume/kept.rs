//! What a boss keeps to answer the resume previews of its saved runs (#4298), made ahead of
//! them by [`Kept::prepare`]:
//!
//! - in memory, what verifying a run proved ([`Kept::reverified`]), reused while the files it
//!   read and the run's ledger are the same by size, modified time and hash, and no other file
//!   of the run's folder came, left or changed its size or modified time. The keys and the trust
//!   it is checked against are in its `run.json`, which is one of those it read;
//! - which run each pull request receipt of the profile is of ([`Kept::receipts`]), so a preview
//!   reads its own run's receipts, not every run's. It is saved in the profile, so a preview
//!   asked for before a restarted boss has prepared anything needn't read them all either.
//!
//! Only previews use it. Starting a resume reads and verifies everything anew (see
//! [`super::prepare_profile`]).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::Reverified;
use crate::evidence::sha256_hex;
use crate::plan::StepState;
use crate::profile::Profile;
use crate::pulls::retry::Receipt;
use crate::read_counts;
use crate::run_ledger;
use crate::runs::RunRecord;
use crate::runs::index::COARSE;

/// The most runs whose proof is kept: those asked for last.
pub(crate) const MAX_PROOFS: usize = 64;

/// What is kept of each profile this process serves, by its folder of runs.
static PROFILES: Mutex<BTreeMap<PathBuf, Arc<Kept>>> = Mutex::new(BTreeMap::new());

/// A file's modified time and size.
type Stamp = (SystemTime, u64);

/// Held while its run is verified, so reads of one run at the same time share that.
type Slot = Arc<Mutex<Option<Proof>>>;

pub(crate) struct Kept {
    runs_dir: PathBuf,
    receipts_dir: PathBuf,
    routes_path: PathBuf,
    /// By run, the one asked for last first.
    proofs: Mutex<Vec<(String, Slot)>>,
    receipts: Mutex<Routes>,
    /// Whether [`Self::prepare`] was asked for since it last began.
    wanted: AtomicBool,
    preparing: Mutex<()>,
    /// Whether [`Self::prepare_latest`] has prepared once.
    #[cfg(test)]
    prepared: AtomicBool,
}

/// That every check of a run passed. One that failed is never kept.
pub(crate) struct Proof {
    files: Files,
    /// What each check said, by step.
    checks: Vec<(String, String)>,
}

/// A run's folder as its verification found it.
#[derive(PartialEq, Eq)]
pub(crate) struct Files {
    listed: Listed,
    /// Of the text its record was parsed from, whether or not `run.json` was still listed.
    record: String,
    /// Of the other files verifying it reads, and of its ledger.
    hashes: BTreeMap<OsString, String>,
}

/// Every file of a run's folder.
type Listed = BTreeMap<OsString, Stamp>;

/// The run each receipt is of.
#[derive(Default)]
struct Routes {
    /// By the receipt's file name.
    known: BTreeMap<OsString, (Stamp, String)>,
    loaded: bool,
    /// Whether they changed since they were last saved.
    unsaved: bool,
}

/// One of the [`Routes`], as it is saved.
#[derive(Serialize, Deserialize)]
struct Route {
    file: String,
    modified: SystemTime,
    size: u64,
    run: String,
}

/// What says which run and step a receipt is of (see [`Receipt`]).
#[derive(Deserialize)]
struct Filed {
    run: String,
    step: String,
    task: u64,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stamp(meta: &Metadata) -> std::io::Result<Stamp> {
    Ok((meta.modified()?, meta.len()))
}

/// The files verifying `run` may read beside its record: its steps' patches and the Work IQ
/// context they were sent. In lower case, as some file systems ignore it.
fn inputs(run: &RunRecord) -> BTreeSet<OsString> {
    run.steps
        .iter()
        .flat_map(|step| {
            let id = &step.step.id;
            [format!("{id}.patch"), format!("{id}.workiq.md")]
        })
        .map(|name| name.to_ascii_lowercase().into())
        .collect()
}

fn listed(dir: &Path) -> std::io::Result<Listed> {
    std::fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            let stamp = stamp(&std::fs::metadata(entry.path())?)?;
            Ok((entry.file_name(), stamp))
        })
        .collect()
}

impl Files {
    /// The files in `dir` now, whose `run.json` was just read as `record` and parsed as `run`.
    pub fn of(dir: &Path, run: &RunRecord, record: &str) -> std::io::Result<Self> {
        let listed = listed(dir)?;
        let inputs = inputs(run);
        let mut hashes = BTreeMap::new();
        for name in listed.keys() {
            let path = dir.join(name);
            let hash = if inputs.contains(&name.to_ascii_lowercase()) {
                sha256_hex(&read_counts::read(&path)?)
            } else if name.eq_ignore_ascii_case(run_ledger::FILE) {
                // One no reader takes, such as a huge one, goes by its size and time only.
                let Ok(Some(ledger)) = run_ledger::read_at_most(&path) else {
                    continue;
                };
                sha256_hex(&ledger)
            } else {
                continue;
            };
            hashes.insert(name.clone(), hash);
        }
        Ok(Self {
            listed,
            record: sha256_hex(record.as_bytes()),
            hashes,
        })
    }

    /// The hash the file at `path`, in this folder, had. It may be listed in another case where
    /// the file system ignores it.
    fn hash_of(&self, path: &Path) -> Option<String> {
        let name = path.file_name()?;
        let hash = self.hashes.get(name).or_else(|| {
            let mut hashes = self.hashes.iter();
            let (_, hash) = hashes.find(|(listed, _)| listed.eq_ignore_ascii_case(name))?;
            path.exists().then_some(hash)
        });
        hash.cloned()
    }

    /// Verifies `run`, saved in `dir`, by the hashes these files had, not by reading them again:
    /// one swapped in meanwhile, even for a moment, can't pass for the one hashed. The proof is
    /// there if every check passed.
    pub fn prove(self, run: &RunRecord, dir: &Path) -> (Reverified, Option<Proof>) {
        let report = run.reverified_hashed(Some(dir), &|path| self.hash_of(path));
        let checks: Option<Vec<_>> = report
            .1
            .iter()
            .map(|(step, check)| Some((step.clone(), check.as_ref().ok()?.clone())))
            .collect();
        let proof = checks.map(|checks| Proof {
            files: self,
            checks,
        });
        (report, proof)
    }
}

impl Proof {
    /// `run` and its checks, as [`RunRecord::reverified`] had them.
    fn report(&self, mut run: RunRecord) -> Reverified {
        let passed: BTreeSet<&str> = self.checks.iter().map(|(step, _)| step.as_str()).collect();
        for step in &mut run.steps {
            if let StepState::Done { verified, .. } | StepState::Failed { verified, .. } =
                &mut step.state
            {
                *verified = passed.contains(step.step.id.as_str());
            }
        }
        let checks = self.checks.iter().cloned();
        (run, checks.map(|(step, text)| (step, Ok(text))).collect())
    }
}

impl Routes {
    /// Those saved at `path`, unless they were loaded. Without them each receipt is read once.
    fn load(&mut self, path: &Path) {
        if std::mem::replace(&mut self.loaded, true) {
            return;
        }
        let saved: Vec<Route> = read_counts::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        self.known = saved
            .into_iter()
            .map(|route| (route.file.into(), ((route.modified, route.size), route.run)))
            .collect();
    }

    fn insert(&mut self, name: OsString, stamp: Stamp, run: String) {
        let route = (stamp, run);
        if self.known.get(&name) != Some(&route) {
            self.known.insert(name, route);
            self.unsaved = true;
        }
    }

    fn retain(&mut self, keep: impl Fn(&OsString, &Stamp) -> bool) {
        let before = self.known.len();
        self.known.retain(|name, (stamp, _)| keep(name, stamp));
        self.unsaved |= self.known.len() != before;
    }

    fn to_save(&self) -> Vec<Route> {
        self.known
            .iter()
            // JSON takes neither another name nor an earlier time.
            .filter(|(_, ((modified, _), _))| *modified >= UNIX_EPOCH)
            .filter_map(|(name, ((modified, size), run))| {
                Some(Route {
                    file: name.to_str()?.to_owned(),
                    modified: *modified,
                    size: *size,
                    run: run.clone(),
                })
            })
            .collect()
    }
}

impl Kept {
    /// What is kept of `profile`'s runs.
    pub fn of(profile: &Profile) -> Arc<Self> {
        let runs_dir = profile.runs_dir();
        lock(&PROFILES)
            .entry(runs_dir.clone())
            .or_insert_with(|| {
                Arc::new(Self {
                    runs_dir,
                    receipts_dir: profile.pull_retries_dir(),
                    routes_path: profile.pull_routes_path(),
                    proofs: Mutex::default(),
                    receipts: Mutex::default(),
                    wanted: AtomicBool::new(false),
                    preparing: Mutex::default(),
                    #[cfg(test)]
                    prepared: AtomicBool::new(false),
                })
            })
            .clone()
    }

    fn slot(&self, id: &str) -> Slot {
        let mut proofs = lock(&self.proofs);
        let slot = match proofs.iter().position(|(run, _)| run == id) {
            Some(at) => proofs.remove(at).1,
            None => Slot::default(),
        };
        proofs.insert(0, (id.to_owned(), slot.clone()));
        proofs.truncate(MAX_PROOFS);
        slot
    }

    /// Run `id` as it is saved now, and its checks: those of the proof kept of it, or made now.
    /// It tells `lap` as each part of the work ends.
    pub fn reverified(&self, id: &str, lap: &dyn Fn(&str)) -> Result<Reverified> {
        crate::profile::validate_name(id).context("invalid run id")?;
        let dir = self.runs_dir.join(id);
        let path = dir.join("run.json");
        // Not RunRecord::load: a proof is of the very text the run was parsed from.
        let text = read_counts::read_to_string(&path)
            .with_context(|| format!("there is no run {id} ({})", path.display()))?;
        let run: RunRecord =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        lap("run record");
        let report = self.checked(&dir, id, run, &text);
        lap("signatures and hashes");
        Ok(report)
    }

    fn checked(&self, dir: &Path, id: &str, run: RunRecord, text: &str) -> Reverified {
        if run.id != id {
            return run.reverified(Some(&self.runs_dir.join(&run.id)));
        }
        let slot = self.slot(id);
        let mut kept = lock(&slot);
        let Ok(files) = Files::of(dir, &run, text) else {
            *kept = None;
            return run.reverified(Some(dir));
        };
        if let Some(proof) = &*kept
            && proof.files == files
        {
            return proof.report(run);
        }
        let (report, proof) = files.prove(&run, dir);
        *kept = proof;
        report
    }

    /// Whether a proof of run `id` is kept, and its files look the same by their stamps. A
    /// preview compares their hashes too.
    fn has_proof(&self, id: &str) -> bool {
        let slot = self.slot(id);
        let kept = lock(&slot);
        kept.as_ref().is_some_and(|proof| {
            listed(&self.runs_dir.join(id)).is_ok_and(|now| now == proof.files.listed)
        })
    }

    /// The receipts of run `run`, as [`crate::pulls::retry::for_run`] has them, reading only
    /// those and the ones saved since the last look. One that can't be read fails each look, as
    /// it may be this run's.
    pub fn receipts(&self, run: &str) -> Result<BTreeMap<String, Receipt>> {
        self.look_up(Some(run))
    }

    fn look_up(&self, run: Option<&str>) -> Result<BTreeMap<String, Receipt>> {
        let mut routes = lock(&self.receipts);
        routes.load(&self.routes_path);
        let now = SystemTime::now();
        let mut listed = BTreeMap::new();
        match std::fs::read_dir(&self.receipts_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    if entry.path().extension().and_then(|ext| ext.to_str()) == Some("json") {
                        let meta = entry.metadata().ok().filter(Metadata::is_file);
                        let stamp = meta.and_then(|meta| stamp(&meta).ok());
                        listed.insert(entry.file_name(), stamp);
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("reading the profile's pull request steps"),
        }
        routes.retain(|name, stamp| listed.get(name) == Some(&Some(*stamp)));
        let mut latest: BTreeMap<String, (u64, Receipt)> = BTreeMap::new();
        let mut failed = None;
        for (name, stamp) in listed {
            if routes
                .known
                .get(&name)
                .is_some_and(|(_, of)| Some(of.as_str()) != run)
            {
                continue;
            }
            let (filed, receipt) = match read_receipt(&self.receipts_dir.join(&name)) {
                Ok(read) => read,
                Err(error) => {
                    routes.retain(|known, _| known != &name);
                    failed.get_or_insert(error);
                    continue;
                }
            };
            // One saved again this soon may keep its stamp, so it is read again until then.
            if let Some(stamp) = stamp
                && now.duration_since(stamp.0).is_ok_and(|age| age >= COARSE)
            {
                routes.insert(name, stamp, filed.run.clone());
            }
            if Some(filed.run.as_str()) == run
                && latest
                    .get(&filed.step)
                    .is_none_or(|(task, _)| *task < filed.task)
            {
                latest.insert(filed.step, (filed.task, receipt));
            }
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(latest
                .into_iter()
                .map(|(step, (_, receipt))| (step, receipt))
                .collect()),
        }
    }

    /// Saves which run each receipt is of, if that changed since it was last saved. One that
    /// fails is tried again as the next previews are prepared.
    fn save_routes(&self) {
        let mut routes = lock(&self.receipts);
        if !std::mem::take(&mut routes.unsaved) {
            return;
        }
        let saved = serde_json::to_vec(&routes.to_save());
        drop(routes);
        let saved = saved
            .map_err(anyhow::Error::from)
            .and_then(|json| crate::store::write_atomic(&self.routes_path, &json));
        if saved.is_err() {
            lock(&self.receipts).unsaved = true;
        }
    }

    /// Does the work the first preview of each of `runs` would wait for, but for what is kept.
    /// What fails is left to the preview, which says why. It blocks.
    pub fn prepare(&self, runs: &[String]) {
        let _ = self.look_up(None);
        self.save_routes();
        for id in runs {
            if !self.has_proof(id) {
                let _ = self.reverified(id, &|_| {});
            }
        }
    }

    /// [`Self::prepare`]s what `runs` says, one call at a time: one asked for meanwhile is made
    /// by the call under way, which asks `runs` again. It blocks.
    pub fn prepare_latest(&self, runs: impl Fn() -> Vec<String>) {
        self.wanted.store(true, Ordering::SeqCst);
        while self.wanted.load(Ordering::SeqCst) {
            let _preparing = match self.preparing.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => return,
            };
            while self.wanted.swap(false, Ordering::SeqCst) {
                self.prepare(&runs());
                #[cfg(test)]
                self.prepared.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Whether [`Self::prepare_latest`] has prepared, and isn't at it or asked for again.
    #[cfg(test)]
    pub fn settled(&self) -> bool {
        self.prepared.load(Ordering::SeqCst)
            && !self.wanted.load(Ordering::SeqCst)
            && self.preparing.try_lock().is_ok()
    }

    /// Forgets what is kept of `profile`'s runs, as a restart does.
    #[cfg(test)]
    pub fn forget(profile: &Profile) {
        lock(&PROFILES).remove(&profile.runs_dir());
    }

    #[cfg(test)]
    pub fn proofs(&self) -> usize {
        let proofs = lock(&self.proofs).clone();
        proofs
            .iter()
            .filter(|(_, slot)| lock(slot).is_some())
            .count()
    }
}

fn read_receipt(path: &Path) -> Result<(Filed, Receipt)> {
    let bytes = read_counts::read(path)?;
    read_counts::count(|c| c.receipts += 1);
    serde_json::from_slice(&bytes)
        .and_then(|filed| Ok((filed, serde_json::from_slice(&bytes)?)))
        .with_context(|| format!("reading pull request step in {}", path.display()))
}
