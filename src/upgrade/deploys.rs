//! The versions an automatic release deployed here (#4743): the one being tried, with the version
//! that ran before it, and those that failed, which aren't installed again.
//!
//! The record is one file beside the profiles, for every agent that runs from this install and for
//! `--upgrade`. A version that doesn't start can't go back by itself, so what started it does:
//! the sign-in service, or without one the process that installed it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{PeerUpdater, Version};
use crate::Profile;
use crate::check_history::now_ms;
use crate::store::{FileLock, write_atomic_private};

/// How many starts in a row must fail before the boss goes back.
pub const STARTS: u32 = 3;
/// How long a version may take to start.
pub const START_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How long a version whose check never comes keeps other agents from being asked to follow it.
const CHECK_LIMIT: Duration = Duration::from_secs(60 * 60);
const POLL: Duration = Duration::from_millis(500);
/// How long [`watch`] waits after it couldn't put a version back, at first and at most.
pub(super) const TRY_AGAIN: Duration = Duration::from_secs(5);
const TRY_AGAIN_MOST: Duration = Duration::from_secs(300);

/// A version that was installed and hasn't passed its check yet.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Trying {
    pub version: Version,
    /// The version that ran before it.
    pub before: Version,
    since_ms: u64,
    /// It started once.
    #[serde(default)]
    pub started: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Start,
    Check,
}

impl Kind {
    pub(crate) fn how(self) -> &'static str {
        match self {
            Self::Start => "didn't start",
            Self::Check => "failed its check",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Failed {
    pub version: Version,
    pub kind: Kind,
    pub why: String,
    pub at_ms: u64,
    /// The issue that is to fix it.
    #[serde(default)]
    pub issue: Option<u64>,
}

impl Failed {
    pub fn what(&self) -> String {
        format!("v{} {}: {}", self.version, self.kind.how(), self.why)
    }

    /// Why it isn't installed.
    pub fn passed_over(&self) -> String {
        format!(
            "v{} isn't installed again on this machine, where an automatic release deployed it \
             and went back: {}. A later version installs normally",
            self.version,
            self.what()
        )
    }

    /// Whether `other` is the same failure, whichever version it was.
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.signature() == other.signature()
    }

    /// The kind of the failure and its reason without the numbers in it, such as versions, ports
    /// and exit codes' process IDs.
    pub(crate) fn signature(&self) -> String {
        let mut words = String::new();
        for c in self.why.chars() {
            match c {
                '0'..='9' if words.ends_with('#') => {}
                '0'..='9' => words.push('#'),
                c => words.push(c),
            }
        }
        crate::evidence::sha256_hex(format!("{:?}: {words}", self.kind).as_bytes())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct Deploys {
    /// By profile.
    trying: BTreeMap<String, Trying>,
    failed: Vec<Failed>,
}

/// The dot keeps it apart from the profiles: none has a name that starts with one.
fn file(root: &Path) -> PathBuf {
    root.join(".deploys.json")
}

fn root(profile: &Profile) -> Result<&Path> {
    let root = profile.dir.parent();
    root.context("the profile's folder has no parent")
}

fn read(root: &Path) -> Result<Deploys> {
    let path = file(root);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Deploys::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))
}

fn update<T>(profile: &Profile, change: impl FnOnce(&mut Deploys) -> T) -> Result<T> {
    let root = root(profile)?;
    let path = file(root);
    let _lock = FileLock::acquire(&path)?;
    let before = read(root)?;
    let mut now = before.clone();
    let result = change(&mut now);
    if now != before {
        write_atomic_private(&path, &serde_json::to_vec_pretty(&now)?)?;
    }
    Ok(result)
}

/// `version` is about to be installed in place of `before`.
pub(crate) fn try_version(profile: &Profile, version: Version, before: Version) -> Result<()> {
    let trying = Trying {
        version,
        before,
        since_ms: now_ms(),
        started: false,
    };
    update(profile, |deploys| {
        deploys.trying.insert(profile.name.clone(), trying);
    })
}

pub fn trying(profile: &Profile) -> Result<Option<Trying>> {
    Ok(read(root(profile)?)?.trying.remove(&profile.name))
}

/// Whether a release deployed `running`, the version that runs, and it hasn't passed its check
/// yet: no other agent is to follow it.
pub(crate) fn unchecked(profile: &Profile, running: Version) -> Result<bool> {
    Ok(trying(profile)?.is_some_and(|trying| trying.version == running))
}

/// [`unchecked`], for the requests a boss makes apart from a release. Nothing checks the version
/// once its owner turned automatic releases off, so one that didn't fail holds these for
/// [`CHECK_LIMIT`] at most.
pub(crate) fn holds_requests(profile: &Profile, running: Version) -> Result<bool> {
    let Some(trying) = trying(profile)?.filter(|trying| trying.version == running) else {
        return Ok(false);
    };
    let waited = now_ms().saturating_sub(trying.since_ms);
    Ok(u128::from(waited) < CHECK_LIMIT.as_millis() || failed(profile, running)?.is_some())
}

/// The agent started as `running`. Another version than the tried one ends that trial.
pub(crate) fn started(profile: &Profile, running: Version) -> Result<()> {
    if trying(profile)?.is_none_or(|t| t.started && t.version == running) {
        return Ok(());
    }
    update(profile, |deploys| {
        if let Some(trying) = deploys.trying.get_mut(&profile.name) {
            trying.started = trying.version == running;
            if !trying.started {
                deploys.trying.remove(&profile.name);
            }
        }
    })
}

/// Records that `version` failed: whether that is new. The first reason stays.
pub(crate) fn fail(profile: &Profile, version: Version, kind: Kind, why: &str) -> Result<bool> {
    let failed = Failed {
        version,
        kind,
        why: crate::redact::redact(&crate::runs::one_line(why)).0,
        at_ms: now_ms(),
        issue: None,
    };
    update(profile, |deploys| {
        let new = deploys.failed.iter().all(|f| f.version != version);
        if new {
            deploys.failed.push(failed);
        }
        new
    })
}

/// The version before the tried one runs again.
pub(crate) fn went_back(profile: &Profile) -> Result<()> {
    if trying(profile)?.is_some() {
        update(profile, |deploys| deploys.trying.remove(&profile.name))?;
    }
    Ok(())
}

/// `version` runs and passed its check: whether it had failed before.
pub(crate) fn confirmed(profile: &Profile, version: Version) -> Result<bool> {
    update(profile, |deploys| {
        deploys.trying.remove(&profile.name);
        let before = deploys.failed.len();
        deploys.failed.retain(|f| f.version != version);
        deploys.failed.len() < before
    })
}

pub(crate) fn failed(profile: &Profile, version: Version) -> Result<Option<Failed>> {
    failed_in(root(profile)?, version)
}

pub(super) fn failed_in(root: &Path, version: Version) -> Result<Option<Failed>> {
    let failed = read(root)?.failed;
    Ok(failed.into_iter().find(|f| f.version == version))
}

/// The issues that were to fix the same failure, of any version.
pub(crate) fn issues_like(profile: &Profile, failed: &Failed) -> Result<Vec<u64>> {
    let known = read(root(profile)?)?.failed;
    let same = known.iter().filter(|f| f.same_as(failed));
    Ok(same.filter_map(|f| f.issue).collect())
}

pub(crate) fn filed(profile: &Profile, version: Version, issue: u64) -> Result<()> {
    update(profile, |deploys| {
        if let Some(failed) = deploys.failed.iter_mut().find(|f| f.version == version) {
            failed.issue = Some(issue);
        }
    })
}

/// Fails, saying why, when `version` failed here before.
pub(crate) fn refuse(profile: &Profile, version: Version) -> Result<()> {
    if let Some(failed) = failed(profile, version)? {
        bail!("{}", failed.passed_over());
    }
    Ok(())
}

/// A start of the agent failed with `why`, after `starts` others in a row. After [`STARTS`] of
/// them, `updater` puts back the version that ran before the tried one: what to log then. None
/// when it should just be started again, as when no release is being tried.
pub async fn start_failed(
    profile: &Profile,
    updater: &dyn PeerUpdater,
    starts: &mut u32,
    why: &str,
) -> Result<Option<String>> {
    let Some(trying) = trying(profile)? else {
        *starts = 0;
        return Ok(None);
    };
    let (version, before) = (trying.version, trying.before);
    // A binary that can't even say its version is the tried one.
    if let Ok(installed) = updater.installed().await
        && installed != format!("proofkin {version}")
    {
        went_back(profile)?;
        return Ok(None);
    }
    *starts += 1;
    if *starts < STARTS && failed(profile, version)?.is_none() {
        return Ok(None);
    }
    fail(profile, version, Kind::Start, why)?;
    updater
        .go_back(version, before)
        .await
        .with_context(|| format!("v{version} didn't start, and going back to v{before} failed"))?;
    went_back(profile)?;
    Ok(Some(format!(
        "v{version} didn't start ({why}), so v{before}, the last version that ran, was installed \
         again."
    )))
}

/// Ends once the version being tried took longer than [`START_LIMIT`] to start; never when none
/// is being tried as this is called.
pub(crate) async fn overdue(profile: &Profile) {
    if waits_for_start(profile) {
        tokio::time::sleep(START_LIMIT).await;
        if waits_for_start(profile) {
            return;
        }
    }
    std::future::pending().await
}

fn waits_for_start(profile: &Profile) -> bool {
    matches!(trying(profile), Ok(Some(trying)) if !trying.started)
}

/// Without the sign-in service, the process that installed a release watches `child`, the agent it
/// started on it, until that has started. If it doesn't, the version before is put back and
/// started: what to tell then. When that can't be put back, as without a network, or no process
/// starts, which counts as a failed start, it says so, waits `delay`, longer each time, and starts
/// the agent again as the service does.
pub(super) async fn watch(
    profile: &Profile,
    updater: &dyn PeerUpdater,
    mut child: Child,
    mut delay: Duration,
    mut start: impl FnMut() -> Result<Child>,
) -> Result<Option<String>> {
    let mut starts = 0;
    let mut wait = async |error: anyhow::Error| {
        eprintln!("{error:#}. Trying again in {} s.", delay.as_secs());
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(TRY_AGAIN_MOST);
    };
    loop {
        let began = Instant::now();
        let why = loop {
            if !waits_for_start(profile) {
                return Ok(None);
            }
            match child.try_wait()? {
                // Its owner stopped it.
                Some(status) if status.success() => return Ok(None),
                Some(status) => break status.to_string(),
                None if began.elapsed() >= START_LIMIT => {
                    child.kill()?;
                    child.wait()?;
                    starts = STARTS;
                    break too_slow();
                }
                None => tokio::time::sleep(POLL).await,
            }
        };
        let mut back = match start_failed(profile, updater, &mut starts, &why).await {
            Ok(back) => back,
            Err(error) => {
                wait(error).await;
                None
            }
        };
        child = loop {
            let error = match start() {
                Ok(child) => break child,
                Err(error) => error,
            };
            let why = format!("{error:#}");
            wait(error).await;
            if back.is_none() {
                match start_failed(profile, updater, &mut starts, &why).await {
                    Ok(said) => back = said,
                    Err(error) => wait(error).await,
                }
            }
        };
        if back.is_some() {
            return Ok(back);
        }
    }
}

pub(crate) fn too_slow() -> String {
    format!("it wasn't up after {} minutes", START_LIMIT.as_secs() / 60)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::upgrade::Installed;

    /// An install whose binary runs `installed`.
    pub(crate) struct Install {
        pub installed: Mutex<String>,
        pub went_back: Mutex<Vec<String>>,
        /// How many times going back fails first.
        pub offline: Mutex<u32>,
    }

    impl Install {
        pub(crate) fn of(version: &str) -> Self {
            Self {
                installed: Mutex::new(format!("proofkin {version}")),
                went_back: Mutex::default(),
                offline: Mutex::default(),
            }
        }
    }

    #[async_trait::async_trait]
    impl PeerUpdater for Install {
        async fn install(&self, _: Version) -> Result<Installed> {
            panic!("only goes back")
        }

        async fn installed(&self) -> Result<String> {
            Ok(self.installed.lock().unwrap().clone())
        }

        async fn go_back(&self, from: Version, to: Version) -> Result<Installed> {
            let left = *self.offline.lock().unwrap();
            if left > 0 {
                *self.offline.lock().unwrap() = left - 1;
                bail!("no network");
            }
            let went = format!("{from} to {to}");
            self.went_back.lock().unwrap().push(went);
            *self.installed.lock().unwrap() = format!("proofkin {to}");
            Ok(Installed {
                restart: Box::new(|| Ok(())),
                note: None,
            })
        }
    }

    pub(crate) fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    fn boss() -> (tempfile::TempDir, Profile) {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        (root, profile)
    }

    #[tokio::test]
    async fn starts_that_fail_go_back_only_while_a_release_is_tried_and_installed() {
        let (_root, profile) = boss();
        let install = Install::of("1.2.4");
        let mut starts = 0;
        for _ in 0..STARTS {
            let back = start_failed(&profile, &install, &mut starts, "exit code: 1");
            assert_eq!(back.await.unwrap(), None, "no release is being tried");
        }
        try_version(&profile, v("1.2.4"), v("1.2.3")).unwrap();
        *install.installed.lock().unwrap() = "proofkin 1.2.3".into();
        let back = start_failed(&profile, &install, &mut starts, "exit code: 1");
        assert_eq!(back.await.unwrap(), None);
        assert_eq!(trying(&profile).unwrap(), None, "it was never installed");

        try_version(&profile, v("1.2.4"), v("1.2.3")).unwrap();
        *install.installed.lock().unwrap() = "proofkin 1.2.4".into();
        for start in 1..=STARTS {
            let back = start_failed(&profile, &install, &mut starts, "exit code: 1");
            assert_eq!(back.await.unwrap().is_some(), start == STARTS);
        }
        assert_eq!(*install.went_back.lock().unwrap(), ["1.2.4 to 1.2.3"]);
        let failed = failed(&profile, v("1.2.4")).unwrap().unwrap();
        assert_eq!(failed.what(), "v1.2.4 didn't start: exit code: 1");
        assert_eq!(trying(&profile).unwrap(), None);
    }

    #[tokio::test]
    async fn without_a_service_the_installing_process_starts_the_version_before_again() {
        let (_root, profile) = boss();
        let install = Install::of("1.2.4");
        try_version(&profile, v("1.2.4"), v("1.2.3")).unwrap();
        let started = Mutex::new(Vec::new());
        let start = || {
            let installed = install.installed.lock().unwrap().clone();
            // Only the version before runs.
            let code = i32::from(installed != "proofkin 1.2.3");
            started.lock().unwrap().push(installed);
            let exits = format!("process.exitCode = {code}");
            let mut node = std::process::Command::new("node");
            Ok(node.args(["-e", &exits]).spawn()?)
        };
        let first = start().unwrap();
        // The first try to go back finds no network.
        *install.offline.lock().unwrap() = 1;
        let watched = watch(&profile, &install, first, Duration::ZERO, start);
        let said = tokio::time::timeout(Duration::from_secs(60), watched).await;
        let said = said.unwrap().unwrap().unwrap();
        assert!(said.contains("v1.2.4 didn't start"), "{said}");
        let (new, old) = ("proofkin 1.2.4", "proofkin 1.2.3");
        assert_eq!(*started.lock().unwrap(), [new, new, new, new, old]);
        assert_eq!(*install.went_back.lock().unwrap(), ["1.2.4 to 1.2.3"]);
        assert!(refuse(&profile, v("1.2.4")).is_err());

        // One that started is left alone.
        *install.installed.lock().unwrap() = new.into();
        try_version(&profile, v("1.2.5"), v("1.2.3")).unwrap();
        super::started(&profile, v("1.2.5")).unwrap();
        let child = start().unwrap();
        let left = watch(&profile, &install, child, Duration::ZERO, || {
            panic!("it started")
        });
        assert_eq!(left.await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_agent_whose_process_cant_be_made_is_tried_again_before_and_after_going_back() {
        for rolled_back in [false, true] {
            let (_root, profile) = boss();
            let install = Install::of("1.2.4");
            try_version(&profile, v("1.2.4"), v("1.2.3")).unwrap();
            let node = |code: &str| {
                let mut node = std::process::Command::new("node");
                node.args(["-e", &format!("process.exitCode = {code}")]);
                node.spawn().unwrap()
            };
            let mut refused = 0;
            let start = || {
                let old = *install.installed.lock().unwrap() == "proofkin 1.2.3";
                if old == rolled_back && refused < 2 {
                    refused += 1;
                    bail!("no more processes");
                }
                Ok(node(if old { "0" } else { "1" }))
            };
            let watched = watch(&profile, &install, node("1"), Duration::ZERO, start);
            let said = tokio::time::timeout(Duration::from_secs(60), watched).await;
            let said = said.unwrap().unwrap().unwrap();
            assert!(said.contains("v1.2.4 didn't start"), "{said}");
            assert_eq!(refused, 2);
            assert_eq!(*install.went_back.lock().unwrap(), ["1.2.4 to 1.2.3"]);
        }
    }
}
