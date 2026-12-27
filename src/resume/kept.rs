//! What a boss keeps in memory to answer the resume previews of its saved runs (#4298), made
//! ahead of them by [`Kept::prepare`]:
//!
//! - what verifying a run proved ([`Kept::reverified`]), reused while the files it read are the
//!   same by size, modified time and hash, and no other file of the run's folder came, left or
//!   changed its size or modified time. The keys and the trust it is checked against are in its
//!   `run.json`, which is one of those it read;
//! - which run each pull request receipt of the profile is of ([`Kept::receipts`]), so a preview
//!   reads its own run's receipts, not every run's.
//!
//! Only previews use it. Starting a resume reads and verifies everything anew (see
//! [`super::prepare_profile`]).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::SystemTime;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::Reverified;
use crate::evidence::sha256_hex;
use crate::plan::StepState;
use crate::profile::Profile;
use crate::pulls::retry::Receipt;
use crate::read_counts;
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
    /// By run, the one asked for last first.
    proofs: Mutex<Vec<(String, Slot)>>,
    /// The run each receipt is of, by the receipt's file name.
    receipts: Mutex<BTreeMap<OsString, (Stamp, String)>>,
    /// Whether [`Self::prepare`] was asked for since it last began.
    wanted: AtomicBool,
    preparing: Mutex<()>,
    /// Whether [`Self::prepare_latest`] has prepared once.
    #[cfg(test)]
    prepared: AtomicBool,
}

/// That every check of a run passed. One that failed is never kept.
struct Proof {
    files: Files,
    /// What each check said, by step.
    checks: Vec<(String, String)>,
}

/// A run's folder as its verification found it.
#[derive(PartialEq, Eq)]
struct Files {
    listed: Listed,
    /// Of those verifying it reads.
    hashes: BTreeMap<OsString, String>,
}

/// Every file of a run's folder.
type Listed = BTreeMap<OsString, Stamp>;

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

/// Whether verifying a run reads file `name` of its folder: its record, its steps' patches and
/// the Work IQ context they were sent. In any case, as some file systems ignore it.
fn verified(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    name == "run.json" || name.ends_with(".patch") || name.ends_with(".workiq.md")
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
    /// The files in `dir` now, whose `run.json` was just read as `record`, if it was.
    fn of(dir: &Path, record: Option<&str>) -> std::io::Result<Self> {
        let listed = listed(dir)?;
        let mut hashes = BTreeMap::new();
        for name in listed.keys().filter(|name| verified(name)) {
            let hash = match record {
                Some(record) if name == "run.json" => sha256_hex(record.as_bytes()),
                _ => sha256_hex(&read_counts::read(&dir.join(name))?),
            };
            hashes.insert(name.clone(), hash);
        }
        Ok(Self { listed, hashes })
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
        let before = Files::of(dir, Some(text)).ok();
        if let (Some(proof), Some(files)) = (&*kept, &before)
            && proof.files == *files
        {
            return proof.report(run);
        }
        *kept = None;
        let report = run.reverified(Some(dir));
        let checks: Option<Vec<_>> = report
            .1
            .iter()
            .map(|(step, check)| Some((step.clone(), check.as_ref().ok()?.clone())))
            .collect();
        // Read again: a file that changed meanwhile may not be the one that was verified.
        if let (Some(files), Some(checks)) = (before, checks)
            && Files::of(dir, None).is_ok_and(|after| after == files)
        {
            *kept = Some(Proof { files, checks });
        }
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
        let mut known = lock(&self.receipts);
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
        known.retain(|name, (stamp, _)| listed.get(name) == Some(&Some(*stamp)));
        let mut latest: BTreeMap<String, (u64, Receipt)> = BTreeMap::new();
        let mut failed = None;
        for (name, stamp) in listed {
            if known
                .get(&name)
                .is_some_and(|(_, of)| Some(of.as_str()) != run)
            {
                continue;
            }
            let (filed, receipt) = match read_receipt(&self.receipts_dir.join(&name)) {
                Ok(read) => read,
                Err(error) => {
                    known.remove(&name);
                    failed.get_or_insert(error);
                    continue;
                }
            };
            // One saved again this soon may keep its stamp, so it is read again until then.
            if let Some(stamp) = stamp
                && now.duration_since(stamp.0).is_ok_and(|age| age >= COARSE)
            {
                known.insert(name, (stamp, filed.run.clone()));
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

    /// Does the work the first preview of each of `runs` would wait for, but for what is kept.
    /// What fails is left to the preview, which says why. It blocks.
    pub fn prepare(&self, runs: &[String]) {
        let _ = self.look_up(None);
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
