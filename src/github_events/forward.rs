//! A repository's forward: `gh webhook forward` with the repository's account, for the events
//! every part of the agent needs ([`EVENTS`]), which prints each delivery while it runs. Each
//! delivery is published as a [`GithubEvent`] and let go.
//!
//! It starts with the repository's first hold that can run it ([`super::Hub::hold_with`]) and
//! stops, with what it ran, once no hold is left (see [`super::tree`]). It renews every
//! [`Timing::renew`] (24 hours), once the forward it replaces ended, as GitHub lets a
//! repository have only one; one that ends connects again a minute later, then five, and a day
//! later once it didn't connect [`MAX_TRIES`] times in a row. Each connect raises the
//! repository's reconnect counter, so its parts read again. Until then, the repository looks,
//! and says why: gh has no webhook extension (checked before each connect, with
//! [`has_extension`], and again every [`Timing::retry_later`] until it has it, never a day
//! later), the account may not manage its webhooks, or gh's last words.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::tree::Tree;
use super::{GithubEvent, HOST, Hub, Inner, Why};
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore, RepoAccounts};

/// The events a forward asks for: those every part of the agent subscribes to.
pub const EVENTS: &[&str] = &[
    "check_suite",
    "check_run",
    "workflow_run",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "pull_request_review_thread",
    "issue_comment",
    "issues",
    "repository_ruleset",
    "branch_protection_rule",
    "merge_group",
    "push",
];
/// The connects in a row that end soon before a forward waits a day.
pub const MAX_TRIES: u32 = 3;
/// gh's webhook extension, as `gh extension list` names it.
pub const EXTENSION: &str = "cli/gh-webhook";
/// How long a call of gh about its extensions may take.
const GH_WAIT: Duration = Duration::from_secs(120);
/// The most of one delivery read, in bytes: a bigger one is skipped.
const MAX_EVENT_BYTES: usize = 1 << 20;
/// The most of gh's last words kept, in characters.
const MAX_DETAIL_CHARS: usize = 300;
/// What gh says when it has no webhook extension.
const NO_EXTENSION: &str = "unknown command \"webhook\"";

/// How a forward paces itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How long a connection lasts before it is renewed.
    pub renew: Duration,
    /// How long it waits to connect again after a connection that lasted, or a first failure.
    pub retry_soon: Duration,
    /// How long it waits after the second failure in a row.
    pub retry_later: Duration,
    /// How long a connection lasts before its end counts as a drop, not a failed connect.
    pub lasted: Duration,
    /// How long it waits once it failed [`MAX_TRIES`] times in a row.
    pub off: Duration,
    /// How long a renewal waits for the forward it replaces to end, once killed.
    pub end_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            renew: Duration::from_secs(24 * 60 * 60),
            retry_soon: Duration::from_secs(60),
            retry_later: Duration::from_secs(5 * 60),
            lasted: Duration::from_secs(10 * 60),
            off: Duration::from_secs(24 * 60 * 60),
            end_wait: Duration::from_secs(10),
        }
    }
}

/// A started forward: what it prints, and its processes, which end when dropped.
pub struct Running {
    pub stdout: Box<dyn AsyncRead + Send + Unpin>,
    pub stderr: Box<dyn AsyncRead + Send + Unpin>,
    pub process: Box<dyn Send>,
}

/// What runs a repository's forward.
#[async_trait]
pub trait Runner: Send + Sync {
    /// Whether gh has its webhook extension; none when that isn't known, so it is tried.
    async fn has_extension(&self) -> Option<bool>;

    /// `gh webhook forward` for repository `slug` (`owner/name` on github.com) and the events
    /// `events` (comma-separated); or why it didn't start.
    async fn forward(&self, slug: &str, events: &str) -> Result<Running, String>;
}

/// Runs forwards through gh, each with its repository's account as `profile_dir` connected it,
/// its token from gh or `store`.
pub struct Accounts {
    profile_dir: PathBuf,
    gh: Cli,
    store: Arc<dyn CredentialStore>,
}

impl Accounts {
    pub fn new(profile_dir: impl Into<PathBuf>, gh: Cli, store: Arc<dyn CredentialStore>) -> Self {
        Self {
            profile_dir: profile_dir.into(),
            gh,
            store,
        }
    }
}

#[async_trait]
impl Runner for Accounts {
    async fn has_extension(&self) -> Option<bool> {
        has_extension(&self.gh).await
    }

    async fn forward(&self, slug: &str, events: &str) -> Result<Running, String> {
        let accounts = RepoAccounts::load(&self.profile_dir).map_err(|e| format!("{e:#}"))?;
        let connected = accounts
            .accounts
            .iter()
            .find(|c| {
                c.repo.host.eq_ignore_ascii_case(HOST) && c.repo.slug.eq_ignore_ascii_case(slug)
            })
            .ok_or_else(|| format!("{HOST}/{slug} isn't connected, so no account listens to it"))?;
        let token = crate::repo_account::token(
            &connected.repo,
            &connected.account,
            self.store.as_ref(),
            &self.gh,
        )
        .await
        .map_err(|e| format!("{e:#}"))?;
        spawn(&self.gh, &connected.repo.slug, events, &token)
    }
}

/// Runs forwards through gh, each with the GitHub account `profile` reaches its repository
/// with, as a plan's pull request step and the boss's merges do
/// ([`crate::repo_account::github_for`]): the one it was connected to, else the profile's own.
/// The agent's parts that hold a repository without a runner of their own run its forward so
/// (see [`super::Hub::run_with`]).
pub struct Reached {
    profile: Profile,
    gh: Cli,
}

impl Reached {
    pub fn new(profile: Profile, gh: Cli) -> Self {
        Self { profile, gh }
    }
}

#[async_trait]
impl Runner for Reached {
    async fn has_extension(&self) -> Option<bool> {
        has_extension(&self.gh).await
    }

    async fn forward(&self, slug: &str, events: &str) -> Result<Running, String> {
        let profile = self.profile.reload().map_err(|e| format!("{e:#}"))?;
        let creds = crate::repo_account::github_for(&profile, HOST, slug, &self.gh)
            .await
            .map_err(|e| format!("{e:#}"))?;
        spawn(&self.gh, slug, events, &creds.token)
    }
}

/// Starts `gh webhook forward` for repository `slug` on github.com and `events`
/// (comma-separated), with `token`.
fn spawn(gh: &Cli, slug: &str, events: &str, token: &str) -> Result<Running, String> {
    let repo = format!("--repo={slug}");
    let events = format!("--events={events}");
    let mut cmd = gh.command(&["webhook", "forward", &repo, &events]);
    cmd.envs([
        ("GH_TOKEN", token),
        ("GH_ENTERPRISE_TOKEN", token),
        ("GH_HOST", HOST),
    ]);
    let mut tree = Tree::spawn(&mut cmd).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            "gh isn't installed, so gh webhook forward can't run".to_owned()
        }
        _ => format!("gh webhook forward didn't start: {e}"),
    })?;
    let child = tree.child();
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err("gh webhook forward started without its output".to_owned());
    };
    Ok(Running {
        stdout: Box::new(stdout),
        stderr: Box::new(stderr),
        process: Box::new(tree),
    })
}

/// Whether `gh` has its webhook extension, as `gh extension list` lists it; none when gh
/// couldn't say, such as when it isn't installed.
pub async fn has_extension(gh: &Cli) -> Option<bool> {
    let output = tokio::time::timeout(GH_WAIT, gh.command(&["extension", "list"]).output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let listed = String::from_utf8_lossy(&output.stdout);
    Some(listed.lines().any(|line| {
        let line = line.trim();
        line.contains(EXTENSION) || line.starts_with("gh webhook")
    }))
}

/// Installs gh's webhook extension (`gh extension install cli/gh-webhook`, which `proofkin
/// doctor` and Settings tell a person to run); then every forward of this process that waits
/// tries again now.
pub async fn install_extension(gh: &Cli) -> Result<()> {
    let output = tokio::time::timeout(
        GH_WAIT,
        gh.command(&["extension", "install", EXTENSION]).output(),
    )
    .await
    .map_err(|_| anyhow::anyhow!("gh extension install {EXTENSION} took too long"))??;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = crate::redact::redact(said.trim()).0;
        bail!(
            "gh extension install {EXTENSION} failed: {}",
            cut(&crate::runs::one_line(&said))
        );
    }
    super::hub().retry();
    Ok(())
}

/// A repository's running forward: it stops, with its processes, when dropped.
pub(super) struct Forward {
    /// Its task, until it is stopped.
    task: Option<JoinHandle<()>>,
    poke: Arc<Notify>,
}

impl Forward {
    /// Has it try to connect now if it waits, as if it hadn't failed yet.
    pub(super) fn poke(&self) {
        self.poke.notify_one();
    }

    /// Stops it, with its processes; its task, which ends once they were killed.
    pub(super) fn stop(mut self) -> Option<JoinHandle<()>> {
        let task = self.task.take()?;
        task.abort();
        Some(task)
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// Starts the forward of `repo` (`github.com/owner/name`) with `runner`, paced by `timing`,
/// telling the hub of `inner`, once `after`, the task of the forward of `repo` that stopped
/// before, ended (for up to [`Timing::end_wait`]); none outside a Tokio runtime.
///
/// It runs while the hub is locked, so it doesn't call the hub itself: its task does, and
/// keeps only a weak reference to the hub, as the hub keeps the forward.
pub(super) fn start(
    inner: Weak<Mutex<Inner>>,
    timing: Timing,
    repo: &str,
    runner: Arc<dyn Runner>,
    after: Option<JoinHandle<()>>,
) -> Option<Forward> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    let poke = Arc::new(Notify::new());
    let run = Run {
        inner,
        repo: repo.to_owned(),
        timing,
        runner,
        poke: poke.clone(),
    };
    let task = runtime.spawn(async move {
        if let Some(stopped) = after {
            let _ = tokio::time::timeout(timing.end_wait, stopped).await;
        }
        run.run().await;
    });
    Some(Forward {
        task: Some(task),
        poke,
    })
}

/// A forward's task.
struct Run {
    inner: Weak<Mutex<Inner>>,
    repo: String,
    timing: Timing,
    runner: Arc<dyn Runner>,
    poke: Arc<Notify>,
}

/// Why a connection ended.
enum Ended {
    /// It was renewed.
    Renew,
    /// It ended by itself, as it says.
    Said(Why, Option<String>),
}

impl Run {
    /// Tells the hub with `tell`; false once the hub is gone.
    fn tell(&self, tell: impl FnOnce(&Hub)) -> bool {
        let Some(inner) = self.inner.upgrade() else {
            return false;
        };
        tell(&Hub { inner });
        true
    }

    async fn run(self) {
        let mut tries = 0;
        loop {
            let started = tokio::time::Instant::now();
            let (why, detail, lasted) = match self.connect().await {
                Ok(running) => {
                    if !self.tell(|hub| hub.connected(&self.repo, epoch_secs())) {
                        return;
                    }
                    match self.listen(running).await {
                        Ended::Renew => {
                            tries = 0;
                            continue;
                        }
                        Ended::Said(why, detail) => {
                            (why, detail, started.elapsed() >= self.timing.lasted)
                        }
                    }
                }
                Err((why, detail)) => (why, detail, false),
            };
            if why == Why::NoExtension {
                // Until a person installs the extension, nothing connects: it checks again every
                // few minutes, which asks GitHub nothing, so it listens soon after the install.
                tries = 0;
                if !self.tell(|hub| hub.looking(&self.repo, why, detail)) {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(self.timing.retry_later) => {}
                    () = self.poke.notified() => {}
                }
                continue;
            }
            tries = if lasted { 1 } else { tries + 1 };
            let (wait, detail) = if tries >= MAX_TRIES {
                let off = format!(
                    "it didn't connect {MAX_TRIES} times in a row, so it tries again in a day"
                );
                let detail = match detail {
                    Some(detail) => format!("{detail}; {off}"),
                    None => off,
                };
                (self.timing.off, Some(detail))
            } else if tries <= 1 {
                (self.timing.retry_soon, detail)
            } else {
                (self.timing.retry_later, detail)
            };
            if !self.tell(|hub| hub.looking(&self.repo, why, detail)) {
                return;
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => {
                    if tries >= MAX_TRIES {
                        tries = 0;
                    }
                }
                () = self.poke.notified() => tries = 0,
            }
        }
    }

    /// Starts the forward, unless gh has no webhook extension; or why it didn't.
    async fn connect(&self) -> Result<Running, (Why, Option<String>)> {
        if self.runner.has_extension().await == Some(false) {
            return Err((Why::NoExtension, None));
        }
        let slug = self.repo.split_once('/').map_or("", |(_, slug)| slug);
        self.runner
            .forward(slug, &EVENTS.join(","))
            .await
            .map_err(|said| {
                let said = crate::redact::redact(&said).0;
                (why_of(&said), Some(cut(&crate::runs::one_line(&said))))
            })
    }

    /// Publishes what `running` hears until it ends or is renewed.
    async fn listen(&self, running: Running) -> Ended {
        let Running {
            stdout,
            stderr,
            process,
        } = running;
        let mut heard = Box::pin(hear(stdout, stderr, |value| {
            if let Some(event) = GithubEvent::of(&self.repo, &value) {
                self.tell(|hub| {
                    hub.publish(&event);
                });
            }
        }));
        tokio::select! {
            (why, detail) = &mut heard => {
                drop(process);
                Ended::Said(why, detail)
            }
            () = tokio::time::sleep(self.timing.renew) => {
                drop(process);
                // The new forward starts once the old one ended, as GitHub lets a repository
                // have only one.
                let _ = tokio::time::timeout(self.timing.end_wait, heard).await;
                Ended::Renew
            }
        }
    }
}

/// Reads the deliveries a forward prints on `stdout`, each a JSON value on one line or more,
/// giving each to `heard`; then why it ended, from gh's last words on `stderr`.
async fn hear(
    stdout: impl AsyncRead + Unpin,
    stderr: impl AsyncRead + Unpin,
    mut heard: impl FnMut(Value),
) -> (Why, Option<String>) {
    let out = async {
        let mut lines = BufReader::new(stdout).lines();
        let mut buffer = String::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if buffer.len() + line.len() > MAX_EVENT_BYTES {
                buffer.clear();
                continue;
            }
            buffer.push_str(&line);
            buffer.push('\n');
            if buffer.trim().is_empty() {
                buffer.clear();
                continue;
            }
            match serde_json::from_str::<Value>(&buffer) {
                Ok(value) => {
                    buffer.clear();
                    heard(value);
                }
                Err(e) if e.is_eof() => {}
                Err(_) => buffer.clear(),
            }
        }
    };
    let err = async {
        let (mut last, mut no_extension, mut refused) = (None, false, false);
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let line = line.trim();
            no_extension |= line.contains(NO_EXTENSION);
            refused |= why_of(line) == Why::NoRight;
            if !line.is_empty() {
                last = Some(line.to_owned());
            }
        }
        (last, no_extension, refused)
    };
    let ((), (last, no_extension, refused)) = tokio::join!(out, err);
    if no_extension {
        return (Why::NoExtension, None);
    }
    let detail = match last {
        Some(said) => {
            let said = crate::redact::redact(&said).0;
            format!("gh webhook forward ended: {}", crate::runs::one_line(&said))
        }
        None => "gh webhook forward ended".to_owned(),
    };
    let why = if refused {
        Why::NoRight
    } else {
        Why::Disconnected
    };
    (why, Some(cut(&detail)))
}

/// Why a forward that said `said` doesn't run: the account may not manage the repository's
/// webhooks when GitHub refused them; gh has no webhook extension; else it just isn't
/// connected.
fn why_of(said: &str) -> Why {
    let said = said.to_ascii_lowercase();
    let hooks = said.contains("/hooks") && (said.contains("http 403") || said.contains("http 404"));
    if said.contains(NO_EXTENSION) {
        Why::NoExtension
    } else if hooks
        || said.contains("admin:repo_hook")
        || said.contains("must have admin rights")
        || said.contains("resource not accessible")
        || said.contains("you do not have access to this feature")
    {
        Why::NoRight
    } else {
        Why::Disconnected
    }
}

/// `text`, trimmed and cut to [`MAX_DETAIL_CHARS`], the last an ellipsis when it was cut.
fn cut(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MAX_DETAIL_CHARS {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(MAX_DETAIL_CHARS - 1).collect();
    kept.push('…');
    kept
}

/// Now, in seconds since the Unix epoch.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests;
