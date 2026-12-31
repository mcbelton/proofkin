//! The updater used by the command line and by agents running a release build.

use std::ffi::{OsStr, OsString};
use std::fmt::{self, Display, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{Local, TimeZone};
use reqwest::{Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};

use crate::Profile;
use crate::evidence::sha256_hex;
use crate::gh_auth::GhCli;
use crate::workiq::client::http_client_builder;

pub mod attestation;
pub mod deploys;

const MAX_RELEASE: usize = 1024 * 1024;
const MAX_ARCHIVE: usize = 256 * 1024 * 1024;
const MAX_SUMS: usize = 64 * 1024;
const MAX_ATTESTATIONS: usize = 4 * 1024 * 1024;
const MAX_BINARY: u64 = 512 * 1024 * 1024;
const SUMS: &str = "SHA256SUMS";
/// The release asset with the Sigstore bundles that attest its archives' build provenance
/// (`release.yml`), as JSON lines.
pub const ATTESTATIONS: &str = "ATTESTATIONS.jsonl";
const BINARY: &str = if cfg!(windows) {
    "proofkin.exe"
} else {
    "proofkin"
};
/// The installation lock's file, beside the binary.
const LOCK_SUFFIX: &str = ".upgrade.lock";
/// How long an agent waits while another process, such as another agent of the same install,
/// installs a release where it runs from, before it refuses with "try again".
pub const INSTALL_WAIT: Duration = Duration::from_secs(120);
/// How long an agent's installation may take: less than [`crate::agent::STEP_TASK_GRACE`], which
/// a step it refuses meanwhile waits before it fails. Whenever the installation starts, an agent
/// stuck in it takes that step again in time (#4163).
const INSTALL_LIMIT: Duration = Duration::from_secs(12 * 60);
const _: () = assert!(INSTALL_LIMIT.as_secs() < crate::agent::STEP_TASK_GRACE.as_secs());
/// How often an agent that waits for another process's install looks again.
const INSTALL_POLL: Duration = Duration::from_millis(250);
/// How an upgrade refused because another process installs a release at the same path ends:
/// whoever asked can ask again shortly.
pub const INSTALL_BUSY: &str = "is being upgraded by another proofkin process; try again";
/// Said when an agent's install already had the release it was asked for.
const ALREADY_INSTALLED_NOTE: &str =
    "its install already had this release, so it restarts onto it without downloading it again";

/// A release version, with or without a leading `v` on input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
pub struct Version([u64; 3]);

impl Version {
    pub(crate) fn next_patch(self) -> Result<Self> {
        let [major, minor, patch] = self.0;
        Ok(Self([
            major,
            minor,
            patch.checked_add(1).context("release version overflow")?,
        ]))
    }
}

impl FromStr for Version {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let invalid = || anyhow!("invalid release version {text:?}: expected X.Y.Z or vX.Y.Z");
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let mut numbers = [0; 3];
        for number in &mut numbers {
            *number = parts
                .next()
                .filter(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|part| part.parse().ok())
                .ok_or_else(invalid)?;
        }
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(Self(numbers))
    }
}

impl Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(formatter, "{major}.{minor}.{patch}")
    }
}

/// Where upgrades find releases instead of the GitHub releases of the repository that built
/// this binary: a mirror. Its archives must still carry the attestations of that
/// repository's release workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseSource {
    /// Another GitHub repository's releases (`owner/name`).
    GitHub(String),
    /// An address that serves `latest` (the latest release's tag, such as `v0.56.0`) and
    /// each release's files under its tag (`v0.56.0/SHA256SUMS`). It never gets a token.
    Address(Url),
}

impl ReleaseSource {
    /// The release source an owner named: `profile`'s (`proofkin plans release-source`), else
    /// the machine's or the enterprise's default, `PROOFKIN_RELEASE_SOURCE`. None for the
    /// GitHub releases of the repository that built this binary.
    pub fn configured(profile: Option<&str>) -> Result<Option<Self>> {
        if let Some(source) = profile {
            return source
                .parse::<Self>()
                .map(Some)
                .context("this agent's release source isn't valid; nothing was changed");
        }
        crate::profile::env_setting("RELEASE_SOURCE")
            .map(|source| {
                source
                    .parse::<Self>()
                    .context("PROOFKIN_RELEASE_SOURCE isn't valid; nothing was changed")
            })
            .transpose()
    }
}

impl FromStr for ReleaseSource {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.contains("://") {
            let mut url = Url::parse(text).with_context(|| format!("{text} isn't an address"))?;
            ensure!(
                url.scheme() == "https",
                "a release source's address must start with https://"
            );
            ensure!(
                url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "a release source's address can't hold a user name, password, query or fragment"
            );
            if !url.path().ends_with('/') {
                let path = format!("{}/", url.path());
                url.set_path(&path);
            }
            return Ok(Self::Address(url));
        }
        let part = |part: &str| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        };
        ensure!(
            text.split_once('/')
                .is_some_and(|(owner, name)| part(owner) && part(name)),
            "{text:?} isn't a GitHub repository (owner/name) or an https:// address"
        );
        Ok(Self::GitHub(text.to_owned()))
    }
}

impl Display for ReleaseSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitHub(repo) => formatter.write_str(repo),
            Self::Address(url) => formatter.write_str(url.as_str()),
        }
    }
}

pub type Restart = Box<dyn FnOnce() -> Result<()> + Send>;

/// A release an agent installed.
pub struct Installed {
    pub restart: Restart,
    /// What the agent's feed adds, such as that the GitHub CLI's sign-in found the release.
    pub note: Option<String>,
}

#[async_trait::async_trait]
pub trait PeerUpdater: Send + Sync {
    /// Look up the latest release without touching the installed binary.
    async fn latest_release(&self) -> Result<Version> {
        bail!("this updater does not check for new releases")
    }

    /// Fail unless this source has `version` for this machine, attested and with the
    /// SHA256SUMS of digest `manifest`. Installs nothing.
    async fn check(&self, _version: Version, _manifest: &str) -> Result<()> {
        Ok(())
    }

    /// Install the named release and prepare its restart. The sign-in service, when
    /// present, starts the replacement after this agent exits instead. Dropped before it
    /// ends, it leaves the installed binary as it was.
    async fn install(&self, version: Version) -> Result<Installed>;

    /// Install `to`, the version that ran before `from`, again in place of `from`, which
    /// doesn't work here, and prepare its restart as [`Self::install`] does.
    async fn go_back(&self, _from: Version, _to: Version) -> Result<Installed> {
        bail!("this updater does not go back to an earlier release")
    }

    /// The version line the installed binary prints now.
    async fn installed(&self) -> Result<String> {
        bail!("this updater does not read the installed release")
    }

    /// How long an agent, which takes no tasks while it installs, gives [`Self::install`]
    /// before it drops it and goes on with the release it runs.
    fn install_limit(&self) -> Duration {
        INSTALL_LIMIT
    }
}

const RESTART_PROFILE: &str = "PROOFKIN_RESTART_PROFILE";
const RESTART_WITHOUT_STDIN: &str = "PROOFKIN_RESTART_WITHOUT_STDIN";

pub(crate) fn is_restart() -> bool {
    std::env::var_os(RESTART_PROFILE).is_some()
}

pub fn restarting_profile(name: &str) -> bool {
    std::env::var(RESTART_PROFILE).is_ok_and(|profile| profile == name)
}

pub fn restarted_without_stdin(name: &str) -> bool {
    restarting_profile(name) && std::env::var_os(RESTART_WITHOUT_STDIN).is_some()
}

#[derive(Clone)]
pub struct RestartCommand {
    pub exe: PathBuf,
    pub args: Vec<OsString>,
    pub profile: String,
}

impl RestartCommand {
    pub fn spawn_with(&self, spawn: impl FnOnce(&mut Command) -> io::Result<()>) -> Result<()> {
        let mut command = Command::new(&self.exe);
        command.args(&self.args);
        Command::env(&mut command, RESTART_PROFILE, &self.profile);
        // The shell takes its terminal back when the old process exits. Do not
        // compete for input or get suspended by a read from the background.
        if io::stdin().is_terminal() {
            command.stdin(Stdio::null());
            Command::env(&mut command, RESTART_WITHOUT_STDIN, "1");
        }
        spawn(&mut command).with_context(|| format!("could not restart {}", shown(&self.exe)))
    }
}

/// Read the first nonblank release token and the name of its environment variable.
pub fn release_token_from_env() -> (Option<String>, &'static str) {
    for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(token) = std::env::var(name)
            && !token.trim().is_empty()
        {
            return (Some(token), name);
        }
    }
    (None, "GH_TOKEN")
}

/// Said when GitHub's limit without a token was used up and the GitHub CLI's sign-in found
/// the release.
const GITHUB_CLI_NOTE: &str = "GitHub's limit on requests without a token from this network was used up, so this used the GitHub CLI's sign-in";
const GH: &str = if cfg!(windows) { "gh.exe" } else { "gh" };
const GH_WAIT: Duration = Duration::from_secs(10);

/// The GitHub CLI's sign-in, asked only when GitHub's limit without a token is used up.
#[async_trait::async_trait]
pub trait GitHubCli: Send + Sync {
    /// Its token for github.com, or None without one.
    async fn token(&self) -> Option<String>;
}

/// The GitHub CLI on `PATH` (`gh.exe` on Windows).
pub struct GhOnPath;

#[async_trait::async_trait]
impl GitHubCli for GhOnPath {
    async fn token(&self) -> Option<String> {
        let gh = find_gh(&std::env::var_os("PATH")?)?;
        token_from(&GhCli::with_program(gh, Vec::new()).with_wait(GH_WAIT)).await
    }
}

fn find_gh(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        // Never a `gh` in whatever folder this process runs in.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(GH))
        .find(|gh| gh.is_file())
}

/// The token `gh` gives: any failure means none. A gh that takes longer than its wait is left
/// to finish, as it may be renewing its sign-in. The token is never printed or logged.
async fn token_from(gh: &GhCli) -> Option<String> {
    let token = gh.active_token("github.com").await.ok()?;
    Some(token.into_string())
}

/// The new release was downloaded and checked, but doesn't run on this machine.
#[derive(Debug)]
pub struct DoesntRun(pub String);

impl Display for DoesntRun {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = &self.0;
        write!(
            formatter,
            "the new binary doesn't run here ({why}); nothing was changed"
        )
    }
}

impl std::error::Error for DoesntRun {}

#[derive(Clone)]
pub struct ReleaseUpdater {
    repo: &'static str,
    api_base: Url,
    token: Option<String>,
    token_env: &'static str,
    command: RestartCommand,
    /// Whose release source the upgrades use, read again for each.
    profile: Profile,
    trust: attestation::TrustRoot,
}

/// Why this Proofkin doesn't replace itself, when it runs from the container image (its
/// `PROOFKIN_IMAGE` setting names the image): a new release comes as the image's next tag.
pub fn image_refusal() -> Option<String> {
    let image = crate::profile::env_setting("IMAGE")?;
    Some(format!(
        "this proofkin runs from the container image {image}, so --upgrade doesn't replace it: \
         pull the image's next tag instead (set PROOFKIN_VERSION, then docker compose pull && \
         docker compose up -d; see docs/vps.md)"
    ))
}

impl ReleaseUpdater {
    pub fn current(profile: &Profile, api_base: Url) -> Result<Option<Self>> {
        let Some(repo) = option_env!("PROOFKIN_RELEASE_REPO") else {
            return Ok(None);
        };
        let (token, token_env) = release_token_from_env();
        Ok(Some(Self {
            repo,
            api_base,
            token,
            token_env,
            command: RestartCommand {
                exe: std::env::current_exe().context("could not find the running executable")?,
                args: std::env::args_os().skip(1).collect(),
                profile: profile.name.clone(),
            },
            profile: profile.clone(),
            trust: attestation::TrustRoot::sigstore(),
        }))
    }

    /// The release source the profile's owner names now, else the machine's.
    fn source(&self) -> Result<Option<ReleaseSource>> {
        let config = self.profile.reload()?.config;
        ReleaseSource::configured(config.release_source.as_deref())
    }

    /// Starts the agent again once it has ended, holding the installation `lock` until then: no
    /// other profile can replace this release between the swap and the spawn.
    fn restart(&self, lock: Option<File>) -> Restart {
        let updater = self.clone();
        let service = crate::service::running_under_service();
        Box::new(move || {
            let _lock = lock;
            if service {
                // The normal shutdown path returns 75; the supervisor starts the new image.
                return Ok(());
            }
            let child = updater.spawn()?;
            *RESTARTED.lock().unwrap_or_else(PoisonError::into_inner) = Some((updater, child));
            Ok(())
        })
    }

    fn spawn(&self) -> Result<Child> {
        let mut child = None;
        self.command.spawn_with(|command| {
            child = Some(command.spawn()?);
            Ok(())
        })?;
        child.context("the agent didn't start")
    }

    fn upgrade<'a>(&'a self, source: Option<&'a ReleaseSource>) -> Upgrade<'a> {
        Upgrade {
            repo: self.repo,
            target: env!("PROOFKIN_TARGET"),
            current_version: env!("CARGO_PKG_VERSION"),
            exe: &self.command.exe,
            api_base: &self.api_base,
            token: self.token.as_deref(),
            token_env: self.token_env,
            github_cli: &GhOnPath,
            profiles_root: None,
            source,
            trust: &self.trust,
            allow_unattested: false,
        }
    }
}

/// The agent this process started in its place, without the sign-in service.
static RESTARTED: Mutex<Option<(ReleaseUpdater, Child)>> = Mutex::new(None);

/// Called once this process's agent has ended. When it started a release that the automatic
/// releases are trying here (#4743), waits until that has started, and starts the version before
/// it again if it doesn't.
pub async fn watch_restart() -> Result<()> {
    let restarted = RESTARTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    let Some((updater, child)) = restarted else {
        return Ok(());
    };
    let start = || updater.spawn();
    let delay = deploys::TRY_AGAIN;
    if let Some(said) = deploys::watch(&updater.profile, &updater, child, delay, start).await? {
        eprintln!("{said}");
    }
    Ok(())
}

#[async_trait::async_trait]
impl PeerUpdater for ReleaseUpdater {
    async fn latest_release(&self) -> Result<Version> {
        let source = self.source()?;
        self.upgrade(source.as_ref()).latest_release().await
    }

    async fn check(&self, version: Version, manifest: &str) -> Result<()> {
        if let Some(refusal) = image_refusal() {
            bail!("{refusal}");
        }
        let source = self.source()?;
        self.upgrade(source.as_ref()).check(version, manifest).await
    }

    async fn install(&self, version: Version) -> Result<Installed> {
        if let Some(refusal) = image_refusal() {
            bail!("{refusal}");
        }
        deploys::refuse(&self.profile, version)?;
        let source = self.source()?;
        let (note, lock) = self
            .upgrade(source.as_ref())
            .install(version, try_binary, try_binary, || {
                deploys::refuse(&self.profile, version)
            })
            .await?;
        let restart = self.restart(lock);
        Ok(Installed { restart, note })
    }

    async fn go_back(&self, from: Version, to: Version) -> Result<Installed> {
        if let Some(refusal) = image_refusal() {
            bail!("{refusal}");
        }
        let source = self.source()?;
        let from = from.to_string();
        let mut upgrade = self.upgrade(source.as_ref());
        upgrade.current_version = &from;
        let (note, lock) = upgrade.go_back(to, try_binary, try_binary).await?;
        let restart = self.restart(lock);
        Ok(Installed { restart, note })
    }

    async fn installed(&self) -> Result<String> {
        try_binary(&self.command.exe).await
    }
}

pub struct Upgrade<'a> {
    pub repo: &'a str,
    pub target: &'a str,
    pub current_version: &'a str,
    pub exe: &'a Path,
    pub api_base: &'a Url,
    pub token: Option<&'a str>,
    pub token_env: &'static str,
    /// Asked for its sign-in only when GitHub's limit without a token is used up.
    pub github_cli: &'a dyn GitHubCli,
    pub profiles_root: Option<&'a Path>,
    /// Where to find releases: `None` for `repo`'s GitHub releases. Wherever they come from,
    /// an archive must carry the attestation of `repo`'s release workflow.
    pub source: Option<&'a ReleaseSource>,
    /// The certificate authorities and transparency logs attestations must chain to.
    pub trust: &'a attestation::TrustRoot,
    /// Install an older release than this one without an attestation, as releases published
    /// before `release.yml` attested them are (`proofkin --upgrade-unattested`).
    pub allow_unattested: bool,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// What `run_with_lock` did.
struct Outcome {
    /// The result to print.
    result: String,
    /// The installation lock, held until the new release runs.
    lock: Option<File>,
    /// Whether the GitHub CLI's sign-in found the release.
    github_cli: bool,
    /// Whether the binary already ran the release, so nothing was installed.
    already: bool,
}

/// What an agent finds once it holds the installation lock.
enum Locked {
    /// The binary there doesn't run the release: install it.
    Install(File),
    /// The binary there runs the release already, as when another agent of the same install
    /// just installed it.
    Installed(File),
}

/// GitHub's answer to one release lookup, apart from the errors that read the same
/// whichever token it carried.
enum Lookup {
    Found(Release),
    /// GitHub's limit for the lookup's token, or without one, is used up `until` the given
    /// time ("until HH:MM" or "for now").
    Limited {
        until: String,
    },
    /// GitHub refused the lookup's token.
    Refused(StatusCode),
}

impl Upgrade<'_> {
    pub async fn latest_release(&self) -> Result<Version> {
        let http = self.http(Duration::from_secs(15))?;
        let (release, _) = self.find_release(&http, None).await?;
        release.tag_name.parse()
    }

    /// Downloads and checks `version` as installing it does, and that its SHA256SUMS has
    /// the digest `manifest`, without installing it.
    pub async fn check(&self, version: Version, manifest: &str) -> Result<()> {
        let http = self.http(Duration::from_secs(300))?;
        let (release, _) = self.find_release(&http, Some(version)).await?;
        ensure!(
            release.tag_name.parse::<Version>()? == version,
            "requested v{version}, but found {}; nothing was changed",
            release.tag_name
        );
        let (_, sums) = self.fetch(&http, &release, version).await?;
        ensure!(
            sha256_hex(&sums) == manifest,
            "the upgrade source has a different SHA256SUMS for v{version} than the verified \
             release; nothing was changed"
        );
        Ok(())
    }

    /// The release's archive for this machine, checked, and its SHA256SUMS.
    async fn fetch(
        &self,
        http: &Client,
        release: &Release,
        version: Version,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let current: Version = self.current_version.parse()?;
        let tag = &release.tag_name;
        let name = self.archive_name();
        let find = |name| release.assets.iter().find(|asset| asset.name == name);
        let archive = find(name.as_str())
            .with_context(|| format!("{tag} has no build for {}", self.target))?;
        let sums = find(SUMS).with_context(|| {
            format!("{tag} has no SHA256SUMS, so its download can't be checked: install it with the installer")
        })?;
        let attestations = find(ATTESTATIONS);
        let unattested_allowed = self.allow_unattested && version < current;
        if attestations.is_none() && !unattested_allowed {
            return Err(self.unattested(tag, version, current));
        }
        let archive = download(http, archive, MAX_ARCHIVE).await?;
        let sums = download(http, sums, MAX_SUMS).await?;
        ensure!(
            checksum_matches(&sums, &name, &archive),
            "the download doesn't match {tag}'s SHA256SUMS; nothing was changed"
        );
        println!("{name} matches {tag}'s SHA256SUMS.");
        let bundles = match attestations {
            Some(asset) => download_if_any(http, asset, MAX_ATTESTATIONS).await?,
            None => None,
        };
        match bundles {
            Some(bundles) => self.check_provenance(&bundles, tag, version, &name, &archive)?,
            None if unattested_allowed => println!(
                "{tag} has no attestation; installing it as asked, without checking who built it."
            ),
            None => return Err(self.unattested(tag, version, current)),
        }
        Ok((archive, sums))
    }

    /// Returns the result to print, after reporting download progress as it happens.
    pub async fn run(
        self,
        requested: Option<Version>,
        try_new: impl AsyncFnOnce(&Path) -> Result<String>,
    ) -> Result<String> {
        let take_lock = async |exe: &Path| lock_installation(exe).map(Locked::Install);
        Ok(self
            .run_with_lock(requested, try_new, take_lock)
            .await?
            .result)
    }

    /// Installs the named release for an agent. Returns the note for its feed and the
    /// installation lock to hold until it restarts.
    ///
    /// Agents that run from one install share its binary. When the binary there runs
    /// `version` already, as `try_installed` reads it (as when another agent of the install
    /// just installed it), nothing is downloaded or installed: the agent restarts onto it.
    /// While another process installs a release there, the agent waits for it, up to
    /// [`INSTALL_WAIT`], then restarts onto the release it installed, or goes on installing
    /// `version` when that isn't it. `allowed` is asked each time the agent has the lock, and
    /// its error stops the install: another agent may have gone back from `version` meanwhile.
    pub async fn install(
        self,
        version: Version,
        try_new: impl AsyncFnOnce(&Path) -> Result<String>,
        try_installed: impl AsyncFn(&Path) -> Result<String>,
        allowed: impl Fn() -> Result<()>,
    ) -> Result<(Option<String>, Option<File>)> {
        self.install_over(None, version, try_new, try_installed, allowed)
            .await
    }

    /// [`Self::install`], but only in place of the current version, which failed, or of a binary
    /// that can't say its version: another one, installed there meanwhile, stays.
    pub async fn go_back(
        self,
        to: Version,
        try_new: impl AsyncFnOnce(&Path) -> Result<String>,
        try_installed: impl AsyncFn(&Path) -> Result<String>,
    ) -> Result<(Option<String>, Option<File>)> {
        let from = self.current_version.parse()?;
        self.install_over(Some(from), to, try_new, try_installed, || Ok(()))
            .await
    }

    async fn install_over(
        self,
        from: Option<Version>,
        version: Version,
        try_new: impl AsyncFnOnce(&Path) -> Result<String>,
        try_installed: impl AsyncFn(&Path) -> Result<String>,
        allowed: impl Fn() -> Result<()>,
    ) -> Result<(Option<String>, Option<File>)> {
        let lock_if_allowed = async |exe: &Path| {
            let locked = lock_for_agent(exe, version, &try_installed).await?;
            allowed()?;
            anyhow::Ok(locked)
        };
        let exe = self
            .exe
            .canonicalize()
            .map_err(|error| replace_error(self.exe, error))?;
        // A lock file means a proofkin process installs releases here, or did.
        if (with_suffix(&exe, LOCK_SUFFIX).exists() || runs(&exe, version, &try_installed).await)
            && let Locked::Installed(lock) = lock_if_allowed(&exe).await?
        {
            return Ok((Some(ALREADY_INSTALLED_NOTE.to_owned()), Some(lock)));
        }
        let take_lock = async |exe: &Path| {
            let locked = lock_if_allowed(exe).await?;
            if let (Some(from), Locked::Install(_)) = (from, &locked)
                && let Ok(now) = try_installed(exe).await
            {
                ensure!(
                    now == format!("proofkin {from}"),
                    "{} is {now} now, not the v{from} to go back from; nothing was changed",
                    shown(exe)
                );
            }
            Ok(locked)
        };
        let outcome = self
            .run_with_lock(Some(version), try_new, take_lock)
            .await?;
        let notes: Vec<_> = [
            (outcome.already, ALREADY_INSTALLED_NOTE),
            (outcome.github_cli, GITHUB_CLI_NOTE),
        ]
        .into_iter()
        .filter_map(|(said, note)| said.then_some(note))
        .collect();
        let note = (!notes.is_empty()).then(|| notes.join("; "));
        Ok((note, outcome.lock))
    }

    async fn run_with_lock(
        self,
        requested: Option<Version>,
        try_new: impl AsyncFnOnce(&Path) -> Result<String>,
        take_lock: impl AsyncFnOnce(&Path) -> Result<Locked>,
    ) -> Result<Outcome> {
        let current: Version = self.current_version.parse()?;
        let exe = self
            .exe
            .canonicalize()
            .map_err(|error| replace_error(self.exe, error))?;

        let http = self.http(Duration::from_secs(300))?;
        let (release, github_cli) = self.find_release(&http, requested).await?;
        let tag = &release.tag_name;
        let note = if github_cli {
            format!("\n{GITHUB_CLI_NOTE}")
        } else {
            String::new()
        };
        let version: Version = tag.parse()?;
        if let Some(wanted) = requested {
            ensure!(
                wanted == version,
                "requested v{wanted}, but found {tag}; nothing was changed"
            );
        }
        if version == current {
            #[cfg(windows)]
            if let Ok(_lock) = lock_installation(&exe) {
                clean_old(&exe);
            }
            let status = if requested.is_some() {
                "already installed"
            } else {
                "the latest release"
            };
            return Ok(Outcome {
                result: format!("proofkin {current} is {status}{note}"),
                lock: None,
                github_cli,
                already: false,
            });
        }
        if requested.is_none() && version < current {
            return Ok(Outcome {
                result: format!(
                    "this proofkin ({current}) is newer than the latest release ({version}); nothing changed{note}"
                ),
                lock: None,
                github_cli,
                already: false,
            });
        }

        let passed_over = || -> Result<Option<Outcome>> {
            let Some(root) = self.profiles_root else {
                return Ok(None);
            };
            let Some(failed) = deploys::failed_in(root, version)? else {
                return Ok(None);
            };
            let why = failed.passed_over();
            ensure!(requested.is_none(), "{why}; nothing was changed");
            Ok(Some(Outcome {
                result: format!("{why}. This proofkin stays {current}; nothing changed{note}"),
                lock: None,
                github_cli,
                already: false,
            }))
        };
        if let Some(outcome) = passed_over()? {
            return Ok(outcome);
        }

        let (archive, _) = self.fetch(&http, &release, version).await?;

        let lock = match take_lock(&exe).await? {
            Locked::Install(lock) => lock,
            Locked::Installed(lock) => {
                return Ok(Outcome {
                    result: format!("proofkin {version} is already installed{note}"),
                    lock: Some(lock),
                    github_cli,
                    already: true,
                });
            }
        };
        // An agent can have gone back from it during the download.
        if let Some(outcome) = passed_over()? {
            return Ok(outcome);
        }
        #[cfg(windows)]
        clean_old(&exe);
        let staged = Staged::unpack(&exe, &archive)?;
        drop(archive);
        let expected = format!("proofkin {version}");
        let result = try_new(&staged.path).await.and_then(|shown| {
            ensure!(shown == expected, "expected {expected:?}, got {shown:?}");
            Ok(())
        });
        if let Err(why) = result {
            return Err(DoesntRun(format!("{why:#}")).into());
        }
        staged.install(&exe)?;

        let action = if version < current {
            "Downgraded"
        } else {
            "Upgraded"
        };
        let mut result = format!(
            "{action} proofkin {current} -> {version} ({}).{note}",
            shown(&exe)
        );
        if let Some(root) = self.profiles_root {
            let mut manual = Vec::new();
            let mut requested = Vec::new();
            for name in Profile::list_in(root) {
                let Ok(profile) = Profile::open_in(root, &name) else {
                    continue;
                };
                if !profile.is_running() {
                    continue;
                }
                match crate::service::request_restart(&profile, version) {
                    Ok(true) => requested.push(name),
                    Ok(false) => manual.push(name),
                    Err(error) => {
                        writeln!(result)?;
                        write!(
                            result,
                            "Could not request a service restart for {name}: {error:#}."
                        )?;
                        manual.push(name);
                    }
                }
            }
            if !requested.is_empty() {
                writeln!(result)?;
                write!(
                    result,
                    "Asked these agents to restart through their sign-in service when idle: {}.",
                    requested.join(", ")
                )?;
            }
            if !manual.is_empty() {
                writeln!(result)?;
                let names = manual.join(", ");
                write!(
                    result,
                    "Agents running now keep {current} until you restart them (Ctrl+C or /quit, then start them as before): {names}."
                )?;
            }
        }
        Ok(Outcome {
            result,
            lock: Some(lock),
            github_cli,
            already: false,
        })
    }

    fn http(&self, timeout: Duration) -> Result<Client> {
        http_client_builder(timeout)?
            .user_agent(format!("proofkin/{}", self.current_version))
            .https_only(self.api_base.scheme() == "https")
            .build()
            .context("could not build the HTTP client; nothing was changed")
    }

    /// The release archive for this platform.
    fn archive_name(&self) -> String {
        archive_name(self.target, cfg!(windows))
    }

    /// Why a release without an attestation isn't installed.
    fn unattested(&self, tag: &str, version: Version, current: Version) -> anyhow::Error {
        let older = if version < current {
            format!(
                " (to install an older release published before releases were attested, run \
                 proofkin --upgrade-unattested {version})"
            )
        } else {
            String::new()
        };
        anyhow!(
            "{tag} has no attestation of who built it ({ATTESTATIONS}), and only archives that \
             {}'s release workflow attests are installed{older}; nothing was changed",
            self.repo
        )
    }

    /// Checks that `repo`'s release workflow built `archive` for `tag`, as `bundles` attest.
    fn check_provenance(
        &self,
        bundles: &[u8],
        tag: &str,
        version: Version,
        name: &str,
        archive: &[u8],
    ) -> Result<()> {
        let repo = self.repo;
        let attested = attestation::verify(bundles, self.trust, repo).map_err(|why| {
            // The attestation names this repository's workflow, but its log, authority or
            // format is newer than this binary: only a newer binary can check it.
            if let Some(unknown) = why.downcast_ref::<attestation::Unknown>() {
                return anyhow!(
                    "{tag}'s attestation names {repo}'s release workflow, but this proofkin \
                     can't check it: {unknown}, as after a change at Sigstore. Install {tag} \
                     with the installer (on Windows .\\install.ps1 -Version {tag}, elsewhere \
                     PROOFKIN_VERSION={tag} sh install.sh; see the README's Install section), \
                     and proofkin --upgrade works again after that; nothing was changed"
                );
            }
            anyhow!(
                "{tag}'s attestation doesn't show that {repo}'s release workflow built it: \
                 {why:#}; nothing was changed"
            )
        })?;
        ensure!(
            attested.version == version,
            "{tag}'s attestation is for v{}, not {tag}; nothing was changed",
            attested.version
        );
        ensure!(
            attested.covers(archive),
            "{tag}'s attestation doesn't cover the {name} downloaded; nothing was changed"
        );
        println!("{name} was built by {repo}'s release workflow for {tag}.");
        Ok(())
    }

    /// The GitHub repository whose releases are looked up: a mirror's, else `repo`.
    fn releases_repo(&self) -> &str {
        match self.source {
            Some(ReleaseSource::GitHub(mirror)) => mirror.as_str(),
            _ => self.repo,
        }
    }

    /// The release at a mirror's address: `latest` holds the latest release's tag, and
    /// `<tag>/<file>` each of its files. No token goes there.
    async fn release_at(
        &self,
        http: &Client,
        address: &Url,
        requested: Option<Version>,
    ) -> Result<Release> {
        let version = match requested {
            Some(version) => version,
            None => async {
                let response = http.get(address.join("latest")?).send().await?;
                let status = response.status();
                ensure!(status.is_success(), "HTTP {status}");
                let tag = String::from_utf8(read_bounded(response, 256).await?)?;
                tag.trim().parse::<Version>()
            }
            .await
            .with_context(|| {
                format!("could not look up the latest release at {address}; nothing was changed")
            })?,
        };
        let tag = format!("v{version}");
        let assets = [
            self.archive_name(),
            SUMS.to_owned(),
            ATTESTATIONS.to_owned(),
        ]
        .into_iter()
        .map(|name| -> Result<Asset> {
            let url = address.join(&format!("{tag}/{name}"))?;
            Ok(Asset {
                name,
                browser_download_url: url.to_string(),
            })
        })
        .collect::<Result<_>>()?;
        Ok(Release {
            tag_name: tag,
            assets,
        })
    }

    /// Looks the release up with `self.token`. When GitHub's limit without a token is used
    /// up, asks the GitHub CLI for its sign-in and looks it up once more; says whether it did.
    async fn find_release(
        &self,
        http: &Client,
        requested: Option<Version>,
    ) -> Result<(Release, bool)> {
        if let Some(ReleaseSource::Address(address)) = self.source {
            return Ok((self.release_at(http, address, requested).await?, false));
        }
        let tag = requested.map_or_else(|| "latest".to_owned(), |version| format!("v{version}"));
        let lookup = if requested.is_some() {
            format!("tags/{tag}")
        } else {
            tag.clone()
        };
        let url = self
            .api_base
            .join(&format!("repos/{}/releases/{lookup}", self.releases_repo()))?;
        let token_env = self.token_env;
        let until = match self
            .look_up(http, &url, &tag, self.token)
            .await
            .map_err(|error| hide_token(error, self.token))?
        {
            Lookup::Found(release) => return Ok((release, false)),
            Lookup::Limited { until } if self.token.is_none() => until,
            Lookup::Limited { until } => bail!(
                "GitHub's limit for the token in {token_env} is used up {until}; try again then; nothing was changed"
            ),
            Lookup::Refused(status) => bail!(
                "GitHub refused the token in {token_env} (HTTP {status}): check it or unset it; nothing was changed"
            ),
        };
        let Some(signed_in) = self.github_cli.token().await else {
            bail!(
                "GitHub's limit on requests without a token from this network is used up {until}; sign in the GitHub CLI (gh auth login) or set GH_TOKEN to use your account's limit, or try again then; nothing was changed"
            );
        };
        let token = Some(signed_in.as_str());
        match self
            .look_up(http, &url, &tag, token)
            .await
            .map_err(|error| hide_token(error, token))?
        {
            Lookup::Found(release) => Ok((release, true)),
            Lookup::Limited { until } => bail!(
                "GitHub's limit for the GitHub CLI's sign-in is used up {until}; try again then; nothing was changed"
            ),
            Lookup::Refused(status) => bail!(
                "GitHub refused the GitHub CLI's token (HTTP {}): run gh auth login again, or set GH_TOKEN; nothing was changed",
                status.as_u16()
            ),
        }
    }

    /// One release lookup. Only this lookup carries a token, never the asset downloads.
    async fn look_up(
        &self,
        http: &Client,
        url: &Url,
        tag: &str,
        token: Option<&str>,
    ) -> Result<Lookup> {
        let repo = self.releases_repo();
        let mut request = http.get(url.clone());
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("could not look up {tag} in {repo}; nothing was changed"))?;
        let status = response.status();
        if matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        ) && response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|remaining| remaining == "0")
        {
            let reset = response
                .headers()
                .get("x-ratelimit-reset")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok())
                .and_then(|seconds| Local.timestamp_opt(seconds, 0).single());
            let until = reset.map_or_else(
                || "for now".to_owned(),
                |time| format!("until {}", time.format("%H:%M")),
            );
            return Ok(Lookup::Limited { until });
        }
        if status == StatusCode::UNAUTHORIZED && token.is_some() {
            return Ok(Lookup::Refused(status));
        }
        if status == StatusCode::NOT_FOUND {
            bail!("no release {tag} in {repo}");
        }
        ensure!(
            status.is_success(),
            "could not look up {tag} in {repo}: HTTP {status}; nothing was changed"
        );
        let invalid =
            || format!("could not read {tag} in {repo} (HTTP {status}); nothing was changed");
        let body = read_bounded(response, MAX_RELEASE)
            .await
            .with_context(invalid)?;
        serde_json::from_slice(&body)
            .map(Lookup::Found)
            .with_context(invalid)
    }
}

/// Keeps a release lookup's token out of its error, whatever GitHub answered.
fn hide_token(error: anyhow::Error, token: Option<&str>) -> anyhow::Error {
    let Some(token) = token.filter(|token| !token.is_empty()) else {
        return error;
    };
    let text = format!("{error:#}");
    if text.contains(token) {
        anyhow!(text.replace(token, "[REDACTED:github-token]"))
    } else {
        error
    }
}

pub(crate) fn archive_name(target: &str, windows: bool) -> String {
    let extension = if windows { "zip" } else { "tar.gz" };
    format!("proofkin-{target}.{extension}")
}

/// Probe the same public URL and size limits an upgrade uses, without installing anything.
pub(crate) async fn upgrade_file(name: &str, url: &str) -> Result<Vec<u8>> {
    let limit = match name {
        SUMS => MAX_SUMS,
        ATTESTATIONS => MAX_ATTESTATIONS,
        _ => MAX_ARCHIVE,
    };
    let http = http_client_builder(Duration::from_secs(300))?
        .https_only(true)
        .build()?;
    let asset = Asset {
        name: name.into(),
        browser_download_url: url.into(),
    };
    download(&http, &asset, limit).await
}

async fn download(http: &Client, asset: &Asset, limit: usize) -> Result<Vec<u8>> {
    println!("Downloading {}...", asset.name);
    async {
        let response = http.get(&asset.browser_download_url).send().await?;
        let status = response.status();
        ensure!(status.is_success(), "HTTP {status}");
        read_bounded(response, limit).await
    }
    .await
    .with_context(|| format!("could not download {}; nothing was changed", asset.name))
}

/// [`download`], or none when the server has no such file (HTTP 404), as a mirror's address
/// answers for a release published before attestations.
async fn download_if_any(http: &Client, asset: &Asset, limit: usize) -> Result<Option<Vec<u8>>> {
    println!("Downloading {}...", asset.name);
    async {
        let response = http.get(&asset.browser_download_url).send().await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(status.is_success(), "HTTP {status}");
        read_bounded(response, limit).await.map(Some)
    }
    .await
    .with_context(|| format!("could not download {}; nothing was changed", asset.name))
}

pub(crate) async fn read_bounded(mut response: Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= limit as u64),
        "download is larger than {limit} bytes"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit - bytes.len(),
            "download is larger than {limit} bytes"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(crate) fn checksum_matches(sums: &[u8], name: &str, archive: &[u8]) -> bool {
    let Ok(sums) = std::str::from_utf8(sums) else {
        return false;
    };
    let mut matches = sums
        .lines()
        .filter_map(|line| line.split_once("  "))
        .filter(|(_, file)| *file == name);
    let actual = sha256_hex(archive);
    matches
        .next()
        .is_some_and(|(hash, _)| hash.eq_ignore_ascii_case(&actual))
        && matches.next().is_none()
}

/// Runs the candidate and reads the single version line it prints.
pub async fn try_binary(path: &Path) -> Result<String> {
    let output = tokio::process::Command::new(path)
        .arg("--version")
        .kill_on_drop(true)
        .output()
        .await
        .context("could not run --version")?;
    ensure!(
        output.status.success(),
        "--version gave {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let text = std::str::from_utf8(&output.stdout)?;
    let mut lines = text.lines();
    let version = lines.next().context("--version printed nothing")?;
    ensure!(
        lines.next().is_none(),
        "--version printed more than one line"
    );
    Ok(version.to_owned())
}

struct Staged {
    path: PathBuf,
    installed: bool,
}

impl Staged {
    fn unpack(exe: &Path, archive: &[u8]) -> Result<Self> {
        let path = with_suffix(exe, ".new");
        // An upgrade interrupted before its swap (Ctrl+C, a crash) leaves its staged binary.
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(replace_error(exe, error)),
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .map_err(|error| replace_error(exe, error))?;
        let staged = Self {
            path,
            installed: false,
        };
        // Close the file before the staging guard tries to remove it on an error.
        let mut file = file;
        unpack_binary(archive, &mut file)
            .context("could not unpack the release; nothing was changed")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(|error| replace_error(exe, error))?;
        }
        Ok(staged)
    }

    fn install(mut self, exe: &Path) -> Result<()> {
        swap(exe, &self.path).map_err(|error| replace_error(exe, error))?;
        self.installed = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.installed
            && let Err(error) = fs::remove_file(&self.path)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("could not remove {}: {error}", shown(&self.path));
        }
    }
}

/// The empty sidecar stays in place so every process locks the same file, even
/// when several profiles share this executable or a process crashes mid-upgrade.
fn lock_installation(exe: &Path) -> Result<File> {
    try_lock_installation(exe)?.ok_or_else(|| install_busy(exe))
}

/// [`lock_installation`], or none while another process holds the lock.
fn try_lock_installation(exe: &Path) -> Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(with_suffix(exe, LOCK_SUFFIX))
        .map_err(|error| replace_error(exe, error))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(replace_error(exe, error)),
    }
}

fn install_busy(exe: &Path) -> anyhow::Error {
    anyhow!("{} {INSTALL_BUSY}", shown(exe))
}

/// Takes `exe`'s installation lock for an agent asked for `version`, waiting up to
/// [`INSTALL_WAIT`] while another process holds it, as another agent of the same install does
/// while it installs a release; then says whether the binary there runs `version`.
async fn lock_for_agent(
    exe: &Path,
    version: Version,
    try_installed: &impl AsyncFn(&Path) -> Result<String>,
) -> Result<Locked> {
    let deadline = tokio::time::Instant::now() + INSTALL_WAIT;
    let lock = loop {
        if let Some(lock) = try_lock_installation(exe)? {
            break lock;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(install_busy(exe));
        }
        tokio::time::sleep(INSTALL_POLL).await;
    };
    Ok(if runs(exe, version, try_installed).await {
        Locked::Installed(lock)
    } else {
        Locked::Install(lock)
    })
}

/// Whether the binary at `exe` runs `version`, as `try_installed` reads it. One that can't
/// say, such as one that doesn't run, doesn't: the release is installed over it, as before.
async fn runs(
    exe: &Path,
    version: Version,
    try_installed: &impl AsyncFn(&Path) -> Result<String>,
) -> bool {
    try_installed(exe)
        .await
        .is_ok_and(|shown| shown == format!("proofkin {version}"))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

/// A path as people write it: without the `\\?\` prefix `canonicalize` adds on Windows.
fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    #[cfg(windows)]
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if let Some(share) = rest.strip_prefix(r"UNC\") {
            return format!(r"\\{share}");
        }
        if rest.as_bytes().get(1) == Some(&b':') {
            return rest.to_owned();
        }
    }
    text
}

fn replace_error(exe: &Path, error: io::Error) -> anyhow::Error {
    anyhow!(
        "can't replace {}: {error}. Run it with rights to write there, or install with the installer into a folder you own",
        shown(exe)
    )
}

#[cfg(windows)]
fn unpack_binary(archive: &[u8], file: &mut File) -> Result<()> {
    let mut zip = zip::ZipArchive::new(io::Cursor::new(archive))?;
    let entry = zip
        .by_name(BINARY)
        .with_context(|| format!("the archive has no {BINARY} at its root"))?;
    ensure!(
        entry.is_file()
            && entry
                .unix_mode()
                .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000)),
        "the archive has no regular {BINARY} at its root"
    );
    let size = entry.size();
    copy_binary(entry, size, file)
}

#[cfg(unix)]
fn unpack_binary(archive: &[u8], file: &mut File) -> Result<()> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tar.entries()? {
        let entry = entry?;
        if entry.header().entry_type().is_file()
            && matches!(entry.path_bytes().as_ref(), b"proofkin" | b"./proofkin")
        {
            let size = entry.size();
            return copy_binary(entry, size, file);
        }
    }
    bail!("the archive has no regular {BINARY} at its root");
}

fn copy_binary(mut entry: impl Read, size: u64, file: &mut File) -> Result<()> {
    ensure!(size <= MAX_BINARY, "{BINARY} is larger than 512 MiB");
    let written = io::copy(&mut entry.by_ref().take(MAX_BINARY), file)?;
    if written == MAX_BINARY {
        ensure!(
            entry.read(&mut [0])? == 0,
            "{BINARY} is larger than 512 MiB"
        );
    }
    ensure!(
        written == size,
        "the archive's {BINARY} size does not match its header"
    );
    Ok(())
}

#[cfg(unix)]
fn swap(exe: &Path, staged: &Path) -> io::Result<()> {
    fs::rename(staged, exe)
}

#[cfg(windows)]
fn swap(exe: &Path, staged: &Path) -> io::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let mut seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let old = loop {
        let old = with_suffix(exe, &format!(".old-{seconds}"));
        if !old.try_exists()? {
            break old;
        }
        // Several swaps in one second can leave more than one binary in use.
        seconds += 1;
    };
    fs::rename(exe, &old)?;
    if let Err(error) = fs::rename(staged, exe) {
        if let Err(rollback) = fs::rename(&old, exe) {
            return Err(io::Error::other(format!(
                "{error}; could not restore {} ({rollback}); the previous binary is at {}",
                shown(exe),
                shown(&old)
            )));
        }
        return Err(error);
    }
    remove_old(&old);
    Ok(())
}

#[cfg(windows)]
fn clean_old(exe: &Path) {
    let mut prefix = exe.file_name().unwrap_or_default().to_os_string();
    prefix.push(".old-");
    let Some(dir) = exe.parent() else { return };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(prefix.as_encoded_bytes())
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            remove_old(&entry.path());
        }
    }
}

#[cfg(windows)]
fn remove_old(path: &Path) {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_SHARE_DELETE: u32 = 4;
    // Leave the old name in place while a reader still holds it, even with delete sharing.
    if let Ok(_unused) = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_DELETE)
        .open(path)
    {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program in gh's place in `dir`, named `name`, that runs `windows` (a batch file) or
    /// `unix` (a shell script).
    fn fake_gh(dir: &Path, name: &str, windows: &str, unix: &str) -> PathBuf {
        if cfg!(windows) {
            let script = dir.join(format!("{name}.cmd"));
            fs::write(&script, format!("@echo off\r\n{windows}\r\n")).unwrap();
            script
        } else {
            let script = dir.join(name);
            fs::write(&script, format!("#!/bin/sh\n{unix}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            }
            script
        }
    }

    #[test]
    fn only_a_gh_program_on_path_is_the_github_cli() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, script, program) = (
            dir.path().join("folder"),
            dir.path().join("script"),
            dir.path().join("program"),
        );
        fs::create_dir_all(folder.join(GH)).unwrap();
        fs::create_dir_all(&script).unwrap();
        fs::write(script.join("gh.cmd"), "").unwrap();
        fs::create_dir_all(&program).unwrap();
        fs::write(program.join(GH), "").unwrap();

        let path = std::env::join_paths([&folder, &script, &program]).unwrap();
        assert_eq!(find_gh(&path), Some(program.join(GH)));
        let path = std::env::join_paths([&folder, &script]).unwrap();
        assert_eq!(find_gh(&path), None);
        assert_eq!(find_gh(OsStr::new("")), None);
    }

    #[tokio::test]
    async fn the_github_cli_gives_its_trimmed_token_and_anything_else_means_none() {
        let dir = tempfile::tempdir().unwrap();
        let gh_at = |program: &Path, wait: Duration| {
            GhCli::with_program(program, Vec::new())
                .with_locks(dir.path().join("locks"))
                .with_wait(wait)
        };
        let signed_in = fake_gh(
            dir.path(),
            "signed-in",
            "if not \"%*\"==\"auth token --hostname github.com\" exit /b 3\r\necho   gho_fake  ",
            "[ \"$*\" = \"auth token --hostname github.com\" ] || exit 3\necho '  gho_fake  '",
        );
        assert_eq!(
            token_from(&gh_at(&signed_in, GH_WAIT)).await.as_deref(),
            Some("gho_fake")
        );

        let not_signed_in = fake_gh(
            dir.path(),
            "not-signed-in",
            "echo no oauth token found for github.com 1>&2\r\nexit /b 1",
            "echo 'no oauth token found for github.com' >&2\nexit 1",
        );
        let failing = fake_gh(
            dir.path(),
            "failing",
            "echo gho_fake\r\nexit /b 1",
            "echo gho_fake\nexit 1",
        );
        let silent = fake_gh(dir.path(), "silent", "exit /b 0", "exit 0");
        let two_words = fake_gh(
            dir.path(),
            "two-words",
            "echo gho_fake and more",
            "echo 'gho_fake and more'",
        );
        let missing = dir.path().join("missing");
        for gh in [&not_signed_in, &failing, &silent, &two_words, &missing] {
            let token = token_from(&gh_at(gh, GH_WAIT)).await;
            assert_eq!(token, None, "{}", gh.display());
        }

        // Answers only once `go` is there, or ends with its folder.
        let slow = fake_gh(
            dir.path(),
            "slow",
            ":wait\r\nif not exist \"%~dp0\" exit /b 1\r\nif not exist \"%~dp0go\" goto wait\r\n\
             echo done> \"%~dp0finished\"\r\necho gho_fake",
            "until [ -e \"${0%/*}/go\" ]; do [ -d \"${0%/*}\" ] || exit 1; sleep 0.1; done\n\
             echo done > \"${0%/*}/finished\"\necho gho_fake",
        );
        let slow = gh_at(&slow, Duration::from_secs(2));
        assert_eq!(token_from(&slow).await, None);
        // It is left to finish, as it may be renewing its sign-in.
        fs::write(dir.path().join("go"), "").unwrap();
        let started = std::time::Instant::now();
        while !dir.path().join("finished").exists() {
            assert!(started.elapsed() < Duration::from_secs(60), "gh was ended");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// An agent that finds another process installing a release where it runs from waits for
    /// it, up to the limit, then finds the release it installed; past the limit it says
    /// "try again".
    #[tokio::test(start_paused = true)]
    async fn an_agent_waits_for_another_install_up_to_the_limit_then_finds_its_release() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(BINARY);
        fs::write(&exe, "proofkin 0.1.0").unwrap();
        let read = async |path: &Path| -> Result<String> { Ok(fs::read_to_string(path)?) };
        let version: Version = "0.2.0".parse().unwrap();

        let other = lock_installation(&exe).unwrap();
        let started = tokio::time::Instant::now();
        let Err(error) = lock_for_agent(&exe, version, &read).await else {
            panic!("the lock was held");
        };
        assert!(started.elapsed() >= INSTALL_WAIT);
        assert!(error.to_string().ends_with(INSTALL_BUSY), "{error:#}");

        let installer = async {
            tokio::time::sleep(INSTALL_WAIT / 2).await;
            fs::write(&exe, "proofkin 0.2.0").unwrap();
            drop(other);
        };
        let (locked, ()) = tokio::join!(lock_for_agent(&exe, version, &read), installer);
        assert!(matches!(locked.unwrap(), Locked::Installed(_)));

        let older: Version = "0.1.5".parse().unwrap();
        assert!(matches!(
            lock_for_agent(&exe, older, &read).await.unwrap(),
            Locked::Install(_)
        ));
    }

    /// Another agent of the install goes back from the version while this one waits for the lock.
    #[tokio::test]
    async fn an_agent_doesnt_take_a_version_that_failed_while_it_waited_for_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        profile.save().unwrap();
        let version: Version = "0.2.0".parse().unwrap();
        let print = "echo proofkin 0.2.0";
        let exe = fake_gh(home.path(), "installed", print, print);
        let updater = ReleaseUpdater {
            repo: "test/proofkin",
            // Nothing answers there.
            api_base: Url::parse("http://127.0.0.1:1/").unwrap(),
            token: None,
            token_env: "GH_TOKEN",
            command: RestartCommand {
                exe: exe.clone(),
                args: Vec::new(),
                profile: profile.name.clone(),
            },
            profile: profile.clone(),
            trust: attestation::TrustRoot::sigstore(),
        };
        let other = lock_installation(&exe.canonicalize().unwrap()).unwrap();
        let goes_back = async {
            deploys::fail(&profile, version, deploys::Kind::Start, "exit code: 1").unwrap();
            drop(other);
        };
        let (installed, ()) = tokio::join!(updater.install(version), goes_back);
        let Err(error) = installed else {
            panic!("it took the version that failed");
        };
        assert!(
            error.to_string().contains("v0.2.0 isn't installed again"),
            "{error:#}"
        );
    }

    /// The updater an agent installs releases with, idle or at a boss's request, looks them
    /// up where its owner says now.
    #[tokio::test]
    async fn an_agent_finds_releases_at_the_mirror_its_owner_names() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let mirror = axum::Router::new().route(
            "/repos/mirror/proofkin/releases/latest",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({"tag_name": "v9.0.0", "assets": []}))
            }),
        );
        tokio::spawn(async move { axum::serve(listener, mirror).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let updater = ReleaseUpdater {
            repo: "test/proofkin",
            api_base,
            token: None,
            token_env: "GH_TOKEN",
            command: RestartCommand {
                exe: home.path().join(BINARY),
                args: Vec::new(),
                profile: profile.name.clone(),
            },
            profile: profile.clone(),
            trust: attestation::TrustRoot::sigstore(),
        };
        let error = updater.latest_release().await.unwrap_err();
        assert!(
            format!("{error:#}").contains("no release latest in test/proofkin"),
            "{error:#}"
        );
        let source: ReleaseSource = "mirror/proofkin".parse().unwrap();
        profile.set_release_source(Some(&source)).unwrap();
        assert_eq!(
            updater.latest_release().await.unwrap(),
            "9.0.0".parse::<Version>().unwrap()
        );
    }
}
