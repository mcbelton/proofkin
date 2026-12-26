//! The boss keeps which run follows each pull request, including after the run stops.
//! A live delegation holds a file lock, so the owner can reach it from another process.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::Opened;
use super::reviews::{Actions, Ask};
use crate::Profile;
use crate::plan::StepState;
use crate::repo_account::{AZURE_HOST, AzureRepo, RepoHost};
use crate::runs::RunRecord;
use crate::store::FileLock;

/// The first release whose workers take grants and whose bosses honor policy declines (#3975).
const REVIEW_PERMISSIONS_SINCE: &str = "0.56.39";

pub(crate) fn supports_review_permissions(version: Option<&str>) -> bool {
    version
        .and_then(|v| v.parse::<crate::upgrade::Version>().ok())
        .zip(REVIEW_PERMISSIONS_SINCE.parse().ok())
        .is_some_and(|(version, since)| version >= since)
}

/// A grant travels with the ask, pinned to the pull request the owner named.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ReviewGrant {
    pub pull: PullRef,
    pub allow: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PullRef {
    pub number: u64,
    pub url: String,
}

impl PullRef {
    pub(crate) fn repository(&self) -> Option<(String, String)> {
        let (url, number) = pull_url(&self.url)?;
        let host = url.host_str()?;
        if number != self.number || url.port().is_some() {
            return None;
        }
        if RepoHost::of_host(host) == RepoHost::AzureRepos {
            let azure = AzureRepo::parse_remote(url.as_str()).ok()?;
            let canonical = azure.pull_request_url(number);
            return canonical
                .eq_ignore_ascii_case(url.as_str())
                .then(|| (AZURE_HOST.to_owned(), azure.slug()));
        }
        let (slug, _) = url.path().strip_prefix('/')?.rsplit_once("/pull/")?;
        crate::github::valid_repo_slug(slug).then(|| (host.to_owned(), slug.to_owned()))
    }

    pub(crate) fn in_repo(&self, host: &str, slug: &str) -> bool {
        self.repository()
            .is_some_and(|(h, s)| h.eq_ignore_ascii_case(host) && s.eq_ignore_ascii_case(slug))
    }
}

impl From<&Opened> for PullRef {
    fn from(opened: &Opened) -> Self {
        Self {
            number: opened.number,
            url: opened.url.clone(),
        }
    }
}

fn pull_url(text: &str) -> Option<(reqwest::Url, u64)> {
    let url = reqwest::Url::parse(text.trim_end_matches('/')).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let mut segments = url.path_segments()?;
    let number: u64 = segments.next_back()?.parse().ok()?;
    (number > 0 && matches!(segments.next_back(), Some("pull" | "pullrequest")))
        .then_some((url, number))
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Receipt {
    run: String,
    step: String,
    task: u64,
    pub pull: PullRef,
    #[serde(default)]
    pub work: Option<PullWork>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    merge_only: bool,
    #[serde(default)]
    actions: Option<Actions>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct PullRepo {
    pub host: String,
    pub slug: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct PullWork {
    pub peer: String,
    pub branch: String,
    pub commit: String,
    /// The step folder's link, as advertised to the boss independently of the PR URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<PullRepo>,
    /// The endpoint ids of `peer` and the agents that followed the pull request before it
    /// (see [`crate::pulls::PullTakeover::workers`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workers: Vec<String>,
}

/// Stopped-run receipts, including ones written before we kept the signed branch and commit.
pub(crate) fn for_run(profile: &Profile, run: &str) -> Result<BTreeMap<String, Receipt>> {
    let entries = match std::fs::read_dir(profile.pull_retries_dir()) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error).context("reading the profile's pull request steps"),
    };
    let mut latest: BTreeMap<String, Receipt> = BTreeMap::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let receipt: Receipt = serde_json::from_slice(&std::fs::read(&path)?)
            .with_context(|| format!("reading pull request step in {}", path.display()))?;
        if receipt.run == run
            && latest
                .get(&receipt.step)
                .is_none_or(|old| old.task < receipt.task)
        {
            latest.insert(receipt.step.clone(), receipt);
        }
    }
    Ok(latest)
}

fn receipt_path(dir: &Path, task: u64) -> PathBuf {
    dir.join(format!("{task}.json"))
}

pub(crate) struct Watching {
    _lock: File,
    request: PathBuf,
    receipt: Receipt,
    in_flight: Option<(Ask, u64)>,
}

impl Watching {
    pub(crate) fn keep(
        dir: &Path,
        run: &str,
        step: &str,
        task: u64,
        pull: &PullRef,
        work: PullWork,
    ) -> Result<Self> {
        Self::save(dir, run, step, task, pull, work, false)
    }

    pub(crate) fn keep_for_merge(
        dir: &Path,
        run: &str,
        step: &str,
        task: u64,
        pull: &PullRef,
        work: PullWork,
    ) -> Result<Self> {
        Self::save(dir, run, step, task, pull, work, true)
    }

    fn save(
        dir: &Path,
        run: &str,
        step: &str,
        task: u64,
        pull: &PullRef,
        work: PullWork,
        merge_only: bool,
    ) -> Result<Self> {
        crate::profile::validate_name(run)?;
        crate::profile::validate_name(step)?;
        let (_, number) =
            pull_url(&pull.url).context("the peer didn't report a pull request URL")?;
        if number != pull.number {
            bail!("the peer reported a different pull request number than its URL");
        }
        let repo = work
            .repo
            .as_ref()
            .context("the folder's agent didn't identify its linked GitHub repository")?;
        if !pull.in_repo(&repo.host, &repo.slug) {
            bail!(
                "the reported pull request isn't in the folder's linked repository ({}/{})",
                repo.host,
                repo.slug
            );
        }
        let receipt = Receipt {
            run: run.to_owned(),
            step: step.to_owned(),
            task,
            pull: pull.clone(),
            work: Some(work),
            merge_only,
            actions: Some(Actions::default()),
        };
        std::fs::create_dir_all(dir)?;
        let path = receipt_path(dir, task);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("live"))?;
        lock.try_lock()?;
        crate::store::write_atomic(&path, &serde_json::to_vec(&receipt)?)?;
        Ok(Self {
            _lock: lock,
            request: path.with_extension("retry"),
            receipt,
            in_flight: None,
        })
    }

    /// Publish only changes in the step's offers. The CLI and the web UI may be
    /// in different processes from the one holding this live step.
    pub(crate) fn observe(&mut self, progress: &crate::protocol::Progress) -> Result<()> {
        self.answered(progress);
        if self.in_flight.is_none() && !progress.log_only && progress.retro.is_none() {
            self.publish(Some(Actions::of(progress)))?;
        }
        Ok(())
    }

    pub(crate) fn answered(&mut self, progress: &crate::protocol::Progress) {
        if !progress.log_only
            && progress.retro.is_none()
            && let Some((_, offer)) = self.in_flight
            && progress.pull_answer == Some(offer)
        {
            self.in_flight = None;
        }
    }

    fn publish(&mut self, actions: Option<Actions>) -> Result<()> {
        if actions == self.receipt.actions {
            return Ok(());
        }
        let path = self.request.with_extension("json");
        let _lock = FileLock::acquire(&path)?;
        let previous = std::mem::replace(&mut self.receipt.actions, actions);
        if let Err(error) = crate::store::write_atomic(&path, &serde_json::to_vec(&self.receipt)?) {
            self.receipt.actions = previous;
            return Err(error);
        }
        Ok(())
    }

    /// Don't accept a second ask on the same offer between dispatch and the
    /// worker's answer. A send only queues the message on the connection, so
    /// repeat numbered asks until the worker acknowledges them, even on reconnect.
    pub(crate) fn send(&mut self, send: impl FnOnce(Ask, Option<u64>) -> bool) -> Result<()> {
        if let Some((ask, offer)) = self.in_flight {
            send(ask, Some(offer));
            return Ok(());
        }
        let (ask, path) = if self.asked() {
            (Ask::Retry, self.request.clone())
        } else if self.ci_asked() {
            (Ask::RunCi, self.request.with_extension("ci"))
        } else {
            return Ok(());
        };
        let bytes = std::fs::read(&path)?;
        let offer = if bytes == b"retry" || bytes == b"ci" {
            None
        } else {
            Some(serde_json::from_slice(&bytes)?)
        };
        // An older worker answers no ask, so its step's offers stay as they are.
        if offer.is_some() {
            self.publish(None)?;
        }
        if send(ask, offer) {
            self.in_flight = offer.map(|id| (ask, id));
            std::fs::remove_file(path)?;
        }
        Ok(())
    }

    /// Stop accepting asks before checking for one queued just as the step ended.
    pub(crate) fn finish(&mut self) -> Result<Option<crate::protocol::Progress>> {
        self.publish(None)?;
        let why = if let Some((ask, _)) = self.in_flight {
            let action = match ask {
                Ask::Retry => "Retry",
                Ask::RunCi => "Run CI again",
            };
            format!("the step ended before confirming {action}")
        } else if self.asked() {
            "Retry didn't run: the step ended before the ask was sent".to_owned()
        } else if self.ci_asked() {
            "Run CI again didn't run: the step ended before the ask was sent".to_owned()
        } else {
            return Ok(None);
        };
        let text = format!("pull request #{}: {why}", self.receipt.pull.number);
        Ok(Some(crate::protocol::Progress {
            notice: Some(text.clone()),
            pull: Some(self.receipt.pull.clone()),
            ..crate::protocol::Progress::new(crate::protocol::Phase::PullRequest, text)
        }))
    }

    fn asked(&self) -> bool {
        self.request.is_file()
    }

    fn clear(&self) {
        if let Err(error) = std::fs::remove_file(&self.request)
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("could not clear the pull request retry: {error}");
        }
    }

    /// Its owner asked the step to start its CI again (#1367; see [`request_ci`]).
    fn ci_asked(&self) -> bool {
        self.request.with_extension("ci").is_file()
    }

    fn clear_ci(&self) {
        if let Err(error) = std::fs::remove_file(self.request.with_extension("ci"))
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("could not clear the ask to run CI again: {error}");
        }
    }

    /// Consume the ask before sending it, so a failed unlink cannot repeat a grant.
    /// Keep it for a disconnected worker, without overwriting a newer ask.
    pub(crate) fn send_reviews(
        &self,
        send: impl FnOnce(Option<ReviewGrant>) -> bool,
    ) -> Result<()> {
        let path = self.request.with_extension("reviews");
        if !path.try_exists()? {
            return Ok(());
        }
        let _lock = FileLock::acquire(&path)?;
        let bytes = std::fs::read(&path)?;
        let grant = if bytes == b"reviews" {
            None
        } else {
            Some(serde_json::from_slice(&bytes)?)
        };
        std::fs::remove_file(&path)?;
        if !send(grant) {
            crate::store::write_atomic(&path, &bytes)?;
        }
        Ok(())
    }

    pub(crate) fn clear_reviews(&self) {
        if let Err(error) = std::fs::remove_file(self.request.with_extension("reviews"))
            && error.kind() != ErrorKind::NotFound
        {
            eprintln!("could not clear the ask to address review comments: {error}");
        }
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.clear();
        self.clear_ci();
        self.clear_reviews();
    }
}

pub enum Requested {
    Live(PullRef),
    Stopped { run: String, pull: PullRef },
}

#[derive(Debug)]
pub(crate) struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn queue(profile: &Profile, receipt: &Receipt, ask: Ask) -> Result<()> {
    let path = receipt_path(&profile.pull_retries_dir(), receipt.task);
    let _lock = FileLock::acquire(&path)?;
    let current: Receipt = serde_json::from_slice(&std::fs::read(&path)?)?;
    if current.pull != receipt.pull || current.merge_only || !live(&path)? {
        bail!(Refused(
            "the pull request step changed; check its card again".into()
        ));
    }
    let Some(actions) = current.actions else {
        bail!(Refused(
            "the step hasn't answered the previous request yet".into()
        ));
    };
    if !actions.allows(ask) {
        bail!(Refused(actions.reason(ask)));
    }
    if path.with_extension("retry").try_exists()? || path.with_extension("ci").try_exists()? {
        bail!(Refused("the step already has a request pending".into()));
    }
    let action = match ask {
        Ask::Retry => "retry",
        Ask::RunCi => "ci",
    };
    let request = actions
        .offer
        .map_or_else(|| action.to_owned(), |id| id.to_string());
    crate::store::write_atomic(&path.with_extension(action), request.as_bytes())
}

/// Send a live step a retry, or find the stopped run to resume. Pull request numbers
/// are unique only within a repository; a URL also works and resolves any ambiguity.
pub fn request(profile: &Profile, pr: &str) -> Result<Requested> {
    let (live, receipt) = latest(profile, pr)?;
    let number = receipt.pull.number;
    if live {
        if receipt.merge_only {
            bail!(Refused(format!(
                "the boss is watching pull request #{number} for merging only; stop the run and resume it on a peer to do maintenance"
            )));
        }
        queue(profile, &receipt, Ask::Retry)?;
        return Ok(Requested::Live(receipt.pull));
    }
    let run = RunRecord::load(&profile.runs_dir(), &receipt.run).with_context(|| {
        format!(
            "the pull request step is not running and run {} is not saved",
            receipt.run
        )
    })?;
    if !run.steps.iter().any(|record| {
        record.step.id == receipt.step
            && record.step.pr
            && !matches!(record.state, StepState::Done { .. })
    }) {
        bail!(
            "the pull request step of run {} already finished",
            receipt.run
        );
    }
    Ok(Requested::Stopped {
        run: receipt.run,
        pull: receipt.pull,
    })
}

/// Asks the live step following pull request `pr` (a number or its URL, as [`request`]
/// takes) to start its CI again now, with an empty commit of its head's tree (#1367). The
/// step does so only while its CI didn't start on its head.
pub fn request_ci(profile: &Profile, pr: &str) -> Result<PullRef> {
    let (live, receipt) = latest(profile, pr)?;
    let number = receipt.pull.number;
    if !live {
        bail!("the pull request step for #{number} isn't running: resume its run first");
    }
    if receipt.merge_only {
        bail!(Refused(format!(
            "the boss is watching pull request #{number} for merging only: no peer holds its branch to start CI again"
        )));
    }
    queue(profile, &receipt, Ask::RunCi)?;
    Ok(receipt.pull)
}

/// Asks the live step following pull request `pr` (a number or its URL, as [`request`]
/// takes) to run a review round now on every open review thread its rounds act on, the
/// ones it declined included, as when its automatic handling stopped (#1388).
pub fn request_address_reviews(profile: &Profile, pr: &str) -> Result<PullRef> {
    request_reviews_with(profile, pr, &[], &[])
}

/// Only the authenticated owner may supply `allow`. Check every path before changing
/// the pending request, including when the worker is on another machine.
pub(crate) fn request_reviews_with(
    profile: &Profile,
    pr: &str,
    allow: &[String],
    peers: &[crate::agent::PeerInfo],
) -> Result<PullRef> {
    let mut files = BTreeSet::new();
    for path in allow {
        let named = crate::llm::policy::round_grant_path(path).map_err(anyhow::Error::msg)?;
        files.insert(named);
    }
    let (live, receipt) = latest(profile, pr)?;
    let number = receipt.pull.number;
    if !live {
        bail!("the pull request step for #{number} isn't running: resume its run first");
    }
    if receipt.merge_only {
        bail!(
            "the boss is watching pull request #{number} for merging only: no peer holds its branch to address its review comments"
        );
    }
    let path = receipt_path(&profile.pull_retries_dir(), receipt.task).with_extension("reviews");
    let bytes = if allow.is_empty() {
        b"reviews".to_vec()
    } else {
        let work = receipt.work.context("no worker for this pull request")?;
        let version = peers
            .iter()
            .find(|peer| peer.name == work.peer)
            .and_then(|peer| peer.version.as_deref());
        if !supports_review_permissions(version) {
            bail!(
                "connect {} at v{REVIEW_PERMISSIONS_SINCE} or later to grant files to a review round",
                work.peer
            );
        }
        serde_json::to_vec(&ReviewGrant {
            pull: receipt.pull.clone(),
            allow: files.into_iter().collect(),
        })?
    };
    let _lock = FileLock::acquire(&path)?;
    crate::store::write_atomic(&path, &bytes)?;
    Ok(receipt.pull)
}

/// Whether a pull request step of this boss's plans opened or followed the pull request at
/// `url` (its HTTPS address, its owner and name in any case): the boss keeps which run follows
/// each, even once the run stopped (see [`Watching`]).
pub fn kept(profile: &Profile, url: &str) -> Result<bool> {
    let Some((wanted, number)) = pull_url(url) else {
        return Ok(false);
    };
    let dir = profile.pull_retries_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).context("reading the profile's pull request steps"),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let receipt: Receipt = serde_json::from_slice(&std::fs::read(&path)?)
            .with_context(|| format!("reading pull request step in {}", path.display()))?;
        if receipt.pull.number == number
            && pull_url(&receipt.pull.url)
                .is_some_and(|(saved, _)| saved.as_str().eq_ignore_ascii_case(wanted.as_str()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The latest step kept for pull request `pr`, and whether it is live.
fn latest(profile: &Profile, pr: &str) -> Result<(bool, Receipt)> {
    let pr = pr.trim();
    let (url, number) = if let Some((url, number)) = pull_url(pr) {
        (Some(url), number)
    } else {
        let number = pr
            .trim_start_matches('#')
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0);
        (
            None,
            number.context("give a pull request number or its HTTPS URL")?,
        )
    };
    let missing = || {
        anyhow::anyhow!(
            "no pull request step for {pr} in profile '{}'",
            profile.name
        )
    };
    let dir = profile.pull_retries_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(missing()),
        Err(error) => return Err(error).context("reading the profile's pull request steps"),
    };
    let mut matches = Vec::new();
    let mut urls = BTreeSet::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let receipt: Receipt = serde_json::from_slice(&std::fs::read(&path)?)
            .with_context(|| format!("reading pull request step in {}", path.display()))?;
        if receipt.pull.number != number {
            continue;
        }
        let Some((saved, _)) = pull_url(&receipt.pull.url) else {
            continue;
        };
        if url.as_ref().is_some_and(|url| url != &saved) {
            continue;
        }
        urls.insert(saved.to_string());
        matches.push((live(&path)?, receipt));
    }
    if urls.len() > 1 {
        let urls: Vec<_> = urls.into_iter().collect();
        bail!(
            "pull request #{number} is in more than one repository; give its URL: {}",
            urls.join(", ")
        );
    }
    matches
        .into_iter()
        .max_by_key(|(live, receipt)| (*live, receipt.task))
        .ok_or_else(missing)
}

fn live(path: &Path) -> Result<bool> {
    let lock = OpenOptions::new()
        .write(true)
        .open(path.with_extension("live"))?;
    match lock.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error).context("checking the live step"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Ci, Phase, Progress};

    #[test]
    fn a_live_step_on_an_older_worker_takes_a_retry_whatever_its_ci_says() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let pull = PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let work = PullWork {
            peer: "worker".into(),
            branch: "feature".into(),
            commit: "a".repeat(40),
            repo: Some(PullRepo {
                host: "github.com".into(),
                slug: "acme/app".into(),
            }),
            workers: Vec::new(),
        };
        let dir = profile.pull_retries_dir();
        let mut watch = Watching::keep(&dir, "run", "ship", 7, &pull, work).unwrap();
        assert!(request(&profile, "7").is_err(), "nothing reported yet");

        let older = Progress {
            pull: Some(pull),
            ci: Some(Ci::Passing),
            ..Progress::new(Phase::PullRequest, "waiting for a person")
        };
        watch.observe(&older).unwrap();
        // The worker confirms no ask, and may report nothing new between them.
        for _ in 0..2 {
            assert!(matches!(request(&profile, "7"), Ok(Requested::Live(_))));
            let mut sent = None;
            watch
                .send(|ask, offer| {
                    sent = Some((ask, offer));
                    true
                })
                .unwrap();
            assert_eq!(sent, Some((Ask::Retry, None)));
        }
        assert!(request_ci(&profile, "7").is_err());

        let current = Progress {
            pull_answer: Some(0),
            ..older
        };
        watch.observe(&current).unwrap();
        let Err(refused) = request(&profile, "7") else {
            panic!("a current worker says what a Retry would do");
        };
        assert_eq!(
            refused.to_string(),
            "Retry does nothing here: CI passed on this head"
        );
    }
}
