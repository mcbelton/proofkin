//! The boss keeps which run follows each pull request, including after the run stops.
//! A live delegation holds a file lock, so the owner can reach it from another process.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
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
    at_least(version, REVIEW_PERMISSIONS_SINCE)
}

/// The first release whose rounds take a bot's review thread a writer replied in (#4455).
const BOT_THREADS_SINCE: &str = "0.56.44";

fn at_least(version: Option<&str>, since: &str) -> bool {
    version
        .and_then(|v| v.parse::<crate::upgrade::Version>().ok())
        .zip(since.parse().ok())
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
    /// The pull request whose page `link` is, or a page within it such as its files, by the
    /// address its host gives it.
    pub(crate) fn parse(link: &str) -> Option<Self> {
        let mut url = reqwest::Url::parse(link.trim()).ok()?;
        url.set_query(None);
        url.set_fragment(None);
        let mut parts: Vec<&str> = url.path().split('/').collect();
        let at = (parts.iter()).rposition(|part| matches!(*part, "pull" | "pullrequest"))?;
        parts.truncate(at + 2);
        let path = parts.join("/");
        url.set_path(&path);
        let (url, number) = pull_url(url.as_str())?;
        let url = if RepoHost::of_host(url.host_str()?) == RepoHost::AzureRepos {
            let azure = AzureRepo::parse_remote(url.as_str()).ok()?;
            azure.pull_request_url(number)
        } else {
            url.into()
        };
        let pull = Self { number, url };
        pull.repository().is_some().then_some(pull)
    }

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
        let bytes = crate::read_counts::read(&path)?;
        crate::read_counts::count(|c| c.receipts += 1);
        let receipt: Receipt = serde_json::from_slice(&bytes)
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
    kept: Option<Box<dyn Fn() -> bool + Send + Sync>>,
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
        std::fs::create_dir_all(dir)?;
        let path = receipt_path(dir, task);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("live"))?;
        lock.try_lock()?;
        // An accepted ask the step hadn't answered when this agent stopped: it goes again.
        let in_flight = [(Ask::Retry, "retry"), (Ask::RunCi, "ci")]
            .into_iter()
            .filter(|_| !merge_only)
            .find_map(|(ask, kind)| {
                let offer = asked_offer(&path.with_extension(kind)).ok()??;
                Some((ask, offer))
            });
        let receipt = Receipt {
            run: run.to_owned(),
            step: step.to_owned(),
            task,
            pull: pull.clone(),
            work: Some(work),
            merge_only,
            actions: in_flight.is_none().then(Actions::default),
        };
        crate::store::write_atomic(&path, &serde_json::to_vec(&receipt)?)?;
        Ok(Self {
            _lock: lock,
            request: path.with_extension("retry"),
            receipt,
            in_flight,
            kept: None,
        })
    }

    /// Dropped while `kept` says the step goes on without this agent, it leaves an ask the
    /// step hasn't answered for the agent that takes the step up again.
    pub(crate) fn keep_asks_if(&mut self, kept: impl Fn() -> bool + Send + Sync + 'static) {
        self.kept = Some(Box::new(kept));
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
            && let Some((ask, offer)) = self.in_flight
            && progress.pull_answer == Some(offer)
        {
            self.in_flight = None;
            match ask {
                Ask::Retry => self.clear(),
                Ask::RunCi => self.clear_ci(),
            }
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
    /// repeat numbered asks until the worker acknowledges them, even on reconnect. Their
    /// files stay until then, for an agent that restarts meanwhile.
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
        let offer = asked_offer(&path)?;
        // An older worker answers no ask, so its step's offers stay as they are.
        if offer.is_some() {
            self.publish(None)?;
        }
        if send(ask, offer) {
            self.in_flight = offer.map(|id| (ask, id));
            if offer.is_none() {
                std::fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    /// Stop accepting asks before checking for one queued just as the step ended.
    pub(crate) fn finish(&mut self) -> Result<Option<crate::protocol::Progress>> {
        self.kept = None;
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
        if !self.kept.as_ref().is_some_and(|kept| kept()) {
            self.clear();
            self.clear_ci();
        }
        self.clear_reviews();
    }
}

/// The offer the ask kept at `path` was accepted for: none on a step whose older worker
/// numbers no offers.
fn asked_offer(path: &Path) -> Result<Option<u64>> {
    let bytes = std::fs::read(path)?;
    if bytes == b"retry" || bytes == b"ci" {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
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
    let (receipt, bytes) = review_ask(profile, pr, allow, peers)?;
    let path = receipt_path(&profile.pull_retries_dir(), receipt.task).with_extension("reviews");
    let _lock = FileLock::acquire(&path)?;
    crate::store::write_atomic(&path, &bytes)?;
    Ok(receipt.pull)
}

/// The live step [`request_reviews_with`] asks, and the ask it writes for it.
fn review_ask(
    profile: &Profile,
    pr: &str,
    allow: &[String],
    peers: &[crate::agent::PeerInfo],
) -> Result<(Receipt, Vec<u8>)> {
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
    let bytes = if allow.is_empty() {
        b"reviews".to_vec()
    } else {
        let work = receipt
            .work
            .as_ref()
            .context("no worker for this pull request")?;
        if !supports_review_permissions(version_of(peers, &work.peer)) {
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
    Ok((receipt, bytes))
}

fn version_of<'a>(peers: &'a [crate::agent::PeerInfo], name: &str) -> Option<&'a str> {
    let peer = peers.iter().find(|peer| peer.name == name)?;
    peer.version.as_deref()
}

/// What the owner replies in a bot's review thread as they ask for a round (#4455).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewReply {
    thread: String,
    note: String,
}

/// Reply and address (#4455): posts the owner's note in a review thread a bot opened, as their
/// own words, which hands the thread to the rounds, then asks for a round as
/// [`request_reviews_with`] does. Everything that would refuse the ask is checked before the
/// note is posted. A note still waiting for a round's answer, or posted by a request whose ask
/// then failed, isn't posted again, so a request made again after a failed ask, or twice at
/// once, only asks for the round.
pub(crate) async fn reply_and_address(
    profile: &Profile,
    agent: &crate::agent::Agent,
    pr: &str,
    reply: ReviewReply,
    allow: &[String],
    owner: &str,
) -> Result<PullRef> {
    let note = super::reviews::owner_note(&reply.note)?;
    let (receipt, _) = review_ask(profile, pr, allow, &agent.peers())?;
    let pull = &receipt.pull;
    let work = receipt.work.context("no worker for this pull request")?;
    let repo = work.repo.context("no linked repository for this step")?;
    ensure!(
        pull.in_repo(&repo.host, &repo.slug),
        "the pull request isn't in the folder's linked repository"
    );
    let current = || agent.review_decisions(receipt.task, pull);
    let decisions = current().context(
        "the step hasn't said yet that it follows the pull request; try again in a moment",
    )?;
    // A second click waits here for the first, then finds its note posted.
    let pauses = decisions.lock().await;
    let slug = &repo.slug;
    let creds = super::merge_host(profile, &repo.host, slug).await?;
    let open = creds.review_pull(slug, pull.number, &work.branch).await?;
    creds.may_resolve(slug).await?;
    let threads = creds.decline_threads(slug, &open).await?;
    let thread = threads.bot_thread(&reply.thread, &note)?;
    ensure!(
        !thread.needs_adoption
            || at_least(version_of(&agent.peers(), &work.peer), BOT_THREADS_SINCE),
        "connect {} at v{BOT_THREADS_SINCE} or later: before that, its review rounds take no \
         bot's review thread",
        work.peer
    );
    let mut replied = crate::plan::HandledReviews {
        step: receipt.step.clone(),
        pull: pull.url.clone(),
        head: open.head.clone(),
        by: owner.to_owned(),
        threads: vec![reply.thread.clone()],
        note: Some(note.clone()),
        unasked: true,
    };
    let post = !thread.noted && !pauses.reply_unasked(&replied);
    if post {
        let fresh = profile.reload()?;
        creds.confirm_account(&fresh, slug)?;
        ensure!(
            fresh.github_com_user() == profile.github_com_user(),
            "the plan owner's account changed"
        );
        ensure!(
            current().is_some_and(|now| Arc::ptr_eq(&now, &decisions)),
            "the step no longer follows the pull request; check its card again"
        );
        creds
            .reply_as_owner(&reply.thread, &note)
            .await
            .context("couldn't post your note in the review thread, so no round was asked for")?;
    }
    pauses.record_replied(replied.clone(), post);
    let asked = request_reviews_with(profile, &pull.url, allow, &agent.peers()).context(
        "your note is in the review thread, but asking for the round failed; try again, and the \
         note won't be posted twice",
    )?;
    replied.unasked = false;
    pauses.record_replied(replied, false);
    Ok(asked)
}

/// A review thread the owner marks handled, with the latest comment they saw on it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SeenThread {
    id: String,
    comment: String,
}

pub(crate) struct ReviewWait {
    pub head: String,
    pub threads: Arc<[String]>,
    pub decisions: Arc<tokio::sync::Mutex<crate::plan::RunPauses>>,
}

const NEWER_COMMENT: &str = "a review thread has a newer comment than the one you saw; read it on \
                             the pull request, then use Mark handled again from the step's \
                             updated card";

/// Whether `comments`, a review thread's comment IDs in order, go past the one the owner saw,
/// `seen`, other than with the boss's own `reply`.
fn moved_past(comments: &[String], seen: &str, reply: Option<&str>) -> bool {
    comments.iter().rposition(|id| id == seen).is_none_or(|at| {
        comments[at + 1..]
            .iter()
            .any(|id| Some(id.as_str()) != reply)
    })
}

/// Mark handled (#3976) is the boss's reply, not a request to run another round.
/// The live receipt binds the worker's progress to the delegated folder and branch.
pub(crate) async fn mark_handled(
    profile: &Profile,
    agent: &crate::agent::Agent,
    pr: &str,
    requested: Vec<SeenThread>,
    note: Option<String>,
    owner: &str,
) -> Result<usize> {
    let (live, receipt) = latest(profile, pr)?;
    ensure!(live && !receipt.merge_only, "no live review step for {pr}");
    let pull = &receipt.pull;
    let work = receipt.work.context("no worker for this pull request")?;
    let repo = work.repo.context("no linked repository for this step")?;
    ensure!(
        pull.in_repo(&repo.host, &repo.slug),
        "the pull request isn't in the folder's linked repository"
    );
    let current = || agent.review_wait(receipt.task, pull);
    let wait = current().context("this step has no review threads waiting for you")?;
    let pauses = wait
        .decisions
        .try_lock()
        .context("already marking review threads handled for this step")?;
    ensure!(
        !requested.is_empty(),
        "name the review threads to mark handled"
    );
    let seen: BTreeMap<_, _> = requested.into_iter().map(|t| (t.id, t.comment)).collect();
    let threads: Vec<_> = wait
        .threads
        .iter()
        .filter(|id| seen.contains_key(*id))
        .cloned()
        .collect();
    ensure!(
        threads.len() == seen.len(),
        "only the review threads listed by this step can be marked handled"
    );
    let slug = &repo.slug;
    let creds = super::merge_host(profile, &repo.host, slug).await?;
    let revision = || creds.review_pull(slug, pull.number, &work.branch);
    let initial = revision().await?;
    ensure!(initial.head == wait.head, "the pull request's head changed");
    creds.may_resolve(slug).await?;
    let snapshot = creds.decline_threads(slug, &initial).await?;
    let open = snapshot.open_comments();
    for id in &threads {
        let latest = open.get(id.as_str()).context(
            "a listed thread is no longer open on this pull request; check the step again",
        )?;
        ensure!(*latest == Some(seen[id].as_str()), NEWER_COMMENT);
    }
    ensure!(
        initial.same_revision(&revision().await?),
        "the pull request changed while checking its threads"
    );
    let note = note
        .map(|note| crate::redact::redact(note.trim()).0)
        .filter(|note| !note.is_empty());
    let body = super::reviews::handled_reply(owner, note.as_deref());
    for (index, thread) in threads.iter().enumerate() {
        let failed = || format!("couldn't mark thread {thread} handled after {index} completed");
        // A comment from before the resolving reply never reopens the thread, so look right
        // before the reply, and again before resolving.
        let still_seen = async |reply: Option<&str>| -> Result<()> {
            let comments = creds.thread_comments(thread).await.with_context(failed)?;
            ensure!(
                !moved_past(&comments, &seen[thread], reply),
                "{NEWER_COMMENT}; {index} completed before it"
            );
            Ok(())
        };
        still_seen(None).await?;
        let fresh = profile.reload()?;
        creds.confirm_account(&fresh, slug)?;
        ensure!(
            fresh.github_com_user() == profile.github_com_user(),
            "the plan owner's account changed"
        );
        ensure!(
            current().is_some_and(|now| {
                Arc::ptr_eq(&now.decisions, &wait.decisions)
                    && now.head == wait.head
                    && now.threads.contains(thread)
            }),
            "the review wait changed after marking {index} threads handled; check the step again"
        );
        if index == 0 {
            // Save the decision before the host can resolve the last thread and end the run.
            pauses.record_handled(crate::plan::HandledReviews {
                step: receipt.step.clone(),
                pull: pull.url.clone(),
                head: wait.head.clone(),
                by: owner.to_owned(),
                threads: threads.clone(),
                note: note.clone(),
                unasked: false,
            });
        }
        let reply = creds
            .reply_resolving(thread, &body)
            .await
            .with_context(failed)?;
        still_seen(Some(&reply)).await?;
        creds.resolve_thread(thread).await.with_context(failed)?;
    }
    Ok(threads.len())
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
    fn a_pull_requests_link_is_read_from_any_of_its_pages_and_nothing_else_is() {
        let github = "https://github.com/acme/app/pull/7";
        for (link, url) in [
            (github, github),
            (" https://github.com/acme/app/pull/7/ ", github),
            (
                "https://github.com/acme/app/pull/7/files?w=1#diff-a",
                github,
            ),
            (
                "https://github.com/acme/pull/pull/7",
                "https://github.com/acme/pull/pull/7",
            ),
            (
                "https://dev.azure.com/contoso/Shop/_git/web/pullrequest/7?_a=files",
                "https://dev.azure.com/contoso/Shop/_git/web/pullrequest/7",
            ),
            (
                "https://contoso.visualstudio.com/Shop/_git/web/pullrequest/7",
                "https://dev.azure.com/contoso/Shop/_git/web/pullrequest/7",
            ),
        ] {
            let pull = PullRef::parse(link).unwrap_or_else(|| panic!("{link}"));
            assert_eq!((pull.number, pull.url.as_str()), (7, url), "{link}");
        }
        for link in [
            "",
            "#7",
            "acme/app#7",
            "http://github.com/acme/app/pull/7",
            "https://github.com/acme/app/pull/0",
            "https://github.com/acme/app/pull/new",
            "https://github.com/acme/app/issues/7",
            "https://github.com/acme/pull/7",
            "https://user@github.com/acme/app/pull/7",
            "https://github.com:8443/acme/app/pull/7",
        ] {
            assert_eq!(PullRef::parse(link), None, "{link}");
        }
    }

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

    #[test]
    fn an_unanswered_ask_goes_again_after_its_agent_restarts() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let dir = profile.pull_retries_dir();
        let pull = PullRef {
            number: 7,
            url: "https://github.com/acme/app/pull/7".into(),
        };
        let keep = || {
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
            Watching::keep(&dir, "run", "ship", 7, &pull, work).unwrap()
        };
        let offers = |answered| Progress {
            pull: Some(pull.clone()),
            pull_offer: Some(3),
            retry: true,
            pull_answer: Some(answered),
            ..Progress::new(Phase::PullRequest, "waiting for a person")
        };
        let sent = |watch: &mut Watching| {
            let mut sent = None;
            watch
                .send(|ask, offer| {
                    sent = Some((ask, offer));
                    true
                })
                .unwrap();
            sent
        };

        let mut watch = keep();
        watch.observe(&offers(0)).unwrap();
        request(&profile, "7").unwrap();
        assert_eq!(sent(&mut watch), Some((Ask::Retry, Some(3))));
        watch.keep_asks_if(|| true);
        drop(watch);

        let mut watch = keep();
        watch.observe(&offers(0)).unwrap();
        assert!(request(&profile, "7").is_err(), "one ask at a time");
        assert_eq!(sent(&mut watch), Some((Ask::Retry, Some(3))));
        watch.observe(&offers(3)).unwrap();
        assert_eq!(sent(&mut watch), None);
        request(&profile, "7").unwrap();

        // Its step isn't left running: the ask goes with it.
        drop(watch);
        assert_eq!(sent(&mut keep()), None);
    }
}
