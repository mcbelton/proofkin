//! Per-agent identities. Each profile has its own Copilot, Claude and Codex home
//! directories and its own credentials, so agents can be signed in to different
//! accounts and never fall back to the machine-wide sign-in.
//!
//! Layout: `<root>/profiles/<name>/{profile.json, copilot/, claude/, codex/}` where
//! `<root>` is `$PROOFKIN_HOME` or `~/.proofkin`. Secrets (GitHub tokens, Anthropic
//! keys) for default profiles are kept in the OS credential store when available. Profiles
//! opened in other folders use their own `secrets/` files unless the credential store is
//! explicitly requested.
//!
//! Installs from before the rename keep working: `~/.p2pagents` stays the root while
//! there is no `~/.proofkin`, `P2PAGENTS_*` settings still apply when the `PROOFKIN_*`
//! one is unset, and secrets stored under service `p2pagents` are read (and copied
//! forward), so agent identities and their endpoint ids don't change.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::llm::Provider;
use crate::llm::policy::PRIVATE_OUTPUTS;
use crate::pulls::peer_approve::{AutoApprove, AutoPolicy};

/// Set for every process a model runs or that runs for one, its checks too: what only the
/// profile's owner may do is refused there (#4742, see [`run_by_a_model`]).
pub const MODEL_SHELL_VAR: &str = "PROOFKIN_MODEL_SHELL";

/// Whether a model or a check started this process, as [`MODEL_SHELL_VAR`] says. A model could
/// unset it, so a command that relies on it also asks the owner on a terminal.
pub fn run_by_a_model() -> bool {
    std::env::var_os(MODEL_SHELL_VAR).is_some()
}

/// Inherited credential/config variables that must not leak into an agent's
/// provider processes; each agent sets its own instead. Its work folder (`PROOFKIN_WORK_DIR`,
/// see [`WORK_DIR_VAR`]) stays its own too, so the tests a check runs never put their profiles'
/// worktrees in it.
pub const INHERITED_CREDENTIAL_VARS: &[&str] = &[
    "COPILOT_GITHUB_TOKEN",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "COPILOT_HOME",
    "COPILOT_GH_HOST",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CODEX_HOME",
    WORK_DIR_VAR,
];

/// The variable that names the work folder of the profiles that set none of their own (see
/// [`Profile::work_dir`]).
pub const WORK_DIR_VAR: &str = "PROOFKIN_WORK_DIR";

/// The folder of a profile's worktrees, in its work folder (see [`Profile::work_dir`]), and
/// next to the profiles folder as `.proofkin-worktrees`.
pub const WORKTREES: &str = "worktrees";
/// The folder of a profile's clones of its linked repositories: `repos` in its work folder,
/// `.proofkin-repos` next to the profiles folder.
pub const REPOS: &str = "repos";

/// The folder a profile's worktrees and clones live in (#2268, see [`crate::work_dir`]):
/// `<path>/worktrees/<profile>` and `<path>/repos/<profile>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkDir {
    pub path: PathBuf,
    pub from: WorkDirFrom,
}

/// What set a profile's [`WorkDir`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkDirFrom {
    /// The profile's own setting (`proofkin profile set work-dir`), which wins.
    Profile,
    /// `PROOFKIN_WORK_DIR`, for the profiles of the Proofkin home that set none.
    Env,
}

/// Where profile secrets (identity key, tokens, API keys) are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretStore {
    /// The OS credential store (Windows Credential Manager, macOS Keychain,
    /// Linux Secret Service).
    Keyring,
    /// Owner-only files in `<profile>/secrets/`: used for profiles outside the default
    /// profiles folder, when no OS credential store is available, or with
    /// `PROOFKIN_SECRET_STORE=file`.
    Files,
}

impl SecretStore {
    pub fn for_profile(profile: &Profile) -> Self {
        Self::for_profile_in(profile, home_setting().as_deref())
    }

    /// [`SecretStore::for_profile`] in a process whose `PROOFKIN_HOME` is `home`.
    fn for_profile_in(profile: &Profile, home: Option<&OsStr>) -> Self {
        match env_setting("SECRET_STORE").as_deref() {
            Some("file") => Self::Files,
            Some("keyring") => Self::Keyring,
            _ if !profile.is_in_default_profiles_folder_in(home) => Self::Files,
            _ if test_keyring::entries().is_some() || keyring::Entry::store_status().is_ok() => {
                Self::Keyring
            }
            _ => Self::Files,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Keyring => "OS credential store",
            Self::Files => "owner-only files in the profile's secrets folder",
        }
    }
}

/// An in-memory stand-in for the OS credential store, for tests that must not touch the
/// machine's real one: once [`enable`](test_keyring::enable)d, this process keeps the
/// secrets it would keep in the OS credential store here instead.
#[doc(hidden)]
pub mod test_keyring {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

    type Entries = BTreeMap<(String, String), String>;

    static ENTRIES: OnceLock<Mutex<Entries>> = OnceLock::new();

    pub fn enable() {
        ENTRIES.get_or_init(Default::default);
    }

    /// Forgets every secret kept in the test keyring.
    pub fn clear() {
        if let Some(mut entries) = entries() {
            entries.clear();
        }
    }

    /// The secret kept under `service` for `account`.
    pub fn get(service: &str, account: &str) -> Option<String> {
        entries()?
            .get(&(service.to_owned(), account.to_owned()))
            .cloned()
    }

    /// Keeps `value` under `service` for `account`, enabling the test keyring.
    pub fn set(service: &str, account: &str, value: &str) {
        enable();
        if let Some(mut entries) = entries() {
            entries.insert((service.to_owned(), account.to_owned()), value.to_owned());
        }
    }

    pub(super) fn entries() -> Option<MutexGuard<'static, Entries>> {
        Some(
            ENTRIES
                .get()?
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
}

/// How the OS credential store shows the entry of `account` under `service`: Windows
/// Credential Manager's target name, elsewhere the service and account.
fn keyring_target(service: &str, account: &str) -> String {
    if cfg!(windows) {
        format!("{account}.{service}")
    } else {
        format!("{service} ({account})")
    }
}

/// Where a profile's secrets are kept in the OS credential store: `current`, then the
/// services they may have been kept under before, read (and copied forward) when
/// `current` has none.
struct KeyringServices {
    current: String,
    older: Vec<String>,
}

impl KeyringServices {
    fn all(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.current.as_str()).chain(self.older.iter().map(String::as_str))
    }
}

/// Writes `value` to `path`, readable only by the current user (0600 on Unix,
/// inheriting the user-profile ACL on Windows). Nobody reads it half-written.
fn write_private_file(path: &Path, value: &str) -> Result<()> {
    let dir = path.parent().expect("secret files live in a folder");
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    crate::store::write_atomic_private(path, value.as_bytes())
}

/// The setting (`PROOFKIN_IDENTITY_FILE`) naming the file an agent's identity key comes from
/// when there is no key store, such as in a container (see [`Profile::identity_file`]).
pub const IDENTITY_FILE: &str = "IDENTITY_FILE";

/// Reads an identity key, 64 hex digits (such as `openssl rand -hex 32` prints), from `path`:
/// a file or secret mounted read-only for an agent without a key store. On Unix only its
/// owner may have access to it (mode 600 or 400): a file its group or other users may read
/// or change is refused. No error shows the key or the file's text.
pub fn read_identity_file(path: &Path) -> Result<iroh::SecretKey> {
    let shown = path.display();
    let metadata = std::fs::metadata(path)
        .with_context(|| format!("reading the identity file {shown} (PROOFKIN_IDENTITY_FILE)"))?;
    if !metadata.is_file() {
        bail!("the identity file {shown} (PROOFKIN_IDENTITY_FILE) is not a file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            bail!(
                "the identity file {shown} (PROOFKIN_IDENTITY_FILE) is readable by others \
                 (mode {mode:03o}): give it to the user the agent runs as, readable by that \
                 user alone (chmod 600 {shown})"
            );
        }
    }
    let bytes = std::fs::read(path)
        .with_context(|| format!("reading the identity file {shown} (PROOFKIN_IDENTITY_FILE)"))?;
    let text = std::str::from_utf8(&bytes).unwrap_or("").trim();
    data_encoding::HEXLOWER_PERMISSIVE
        .decode(text.as_bytes())
        .ok()
        .and_then(|key| <[u8; 32]>::try_from(key).ok())
        .map(|key| iroh::SecretKey::from_bytes(&key))
        .ok_or_else(|| {
            anyhow!(
                "the identity file {shown} (PROOFKIN_IDENTITY_FILE) doesn't hold an identity \
                 key: 64 hex digits, such as openssl rand -hex 32 prints"
            )
        })
}

/// Setting `PROOFKIN_<name>` from the environment, or `P2PAGENTS_<name>` (its name
/// before the rename) when that's unset. Empty values count as unset.
pub fn env_setting(name: &str) -> Option<String> {
    env_setting_os(name).map(|v| v.to_string_lossy().into_owned())
}

/// [`env_setting`] for values that may not be Unicode (paths).
pub fn env_setting_os(name: &str) -> Option<OsString> {
    env_setting_in(&process_env, name)
}

/// Reads an environment variable by its name: the process's own (see [`process_env`]), or
/// another, as a test gives it.
pub type Env = dyn Fn(&str) -> Option<OsString> + Send + Sync;

/// The process's environment variable `name`.
pub fn process_env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// [`env_setting_os`], read in the environment `env`.
pub fn env_setting_in(env: &Env, name: &str) -> Option<OsString> {
    [format!("PROOFKIN_{name}"), format!("P2PAGENTS_{name}")]
        .iter()
        .find_map(|var| env(var).filter(|v| !v.is_empty()))
}

pub const DEFAULT_GITHUB_HOST: &str = "github.com";

/// Secret store key of the integration token (see [`Profile::integration_token`]).
const INTEGRATION_TOKEN: &str = "integration-token";
const TELEMETRY_HEADER: &str = "telemetry-header";
/// Secret store key of the audit sink's header value (see [`crate::audit_export`]).
const AUDIT_SINK_HEADER: &str = "audit-sink-header";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub enum CopilotAuth {
    /// Token of an account signed in to the GitHub CLI, read from it each time it is used.
    Gh { user: String, host: String },
    /// Token stored in the OS credential store.
    Token { host: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub enum ClaudeAuth {
    /// `claude auth login` inside this profile's Claude config dir.
    Login,
    /// Anthropic API key in the OS credential store.
    ApiKey,
    /// Long-lived OAuth token (`claude setup-token`) in the OS credential store.
    OauthToken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub enum CodexAuth {
    /// `codex login` (ChatGPT or API key) inside this profile's Codex home.
    Login,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "kebab-case")]
pub enum GithubAuth {
    /// An account signed in to the GitHub CLI; its token is fetched when needed.
    Gh { user: String, host: String },
}

/// Secret store key of the Work IQ refresh token.
const WORKIQ_TOKEN: &str = "workiq";
/// Secret store key of the SSH signing key that proves the owner's GitHub account.
const ACCOUNT_SIGNING_KEY: &str = "github-signing-key";

/// How a profile reaches Work IQ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WorkIqConnection {
    /// Proofkin signs in to Entra ID itself, with the organization's own client app.
    Hosted { tenant: String, client_id: String },
    /// Microsoft's Work IQ CLI over stdio; it signs in by itself.
    Cli {
        /// The account the CLI signs in with (`workiq mcp --account`); none: the CLI's own
        /// default account.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        /// Where the CLI is, as found when the profile signed in: an agent's PATH may not
        /// have it (npm keeps global commands in its own folder, which a Node version manager
        /// leaves off the PATH). None: looked for when it starts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        program: Option<PathBuf>,
    },
}

/// A profile's Work IQ account. Nothing secret: the refresh token is in the secret store
/// (see [`Profile::workiq_refresh_token`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkIqAccount {
    pub connection: WorkIqConnection,
    /// The user's principal name (UPN).
    pub upn: String,
    pub display_name: String,
    pub tenant_id: String,
    /// When the account was added, in seconds since the Unix epoch.
    pub added: u64,
}

/// Most Work IQ calls a day, when the profile sets none.
pub const DEFAULT_WORKIQ_CALLS_PER_DAY: u32 = 200;
/// Most Work IQ calls in one run, when the profile sets none.
pub const DEFAULT_WORKIQ_CALLS_PER_RUN: u32 = 25;

/// A profile's Work IQ call budgets (see docs/work-iq.md, section 9). A limit that is not
/// set has its default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkIqBudget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls_per_day: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls_per_run: Option<u32>,
}

impl WorkIqBudget {
    pub fn per_day(&self) -> u32 {
        self.calls_per_day.unwrap_or(DEFAULT_WORKIQ_CALLS_PER_DAY)
    }

    pub fn per_run(&self) -> u32 {
        self.calls_per_run.unwrap_or(DEFAULT_WORKIQ_CALLS_PER_RUN)
    }
}

/// How long a change in a digital worker's task waits for its owner's sign-off, in minutes of
/// awake time, when the profile sets none.
pub const DEFAULT_WORKIQ_CHANGE_WAIT_MINUTES: u32 = 5;
/// The shortest wait for a change's sign-off, in minutes.
pub const MIN_WORKIQ_CHANGE_WAIT_MINUTES: u32 = 1;
/// The longest wait for a change's sign-off, in minutes.
pub const MAX_WORKIQ_CHANGE_WAIT_MINUTES: u32 = 10;

/// That a profile allows Microsoft 365 changes (see [`ProfileConfig::workiq_changes`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkIqChanges {
    /// How long a change in a digital worker's task for its owner waits for the owner's
    /// sign-off, in minutes (1 to 10; 5 when not set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_minutes: Option<u32>,
}

impl WorkIqChanges {
    /// The wait for a change's sign-off in minutes, within 1 to 10.
    pub fn wait_minutes(&self) -> u32 {
        self.wait_minutes
            .unwrap_or(DEFAULT_WORKIQ_CHANGE_WAIT_MINUTES)
            .clamp(
                MIN_WORKIQ_CHANGE_WAIT_MINUTES,
                MAX_WORKIQ_CHANGE_WAIT_MINUTES,
            )
    }

    /// The wait for a change's sign-off.
    pub fn wait(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(self.wait_minutes()) * 60)
    }

    /// The wait `text` gives, in minutes: `5m` or `5`, from 1 to 10.
    pub fn parse_wait(text: &str) -> std::result::Result<u32, String> {
        let minutes = text.trim();
        let minutes = minutes.strip_suffix('m').unwrap_or(minutes).trim();
        let range = MIN_WORKIQ_CHANGE_WAIT_MINUTES..=MAX_WORKIQ_CHANGE_WAIT_MINUTES;
        match minutes.parse::<u32>() {
            Ok(minutes) if range.contains(&minutes) => Ok(minutes),
            _ => Err(format!(
                "the wait for a change's sign-off is {MIN_WORKIQ_CHANGE_WAIT_MINUTES} to \
                 {MAX_WORKIQ_CHANGE_WAIT_MINUTES} minutes, like 5m, not {text:?}"
            )),
        }
    }
}

/// Where a profile's sign-off notices go (see [`ProfileConfig::workiq_notices`]): in
/// profile.json `{"to": "mail"}` or `{"to": "teams", "chat": "<id>"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "lowercase")]
pub enum WorkIqNotices {
    /// Mail to the signed-in account's own address.
    Mail,
    /// A message in a Teams chat the account is a member of.
    Teams { chat: String },
}

impl WorkIqNotices {
    /// Where notices go, in words: `by mail to <address>` or `in Teams chat <id>`.
    pub fn describe(&self, address: &str) -> String {
        match self {
            WorkIqNotices::Mail => format!("by mail to {address}"),
            WorkIqNotices::Teams { chat } => format!("in Teams chat {chat}"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PlanMerge {
    #[default]
    Owner,
    Auto,
}

impl PlanMerge {
    fn is_owner(&self) -> bool {
        *self == Self::Owner
    }
}

/// How the boss's automatic merges take turns in a repository (`proofkin plans merge-queue`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PlanMergeQueue {
    /// One ready pull request at a time per repository, in the order they became ready,
    /// each merged only once its passing CI ran on a commit containing the current base.
    #[default]
    Strict,
    /// Each ready pull request merges as soon as its CI passed, as before the queue.
    Off,
}

impl PlanMergeQueue {
    fn is_strict(&self) -> bool {
        *self == Self::Strict
    }
}

/// How many ready pull requests of a repository the strict merge queue tests together in
/// one batch when the profile doesn't say (#1174).
pub const DEFAULT_MERGE_BATCH: u32 = 4;

/// How long after main really broke, with no fix merged, the boss proposes a revert when the
/// profile doesn't say (#1879): 2 hours.
pub const DEFAULT_FIX_MAIN_REVERT_MINS: u32 = 120;

/// Where a plan step runs the checks its folder's pull request CI also runs (the folder's
/// `ci_checks`), when the step's work goes to a pull request step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PlanChecks {
    /// On the worker, before the pull request.
    #[default]
    Local,
    /// Left to the pull request's CI.
    Ci,
    /// Whichever finished them faster in the last runs; CI while either time is unknown.
    Auto,
}

impl PlanChecks {
    fn is_local(&self) -> bool {
        *self == Self::Local
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Ci => "ci",
            Self::Auto => "auto",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "local" => Some(Self::Local),
            "ci" => Some(Self::Ci),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// When Proofkin may prevent idle system sleep while it has work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum KeepAwake {
    #[default]
    PluggedIn,
    Always,
    Off,
}

impl KeepAwake {
    fn is_plugged_in(&self) -> bool {
        *self == Self::PluggedIn
    }
}

/// Whose priority above normal starts their tasks ahead of other bosses' tasks waiting for this
/// agent's slots (#1839, `proofkin agent limits --honor-priority`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum HonorPriority {
    /// Only your own bosses': another person's boss's tasks wait as normal among the others',
    /// its priority ordering only its own tasks.
    #[default]
    Own,
    /// Every boss's.
    All,
}

impl HonorPriority {
    fn is_own(&self) -> bool {
        *self == Self::Own
    }

    /// In words, as `proofkin agent limits` says it.
    pub fn summary(self) -> &'static str {
        match self {
            Self::Own => {
                "your own bosses' priority starts their tasks ahead of others'; another person's boss's tasks wait as normal among them (--honor-priority own)"
            }
            Self::All => {
                "every boss's priority starts its tasks ahead of others' (--honor-priority all)"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityChoice {
    Owner,
    Peer,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copilot: Option<CopilotAuth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude: Option<ClaudeAuth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<CodexAuth>,
    /// GitHub account for repositories (clone, sync, push branches, open PRs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<GithubAuth>,
    /// Self-hosted relays and lookup its agents use instead of n0's (`proofkin network`).
    #[serde(
        default,
        skip_serializing_if = "crate::network::NetworkServices::is_empty"
    )]
    pub network: crate::network::NetworkServices,
    /// Ask GitHub Copilot to review the pull requests this profile's plans open, on any of its
    /// owner's own peers (#1282), and the ones it opens for its own plans.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copilot_review: bool,
    /// Don't automatically resume plans that stop for a machine reason.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_resume_off: bool,
    /// Turn Fix main first off (#1879, `proofkin plans fix-main-first off`): the boss takes the
    /// open `P0` issues of its linked repositories as urgent work, tells a flaky test from a real
    /// break and drafts and starts the plan that fixes it (see [`crate::fix_main`]). Without
    /// this or [`ProfileConfig::fix_main_first_on`], it is on only for an agent that runs plans
    /// for its owner (#2347, see [`crate::fix_main::on`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fix_main_first_off: bool,
    /// Turn Fix main first on (#2347, `proofkin plans fix-main-first on`), also for an agent that
    /// runs no plans for its owner, as a worker does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fix_main_first_on: bool,
    /// How long after the boss found main really broken it proposes reverting the pull request
    /// that broke it, when no fix merged meanwhile (#1879, `proofkin plans fix-main-first on
    /// --revert-after MINUTES`): [`DEFAULT_FIX_MAIN_REVERT_MINS`] when none. The revert always
    /// asks the owner first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_main_revert_after_mins: Option<u32>,
    #[serde(default, skip_serializing_if = "KeepAwake::is_plugged_in")]
    pub keep_awake: KeepAwake,
    /// Let the boss's model answer local plan sign-offs for the owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate_signoffs: bool,
    /// Let the boss approve, for the owner, sharing a knowledge topic with a peer outside the
    /// topic's sharing scope (#1551): only a topic without labels (no Microsoft 365 mark) that
    /// isn't marked personal, never a skill, a labeled topic or a personal one (see
    /// [`crate::knowledge::scope::Part::delegable`]). Off by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate_knowledge: bool,
    /// Ask older peers that allow upgrades to install this agent's release.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub upgrade_peers: bool,
    /// Install newer Proofkin releases when idle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub install_releases: bool,
    /// Where this agent's upgrades find releases instead of `PROOFKIN_RELEASE_SOURCE`, else
    /// the repository that built it: a GitHub repository or an https:// address
    /// (`proofkin plans release-source`, [`crate::upgrade::ReleaseSource`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_source: Option<String>,
    /// Where this agent sends its audit records as they're written, instead of
    /// `PROOFKIN_AUDIT_SINK` (`proofkin audit --export`, [`crate::audit_export`]): a file, a
    /// syslog server or an HTTPS endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_sink: Option<String>,
    /// The name of the header sent to an HTTPS audit sink; its value is in the secret store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_sink_header: Option<String>,
    /// The newest release a boss may ask this agent to install (`proofkin plans upgrade-pin`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_pin: Option<crate::upgrade::Version>,
    /// Minutes a peer's upgrade request waits for an idle moment before this boss drains
    /// the peer (`proofkin plans upgrade-drain`, #1163): unset is an hour, 0 is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_drain_minutes: Option<u32>,
    /// Minutes a peer's upgrade request waits before this boss hands the peer's pull request
    /// rounds to other members of their squads (`proofkin plans upgrade-round-drain`, #2898):
    /// unset is 3 hours, 0 is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_round_drain_minutes: Option<u32>,
    /// Finish accepted work, but do not take new work from peers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub standby: bool,
    /// An absent choice with `paused` set is an owner pause from an older profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_choice: Option<AvailabilityChoice>,
    /// The controller whose pause or standby is still in effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_requester: Option<iroh::EndpointId>,
    /// Who merges ready pull requests from this profile's own plan runs.
    #[serde(default, skip_serializing_if = "PlanMerge::is_owner")]
    pub plan_merge: PlanMerge,
    /// Whether automatic merges wait their turn in each repository's merge queue.
    #[serde(default, skip_serializing_if = "PlanMergeQueue::is_strict")]
    pub plan_merge_queue: PlanMergeQueue,
    /// How many ready pull requests of a repository the strict merge queue tests together
    /// (`proofkin plans merge-queue strict --batch <n>`, #1174): none means
    /// [`DEFAULT_MERGE_BATCH`]; 1 merges them one at a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_merge_queue_batch: Option<u32>,
    /// Who held every merge of this profile's plan runs, and when (`proofkin plans merge
    /// freeze`, #1125): none merges until thawed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_merge_freeze: Option<crate::plan::Pause>,
    /// Leave a pull request step's CI running on a head that conflicts with its base
    /// (`proofkin plans cancel-ci-on-conflict off`); by default the step cancels it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan_cancel_ci_on_conflict_off: bool,
    /// Where this profile's plan steps run the checks their folder's pull request CI also
    /// runs (`proofkin plan checks`); a plan's `checks:` header overrides it.
    #[serde(default, skip_serializing_if = "PlanChecks::is_local")]
    pub plan_checks: PlanChecks,
    /// Where the steps of each folder named, by its name, run those checks, over
    /// [`Self::plan_checks`] (#2622); a plan's `checks:` header overrides it too.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub plan_checks_folders: std::collections::BTreeMap<String, PlanChecks>,
    /// How many minutes a plan step waits for room before it moves up one priority (#1839):
    /// none is two hours ([`crate::plan::priority::DEFAULT_RAISE_AFTER`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_raise_after_minutes: Option<u32>,
    /// How many minutes this boss's placement skips a peer for a model the peer's provider
    /// refused when a session started there (`proofkin plans model-refusal`, #1963): none is
    /// 30 ([`crate::model_refusals::DEFAULT_WAIT`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_model_refusal_minutes: Option<u32>,
    /// Keep work off this machine (`proofkin machine work off`): no squad, `#any` or
    /// fallback step of this boss's plans goes to an agent on the boss's own machine, even
    /// when no member elsewhere can run it; such a step waits and says why.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work_off: bool,
    /// The owner allows CI fixes on this worker to install CI's Rust release.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub install_ci_rust: bool,
    /// Whether this agent brings the tools its models' shells need and its Windows machine
    /// lacks, PowerShell 7, Node.js and Python, when it starts (#4895). None: it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bring_tools: Option<bool>,
    /// Whether this machine is company-managed, as its owner set it (`proofkin agent device
    /// managed|personal`, #2311): it wins over what the agent finds out (see [`crate::device`]).
    /// None: the agent finds it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<crate::device::Management>,
    /// The Microsoft Dev Box this machine is, as its owner set it (`proofkin agent devbox`,
    /// #886). None: the agent tells its bosses of no Dev Box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devbox: Option<crate::device::DevBox>,
    /// The GitHub accounts its owner marks as work accounts (`proofkin github work`, #2311):
    /// the repositories reached with one are work repositories, which stay on managed machines
    /// (see [`crate::work_guard`]). A digital worker uses its owner's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work_accounts: Vec<crate::repo_account::WorkAccount>,
    /// Let the boss apply its own proposals for its peers' limits, within their owners'
    /// ranges (the Plans card's "Automatic limits", #1114); off, it only proposes them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan_auto_limits: bool,
    /// Whether this agent may approve peers' pull requests automatically (`proofkin share
    /// approve-auto`, #1209): forbidden, `auto` is refused and asks its owner where it was
    /// set. An enterprise may forbid it for every profile (see [`Profile::auto_approvals`]).
    #[serde(default, skip_serializing_if = "AutoApprove::is_allowed")]
    pub approve_auto: AutoApprove,
    /// Set for a digital worker: the profile whose accounts it runs on (see
    /// [`Profile::account_profile`]). It has no sign-ins of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// What this agent is for (e.g. "test engineer"); shown to peers and given to
    /// the model with every task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The owner's name, as they want people to read it, like "Belton Albert" (`proofkin
    /// profile set name`, see [`Profile::display_name`]). It isn't the profile's name, which
    /// stays its ID: setting it renames nothing. None: the display name of the profile's
    /// Work IQ account, or else the profile's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The names the owner shows peers by in this agent's web UI (#1890, see
    /// [`crate::peer_names`]): real name → shown-as name, like "Office 2". Nothing of it goes
    /// to the peers; plan text, targets, squads, the CLI and audit records keep real names.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub peer_names: std::collections::BTreeMap<String, String>,
    /// For a digital worker: the providers it runs when its owner's agent starts it
    /// (see [`crate::workers`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<Provider>,
    /// For a digital worker: its owner's agent starts it whenever it starts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start_with_owner: bool,
    /// Microsoft 365 work context through Work IQ (see docs/work-iq.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workiq: Option<WorkIqAccount>,
    /// For a digital worker: its owner turned on its use of the owner's Work IQ account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workiq_from_owner: bool,
    /// For a digital worker: the skills of its owner's it follows in every task, by name (see
    /// [`crate::workers::instructions`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Limits on the Work IQ calls this profile makes. Kept apart from the account so they
    /// survive signing out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workiq_budget: Option<WorkIqBudget>,
    /// Set, this profile allows Microsoft 365 changes (docs/work-iq.md, section 7): a plan's
    /// `@workiq apply=STEP` step makes the changes step STEP proposed, once its owner signed
    /// them off, and a digital worker's task for its owner, in a folder whose Work IQ server
    /// allows changes, makes each change its owner signs off. Off by default
    /// (`proofkin workiq changes on|off`); the tenant's policy still applies on top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workiq_changes: Option<WorkIqChanges>,
    /// Set, a sign-off that waits for this profile's owner is also told in Microsoft 365, by
    /// mail or in a Teams chat, with the profile's Work IQ account (docs/work-iq.md, section
    /// 7). Off by default (`proofkin workiq notices off|mail|teams`). A digital worker that
    /// uses its owner's Work IQ uses its owner's setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workiq_notices: Option<WorkIqNotices>,
    /// Per provider: the model tasks that name none run on, and the models tasks may ask
    /// for (see [`crate::models`] and `proofkin models`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub models: crate::models::Models,
    /// The model and reasoning effort plans are drafted at when a request names none (#4403),
    /// apart from the tasks' in `models`. Not set: the profile's default model, at high.
    #[serde(
        default,
        skip_serializing_if = "crate::plan_draft::DraftDefaults::is_empty"
    )]
    pub plan_drafting: crate::plan_draft::DraftDefaults,
    /// What this agent remembers when it serves tasks (see [`crate::factory::memory`]): the
    /// knowledge topics put in front of each, the topic the lessons of its verified work
    /// go to, and how many days they are kept.
    #[serde(
        default,
        skip_serializing_if = "crate::factory::memory::Memory::is_empty"
    )]
    pub memory: crate::factory::memory::Memory,
    /// Host names the web UI also answers besides 127.0.0.1 and localhost, e.g. a private
    /// Microsoft Dev Tunnel's (`proofkin ui hosts`, see [`crate::ui::hosts`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_hosts: Vec<String>,
    /// The allowed hosts that take the web UI's link alone, without a GitHub sign-in
    /// (`proofkin ui hosts add --no-github-sign-in`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_hosts_link_only: Vec<String>,
    /// The client ID of the GitHub OAuth app (with Device Flow on) that tabs at an allowed
    /// host sign in with (`proofkin ui github-app`, see [`crate::ui::hosts`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_github_client_id: Option<String>,
    /// GitHub accounts that may sign in to the web UI at an allowed host besides the
    /// profile's own (`proofkin ui github-users add`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_github_accounts: Vec<String>,
    /// The private Dev Tunnel the agent set up to reach its web UI from other devices, and
    /// whether it hosts it (`proofkin ui tunnel`, see [`crate::ui::tunnel`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_tunnel: Option<UiTunnel>,
    /// This agent's limits on starting work: its memory and disk floors, processor
    /// ceiling and the machine's task budget (`proofkin agent limits`).
    #[serde(
        default,
        skip_serializing_if = "crate::protocol::ResourceLimits::is_empty"
    )]
    pub limits: crate::protocol::ResourceLimits,
    /// How far a controlling boss may change each limit (`proofkin agent limits
    /// --tasks-max 4`); those left out let it only lower the load.
    #[serde(
        default,
        skip_serializing_if = "crate::protocol::LimitRanges::is_empty"
    )]
    pub limit_ranges: crate::protocol::LimitRanges,
    /// A controlling boss's changes to the limits, in effect over the owner's own until
    /// the owner changes them or resets them (see [`ProfileConfig::effective_limits`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boss_limits: Option<BossLimits>,
    /// How long this agent keeps what its tasks leave (the model's session logs, ended tasks'
    /// branches, idle worktrees' build caches) and how large it lets a worktree's build caches
    /// grow (`proofkin agent limits --keep-session-logs 7`, see [`crate::housekeeping`]): its
    /// owner's alone. No limits request from a peer reaches them, a controlling boss's included.
    #[serde(default, skip_serializing_if = "crate::housekeeping::Limits::is_empty")]
    pub housekeeping: crate::housekeeping::Limits,
    /// Whose priority above normal starts their tasks ahead of other bosses' tasks waiting for
    /// this agent's slots (#1839, `proofkin agent limits --honor-priority`): its owner's own
    /// bosses' only, unless every boss's. Its owner's alone: no limits request from a peer
    /// reaches it.
    #[serde(default, skip_serializing_if = "HonorPriority::is_own")]
    pub honor_priority: HonorPriority,
    /// The folder this profile's worktrees and clones live in (`proofkin profile set
    /// work-dir`, #2268): `<work_dir>/worktrees/<profile>` and `<work_dir>/repos/<profile>`.
    /// It wins over `PROOFKIN_WORK_DIR`; none: that, else next to the profiles folder (see
    /// [`Profile::work_dir`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_dir: Option<PathBuf>,
}

impl ProfileConfig {
    /// How long a plan step waits for room before it moves up one priority (#1839).
    pub fn plan_raise_after(&self) -> std::time::Duration {
        self.plan_raise_after_minutes
            .map_or(crate::plan::priority::DEFAULT_RAISE_AFTER, |minutes| {
                std::time::Duration::from_secs(u64::from(minutes) * 60)
            })
    }

    /// How long this boss's placement skips a peer for a model its provider refused (#1963).
    pub fn model_refusal_wait(&self) -> std::time::Duration {
        self.plan_model_refusal_minutes
            .map_or(crate::model_refusals::DEFAULT_WAIT, |minutes| {
                std::time::Duration::from_secs(u64::from(minutes.max(1)) * 60)
            })
    }

    /// How many ready pull requests of a repository the strict merge queue tests together.
    pub fn merge_batch(&self) -> u32 {
        self.plan_merge_queue_batch
            .unwrap_or(DEFAULT_MERGE_BATCH)
            .max(1)
    }

    /// Fix main first as its owner set it: on, off, or none when they didn't, which leaves it to
    /// the default (see [`crate::fix_main::on`]).
    pub fn fix_main_first(&self) -> Option<bool> {
        if self.fix_main_first_off {
            Some(false)
        } else if self.fix_main_first_on {
            Some(true)
        } else {
            None
        }
    }

    /// How long after main really broke, with no fix merged, the boss proposes a revert (see
    /// [`ProfileConfig::fix_main_revert_after_mins`]).
    pub fn fix_main_revert_after(&self) -> std::time::Duration {
        let mins = self
            .fix_main_revert_after_mins
            .unwrap_or(DEFAULT_FIX_MAIN_REVERT_MINS)
            .max(1);
        std::time::Duration::from_secs(u64::from(mins) * 60)
    }

    /// The limits the agent works by: its owner's, with a controlling boss's changes.
    pub fn effective_limits(&self) -> crate::protocol::ResourceLimits {
        match &self.boss_limits {
            Some(boss) => self.limits.with(&boss.limits),
            None => self.limits,
        }
    }

    /// Where the steps in `folder` run the checks its pull request CI also runs, unless their
    /// plan's `checks:` says: the folder's own setting, else [`Self::plan_checks`].
    pub fn plan_checks_in(&self, folder: Option<&str>) -> PlanChecks {
        folder
            .and_then(|folder| self.plan_checks_folders.get(folder))
            .copied()
            .unwrap_or(self.plan_checks)
    }

    /// Where [`Self::plan_checks_in`] comes from (#2622): with a `folder`, its own setting,
    /// else inherited from Where CI's checks run; without, Where CI's checks run's own, against
    /// its default (on the worker).
    pub fn plan_checks_origin(&self, folder: Option<&str>) -> crate::overrides::Origin {
        use crate::overrides::{Level, Origin, Parent};
        match folder {
            Some(folder) => Origin::of(
                self.plan_checks_in(Some(folder)),
                self.plan_checks,
                self.plan_checks_folders
                    .contains_key(folder)
                    .then_some(Level::Folder),
                Parent::Setting(PLAN_CHECKS_SETTING.to_owned()),
            ),
            None => Origin::against_default(self.plan_checks, PlanChecks::default(), Level::Agent),
        }
    }
}

/// The setting [`ProfileConfig::plan_checks`] is, as Settings names it.
pub const PLAN_CHECKS_SETTING: &str = "Where CI's checks run";

/// The limits a controlling boss set, within the owner's ranges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BossLimits {
    /// The boss's name and endpoint ID when it set them.
    pub name: String,
    pub id: String,
    pub limits: crate::protocol::ResourceLimits,
}

/// How long a peer's upgrade request waits for an idle moment when nothing says otherwise.
pub const DEFAULT_UPGRADE_DRAIN: std::time::Duration = std::time::Duration::from_secs(3600);

/// How long a step pinned to a peer that drains to upgrade waits for the upgrade once the
/// peer's last running step ended (#4163). It then starts there on the old version. Fixed: no
/// setting changes it.
pub const UPGRADE_IDLE_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// How long a peer's upgrade request waits before its pull request rounds go to other members,
/// when nothing says otherwise (#2898).
pub const DEFAULT_UPGRADE_ROUND_DRAIN: std::time::Duration =
    std::time::Duration::from_secs(3 * 3600);

impl ProfileConfig {
    /// How long a peer's upgrade request waits for an idle moment before this boss stops
    /// placing new squad, `#any` and fallback steps on it; `None` when it never does.
    pub fn upgrade_drain(&self) -> Option<std::time::Duration> {
        match self.upgrade_drain_minutes {
            None => Some(DEFAULT_UPGRADE_DRAIN),
            Some(0) => None,
            Some(minutes) => Some(std::time::Duration::from_secs(u64::from(minutes) * 60)),
        }
    }

    /// How long a peer's upgrade request waits, from when it was first asked, before this boss
    /// hands the peer's pull request rounds to other members of their squads (#2898); `None`
    /// when it never does.
    pub fn upgrade_round_drain(&self) -> Option<std::time::Duration> {
        match self.upgrade_round_drain_minutes {
            None => Some(DEFAULT_UPGRADE_ROUND_DRAIN),
            Some(0) => None,
            Some(minutes) => Some(std::time::Duration::from_secs(u64::from(minutes) * 60)),
        }
    }
}

/// A private Dev Tunnel to the web UI (see [`crate::ui::tunnel`]): its ID, the host name it
/// is reached at (allowed for the web UI with a GitHub sign-in), the local port it forwards,
/// and whether the agent hosts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTunnel {
    pub id: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub on: bool,
}

/// How often, 10 ms apart, an agent that starts finds only looks at its profile's lock in the
/// way before it says so (see [`Profile::hold_instance`]).
const INSTANCE_LOOKS: u32 = 500;

/// Held while an agent runs with a profile, so a profile runs in one agent at a
/// time (two would share one identity). Released when dropped or when the process
/// ends, however it ends.
#[derive(Debug)]
pub struct InstanceLock {
    file: std::fs::File,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // On Unix a child being started on another thread can inherit the descriptor
        // until exec. Closing only our copy would leave the lock held in the meantime.
        if let Err(error) = self.file.unlock() {
            eprintln!("could not release the agent's instance lock: {error}");
        }
    }
}

/// What `act` on a file gives, or None when there is no such file. Tries again for a moment
/// when it fails otherwise: on Windows, another process may be replacing or deleting it.
fn retry_file<T>(mut act: impl FnMut() -> std::io::Result<T>) -> std::io::Result<Option<T>> {
    let mut tries = 0;
    loop {
        match act() {
            Ok(done) => return Ok(Some(done)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) if tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(error) => return Err(error),
        }
    }
}

/// The process that took a profile's [`InstanceLock`], as it recorded itself: its ID, and
/// when it started (seconds since the Unix epoch, as the system reports it), which tells
/// it from a later process given the same ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceProcess {
    pub pid: u32,
    pub started: u64,
}

impl InstanceProcess {
    /// This process, or None when the system doesn't say when it started.
    pub fn current() -> Option<Self> {
        Self::of(std::process::id())
    }

    /// Process `pid` while it runs, or None when the system doesn't say when it started.
    pub(crate) fn of(pid: u32) -> Option<Self> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(pid);
        let mut system = System::new().ok()?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().without_tasks(),
        );
        // One that ended stays listed until its parent reaps it.
        let started = system
            .process(pid)
            .filter(|process| crate::evidence::process_is_live(process))?
            .start_time();
        (started != 0).then_some(Self {
            pid: pid.as_u32(),
            started,
        })
    }
}

/// What [`InstanceProcess`] is saved as, with the run it is part of when an owner's agent
/// started it.
#[derive(Serialize, Deserialize)]
struct InstanceRecord {
    #[serde(flatten)]
    process: InstanceProcess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub name: String,
    pub dir: PathBuf,
    pub config: ProfileConfig,
}

/// Credentials for one agent's private Copilot CLI instance.
#[derive(Clone)]
pub struct CopilotCredentials {
    pub token: String,
    pub host: String,
    pub home: PathBuf,
}

impl fmt::Debug for CopilotCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CopilotCredentials")
            .field("token", &"<redacted>")
            .field("host", &self.host)
            .field("home", &self.home)
            .finish()
    }
}

/// Root folder for profiles and the installed bridge: `$PROOFKIN_HOME`, else
/// `~/.proofkin` (or `~/.p2pagents`, from before the rename, while that's all there is).
pub fn data_root() -> Result<PathBuf> {
    data_root_in(home_setting().as_deref())
}

/// The Proofkin home `PROOFKIN_HOME` names, as it names it.
fn home_setting() -> Option<OsString> {
    env_setting_os("HOME")
}

/// [`data_root`] in a process whose `PROOFKIN_HOME` is `home`.
fn data_root_in(home: Option<&OsStr>) -> Result<PathBuf> {
    match home {
        Some(root) => Ok(PathBuf::from(root)),
        None => default_data_root(),
    }
}

/// The Proofkin home without `PROOFKIN_HOME`.
pub(crate) fn default_data_root() -> Result<PathBuf> {
    let (current, legacy) = standard_data_roots()?;
    Ok(current_or_legacy(current, legacy))
}

/// Whether the Proofkin home this program runs with is the account's own: `PROOFKIN_HOME` is
/// unset, or names the folder it would be without it (as the sign-in service sets it), not
/// another, as each test's does.
pub fn home_is_the_accounts() -> bool {
    match home_setting() {
        None => true,
        Some(home) => default_data_root().is_ok_and(|own| same_folder(Path::new(&home), &own)),
    }
}

fn standard_data_roots() -> Result<(PathBuf, PathBuf)> {
    let home = user_home()?;
    Ok((home.join(".proofkin"), home.join(".p2pagents")))
}

fn user_home() -> Result<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .context("cannot find the home directory; set PROOFKIN_HOME")
}

/// The folder of the locks of the user's gh (see [`crate::gh_auth`]). It is beside the Proofkin
/// home, not in it: that can change from `~/.p2pagents` to `~/.proofkin` while agents run, and
/// making the second for the locks would hide the first.
pub(crate) fn gh_locks_root() -> Result<PathBuf> {
    Ok(user_home()?.join(".proofkin-gh-locks"))
}

/// `current`, unless only `legacy` (its name before the rename) exists: existing
/// installs keep their folders, and the absolute paths saved in them stay valid.
fn current_or_legacy(current: PathBuf, legacy: PathBuf) -> PathBuf {
    if !current.exists() && legacy.exists() {
        legacy
    } else {
        current
    }
}

pub fn profiles_root() -> Result<PathBuf> {
    Ok(data_root()?.join("profiles"))
}

/// Whether two paths name one folder, however each is written.
pub(crate) fn same_folder(path: &Path, other: &Path) -> bool {
    path == other
        || std::path::absolute(path)
            .is_ok_and(|path| std::path::absolute(other).is_ok_and(|other| path == other))
        || path
            .canonicalize()
            .is_ok_and(|path| other.canonicalize().is_ok_and(|other| path == other))
}

/// Whether `name` can name a profile, peer or squad: letters, digits, '-', '_' and '.',
/// at most 64 characters, not starting with '.'.
pub fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.')
}

pub fn validate_name(name: &str) -> Result<()> {
    if !name_ok(name) {
        bail!("invalid profile name {name:?}: use letters, digits, '-', '_' or '.'");
    }
    Ok(())
}

/// The longest name an owner may give themselves (see [`Profile::set_display_name`]), in
/// characters.
pub const MAX_DISPLAY_NAME_CHARS: usize = 100;

/// `text`, the name an owner gives themselves (see [`ProfileConfig::display_name`]),
/// trimmed, or none when it is empty, which clears it. Refused, saying why, when it is more
/// than one line or longer than [`MAX_DISPLAY_NAME_CHARS`] characters.
pub fn check_display_name(text: &str) -> Result<Option<String>> {
    let text = text.trim();
    ensure!(
        !text.chars().any(char::is_control),
        "your name is one line of text"
    );
    let chars = text.chars().count();
    ensure!(
        chars <= MAX_DISPLAY_NAME_CHARS,
        "your name has at most {MAX_DISPLAY_NAME_CHARS} characters, not {chars}"
    );
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

impl Profile {
    pub fn open(name: &str) -> Result<Self> {
        Self::open_in(&profiles_root()?, name)
    }

    pub fn open_in(root: &Path, name: &str) -> Result<Self> {
        validate_name(name)?;
        let dir = root.join(name);
        let file = dir.join("profile.json");
        let config = if file.is_file() {
            let text = crate::read_counts::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            serde_json::from_str(&text).with_context(|| format!("parsing {}", file.display()))?
        } else {
            ProfileConfig::default()
        };
        Ok(Self {
            name: name.to_owned(),
            dir,
            config,
        })
    }

    pub fn list() -> Result<Vec<String>> {
        Ok(Self::list_in(&profiles_root()?))
    }

    pub(crate) fn list_in(root: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path().join("profile.json").is_file() || e.path().join("peers.json").is_file()
            })
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }

    /// [`Self::list_in`], but it fails where that would leave out a profile it can't see: where
    /// the folder can't be listed, or whether a profile is in it can't be told. A folder that is
    /// gone has none.
    pub(crate) fn read_list_in(root: &Path) -> Result<Vec<String>> {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        let listing = || format!("listing {}", root.display());
        let entries = match std::fs::read_dir(root) {
            Err(error) if error.kind() == NotFound => return Ok(Vec::new()),
            entries => entries.with_context(listing)?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.with_context(listing)?;
            let mut is_profile = false;
            for marker in ["profile.json", "peers.json"] {
                let marker = entry.path().join(marker);
                match std::fs::metadata(&marker) {
                    Ok(found) => is_profile |= found.is_file(),
                    Err(error) if matches!(error.kind(), NotFound | NotADirectory) => {}
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("looking for {}", marker.display()));
                    }
                }
            }
            if is_profile {
                names.extend(entry.file_name().into_string().ok());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn save(&self) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        self.write_config()
    }

    pub fn set_copilot_review(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.copilot_review = enabled;
        profile.write_config()
    }

    /// Sets the owner's name (see [`ProfileConfig::display_name`]) to `name`, trimmed; an
    /// empty one clears it. Refused as [`check_display_name`] says, changing nothing. Returns
    /// the name as saved.
    pub fn set_display_name(&self, name: &str) -> Result<Option<String>> {
        let name = check_display_name(name)?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.display_name.clone_from(&name);
        profile.write_config()?;
        Ok(name)
    }

    /// The name the owner gave themselves (see [`ProfileConfig::display_name`]), if they gave
    /// one that can be set: what people read wherever this agent says who did something, such
    /// as its pull requests' descriptions, its web UI's header and feed, and its hello to its
    /// peers (#1890). None: they read the profile's name, as before. The profile's name stays
    /// its identity (`--profile`, audit records, allowlists, plan text).
    pub fn chosen_name(&self) -> Option<String> {
        let set = self.config.display_name.as_deref()?;
        check_display_name(set).ok().flatten()
    }

    /// Shows peer `real` as `name` in this agent's web UI (see [`crate::peer_names`]), trimmed;
    /// an empty one, or its real name, clears it. `allowlisted` are the real names of the peers
    /// on the allowlist. Refused with a [`crate::peer_names::Refused`] as
    /// [`crate::peer_names::Names::check`] says, changing nothing. Returns the shown-as name
    /// it had and the one it has now.
    pub fn set_peer_name(
        &self,
        real: &str,
        name: &str,
        allowlisted: &[String],
    ) -> Result<(Option<String>, Option<String>)> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let names =
            crate::peer_names::Names::new(allowlisted.iter().cloned(), &profile.config.peer_names);
        let was = names.shown_as(real).map(str::to_owned);
        let name = names.check(real, name, &self.name)?;
        match &name {
            Some(name) => profile
                .config
                .peer_names
                .insert(real.to_owned(), name.clone()),
            None => profile.config.peer_names.remove(real),
        };
        profile.write_config()?;
        Ok((was, name))
    }

    /// The allowlisted peers' real names, with the names the owner shows them by, as saved.
    pub fn shown_names(&self) -> Result<crate::peer_names::Names> {
        let real = self.trust()?.peers.into_iter().map(|p| p.name);
        Ok(crate::peer_names::Names::new(real, &self.config.peer_names))
    }

    /// The display name of the profile's Work IQ account, when it is a name: sign-in keeps an
    /// address (or the Work IQ CLI's placeholder) there when the account has none.
    pub fn workiq_name(&self) -> Option<String> {
        let account = self.config.workiq.as_ref()?;
        let name = account.display_name.trim();
        let named = !name.is_empty() && name != account.upn.trim() && !name.contains('@');
        named.then(|| name.to_owned())
    }

    /// The owner's name, as people read it: the one they gave themselves (see
    /// [`ProfileConfig::display_name`]; one written by hand that couldn't be set counts as
    /// none), else the display name of the profile's Work IQ account (see
    /// [`Profile::workiq_name`]), else the profile's name.
    pub fn display_name(&self) -> String {
        let set = self.config.display_name.as_deref();
        set.and_then(|name| check_display_name(name).ok().flatten())
            .or_else(|| self.workiq_name())
            .unwrap_or_else(|| self.name.clone())
    }

    /// Uses GitHub CLI account `user@host` for this profile's repositories, as saved now
    /// (unlike [`Profile::github_login`], without asking GitHub about its token).
    pub fn set_github(&self, user: &str, host: &str) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.github = Some(GithubAuth::Gh {
            user: user.to_owned(),
            host: host.to_owned(),
        });
        profile.write_config()
    }

    pub fn set_auto_resume(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.auto_resume_off = !enabled;
        profile.write_config()
    }

    /// Sets what plans are drafted at when a request names no model or effort (see
    /// [`crate::plan_draft::DraftDefaults::checked`]).
    pub fn set_plan_drafting(&self, defaults: crate::plan_draft::DraftDefaults) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_drafting = defaults;
        profile.write_config()
    }

    /// Turns Fix main first on or off, whatever its default for this agent (see
    /// [`ProfileConfig::fix_main_first`]).
    pub fn set_fix_main_first(&self, on: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.fix_main_first_off = !on;
        profile.config.fix_main_first_on = on;
        profile.write_config()
    }

    /// Sets how long after main really broke, with no fix merged, the boss proposes a revert
    /// (see [`ProfileConfig::fix_main_revert_after_mins`]); at least a minute.
    pub fn set_fix_main_revert_after(&self, mins: u32) -> Result<()> {
        if mins == 0 {
            bail!("the revert limit is at least 1 minute");
        }
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.fix_main_revert_after_mins =
            (mins != DEFAULT_FIX_MAIN_REVERT_MINS).then_some(mins);
        profile.write_config()
    }

    pub fn set_keep_awake(&self, mode: KeepAwake) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.keep_awake = mode;
        profile.write_config()
    }

    /// Sets the self-hosted relays and lookup its agents use (empty: n0's again).
    pub fn set_network(&self, services: crate::network::NetworkServices) -> Result<()> {
        services.validate()?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.network = services;
        profile.write_config()
    }

    /// The relays and lookup its agents use: its own, or for a digital worker without
    /// any, its owner's (it runs on its owner's machine and network).
    pub fn network_services(&self) -> crate::network::NetworkServices {
        if self.config.network.is_empty()
            && self.config.owner.is_some()
            && let Ok(owner) = self.account_profile()
        {
            return owner.config.network;
        }
        self.config.network.clone()
    }

    pub fn set_delegate_signoffs(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.delegate_signoffs = enabled;
        profile.write_config()
    }

    /// Turns delegated knowledge approvals on or off (see
    /// [`ProfileConfig::delegate_knowledge`]).
    pub fn set_delegate_knowledge(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.delegate_knowledge = enabled;
        profile.write_config()
    }

    pub fn set_upgrade_peers(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.upgrade_peers = enabled;
        profile.write_config()
    }

    pub fn set_install_releases(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.install_releases = enabled;
        profile.write_config()
    }

    /// Where this agent's upgrades find releases; `None` goes back to
    /// `PROOFKIN_RELEASE_SOURCE`, else the repository that built it.
    pub fn set_release_source(&self, source: Option<&crate::upgrade::ReleaseSource>) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.release_source = source.map(ToString::to_string);
        profile.write_config()
    }

    /// Changes where this agent sends its audit records under the profile's lock: `change`
    /// gets the sink and the name of its header (see [`crate::audit_export`]).
    pub(crate) fn update_audit_sink<T>(
        &self,
        change: impl FnOnce(&mut Option<String>, &mut Option<String>) -> Result<T>,
    ) -> Result<T> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let config = &mut profile.config;
        let out = change(&mut config.audit_sink, &mut config.audit_sink_header)?;
        profile.write_config()?;
        Ok(out)
    }

    /// The newest release a boss may ask this agent to install; `None` lifts the pin.
    pub fn set_upgrade_pin(&self, pin: Option<crate::upgrade::Version>) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.upgrade_pin = pin;
        profile.write_config()
    }

    /// Drains a peer whose upgrade request waited `minutes` (see
    /// [`ProfileConfig::upgrade_drain`]); `None` never drains one.
    pub fn set_upgrade_drain(&self, minutes: Option<u32>) -> Result<()> {
        ensure!(
            minutes != Some(0),
            "the upgrade drain time is at least 1 minute; use off to never drain a peer"
        );
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.upgrade_drain_minutes = Some(minutes.unwrap_or(0));
        profile.write_config()
    }

    /// Hands the pull request rounds of a peer whose upgrade request waited `minutes` to other
    /// members of their squads (see [`ProfileConfig::upgrade_round_drain`]); `None` never does.
    pub fn set_upgrade_round_drain(&self, minutes: Option<u32>) -> Result<()> {
        ensure!(
            minutes != Some(0),
            "the round drain time is at least 1 minute; use off to keep a peer's rounds on it"
        );
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.upgrade_round_drain_minutes = Some(minutes.unwrap_or(0));
        profile.write_config()
    }

    /// Has this boss's placement skip a peer for `minutes` after its provider refused a model
    /// (see [`ProfileConfig::model_refusal_wait`]).
    pub fn set_model_refusal_wait(&self, minutes: u32) -> Result<()> {
        ensure!(
            minutes >= 1,
            "the time a refused model's peer is skipped is at least 1 minute"
        );
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_model_refusal_minutes = Some(minutes);
        profile.write_config()
    }

    /// Sets the resource limits in `change`, after clearing them all with `reset`, and
    /// returns the limits the profile has now. Invalid limits change nothing. The owner's
    /// change replaces a controlling boss's.
    pub fn update_limits(
        &self,
        change: &crate::protocol::ResourceLimits,
        reset: bool,
    ) -> Result<crate::protocol::ResourceLimits> {
        change.validate()?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let base = if reset {
            crate::protocol::ResourceLimits::default()
        } else {
            profile.config.limits
        };
        profile.config.limits = base.with(change);
        profile.config.boss_limits = None;
        profile.write_config()?;
        Ok(profile.config.limits)
    }

    /// Sets how far a controlling boss may change each limit, after clearing the ranges with
    /// `reset`, and returns the ranges now. Like an owner's limits, it replaces a boss's
    /// changes.
    pub fn update_limit_ranges(
        &self,
        change: &crate::protocol::LimitRanges,
        reset: bool,
    ) -> Result<crate::protocol::LimitRanges> {
        change.validate()?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let base = if reset {
            crate::protocol::LimitRanges::default()
        } else {
            profile.config.limit_ranges
        };
        profile.config.limit_ranges = base.with(change);
        profile.config.boss_limits = None;
        profile.write_config()?;
        Ok(profile.config.limit_ranges)
    }

    /// Sets a controlling boss's `change` to the limits, after clearing the boss's earlier
    /// changes with `reset`, and returns the limits the agent works by now. `bounds` gives
    /// how far a boss may go from the owner's limits and ranges; past them, or invalid, it
    /// changes nothing and says which range it passed.
    pub fn update_boss_limits(
        &self,
        name: &str,
        id: &str,
        change: &crate::protocol::ResourceLimits,
        reset: bool,
        bounds: impl FnOnce(
            &crate::protocol::ResourceLimits,
            &crate::protocol::LimitRanges,
        ) -> crate::protocol::Bounds,
    ) -> Result<crate::protocol::ResourceLimits> {
        change.validate()?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let config = &mut profile.config;
        bounds(&config.limits, &config.limit_ranges).check(change)?;
        let base = match &config.boss_limits {
            Some(boss) if !reset => boss.limits,
            _ => crate::protocol::ResourceLimits::default(),
        };
        let limits = base.with(change);
        config.limits.with(&limits).validate()?;
        config.boss_limits = (!limits.is_empty()).then(|| BossLimits {
            name: name.to_owned(),
            id: id.to_owned(),
            limits,
        });
        let effective = config.effective_limits();
        profile.write_config()?;
        Ok(effective)
    }

    /// Clears a controlling boss's changes to the limits, so the owner's own are in effect
    /// again; whether there were any.
    pub fn reset_boss_limits(&self) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        if profile.config.boss_limits.take().is_none() {
            return Ok(false);
        }
        profile.write_config()?;
        Ok(true)
    }

    /// Sets how long this agent keeps what its tasks leave and how large it lets a worktree's
    /// build caches grow to those in `change`, after going back to the defaults with `reset`,
    /// and returns them as they are now. Its owner sets them: no peer's request does. Invalid
    /// ones change nothing.
    pub fn update_housekeeping(
        &self,
        change: &crate::housekeeping::Limits,
        reset: bool,
    ) -> Result<crate::housekeeping::Limits> {
        change.validate()?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let base = if reset {
            crate::housekeeping::Limits::default()
        } else {
            profile.config.housekeeping
        };
        profile.config.housekeeping = base.with(change);
        profile.write_config()?;
        Ok(profile.config.housekeeping)
    }

    /// Sets whose priority above normal starts their tasks ahead of other bosses' tasks waiting
    /// for this agent's slots (#1839) to `change`, after going back to the default with
    /// `reset`, and returns it as it is now. Its owner sets it: no peer's request does.
    pub fn update_honor_priority(
        &self,
        change: Option<HonorPriority>,
        reset: bool,
    ) -> Result<HonorPriority> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let base = if reset {
            HonorPriority::default()
        } else {
            profile.config.honor_priority
        };
        profile.config.honor_priority = change.unwrap_or(base);
        profile.write_config()?;
        Ok(profile.config.honor_priority)
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        use crate::protocol::ControlState;

        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let standby = paused && profile.config.standby;
        let changed = profile.config.paused != paused || profile.config.standby != standby;
        if !changed
            && profile.config.availability_choice == Some(AvailabilityChoice::Owner)
            && profile.config.availability_requester.is_none()
        {
            return Ok(());
        }
        profile.config.paused = paused;
        profile.config.standby = standby;
        profile.config.availability_choice = Some(AvailabilityChoice::Owner);
        profile.config.availability_requester = None;
        profile.write_config()?;
        if changed {
            let log = crate::audit::AuditLog::new(self.audit_path());
            log.record_pause(paused);
            log.record_control(
                &self.name,
                None,
                if paused {
                    ControlState::Paused
                } else {
                    ControlState::Online
                },
                crate::protocol::ControlStatus::Applied,
                None,
            );
        }
        Ok(())
    }

    pub(crate) fn set_availability(
        &self,
        state: crate::protocol::ControlState,
        requester: iroh::EndpointId,
        owner: bool,
        finishing_drain: bool,
        draining: bool,
    ) -> Result<()> {
        use crate::protocol::ControlState;

        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let c = &mut profile.config;
        let current = if c.standby {
            ControlState::Offline
        } else if c.paused {
            ControlState::Paused
        } else {
            ControlState::Online
        };
        let owner_choice = match c.availability_choice {
            Some(choice) => choice == AvailabilityChoice::Owner,
            None => c.paused || c.standby,
        };
        anyhow::ensure!(
            !c.standby || state != ControlState::Paused,
            "bring this agent online first"
        );
        if (finishing_drain || !owner) && owner_choice {
            anyhow::ensure!(
                current == state && !draining,
                "the owner chose to stay {}",
                current.label()
            );
            return Ok(());
        }
        c.paused = state != ControlState::Online;
        c.standby = state == ControlState::Offline;
        c.availability_choice = Some(if owner && !draining {
            AvailabilityChoice::Owner
        } else {
            AvailabilityChoice::Peer
        });
        c.availability_requester = c.paused.then_some(requester);
        profile.write_config()
    }

    /// Granting control while explicitly online lets controllers choose again.
    pub fn release_online_choice(&self) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let c = &mut profile.config;
        if !c.paused && !c.standby && c.availability_choice == Some(AvailabilityChoice::Owner) {
            c.availability_choice = None;
            profile.write_config()?;
        }
        Ok(())
    }

    pub fn set_peer_paused(&self, peer: &str, paused: bool) -> Result<String> {
        self.set_peer_paused_from(peer, paused, &crate::settings_history::Origin::automatic())
    }

    /// [`Profile::set_peer_paused`], recording the change in the settings history as made by
    /// `origin`.
    pub fn set_peer_paused_from(
        &self,
        peer: &str,
        paused: bool,
        origin: &crate::settings_history::Origin,
    ) -> Result<String> {
        let (name, _) = self.update_trust_from(origin, |trust| {
            let entry = trust
                .peers
                .iter_mut()
                .find(|p| p.name == peer || p.id.to_string() == peer)
                .with_context(|| {
                    format!("no allowlisted peer {peer} in profile '{}'", self.name)
                })?;
            let (id, name) = (entry.id, entry.name.clone());
            entry.paused = paused;
            if !paused && let Some(hold) = trust.hold_of(&id) {
                bail!(
                    "{name} stays paused until it proves its GitHub account again ({}); it does \
                     when it connects, or run: proofkin peers verify {name}",
                    hold.reason
                );
            }
            Ok(name)
        })?;
        Ok(name)
    }

    pub fn set_plan_merge(&self, mode: PlanMerge) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_merge = mode;
        profile.write_config()
    }

    /// Allows or forbids this agent's automatic approvals (#1209). Turning `auto` settings
    /// into `ask` is the caller's: see [`crate::shares::ShareStore::forbid_auto`].
    pub fn set_approve_auto(&self, value: AutoApprove) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.approve_auto = value;
        profile.write_config()
    }

    /// Whether this agent's automatic approvals are forbidden (#1209), and by what: its own
    /// setting, for a digital worker its owner's, then the enterprise's
    /// (`PROOFKIN_APPROVE_AUTO`, the managed settings files). Any one that forbids them
    /// does; one that can't be read does too.
    pub fn auto_approvals(&self) -> AutoPolicy {
        self.auto_approvals_in(&process_env)
    }

    /// [`Profile::auto_approvals`], with the enterprise's settings read in the environment
    /// `env`.
    pub fn auto_approvals_in(&self, env: &Env) -> AutoPolicy {
        let mut sources = vec![(
            "this profile's setting".to_owned(),
            Ok(self.config.approve_auto),
        )];
        if let Some(owner) = &self.config.owner {
            let source = format!("profile {owner}, its owner");
            let value = self
                .account_profile()
                .map(|account| account.config.approve_auto)
                .map_err(|e| format!("{e:#}"));
            sources.push((source, value));
        }
        sources.extend(crate::pulls::peer_approve::enterprise_auto_sources_in(env));
        AutoPolicy::of(&sources)
    }

    /// Whether automatic merges take turns in a merge queue (see [`PlanMergeQueue`]).
    pub fn set_plan_merge_queue(&self, mode: PlanMergeQueue) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_merge_queue = mode;
        profile.write_config()
    }

    /// How many ready pull requests of a repository the strict merge queue tests together
    /// in one batch (#1174); 1 merges them one at a time.
    pub fn set_plan_merge_queue_batch(&self, size: u32) -> Result<()> {
        if size == 0 {
            bail!("a merge batch holds at least 1 pull request");
        }
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_merge_queue_batch = (size != DEFAULT_MERGE_BATCH).then_some(size);
        profile.write_config()
    }

    /// Holds every merge of this profile's plan runs for `by`, or with `None` ends that
    /// (#1125): false if it already was so. Single holds stay as they are.
    pub fn set_plan_merge_freeze(&self, by: Option<&str>) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        if profile.config.plan_merge_freeze.is_some() == by.is_some() {
            return Ok(false);
        }
        profile.config.plan_merge_freeze = by.map(crate::plan::Pause::now);
        profile.write_config()?;
        Ok(true)
    }

    /// Whether pull request steps cancel CI on a head that conflicts with its base.
    pub fn set_plan_cancel_ci_on_conflict(&self, on: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_cancel_ci_on_conflict_off = !on;
        profile.write_config()
    }

    /// The boss's merge queues across this profile's plan runs (see
    /// [`crate::plan::merge_queue`]).
    pub fn merge_queue_path(&self) -> PathBuf {
        self.dir.join("merge-queue.json")
    }

    /// Where this profile's plan steps run the checks their folder's pull request CI also
    /// runs (see [`PlanChecks`]).
    pub fn set_plan_checks(&self, mode: PlanChecks) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_checks = mode;
        profile.write_config()
    }

    /// Where the steps in `folder` run the checks its pull request CI also runs (see
    /// [`ProfileConfig::plan_checks_folders`]): `None` removes the folder's own setting, so
    /// that it takes Where CI's checks run's again.
    pub fn set_folder_plan_checks(&self, folder: &str, mode: Option<PlanChecks>) -> Result<()> {
        validate_name(folder).context("invalid folder name")?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        match mode {
            Some(mode) => {
                profile
                    .config
                    .plan_checks_folders
                    .insert(folder.to_owned(), mode);
            }
            None => {
                profile.config.plan_checks_folders.remove(folder);
            }
        }
        profile.write_config()
    }

    /// How many minutes a plan step waits for room before it moves up one priority (see
    /// [`ProfileConfig::plan_raise_after_minutes`]): at least one.
    pub fn set_plan_raise_after(&self, minutes: u32) -> Result<()> {
        if minutes == 0 {
            bail!("a step waits at least 1 minute before it moves up one priority");
        }
        let default = crate::plan::priority::DEFAULT_RAISE_AFTER.as_secs() / 60;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_raise_after_minutes =
            (u64::from(minutes) != default).then_some(minutes);
        profile.write_config()
    }

    /// Keeps work off this machine, or lets it run here again (see
    /// [`ProfileConfig::work_off`]).
    pub fn set_work_off(&self, off: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.work_off = off;
        profile.write_config()
    }

    pub fn set_install_ci_rust(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.install_ci_rust = enabled;
        profile.write_config()
    }

    /// Whether this agent brings the tools its machine lacks ([`ProfileConfig::bring_tools`]),
    /// as saved now. A digital worker doesn't when its owner turned that off for either.
    pub fn brings_tools(&self) -> bool {
        let on = |profile: &Profile| {
            let saved = profile.reload();
            saved.map_or(profile.config.bring_tools, |now| now.config.bring_tools) != Some(false)
        };
        on(self) && self.account_profile().is_ok_and(|owner| on(&owner))
    }

    pub fn set_bring_tools(&self, enabled: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.bring_tools = Some(enabled);
        profile.write_config()
    }

    /// Sets whether this machine is company-managed (see [`ProfileConfig::device`]), or with
    /// None clears it, so the agent finds it out again.
    pub fn set_device(&self, device: Option<crate::device::Management>) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.device = device;
        profile.write_config()
    }

    /// Sets the Microsoft Dev Box this machine is (see [`ProfileConfig::devbox`]), or with None
    /// clears it.
    pub fn set_devbox(&self, devbox: Option<crate::device::DevBox>) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.devbox = devbox;
        profile.write_config()
    }

    /// Marks `account` as a work account (see [`ProfileConfig::work_accounts`]), or with `work`
    /// false unmarks it. Says whether that changed what is marked. A digital worker has none of
    /// its own: it uses its owner's.
    pub fn mark_work_account(
        &self,
        account: &crate::repo_account::WorkAccount,
        work: bool,
    ) -> Result<bool> {
        if self.config.owner.is_some() {
            bail!(
                "digital worker '{}' uses its owner's accounts: mark the account on the owner's \
                 profile",
                self.name
            );
        }
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let marked = &mut profile.config.work_accounts;
        let had = marked.iter().any(|a| a.is(&account.host, &account.login));
        if had == work {
            return Ok(false);
        }
        if work {
            marked.push(account.clone());
        } else {
            marked.retain(|a| !a.is(&account.host, &account.login));
        }
        profile.write_config()?;
        Ok(true)
    }

    /// The GitHub accounts this profile's owner marks as work accounts (see
    /// [`ProfileConfig::work_accounts`]): a digital worker's owner's. Fails when a digital
    /// worker's owner's profile can't be read.
    pub fn work_accounts(&self) -> Result<Vec<crate::repo_account::WorkAccount>> {
        Ok(self.account_profile()?.config.work_accounts)
    }

    /// What this machine's owner set of it (`proofkin agent device`, `proofkin agent devbox`):
    /// this profile's own settings, and for a digital worker, which runs on its owner's machine,
    /// its owner's for each it sets nothing for. A setting that says nothing (an unknown
    /// management, a Dev Box whose names aren't ones, both written by hand) counts as none.
    /// Fails when a digital worker's owner's profile can't be read.
    pub fn machine_settings(&self) -> Result<crate::device::Settings> {
        let of = |config: &ProfileConfig| crate::device::Settings {
            device: config
                .device
                .filter(|d| *d != crate::device::Management::Unknown),
            devbox: config.devbox.clone().filter(|d| d.is_valid()),
        };
        let mut settings = of(&self.config);
        if self.config.owner.is_some() {
            let owners = of(&self.account_profile()?.config);
            settings.device = settings.device.or(owners.device);
            settings.devbox = settings.devbox.or(owners.devbox);
        }
        Ok(settings)
    }

    /// Lets the boss apply its proposals for its peers' limits itself, within their
    /// owners' ranges, or only propose them (see [`ProfileConfig::plan_auto_limits`]).
    pub fn set_plan_auto_limits(&self, on: bool) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.plan_auto_limits = on;
        profile.write_config()
    }

    /// Lets the web UI answer requests for `host` too (see [`crate::ui::hosts`]), where tabs
    /// sign in with GitHub, or with the link alone if `link_only`: the host as saved, and
    /// what changed.
    pub fn add_ui_host(
        &self,
        host: &str,
        link_only: bool,
    ) -> Result<(String, crate::ui::hosts::HostChange)> {
        use crate::ui::hosts::HostChange;

        let host = crate::ui::hosts::parse(host)?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let config = &mut profile.config;
        let known = config.ui_hosts.contains(&host);
        let was_link_only = config
            .ui_hosts_link_only
            .iter()
            .any(|kept| kept.eq_ignore_ascii_case(&host));
        if known && was_link_only == link_only {
            return Ok((host, HostChange::Unchanged));
        }
        if !known {
            config.ui_hosts.push(host.clone());
        }
        config
            .ui_hosts_link_only
            .retain(|kept| !kept.eq_ignore_ascii_case(&host));
        if link_only {
            config.ui_hosts_link_only.push(host.clone());
        }
        profile.write_config()?;
        let change = if known {
            HostChange::Changed
        } else {
            HostChange::Added
        };
        Ok((host, change))
    }

    /// The web UI stops answering requests for `host`; false if it didn't.
    pub fn remove_ui_host(&self, host: &str) -> Result<bool> {
        let host = host.trim();
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let before = profile.config.ui_hosts.len();
        profile
            .config
            .ui_hosts
            .retain(|kept| !kept.eq_ignore_ascii_case(host));
        if profile.config.ui_hosts.len() == before {
            return Ok(false);
        }
        profile
            .config
            .ui_hosts_link_only
            .retain(|kept| !kept.eq_ignore_ascii_case(host));
        profile.write_config()?;
        Ok(true)
    }

    /// Saves (or with `None` forgets) the Dev Tunnel the agent set up for its web UI.
    pub fn set_ui_tunnel(&self, tunnel: Option<UiTunnel>) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.ui_tunnel = tunnel;
        profile.write_config()
    }

    /// Whether the agent hosts its Dev Tunnel, also when it starts again: false if no tunnel
    /// is set up.
    pub fn set_ui_tunnel_on(&self, on: bool) -> Result<bool> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let Some(tunnel) = profile.config.ui_tunnel.as_mut() else {
            return Ok(false);
        };
        tunnel.on = on;
        profile.write_config()?;
        Ok(true)
    }

    /// Sets (or with `None` clears) the client ID of the GitHub OAuth app that tabs at an
    /// allowed host sign in with; the ID as saved.
    pub fn set_ui_github_client_id(&self, client_id: Option<&str>) -> Result<Option<String>> {
        let client_id = client_id
            .map(crate::ui::hosts::parse_client_id)
            .transpose()?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.ui_github_client_id = client_id.clone();
        profile.write_config()?;
        Ok(client_id)
    }

    /// Lets GitHub account `login` sign in to the web UI at an allowed host: the login as
    /// saved, and whether it is new.
    pub fn allow_ui_github_account(&self, login: &str) -> Result<(String, bool)> {
        let login = crate::ui::hosts::parse_login(login)?;
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let accounts = &mut profile.config.ui_github_accounts;
        if accounts
            .iter()
            .any(|kept| kept.eq_ignore_ascii_case(&login))
        {
            return Ok((login, false));
        }
        accounts.push(login.clone());
        profile.write_config()?;
        Ok((login, true))
    }

    /// GitHub account `login` may no longer sign in to the web UI (unless it is the profile's
    /// own); false if it wasn't one the owner added.
    pub fn remove_ui_github_account(&self, login: &str) -> Result<bool> {
        let login = login.trim().trim_start_matches('@');
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        let accounts = &mut profile.config.ui_github_accounts;
        let before = accounts.len();
        accounts.retain(|kept| !kept.eq_ignore_ascii_case(login));
        if accounts.len() == before {
            return Ok(false);
        }
        profile.write_config()?;
        Ok(true)
    }

    /// The login of the profile's GitHub account on github.com, the one Proofkin uses (a
    /// digital worker's owner's), if it has one.
    pub fn github_com_user(&self) -> Option<String> {
        if self.config.owner.is_some() {
            return self.account_profile().ok()?.github_com_user();
        }
        match self.config.github.as_ref()? {
            GithubAuth::Gh { user, host } if host.eq_ignore_ascii_case(DEFAULT_GITHUB_HOST) => {
                Some(user.clone())
            }
            GithubAuth::Gh { .. } => None,
        }
    }

    /// The file of the settings, whose lock their changes hold.
    pub(crate) fn config_path(&self) -> PathBuf {
        self.dir.join("profile.json")
    }

    /// Saves the settings as they are here, for a caller that holds their lock.
    pub(crate) fn write_config(&self) -> Result<()> {
        let file = self.config_path();
        let text = serde_json::to_string_pretty(&self.config)? + "\n";
        crate::store::write_atomic_private(&file, text.as_bytes())
    }

    /// This profile's private config/state directory for `provider` (created on demand).
    pub fn home(&self, provider: Provider) -> Result<PathBuf> {
        let dir = self.dir.join(provider.to_string());
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(dir)
    }

    pub fn is_configured(&self, provider: Provider) -> bool {
        match provider {
            Provider::Copilot => self.config.copilot.is_some(),
            Provider::Claude => self.config.claude.is_some(),
            Provider::Codex => self.config.codex.is_some(),
        }
    }

    pub fn login_hint(&self, provider: Provider) -> String {
        format!("proofkin auth login {provider} --profile {}", self.name)
    }

    /// Digital workers can't be signed in: they always use their owner's accounts.
    pub fn check_can_sign_in(&self) -> Result<()> {
        match &self.config.owner {
            Some(owner) => bail!(
                "'{}' is a digital worker of '{owner}' and runs on its accounts; sign in '{owner}' instead",
                self.name
            ),
            None => Ok(()),
        }
    }

    pub fn not_signed_in(&self, provider: Provider) -> anyhow::Error {
        anyhow!(
            "{provider} is not signed in for profile '{}'; run: {}",
            self.name,
            self.login_hint(provider)
        )
    }

    /// Whether this profile is in the profiles folder of the Proofkin home a process whose
    /// `PROOFKIN_HOME` is `home` uses, or in the one from before the rename.
    fn is_in_default_profiles_folder_in(&self, home: Option<&OsStr>) -> bool {
        self.dir.parent().is_some_and(|folder| {
            data_root_in(home).is_ok_and(|root| same_folder(folder, &root.join("profiles")))
                || standard_data_roots()
                    .is_ok_and(|(_, legacy)| same_folder(folder, &legacy.join("profiles")))
        })
    }

    fn secret_get(&self, key: &str) -> Result<Option<String>> {
        self.secret_lookup(home_setting().as_deref(), key, true)
    }

    /// The secret `key`, unless it is kept only under an older keyring service.
    fn secret_get_current(&self, key: &str) -> Result<Option<String>> {
        if SecretStore::for_profile(self) != SecretStore::Keyring {
            return self.secret_get(key);
        }
        let services = self.keyring_services_in(home_setting().as_deref())?;
        self.keyring_get(&services.current, key)
    }

    /// The secret `key` as a process whose `PROOFKIN_HOME` is `home` reads it. With
    /// `copy_forward`, one found under an older keyring service is copied to the current one.
    fn secret_lookup(
        &self,
        home: Option<&OsStr>,
        key: &str,
        copy_forward: bool,
    ) -> Result<Option<String>> {
        match SecretStore::for_profile_in(self, home) {
            SecretStore::Keyring => {
                let services = self.keyring_services_in(home)?;
                if let Some(value) = self.keyring_get(&services.current, key)? {
                    return Ok(Some(value));
                }
                for service in &services.older {
                    if let Some(value) = self.keyring_get(service, key)? {
                        // Stored before the rename, or by a run that named the default home:
                        // copy it forward, so the profile keeps its identity (endpoint id)
                        // and sign-ins. A failed copy is retried next time.
                        if copy_forward {
                            let _ = self.keyring_set(&services.current, key, &value);
                        }
                        return Ok(Some(value));
                    }
                }
                Ok(None)
            }
            SecretStore::Files => {
                let path = self.secret_file(key);
                match std::fs::read_to_string(&path) {
                    Ok(v) => Ok(Some(v.trim().to_owned())),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
                }
            }
        }
    }

    fn secret_set(&self, key: &str, value: &str) -> Result<()> {
        match SecretStore::for_profile(self) {
            SecretStore::Keyring => {
                let services = self.keyring_services_in(home_setting().as_deref())?;
                self.keyring_set(&services.current, key, value)
            }
            SecretStore::Files => write_private_file(&self.secret_file(key), value),
        }
    }

    fn secret_delete(&self, key: &str) -> Result<()> {
        match SecretStore::for_profile(self) {
            SecretStore::Keyring => {
                // Older services first: a read in between finds none, instead of copying
                // an older secret forward again (see `secret_lookup`).
                let services = self.keyring_services_in(home_setting().as_deref())?;
                for service in services.older.iter().chain([&services.current]) {
                    self.keyring_delete(service, key)?;
                }
                Ok(())
            }
            SecretStore::Files => match std::fs::remove_file(self.secret_file(key)) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e).context("deleting a stored secret"),
            },
        }
    }

    /// The keyring services of this profile's secrets in a process whose `PROOFKIN_HOME`
    /// is `home`. They depend on which home that is, not on how it's named: naming the
    /// default home uses the default home's service, `proofkin`, and reads keys that runs
    /// naming it kept under `proofkin:<home>` (#1307). Another home's service is
    /// `proofkin:<home>`, as `home` names it. Both read keys kept before the rename.
    fn keyring_services_in(&self, home: Option<&OsStr>) -> Result<KeyringServices> {
        if self.is_in_default_profiles_folder_in(home) {
            let default = default_data_root().ok();
            let names_default = |root: &OsStr| {
                default
                    .as_deref()
                    .is_some_and(|default| same_folder(Path::new(root), default))
            };
            if let Some(root) = home.filter(|root| !names_default(root)) {
                let root = root.to_string_lossy();
                return Ok(KeyringServices {
                    current: format!("proofkin:{root}"),
                    older: vec![format!("p2pagents:{root}")],
                });
            }
            let names: Vec<_> = home
                .map(|root| root.to_string_lossy().into_owned())
                .into_iter()
                .chain(default.map(|root| root.to_string_lossy().into_owned()))
                .collect();
            let mut older = Vec::new();
            let named =
                |prefix: &'static str| names.iter().map(move |root| format!("{prefix}:{root}"));
            for service in named("proofkin")
                .chain(["p2pagents".to_owned()])
                .chain(named("p2pagents"))
            {
                if !older.contains(&service) {
                    older.push(service);
                }
            }
            return Ok(KeyringServices {
                current: "proofkin".to_owned(),
                older,
            });
        }

        // A separate prefix can't collide with a service derived from PROOFKIN_HOME.
        // Use the absolute path even before the folder exists, and hash its bytes so
        // distinct paths needn't have distinct lossy Unicode renderings.
        let folder = std::path::absolute(&self.dir).context("resolving the profile folder")?;
        let hash = Sha256::digest(folder.as_os_str().as_encoded_bytes());
        let folder_id = data_encoding::HEXLOWER.encode(&hash);
        Ok(KeyringServices {
            current: format!("proofkin-profile:{folder_id}"),
            older: Vec::new(),
        })
    }

    fn keyring_account(&self, key: &str) -> String {
        format!("{}/{key}", self.name)
    }

    fn keyring_entry(&self, service: &str, key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(service, &self.keyring_account(key))
            .context("opening the OS credential store")
    }

    fn keyring_get(&self, service: &str, key: &str) -> Result<Option<String>> {
        if let Some(entries) = test_keyring::entries() {
            let entry = (service.to_owned(), self.keyring_account(key));
            return Ok(entries.get(&entry).cloned());
        }
        match self.keyring_entry(service, key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e).context("reading the OS credential store"),
        }
    }

    fn keyring_set(&self, service: &str, key: &str, value: &str) -> Result<()> {
        if let Some(mut entries) = test_keyring::entries() {
            let entry = (service.to_owned(), self.keyring_account(key));
            entries.insert(entry, value.to_owned());
            return Ok(());
        }
        self.keyring_entry(service, key)?
            .set_password(value)
            .context("saving to the OS credential store")
    }

    fn keyring_delete(&self, service: &str, key: &str) -> Result<()> {
        if let Some(mut entries) = test_keyring::entries() {
            entries.remove(&(service.to_owned(), self.keyring_account(key)));
            return Ok(());
        }
        match self.keyring_entry(service, key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e).context("deleting from the OS credential store"),
        }
    }
    fn secret_file(&self, key: &str) -> PathBuf {
        self.dir.join("secrets").join(key)
    }

    pub fn set_secret(&self, provider: Provider, secret: &str) -> Result<()> {
        self.secret_set(&provider.to_string(), secret)
    }

    pub fn secret(&self, provider: Provider) -> Result<String> {
        self.secret_get(&provider.to_string())?
            .ok_or_else(|| self.not_signed_in(provider))
    }

    pub fn delete_secret(&self, provider: Provider) -> Result<()> {
        self.secret_delete(&provider.to_string())
    }

    /// The secret `key` from the OS credential store, never from a file: fails when this
    /// profile's secrets aren't kept there (see [`SecretStore`]).
    pub fn os_secret(&self, key: &str) -> Result<Option<String>> {
        self.require_os_store()?;
        self.secret_get(key)
    }

    /// Keeps `value` as secret `key` in the OS credential store, never in a file.
    pub fn set_os_secret(&self, key: &str, value: &str) -> Result<()> {
        self.require_os_store()?;
        self.secret_set(key, value)
    }

    /// Deletes secret `key` from the OS credential store.
    pub fn delete_os_secret(&self, key: &str) -> Result<()> {
        self.require_os_store()?;
        self.secret_delete(key)
    }

    fn require_os_store(&self) -> Result<()> {
        if SecretStore::for_profile(self) != SecretStore::Keyring {
            bail!(
                "profile '{}' keeps its secrets in {}, not in the OS credential store",
                self.name,
                SecretStore::Files.describe()
            );
        }
        Ok(())
    }

    /// This profile's agent identity (ed25519 key), created on first use and
    /// kept in the secret store. Its public half is the endpoint id. With
    /// `PROOFKIN_IDENTITY_FILE` set it comes from that file instead (see
    /// [`Profile::identity_file`]), and nothing is created or stored. A profile already in
    /// use gets no new key in the OS credential store (see `check_new_identity`).
    pub fn identity(&self) -> Result<iroh::SecretKey> {
        if let Some(path) = self.identity_file() {
            return read_identity_file(&path);
        }
        // One under an older keyring service is read under the lock, as that copies it: a copy
        // made once the profile is deleted would give its key to the next one of its name.
        if let Some(hex) = self.secret_get_current("identity")? {
            return self.parse_identity(&hex);
        }
        self.create_identity(iroh::SecretKey::generate)
    }

    /// Creates the identity with `generate`, for a caller that found none, unless another did
    /// since, or an older keyring service has one: then it is that one. Without the lock, two that found none would each make a
    /// key, and one of them hand out a key that isn't kept: a new digital worker, whose owner's
    /// agent lists its workers while it creates one, would never get online (#4663).
    fn create_identity(
        &self,
        generate: impl FnOnce() -> iroh::SecretKey,
    ) -> Result<iroh::SecretKey> {
        let _lock = self.lock_identity()?;
        if let Some(hex) = self.secret_get("identity")? {
            return self.parse_identity(&hex);
        }
        // Found before it was deleted, as by a list of its owner's workers: a key would bring
        // its folder back, and its name couldn't be used again.
        if self.config.owner.is_some() && !self.dir.is_dir() {
            bail!("digital worker '{}' was deleted", self.name);
        }
        self.check_new_identity()?;
        let key = generate();
        self.secret_set("identity", &data_encoding::HEXLOWER.encode(&key.to_bytes()))
            .context("saving the agent identity")?;
        Ok(key)
    }

    /// Held while this profile's identity is created, or copied from an older keyring service,
    /// and while the profile is deleted. It lies next to the profile's folder, which it would bring back in it; no profile's name starts
    /// with a dot. It is kept however long that takes: the OS credential store may wait for its
    /// user, and a large profile folder takes a while to go.
    fn lock_identity(&self) -> Result<crate::store::KeptLock> {
        let target = self.dir.with_file_name(format!(".{}.identity", self.name));
        crate::store::KeptLock::acquire(&target)
    }

    /// The identity this profile's agent finds when its `PROOFKIN_HOME` is `home`, without
    /// making or copying a key: None if it would make a new one.
    pub fn identity_in_home(&self, home: &Path) -> Result<Option<iroh::SecretKey>> {
        if let Some(path) = self.identity_file() {
            return read_identity_file(&path).map(Some);
        }
        self.secret_lookup(Some(home.as_os_str()), "identity", false)?
            .map(|hex| self.parse_identity(&hex))
            .transpose()
    }

    fn parse_identity(&self, hex: &str) -> Result<iroh::SecretKey> {
        hex.parse().map_err(|e| {
            anyhow!(
                "stored identity for profile '{}' is invalid: {e}",
                self.name
            )
        })
    }

    /// Refuses a new identity in the OS credential store for a profile already in use, one
    /// with peers, tasks or an invite: its key is kept under another service than the one
    /// looked under, and a new key would cut the agent off from its peers (#1307).
    fn check_new_identity(&self) -> Result<()> {
        if SecretStore::for_profile(self) != SecretStore::Keyring {
            return Ok(());
        }
        let invited = ["invite-ticket", "invites.json"]
            .iter()
            .any(|file| self.dir.join(file).is_file());
        let used = if !self.trust()?.peers.is_empty() {
            "peers"
        } else if self.tasks_path().is_file() {
            "tasks"
        } else if invited {
            "an invite"
        } else {
            return Ok(());
        };
        let services = self.keyring_services_in(home_setting().as_deref())?;
        let account = self.keyring_account("identity");
        let targets: Vec<_> = services
            .all()
            .map(|service| keyring_target(service, &account))
            .collect();
        bail!(
            "profile '{}' has {used}, but the OS credential store has no identity key for it \
             under {}; not starting it under a new identity its peers don't know. Run it with \
             the PROOFKIN_HOME its key was saved under, or restore the key to {}",
            self.name,
            targets.join(" or "),
            targets[0],
        )
    }

    /// The file this profile's identity comes from instead of the secret store: the one
    /// `PROOFKIN_IDENTITY_FILE` names, for an agent without a key store, such as in a
    /// container (a file or secret mounted read-only). A digital worker keeps its own
    /// identity in the store: the file is its owner's.
    pub fn identity_file(&self) -> Option<PathBuf> {
        if self.config.owner.is_some() {
            return None;
        }
        env_setting_os(IDENTITY_FILE).map(PathBuf::from)
    }

    pub fn delete_identity(&self) -> Result<()> {
        self.secret_delete("identity")
    }

    /// The SSH signing key this profile proves its owner's GitHub account with (see
    /// [`crate::account_proof`]): created on first use and kept in the secret store. Its owner
    /// registers its public half to the account (`proofkin github signing-key --add`).
    pub fn account_signing_key(&self) -> Result<iroh::SecretKey> {
        if let Some(key) = self.existing_account_signing_key()? {
            return Ok(key);
        }
        let key = iroh::SecretKey::generate();
        let hex = data_encoding::HEXLOWER.encode(&key.to_bytes());
        self.secret_set(ACCOUNT_SIGNING_KEY, &hex)
            .context("saving the GitHub signing key")?;
        Ok(key)
    }

    /// [`Profile::account_signing_key`], if it was created.
    pub fn existing_account_signing_key(&self) -> Result<Option<iroh::SecretKey>> {
        let Some(hex) = self.secret_get(ACCOUNT_SIGNING_KEY)? else {
            return Ok(None);
        };
        let key = hex.parse::<iroh::SecretKey>().map_err(|e| {
            anyhow!(
                "the stored GitHub signing key of profile '{}' is invalid: {e}",
                self.name
            )
        })?;
        Ok(Some(key))
    }

    /// Replaces this profile's identity key with `key` (see [`crate::keys::rotate`]).
    pub fn replace_identity(&self, key: &iroh::SecretKey) -> Result<()> {
        if self.identity_file().is_some() {
            bail!("this profile's identity comes from the file PROOFKIN_IDENTITY_FILE names");
        }
        self.secret_set("identity", &data_encoding::HEXLOWER.encode(&key.to_bytes()))
            .context("saving the agent identity")
    }

    /// Whether the profile exists: it has settings, an allowlist or an identity.
    pub fn exists(&self) -> Result<bool> {
        Ok(self.dir.join("profile.json").is_file()
            || self.dir.join("peers.json").is_file()
            || self
                .secret_lookup(home_setting().as_deref(), "identity", false)?
                .is_some())
    }

    /// The token other agents use to connect to this profile's agent over MCP and A2A
    /// (`proofkin connect`), if connecting is on.
    pub fn integration_token(&self) -> Result<Option<String>> {
        self.secret_get(INTEGRATION_TOKEN)
    }

    /// Turns connecting other agents on with a new token (the old one stops working).
    pub fn new_integration_token(&self) -> Result<String> {
        if self.config.owner.is_some() {
            bail!("a digital worker takes work from its owner only");
        }
        let bytes = iroh::SecretKey::generate().to_bytes();
        let token = format!("pfk_{}", data_encoding::HEXLOWER.encode(&bytes));
        self.secret_set(INTEGRATION_TOKEN, &token)
            .context("saving the integration token")?;
        Ok(token)
    }

    /// Turns connecting other agents off.
    pub fn delete_integration_token(&self) -> Result<()> {
        self.secret_delete(INTEGRATION_TOKEN)
    }

    /// The secret value of the factory telemetry collector's HTTP header, if set.
    pub fn telemetry_header(&self) -> Result<Option<String>> {
        self.secret_get(TELEMETRY_HEADER)
    }

    /// Keeps the collector's header value in the profile's secret store.
    pub fn set_telemetry_header(&self, value: &str) -> Result<()> {
        self.secret_set(TELEMETRY_HEADER, value)
    }

    /// Forgets the collector's header value when factory telemetry is turned off.
    pub fn delete_telemetry_header(&self) -> Result<()> {
        self.secret_delete(TELEMETRY_HEADER)
    }

    /// The secret value of the audit sink's HTTP header, if set (see [`crate::audit_export`]).
    pub fn audit_sink_header(&self) -> Result<Option<String>> {
        self.secret_get(AUDIT_SINK_HEADER)
    }

    /// Keeps the audit sink's header value in the profile's secret store.
    pub fn set_audit_sink_header(&self, value: &str) -> Result<()> {
        self.secret_set(AUDIT_SINK_HEADER, value)
    }

    /// Forgets the audit sink's header value when the sink changes or stops.
    pub fn delete_audit_sink_header(&self) -> Result<()> {
        self.secret_delete(AUDIT_SINK_HEADER)
    }

    pub fn workiq_login_hint(&self) -> String {
        format!("proofkin auth login workiq --profile {}", self.name)
    }

    /// The profile whose Work IQ account this profile uses: itself, or for a digital worker
    /// its owner, when the owner turned that on for it.
    pub fn workiq_profile(&self) -> Result<Profile> {
        let Some(owner) = &self.config.owner else {
            return Ok(self.clone());
        };
        if !self.config.workiq_from_owner {
            bail!(
                "digital worker '{}' may not use '{owner}''s Work IQ account; its owner turns that \
                 on when creating it: proofkin worker create {} --owner {owner} --workiq",
                self.name,
                self.name
            );
        }
        self.account_profile()
    }

    /// The Work IQ account this profile uses (see [`Profile::workiq_profile`]), with the
    /// profile that holds it and its token.
    pub fn workiq_account(&self) -> Result<(Profile, WorkIqAccount)> {
        let holder = self.workiq_profile()?;
        let account = holder.config.workiq.clone().ok_or_else(|| {
            anyhow!(
                "Work IQ is not signed in for profile '{}'; run: {}",
                holder.name,
                holder.workiq_login_hint()
            )
        })?;
        Ok((holder, account))
    }

    /// The Work IQ refresh token of this profile's own account.
    pub fn workiq_refresh_token(&self) -> Result<String> {
        self.secret_get(WORKIQ_TOKEN)?.ok_or_else(|| {
            anyhow!(
                "the Work IQ token of profile '{}' is missing; run: {}",
                self.name,
                self.workiq_login_hint()
            )
        })
    }

    pub fn set_workiq_refresh_token(&self, token: &str) -> Result<()> {
        self.secret_set(WORKIQ_TOKEN, token)
            .context("saving the Work IQ token")
    }

    pub fn delete_workiq_token(&self) -> Result<()> {
        self.secret_delete(WORKIQ_TOKEN)
    }

    /// Where the running agent's web UI listens (other agents connect there).
    pub fn ui_port_path(&self) -> PathBuf {
        self.dir.join("ui-port")
    }

    /// The running agent's private web UI link, including its access token.
    pub fn ui_link_path(&self) -> PathBuf {
        self.dir.join("ui-link")
    }

    /// Allowlist of peers this profile's agents talk to.
    pub fn trust_path(&self) -> PathBuf {
        self.dir.join("peers.json")
    }

    /// What GitHub said other people's peers may do in the linked repositories shared with
    /// them (see [`crate::repo_access`]).
    pub fn repo_access_path(&self) -> PathBuf {
        self.dir.join("repo-access.json")
    }

    /// Live owner-pause reports for `proofkin peers list`, not part of the allowlist.
    pub fn peer_pause_reports_path(&self) -> PathBuf {
        self.dir.join("peer-pause-reports.json")
    }

    pub fn peer_pause_reports(&self) -> Result<std::collections::BTreeSet<iroh::EndpointId>> {
        if !self.is_running() {
            return Ok(Default::default());
        }
        match std::fs::read(self.peer_pause_reports_path()) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
            Err(error) => Err(error.into()),
        }
    }

    /// When this profile's agent saw each peer connect and go away, for the times each is
    /// usually away (see [`crate::presence`]).
    pub fn peer_presence_path(&self) -> PathBuf {
        self.dir.join("peer-presence.json")
    }

    /// How long the plan drafts this profile's agent finished took, by reasoning effort (see
    /// [`crate::plan_draft::times`]).
    pub(crate) fn draft_times_path(&self) -> PathBuf {
        self.dir.join("draft-times.json")
    }

    /// Log of tasks peers ran on this profile's agents (see [`crate::audit`]).
    pub fn audit_path(&self) -> PathBuf {
        self.dir.join("audit.jsonl")
    }

    /// How far each audit sink has been sent the audit log (see [`crate::audit_export`]).
    pub fn audit_export_path(&self) -> PathBuf {
        self.dir.join("audit-export.json")
    }

    /// What each peer's tasks used of this profile's accounts, by day, and the caps its
    /// owner set them (see [`crate::peer_usage`]).
    pub fn peer_usage_path(&self) -> PathBuf {
        self.dir.join("peer-usage.json")
    }

    /// Folders this profile shares with peers, besides the built-in data folder.
    pub fn shares_path(&self) -> PathBuf {
        self.dir.join("shares.json")
    }

    /// Squads this profile groups its peers into (see [`crate::plan`]).
    pub fn squads_path(&self) -> PathBuf {
        self.dir.join("squads.json")
    }

    /// Projects of several repositories this profile plans together (see
    /// [`crate::project`]).
    pub fn projects_path(&self) -> PathBuf {
        self.dir.join("projects.json")
    }

    /// Playbooks this profile saved (see [`crate::playbooks::Saved`]).
    pub fn playbooks_path(&self) -> PathBuf {
        self.dir.join("playbooks.json")
    }

    /// The owner's stand-in configuration (see [`crate::standin`]).
    pub fn standin_path(&self) -> PathBuf {
        self.dir.join(crate::standin::FILE)
    }

    /// The stand-in's log and queue, owner-only (see [`crate::standin::log`]).
    pub fn standin_log_path(&self) -> PathBuf {
        self.dir.join("standin").join("log.jsonl")
    }

    /// The Inbox's requests and each connected repository's Inbox settings, owner-only (see
    /// [`crate::inbox`]).
    pub fn inbox_dir(&self) -> PathBuf {
        self.dir.join("inbox")
    }

    /// Saved evidence runs (plan runs with their reports).
    pub fn runs_dir(&self) -> PathBuf {
        self.dir.join("runs")
    }

    /// Pull request steps this profile follows, and their owner's requests to try again.
    pub fn pull_retries_dir(&self) -> PathBuf {
        self.dir.join("pull-requests")
    }

    /// Which run each receipt in [`Self::pull_retries_dir`] is of, kept across restarts (see
    /// [`crate::resume`]'s `kept`).
    pub fn pull_routes_path(&self) -> PathBuf {
        self.dir.join("pull-request-runs.json")
    }

    /// The record of this agent's last housekeeping pass: when it ran and what it removed (see
    /// [`crate::housekeeping::Record`]).
    pub fn housekeeping_path(&self) -> PathBuf {
        self.dir.join("housekeeping.json")
    }

    /// What this agent's bosses last said their runs still need of the branches their tasks
    /// left here, kept across restarts (see [`crate::branch_needs::Kept`]).
    pub fn branch_needs_path(&self) -> PathBuf {
        self.dir.join("branch-needs.json")
    }

    /// The web UI's latest tasks, kept across restarts.
    pub fn tasks_path(&self) -> PathBuf {
        self.dir.join("tasks.json")
    }

    /// The images sent with the web UI's tasks, plans and plan steps (Chat, Run task, Plan),
    /// beside them, by task or plan id: they go when their task does (see [`crate::images`]).
    pub fn task_images(&self) -> crate::images::ImageStore {
        crate::images::ImageStore::new(self.dir.join("task-images"))
    }

    /// The web UI's plan runs in progress, one file each, so they go on after a restart.
    pub fn runs_in_progress_dir(&self) -> PathBuf {
        self.dir.join("runs-in-progress")
    }

    /// Where the next id for the tasks this agent gives peers is kept (see
    /// [`crate::agent::AgentConfig::task_ids`]).
    pub fn task_ids_path(&self) -> PathBuf {
        self.dir.join("next-task-id")
    }

    /// The knowledge base (private to this profile).
    pub fn knowledge(&self) -> crate::knowledge::KnowledgeBase {
        crate::knowledge::KnowledgeBase::new(self.dir.join("knowledge"))
    }

    /// Built-in skills, this profile's own (`skills/`) and those of its enabled plugins, with
    /// its agents: its own, its agent factory's released ones and its plugins'. A step in a
    /// linked repository's folder may also name the skills the repository keeps.
    pub fn skills(&self) -> crate::skills::Skills {
        let owner = self.clone();
        crate::skills::Skills::new(self.dir.join("skills"))
            .with_plugins(self.plugins().skills())
            .with_plugin_agents(self.plugins().agents())
            .with_factory(crate::factory::FactoryStore::of(self))
            .with_factory_owner(move || Ok(owner.identity()?.public().to_string()))
            .with_linked_repos(self.repos_path())
    }

    /// Plugins imported into this profile (see [`crate::plugins`]).
    pub fn plugins(&self) -> crate::plugins::PluginStore {
        crate::plugins::PluginStore::new(&self.dir)
    }

    /// Metrics and incident logs.
    pub fn ops_store(&self) -> crate::ops::OpsStore {
        crate::ops::OpsStore::new(self.dir.join("ops"))
    }

    pub fn monitors_path(&self) -> PathBuf {
        self.dir.join("monitors.json")
    }

    /// Plans this profile's agent runs on its own at set times (see [`crate::schedule`]).
    pub fn schedules_path(&self) -> PathBuf {
        self.dir.join("schedules.json")
    }

    /// Where this profile's linked repositories are cloned: next to the data folder,
    /// outside the profiles folder, like task worktrees, or in its work folder (see
    /// [`Profile::work_dir`]): `<work folder>/repos/<profile>`, else `~/.proofkin-repos/<profile>`.
    pub fn repos_dir(&self) -> PathBuf {
        self.repos_dir_with(self.work_dir_env().as_deref())
    }

    /// [`Profile::repos_dir`] with `env` as `PROOFKIN_WORK_DIR`.
    pub fn repos_dir_with(&self, env: Option<&OsStr>) -> PathBuf {
        self.work_folder_with(REPOS, env)
    }

    /// The profile as saved now (another process or the web UI may have changed it).
    pub fn reload(&self) -> Result<Profile> {
        let root = self.dir.parent().context("profile folder has no parent")?;
        Profile::open_in(root, &self.name)
    }

    /// Uses GitHub CLI account `user@host` for this profile's repositories, after
    /// checking GitHub accepts its token; returns the login.
    pub fn github_login(&mut self, user: &str, host: &str) -> Result<String> {
        if self.config.owner.is_some() {
            bail!("digital workers use their owner's GitHub account");
        }
        let read = || crate::gh_auth::read_token(host, user);
        let mut login = github_login(read()?.as_str(), host);
        if login.is_none() {
            crate::gh_auth::refused();
            login = github_login(read()?.as_str(), host);
        }
        let login =
            login.with_context(|| format!("GitHub didn't accept {user}'s token on {host}"))?;
        self.config.github = Some(GithubAuth::Gh {
            user: user.to_owned(),
            host: host.to_owned(),
        });
        self.save()?;
        Ok(login)
    }

    pub fn repos_path(&self) -> PathBuf {
        self.dir.join("repos.json")
    }

    /// Where this profile tracks its plan runs: an issue repository and a GitHub
    /// Project (see [`crate::tracker`]).
    pub fn tracker_path(&self) -> PathBuf {
        self.dir.join("tracker.json")
    }

    pub fn tasks_tracker_path(&self) -> PathBuf {
        self.dir.join("tracker-tasks.json")
    }

    /// Run issues left open in repositories that aren't linked trackers.
    pub fn tracker_runs_path(&self) -> PathBuf {
        self.dir.join("tracker-runs.json")
    }

    /// The one-time tracker cleanups this boss has done (see [`crate::tracker::clean_up`]).
    pub fn tracker_cleanups_path(&self) -> PathBuf {
        self.dir.join("tracker-cleanups.json")
    }

    /// The GitHub account for repositories (a digital worker uses its owner's). It holds which
    /// account to ask gh for, not its token: each use reads that as it starts, and fails then
    /// when gh has none for the account.
    pub fn github(&self) -> Result<crate::github::GithubCredentials> {
        if self.config.owner.is_some() {
            return self.account_profile()?.github();
        }
        match &self.config.github {
            Some(GithubAuth::Gh { user, host }) => Ok(crate::github::GithubCredentials {
                user: user.clone(),
                host: host.clone(),
                token: crate::github::AccountToken::Gh(crate::gh_auth::GhCli::new()),
            }),
            None => bail!(
                "profile '{}' is not signed in to GitHub; run: proofkin github login --gh-user <login> --profile {}",
                self.name,
                self.name
            ),
        }
    }

    /// The login of [`Profile::github`]'s account, without fetching its token. `None`:
    /// the profile isn't signed in to GitHub.
    pub fn github_user(&self) -> Option<String> {
        if self.config.owner.is_some() {
            return self.account_profile().ok()?.github_user();
        }
        self.config
            .github
            .as_ref()
            .map(|GithubAuth::Gh { user, .. }| user.clone())
    }

    /// The host of [`Profile::github`]'s account (`github.com` or an Enterprise Server
    /// host). `None`: the profile isn't signed in to GitHub.
    pub fn github_host(&self) -> Option<String> {
        if self.config.owner.is_some() {
            return self.account_profile().ok()?.github_host();
        }
        self.config
            .github
            .as_ref()
            .map(|GithubAuth::Gh { host, .. }| host.clone())
    }

    /// The host and login of [`Profile::github`]'s account, without fetching its token.
    /// `None`: the profile isn't signed in to GitHub.
    pub fn github_account(&self) -> Option<(String, String)> {
        if self.config.owner.is_some() {
            return self.account_profile().ok()?.github_account();
        }
        self.config
            .github
            .as_ref()
            .map(|GithubAuth::Gh { user, host }| (host.clone(), user.clone()))
    }

    /// Where per-task git worktrees are created: outside the profiles folder (like
    /// the data folder), since providers deny tasks access to profiles; in its work folder (see
    /// [`Profile::work_dir`]): `<work folder>/worktrees/<profile>`, else
    /// `~/.proofkin-worktrees/<profile>`.
    pub fn worktrees_dir(&self) -> PathBuf {
        self.worktrees_dir_with(self.work_dir_env().as_deref())
    }

    /// [`Profile::worktrees_dir`] with `env` as `PROOFKIN_WORK_DIR`.
    pub fn worktrees_dir_with(&self, env: Option<&OsStr>) -> PathBuf {
        self.work_folder_with(WORKTREES, env)
    }

    /// The folder this profile's worktrees and clones live in, and what set it: its own
    /// setting, which wins, else `PROOFKIN_WORK_DIR` (as [`Profile::work_dir_env`] says it
    /// applies). None: next to the profiles folder, as they always were. A setting that isn't
    /// an absolute path counts as none: an agent refuses to start with it (see
    /// [`crate::work_dir::ready`]).
    pub fn work_dir(&self) -> Option<WorkDir> {
        self.work_dir_with(self.work_dir_env().as_deref())
    }

    /// [`Profile::work_dir`] with `env` as `PROOFKIN_WORK_DIR`.
    pub fn work_dir_with(&self, env: Option<&OsStr>) -> Option<WorkDir> {
        self.work_dir_setting_with(env)
            .filter(|set| set.path.is_absolute())
    }

    /// What sets this profile's work folder, as it sets it, an absolute path or not: its own
    /// setting, else `env` as `PROOFKIN_WORK_DIR`.
    pub fn work_dir_setting_with(&self, env: Option<&OsStr>) -> Option<WorkDir> {
        match &self.config.work_dir {
            Some(path) => Some(WorkDir {
                path: path.clone(),
                from: WorkDirFrom::Profile,
            }),
            None => env.map(|env| WorkDir {
                path: PathBuf::from(env),
                from: WorkDirFrom::Env,
            }),
        }
    }

    /// `PROOFKIN_WORK_DIR`, unless unset or empty, where it applies to this profile: to the
    /// profiles of the Proofkin home the program runs with, not to one opened elsewhere (the
    /// reading copies Connect a repository keeps in its owner's profile, a test's).
    pub fn work_dir_env(&self) -> Option<OsString> {
        let env = std::env::var_os(WORK_DIR_VAR).filter(|env| !env.is_empty())?;
        let profiles = profiles_root().ok()?;
        self.dir
            .parent()
            .is_some_and(|parent| same_folder(parent, &profiles))
            .then_some(env)
    }

    /// This profile's folder of `kind` ([`WORKTREES`], [`REPOS`]): in its work folder with
    /// `env` as `PROOFKIN_WORK_DIR`, else next to the profiles folder.
    pub fn work_folder_with(&self, kind: &str, env: Option<&OsStr>) -> PathBuf {
        match self.work_dir_with(env) {
            Some(work) => work.path.join(kind).join(&self.name),
            None => self.default_work_folder(kind),
        }
    }

    /// This profile's folder of `kind` without a work folder: `.proofkin-<kind>/<profile>` next
    /// to the profiles folder.
    pub fn default_work_folder(&self, kind: &str) -> PathBuf {
        self.outside_folder(kind).join(&self.name)
    }

    /// Saves `dir` as this profile's work folder (none clears it). It moves nothing: see
    /// [`crate::work_dir::set`], which moves its worktrees and clones there first.
    pub(crate) fn save_work_dir(&self, dir: Option<&Path>) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(&self.dir.join("profile.json"))?;
        let mut profile = self.reload()?;
        profile.config.work_dir = dir.map(Path::to_path_buf);
        profile.write_config()
    }

    /// The profile's data folder: the built-in read-only `data` share.
    /// `~/.proofkin-data/<profile>`, or `$PROOFKIN_HOME/.proofkin-data/<profile>`.
    pub fn data_folder(&self) -> PathBuf {
        self.outside_folder("data").join(&self.name)
    }

    /// The folder of this profile's Copilot sessions' private folders for long outputs
    /// ([`PRIVATE_OUTPUTS`]): `~/.proofkin-outputs/<profile>`, or
    /// `$PROOFKIN_HOME/.proofkin-outputs/<profile>`. It isn't in the profile, which a model's
    /// shell can't read.
    pub(crate) fn outputs_folder(&self) -> PathBuf {
        self.outside_base().join(PRIVATE_OUTPUTS).join(&self.name)
    }

    /// Folder `.proofkin-<kind>` next to the profiles folder, or `.p2p<kind>` where an
    /// install from before the rename has one (and no new one).
    fn outside_folder(&self, kind: &str) -> PathBuf {
        let base = self.outside_base();
        current_or_legacy(
            base.join(format!(".proofkin-{kind}")),
            base.join(format!(".p2p{kind}")),
        )
    }

    /// Next to the profiles folder, never inside it: `~/.proofkin` -> `~`, so peers'
    /// tasks can work there while the credential-holding profiles stay denied.
    fn outside_base(&self) -> &Path {
        let root = self
            .dir
            .parent()
            .and_then(Path::parent)
            .unwrap_or(&self.dir);
        // ~/.proofkin -> ~/.proofkin-data; a custom PROOFKIN_HOME keeps it inside.
        if root
            .file_name()
            .is_some_and(|n| n == ".proofkin" || n == ".p2pagents")
        {
            root.parent().unwrap_or(root)
        } else {
            root
        }
    }

    /// The folders this profile shares (always including `data`).
    pub fn shares(&self) -> Result<crate::shares::ShareStore> {
        crate::shares::ShareStore::load(&self.shares_path(), self.data_folder())
    }

    /// Changes this profile's shares under their lock (see
    /// [`crate::shares::ShareStore::update`]); returns `change`'s result and the saved shares.
    pub fn update_shares<T>(
        &self,
        change: impl FnOnce(&mut crate::shares::ShareStore) -> Result<T>,
    ) -> Result<(T, crate::shares::ShareStore)> {
        crate::shares::ShareStore::update(&self.shares_path(), self.data_folder(), change)
    }

    /// Deletes the profile: its identity, stored secrets and folder (including
    /// the provider homes and their sign-ins).
    pub fn delete(self) -> Result<()> {
        if crate::service::configured(&self) {
            let args = crate::service::profile_args(&self.name).join(" ");
            bail!(
                "uninstall this profile's sign-in service first: proofkin service uninstall {args}"
            );
        }
        // First: while another command holds it, nothing is deleted.
        let _lock = self.lock_identity()?;
        for provider in [Provider::Copilot, Provider::Claude, Provider::Codex] {
            self.delete_secret(provider)?;
        }
        self.delete_integration_token()?;
        self.delete_telemetry_header()?;
        self.delete_audit_sink_header()?;
        self.delete_workiq_token()?;
        self.secret_delete(ACCOUNT_SIGNING_KEY)?;
        self.delete_identity()?;
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir)
                .with_context(|| format!("deleting {}", self.dir.display()))?;
        }
        // What a crash left there. Not through a link, where no session saves any.
        let outputs = self.outputs_folder();
        let real = |dir: &Path| std::fs::symlink_metadata(dir).is_ok_and(|found| found.is_dir());
        if outputs.parent().is_some_and(real) && real(&outputs) {
            std::fs::remove_dir_all(&outputs)
                .with_context(|| format!("deleting {}", outputs.display()))?;
        }
        Ok(())
    }

    pub fn trust(&self) -> Result<crate::trust::TrustStore> {
        crate::trust::TrustStore::load(&self.trust_path())
    }

    /// Changes the saved allowlist under its lock (see [`crate::trust::TrustStore::update`]).
    pub fn update_trust<T>(
        &self,
        change: impl FnOnce(&mut crate::trust::TrustStore) -> Result<T>,
    ) -> Result<(T, crate::trust::TrustStore)> {
        crate::trust::TrustStore::update(&self.trust_path(), change)
    }

    /// [`Self::update_trust`], recording what it changes in the settings history as changed
    /// by `origin` (see [`crate::trust::TrustStore::update_from`]).
    pub fn update_trust_from<T>(
        &self,
        origin: &crate::settings_history::Origin,
        change: impl FnOnce(&mut crate::trust::TrustStore) -> Result<T>,
    ) -> Result<(T, crate::trust::TrustStore)> {
        crate::trust::TrustStore::update_from(&self.trust_path(), origin, change)
    }

    fn instance_lock_path(&self) -> PathBuf {
        self.dir.join("agent.lock")
    }

    fn instance_process_path(&self) -> PathBuf {
        self.dir.join("agent.pid")
    }

    /// Takes this profile's [`InstanceLock`]; fails while an agent runs with it. The
    /// process that takes it records itself (see [`Self::instance_process`]).
    pub fn lock_instance(&self) -> Result<InstanceLock> {
        self.lock_instance_for(None)
    }

    /// [`Self::lock_instance`], for the run `run` of a digital worker that its owner's agent
    /// started, which the record then names.
    pub fn lock_instance_for(&self, run: Option<&str>) -> Result<InstanceLock> {
        let Some(lock) = self.hold_instance()? else {
            bail!(
                "profile '{}' is already running in another proofkin agent",
                self.name
            );
        };
        // Without the record, the owner's agent can't take this one over (see
        // `instance_process`), but it runs all the same.
        let record = InstanceProcess::current().map(|process| InstanceRecord {
            process,
            run: run.map(str::to_owned),
        });
        if let Some(json) = record.and_then(|record| serde_json::to_vec(&record).ok())
            && let Err(error) = crate::store::write_atomic(&self.instance_process_path(), &json)
        {
            eprintln!("could not record this agent's process: {error:#}");
        }
        Ok(lock)
    }

    /// Takes this profile's [`InstanceLock`] without recording this process, as its work
    /// folders move (see [`crate::work_dir::set`]): no agent starts with the profile
    /// meanwhile, and no owner's agent ends this process to start one. None while an agent runs
    /// with it.
    pub fn hold_instance(&self) -> Result<Option<InstanceLock>> {
        self.hold_instance_after_looks(|| {
            std::thread::sleep(std::time::Duration::from_millis(10));
        })
    }

    /// [`Self::hold_instance`], calling `wait` while only looks ([`Self::is_running`]) are in
    /// the way: each is over at once, and none is an agent, so none may keep one from starting
    /// (#4663).
    fn hold_instance_after_looks(&self, mut wait: impl FnMut()) -> Result<Option<InstanceLock>> {
        use std::fs::TryLockError::{Error, WouldBlock};
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.instance_lock_path())
            .with_context(|| format!("opening {}", self.instance_lock_path().display()))?;
        let locking = || format!("locking profile '{}'", self.name);
        for _ in 0..INSTANCE_LOOKS {
            match file.try_lock() {
                Ok(()) => return Ok(Some(InstanceLock { file })),
                Err(WouldBlock) => {}
                Err(Error(e)) => return Err(e).with_context(locking),
            }
            // An agent holds it alone; looks share it.
            match file.try_lock_shared() {
                Ok(()) => file.unlock().with_context(locking)?,
                Err(WouldBlock) => return Ok(None),
                Err(Error(e)) => return Err(e).with_context(locking),
            }
            wait();
        }
        bail!(
            "profile '{}' can't be locked: other processes keep looking whether it runs",
            self.name
        );
    }

    /// The process that last took this profile's instance lock, as it recorded itself.
    /// It may have ended since, and its ID gone to another process: check that one
    /// with that ID started when it says before acting on it.
    pub fn instance_process(&self) -> Option<InstanceProcess> {
        self.instance_record().map(|record| record.process)
    }

    /// [`Self::instance_process`], if it recorded that it is part of the run `run`: any other
    /// process that took the lock since isn't that run's.
    pub(crate) fn instance_process_of(&self, run: &str) -> Option<InstanceProcess> {
        self.instance_record()
            .filter(|record| record.run.as_deref() == Some(run))
            .map(|record| record.process)
    }

    fn instance_record(&self) -> Option<InstanceRecord> {
        let json = std::fs::read(self.instance_process_path()).ok()?;
        serde_json::from_slice(&json).ok()
    }

    fn run_permit_path(&self) -> PathBuf {
        self.dir.join("agent.run")
    }

    /// Lets the run `run` of this digital worker, and no earlier one, use its profile, until
    /// [`Self::revoke_run`].
    pub(crate) fn permit_run(&self, run: &str) -> Result<()> {
        crate::store::write_atomic(&self.run_permit_path(), run.as_bytes())
    }

    /// Takes back what [`Self::permit_run`] gave the run `run`, if it still has it: none of its
    /// processes that takes the instance lock after this runs the worker.
    pub(crate) fn revoke_run(&self, run: &str) -> Result<()> {
        if !self.permits_run(run)? {
            return Ok(());
        }
        let path = self.run_permit_path();
        retry_file(|| std::fs::remove_file(&path))
            .with_context(|| format!("deleting {}", path.display()))
            .map(drop)
    }

    /// Whether the run `run` of this digital worker may use its profile. Its processes ask once
    /// they hold the instance lock, and its owner's agent takes the permit back before it looks
    /// whether the lock is free: so one of the two sees the other.
    pub fn permits_run(&self, run: &str) -> Result<bool> {
        let path = self.run_permit_path();
        let permitted = retry_file(|| std::fs::read(&path))
            .with_context(|| format!("reading {}", path.display()))?;
        Ok(permitted.is_some_and(|permitted| permitted == run.as_bytes()))
    }

    /// Whether an agent runs with this profile now, in any process.
    pub fn is_running(&self) -> bool {
        let Ok(file) = std::fs::File::open(self.instance_lock_path()) else {
            return false;
        };
        // Shared, so that another look at the same moment isn't taken for an agent (#4663).
        match file.try_lock_shared() {
            Ok(()) => {
                drop(InstanceLock { file });
                false
            }
            Err(std::fs::TryLockError::WouldBlock) => true,
            Err(std::fs::TryLockError::Error(_)) => false,
        }
    }

    /// The profile whose accounts this profile's tasks run on: itself, or for a
    /// digital worker its owner (which must exist and can't be a digital worker).
    pub fn account_profile(&self) -> Result<Profile> {
        let Some(owner) = &self.config.owner else {
            return Ok(self.clone());
        };
        let root = self.dir.parent().context("profile has no parent folder")?;
        let account = Profile::open_in(root, owner)?;
        if !account.dir.join("profile.json").is_file() {
            bail!(
                "digital worker '{}' belongs to profile '{owner}', which does not exist",
                self.name
            );
        }
        if account.config.owner.is_some() {
            bail!(
                "digital worker '{}' belongs to '{owner}', which is itself a digital worker",
                self.name
            );
        }
        Ok(account)
    }

    /// The models this profile's providers run (see [`crate::models`]): its own
    /// settings, and for a digital worker, its owner's for each provider it sets
    /// nothing for (it runs on the owner's accounts, so on the owner's choice too).
    pub fn models(&self) -> crate::models::Models {
        let mut models = self.config.models.clone();
        if self.config.owner.is_some()
            && let Ok(owner) = self.account_profile()
        {
            for (provider, choice) in owner.config.models {
                models.entry(provider).or_insert(choice);
            }
        }
        models
    }

    /// The providers whose models this profile takes from its owner (a digital worker
    /// that sets nothing for them).
    pub fn inherited_models(&self) -> Vec<crate::llm::Provider> {
        if self.config.owner.is_none() {
            return Vec::new();
        }
        let own = &self.config.models;
        self.models()
            .into_keys()
            .filter(|p| !own.contains_key(p))
            .collect()
    }

    /// Creates digital worker `name` owned by this profile: its own identity,
    /// allowlist, folders and audit log, but this profile's accounts.
    pub fn create_digital_worker(&self, name: &str, role: Option<String>) -> Result<Profile> {
        if self.config.owner.is_some() {
            bail!(
                "'{}' is a digital worker; only owners can create workers",
                self.name
            );
        }
        if !self.dir.join("profile.json").is_file() {
            bail!(
                "profile '{}' has no sign-ins yet; sign it in first (proofkin auth login copilot --profile {})",
                self.name,
                self.name
            );
        }
        let root = self.dir.parent().context("profile has no parent folder")?;
        let mut worker = Profile::open_in(root, name)?;
        if worker.dir.exists() {
            bail!("profile '{name}' already exists");
        }
        worker.config = ProfileConfig {
            owner: Some(self.name.clone()),
            role,
            ..ProfileConfig::default()
        };
        worker.save()?;
        Ok(worker)
    }

    /// Whether its Copilot token comes from the GitHub CLI, which gives another one once it
    /// renewed the sign-in or the account signed in again.
    pub fn copilot_from_gh(&self) -> Result<bool> {
        let account = self.account_profile()?;
        Ok(matches!(
            account.config.copilot,
            Some(CopilotAuth::Gh { .. })
        ))
    }

    /// What its Copilot CLI starts with. It blocks while the GitHub CLI answers, which may renew
    /// the sign-in first (see [`crate::gh_auth::read_token`]).
    pub fn copilot_credentials(&self) -> Result<CopilotCredentials> {
        if self.config.owner.is_some() {
            // The owner's sign-in, in the worker's own Copilot home (its own sessions).
            let mut creds = self.account_profile()?.copilot_credentials()?;
            creds.home = self.home(Provider::Copilot)?;
            return Ok(creds);
        }
        let (token, host) = match &self.config.copilot {
            None => return Err(self.not_signed_in(Provider::Copilot)),
            Some(CopilotAuth::Gh { user, host }) => {
                let token = crate::gh_auth::read_token(host, user)?;
                (token.into_string(), host.clone())
            }
            Some(CopilotAuth::Token { host }) => (self.secret(Provider::Copilot)?, host.clone()),
        };
        Ok(CopilotCredentials {
            token,
            host,
            home: self.home(Provider::Copilot)?,
        })
    }

    /// Environment for this profile's Claude/Codex processes (the Node bridge):
    /// isolated config homes plus this profile's own secrets.
    pub fn bridge_env(&self, providers: &[Provider]) -> Result<Vec<(String, OsString)>> {
        if self.config.owner.is_some() {
            // Claude/Codex sign-ins live in the owner's config homes.
            return self.account_profile()?.bridge_env(providers);
        }
        let mut env = Vec::new();
        if providers.contains(&Provider::Claude) {
            env.push((
                "CLAUDE_CONFIG_DIR".into(),
                self.home(Provider::Claude)?.into_os_string(),
            ));
            match self.config.claude {
                None => return Err(self.not_signed_in(Provider::Claude)),
                Some(ClaudeAuth::Login) => {}
                Some(ClaudeAuth::ApiKey) => env.push((
                    "ANTHROPIC_API_KEY".into(),
                    self.secret(Provider::Claude)?.into(),
                )),
                Some(ClaudeAuth::OauthToken) => env.push((
                    "CLAUDE_CODE_OAUTH_TOKEN".into(),
                    self.secret(Provider::Claude)?.into(),
                )),
            }
        }
        if providers.contains(&Provider::Codex) {
            if self.config.codex.is_none() {
                return Err(self.not_signed_in(Provider::Codex));
            }
            env.push((
                "CODEX_HOME".into(),
                self.home(Provider::Codex)?.into_os_string(),
            ));
        }
        Ok(env)
    }
}

/// GitHub login that `token` belongs to, looked up with `curl` (token passed on
/// stdin, never on the command line). `None` if curl is unavailable or the call fails.
pub fn github_login(token: &str, host: &str) -> Option<String> {
    use std::io::Write;
    let api = if host == DEFAULT_GITHUB_HOST {
        "https://api.github.com/user".to_owned()
    } else {
        format!("https://api.{host}/user")
    };
    let mut child = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" })
        .args(["-sf", "-H", "@-", "-H", "User-Agent: proofkin", &api])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    child
        .stdin
        .take()?
        .write_all(format!("Authorization: Bearer {token}\n").as_bytes())
        .ok()?;
    let out = child.wait_with_output().ok()?;
    let user: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    user.get("login")?.as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #2622: a folder's Where CI's checks run is inherited from the profile's until the owner
    /// sets one for it, which is kept and used for that folder only; Reset (`None`) removes it,
    /// so the folder takes the profile's again, and the profile's own says whether it is its
    /// default.
    #[test]
    fn a_folders_checks_setting_is_inherited_until_set_for_it_and_reset_removes_it() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "w").unwrap();
        let origin = |p: &Profile, folder: Option<&str>| {
            json!(p.reload().unwrap().config.plan_checks_origin(folder))
        };
        assert_eq!(origin(&p, None)["shown"], "Default: local");
        let inherited = origin(&p, Some("app"));
        assert_eq!(inherited["source"], "inherited", "{inherited}");
        assert_eq!(inherited["shown"], "Inherited from Where CI's checks run");

        p.set_plan_checks(PlanChecks::Ci).unwrap();
        let agent = origin(&p, None);
        assert_eq!(
            (&agent["source"], &agent["level"]),
            (&json!("set"), &json!("agent"))
        );
        let inherited = origin(&p, Some("app"));
        assert_eq!(
            (&inherited["value"], &inherited["modified"]),
            (&json!("ci"), &json!(false))
        );

        p.set_folder_plan_checks("app", Some(PlanChecks::Local))
            .unwrap();
        let config = p.reload().unwrap().config;
        assert_eq!(config.plan_checks_in(Some("app")), PlanChecks::Local);
        assert_eq!(config.plan_checks_in(Some("docs")), PlanChecks::Ci);
        assert_eq!(config.plan_checks_in(None), PlanChecks::Ci);
        let set = origin(&p, Some("app"));
        assert_eq!(
            (&set["source"], &set["level"], &set["shown"]),
            (
                &json!("set"),
                &json!("folder"),
                &json!("Set for this folder")
            ),
        );
        assert_eq!(
            (&set["fallback"], &set["modified"]),
            (&json!("ci"), &json!(true))
        );
        assert!(
            p.set_folder_plan_checks("../x", Some(PlanChecks::Ci))
                .is_err()
        );

        p.set_folder_plan_checks("app", None).unwrap();
        let config = p.reload().unwrap().config;
        assert!(config.plan_checks_folders.is_empty());
        assert_eq!(config.plan_checks_in(Some("app")), PlanChecks::Ci);
        assert_eq!(origin(&p, Some("app"))["source"], "inherited");
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_instance_lock_releases_it_with_a_duplicated_descriptor() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        let lock = profile.lock_instance().unwrap();
        // This shares the lock just like a descriptor inherited by a child before exec.
        let _inherited = lock.file.try_clone().unwrap();
        assert!(profile.is_running());
        drop(lock);
        assert!(!profile.is_running());
    }

    /// A plan's step that takes a stopped worker online looks whether it runs just as the web
    /// UI does (#4663).
    #[test]
    fn a_look_at_whether_an_agent_runs_isnt_taken_for_an_agent() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        drop(profile.lock_instance().unwrap());

        // Another look, still going on.
        let look = std::fs::File::open(profile.instance_lock_path()).unwrap();
        look.try_lock_shared().unwrap();
        assert!(!profile.is_running(), "nobody runs, somebody only looks");
        drop(look);

        let agent = profile.lock_instance().unwrap();
        assert!(profile.is_running());
        drop(agent);
        assert!(!profile.is_running());
    }

    #[test]
    fn an_agent_starts_though_somebody_looks_whether_it_runs() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        drop(profile.lock_instance().unwrap());

        let look = std::fs::File::open(profile.instance_lock_path()).unwrap();
        look.try_lock_shared().unwrap();
        let mut look = Some(look);
        let agent = profile
            .hold_instance_after_looks(|| drop(look.take().expect("one look was in the way")))
            .unwrap();
        assert!(look.is_none(), "it waited for the look to end");
        assert!(agent.is_some(), "a look isn't an agent");

        let second = profile
            .hold_instance_after_looks(|| panic!("waited for an agent"))
            .unwrap();
        assert!(second.is_none(), "one agent per profile");
    }

    #[test]
    fn rejects_path_like_names() {
        for bad in ["", "..", "../x", "a/b", "a\\b", ".hidden", "a b"] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
        validate_name("worker-1_a.b").unwrap();
    }

    #[test]
    fn installs_from_before_the_rename_keep_their_folders() {
        let home = tempfile::tempdir().unwrap();
        let (new_root, old_root) = (
            home.path().join(".proofkin"),
            home.path().join(".p2pagents"),
        );
        assert_eq!(
            current_or_legacy(new_root.clone(), old_root.clone()),
            new_root
        );

        std::fs::create_dir_all(old_root.join("profiles")).unwrap();
        std::fs::create_dir_all(home.path().join(".p2pdata")).unwrap();
        assert_eq!(
            current_or_legacy(new_root.clone(), old_root.clone()),
            old_root
        );
        let boss = Profile::open_in(&old_root.join("profiles"), "boss").unwrap();
        // Existing outside folders keep their old names; new ones get the new name.
        assert_eq!(
            boss.data_folder(),
            home.path().join(".p2pdata").join("boss")
        );
        assert_eq!(
            boss.worktrees_dir(),
            home.path().join(".proofkin-worktrees").join("boss")
        );
        assert_eq!(
            boss.repos_dir(),
            home.path().join(".proofkin-repos").join("boss")
        );

        std::fs::create_dir_all(&new_root).unwrap();
        assert_eq!(current_or_legacy(new_root.clone(), old_root), new_root);

        // A custom home keeps everything inside it.
        let custom = tempfile::tempdir().unwrap();
        let p = Profile::open_in(&custom.path().join("profiles"), "w").unwrap();
        assert_eq!(
            p.data_folder(),
            custom.path().join(".proofkin-data").join("w")
        );
    }

    #[test]
    fn config_round_trips_and_homes_are_per_profile() {
        let root = tempfile::tempdir().unwrap();
        let mut a = Profile::open_in(root.path(), "a").unwrap();
        assert!(!a.is_configured(Provider::Copilot));
        a.config.copilot = Some(CopilotAuth::Gh {
            user: "octo".into(),
            host: "github.com".into(),
        });
        a.config.codex = Some(CodexAuth::Login);
        a.save().unwrap();

        let json = std::fs::read_to_string(root.path().join("a/profile.json")).unwrap();
        assert!(json.contains(r#""source": "gh""#), "{json}");
        let a = Profile::open_in(root.path(), "a").unwrap();
        assert_eq!(
            a.config.copilot,
            Some(CopilotAuth::Gh {
                user: "octo".into(),
                host: "github.com".into()
            })
        );

        let b = Profile::open_in(root.path(), "b").unwrap();
        assert_ne!(
            a.home(Provider::Codex).unwrap(),
            b.home(Provider::Codex).unwrap()
        );
        assert!(root.path().join("a/codex").is_dir());
    }

    #[test]
    fn agent_limits_are_kept_in_the_profile_merged_reset_and_validated() {
        use crate::protocol::ResourceLimits;
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "w").unwrap();
        let disk = ResourceLimits {
            disk_floor: Some(20 << 30),
            machine_tasks: Some(3),
            ..ResourceLimits::default()
        };
        assert_eq!(p.update_limits(&disk, false).unwrap(), disk);
        let cpu = ResourceLimits {
            cpu_ceiling: Some(85),
            ..ResourceLimits::default()
        };
        let both = ResourceLimits {
            cpu_ceiling: Some(85),
            ..disk
        };
        assert_eq!(p.update_limits(&cpu, false).unwrap(), both);
        assert_eq!(p.reload().unwrap().config.limits, both);
        assert_eq!(
            both.summary(),
            "memory floor: the larger of 10% and 2 GiB; disk floor: 20 GiB; processor ceiling: 85%; tasks on this machine: 3; tasks at once: 2; queue: 10"
        );

        let refused = ResourceLimits {
            cpu_ceiling: Some(0),
            ..ResourceLimits::default()
        };
        let error = p.update_limits(&refused, false).unwrap_err().to_string();
        assert!(error.contains("from 1 to 100"), "{error}");
        let none = ResourceLimits {
            machine_tasks: Some(0),
            ..ResourceLimits::default()
        };
        assert!(p.update_limits(&none, true).is_err());
        assert_eq!(
            p.reload().unwrap().config.limits,
            both,
            "refused: unchanged"
        );

        let memory = ResourceLimits {
            memory_floor: Some(4 << 30),
            ..ResourceLimits::default()
        };
        assert_eq!(p.update_limits(&memory, true).unwrap(), memory);
        assert_eq!(
            p.update_limits(&ResourceLimits::default(), true).unwrap(),
            ResourceLimits::default()
        );
        let json = std::fs::read_to_string(root.path().join("w/profile.json")).unwrap();
        assert!(!json.contains(r#""limits""#), "{json}");
    }

    /// Issue #1107: a boss's change to the limits is kept apart from the owner's, merged with
    /// its earlier ones, refused past the bounds without changing anything, and replaced by
    /// any change of the owner's: to its limits, its ranges or a reset.
    #[test]
    fn a_bosss_limits_stay_within_the_bounds_and_the_owners_change_replaces_them() {
        use crate::protocol::{Bounds, LimitRanges, ResourceLimits};
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "w").unwrap();
        let bounds =
            |owner: &ResourceLimits, ranges: &LimitRanges| Bounds::new(owner, ranges, None, None);
        let ranges = LimitRanges {
            tasks_max: Some(4),
            ..LimitRanges::default()
        };
        p.update_limit_ranges(&ranges, false).unwrap();
        let tasks = ResourceLimits {
            tasks: Some(3),
            ..ResourceLimits::default()
        };
        let boss = |change: &ResourceLimits, reset| {
            p.update_boss_limits("boss", "id", change, reset, bounds)
        };
        assert_eq!(boss(&tasks, false).unwrap(), tasks);
        let queue = ResourceLimits {
            queue: Some(4),
            ..ResourceLimits::default()
        };
        let both = ResourceLimits {
            queue: Some(4),
            ..tasks
        };
        assert_eq!(boss(&queue, false).unwrap(), both);

        let over = ResourceLimits {
            tasks: Some(6),
            queue: Some(12),
            ..ResourceLimits::default()
        };
        assert_eq!(
            boss(&over, false).unwrap_err().to_string(),
            "tasks: 6 is over this agent's maximum of 4; queue: 12 is over this agent's maximum of 10"
        );
        let none = ResourceLimits {
            tasks: Some(0),
            ..ResourceLimits::default()
        };
        assert!(boss(&none, false).is_err());
        let config = p.reload().unwrap().config;
        assert_eq!(config.effective_limits(), both, "refused: unchanged");
        assert!(config.limits.is_empty());
        assert_eq!(boss(&queue, true).unwrap(), queue, "a reset starts again");

        // The owner's change replaces the boss's; so do new ranges and a reset.
        let owner = ResourceLimits {
            tasks: Some(1),
            ..ResourceLimits::default()
        };
        assert_eq!(p.update_limits(&owner, false).unwrap(), owner);
        let config = p.reload().unwrap().config;
        assert_eq!((config.boss_limits, config.limits), (None, owner));
        boss(&queue, false).unwrap();
        p.update_limit_ranges(&LimitRanges::default(), true)
            .unwrap();
        assert_eq!(p.reload().unwrap().config.effective_limits(), owner);
        boss(&queue, false).unwrap();
        assert!(p.reset_boss_limits().unwrap());
        assert!(!p.reset_boss_limits().unwrap(), "nothing left to reset");
        assert_eq!(p.reload().unwrap().config.effective_limits(), owner);
    }

    /// Issue #1614: how long the agent keeps what its tasks leave, and the cap on a worktree's
    /// build caches, are its owner's: kept in the profile, merged, validated and reset. A limits
    /// request carries only the resource limits, whatever it names, and a boss's change to them,
    /// a reset included, leaves these as the owner set them.
    #[test]
    fn housekeeping_limits_are_the_owners_and_a_bosss_limits_request_leaves_them() {
        use crate::housekeeping::Limits;
        use crate::protocol::{Bounds, LimitRanges, Message, ResourceLimits};
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "w").unwrap();
        let days = Limits {
            session_days: Some(3),
            ..Limits::default()
        };
        assert_eq!(p.update_housekeeping(&days, false).unwrap(), days);
        let cap = Limits {
            cache_cap: Some(20 << 30),
            ..Limits::default()
        };
        let owners = Limits {
            cache_cap: Some(20 << 30),
            ..days
        };
        assert_eq!(p.update_housekeeping(&cap, false).unwrap(), owners);
        assert_eq!(
            owners.summary(),
            "session logs kept 3 days; ended tasks' branches 14 days; idle worktrees' build \
             caches 48 hours; build caches capped at 20 GiB a worktree"
        );
        for (bad, error) in [
            (
                Limits {
                    session_days: Some(0),
                    ..Limits::default()
                },
                "session logs are kept 1 to 365 days, not 0",
            ),
            (
                Limits {
                    idle_cache_hours: Some(9000),
                    ..Limits::default()
                },
                "idle worktrees keep their build caches 1 to 8760 hours, not 9000",
            ),
            (
                Limits {
                    cache_cap: Some(1 << 20),
                    ..Limits::default()
                },
                "the cap on a worktree's build caches is at least 1 GiB, not 1 MiB",
            ),
        ] {
            let refused = p.update_housekeeping(&bad, false).unwrap_err();
            assert_eq!(refused.to_string(), error);
        }
        assert_eq!(p.reload().unwrap().config.housekeeping, owners);

        let asked: Message = serde_json::from_value(serde_json::json!({
            "type": "limits_request",
            "request_id": 1,
            "reset": true,
            "limits": { "tasks": 1, "session_days": 365, "cache_cap": 1 },
        }))
        .unwrap();
        let Message::LimitsRequest { limits, reset, .. } = asked else {
            panic!("a limits request: {asked:?}");
        };
        let tasks = ResourceLimits {
            tasks: Some(1),
            ..ResourceLimits::default()
        };
        assert_eq!((limits, reset), (tasks, true));
        let bounds =
            |owner: &ResourceLimits, ranges: &LimitRanges| Bounds::new(owner, ranges, None, None);
        p.update_boss_limits("boss", "id", &limits, reset, bounds)
            .unwrap();
        p.update_limits(&ResourceLimits::default(), true).unwrap();
        assert_eq!(p.reload().unwrap().config.housekeeping, owners);

        assert_eq!(
            p.update_housekeeping(&Limits::default(), true).unwrap(),
            Limits::default()
        );
        let json = std::fs::read_to_string(root.path().join("w/profile.json")).unwrap();
        assert!(!json.contains("housekeeping"), "{json}");
    }

    #[test]
    fn unconfigured_providers_fail_with_login_hint() {
        let root = tempfile::tempdir().unwrap();
        let p = Profile::open_in(root.path(), "w").unwrap();
        let err = p.copilot_credentials().unwrap_err().to_string();
        assert!(
            err.contains("proofkin auth login copilot --profile w"),
            "{err}"
        );
        let err = p.bridge_env(&[Provider::Codex]).unwrap_err().to_string();
        assert!(err.contains("auth login codex --profile w"), "{err}");
    }

    #[test]
    fn bridge_env_points_each_provider_at_the_profile_home() {
        let root = tempfile::tempdir().unwrap();
        let mut p = Profile::open_in(root.path(), "w").unwrap();
        p.config.claude = Some(ClaudeAuth::Login);
        p.config.codex = Some(CodexAuth::Login);
        let env = p.bridge_env(&[Provider::Claude, Provider::Codex]).unwrap();
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| PathBuf::from(v))
        };
        assert_eq!(get("CLAUDE_CONFIG_DIR"), Some(root.path().join("w/claude")));
        assert_eq!(get("CODEX_HOME"), Some(root.path().join("w/codex")));
        assert!(get("ANTHROPIC_API_KEY").is_none());
    }

    /// A digital worker runs on its owner's model settings for each provider it sets
    /// nothing for, and on its own where it does; its owner's are read as they are now.
    #[test]
    fn a_digital_worker_runs_on_its_owners_models_unless_it_sets_its_own() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = Profile::open_in(root.path(), "alice").unwrap();
        crate::models::set_default(&mut alice.config.models, Provider::Copilot, Some("opus"))
            .unwrap();
        crate::models::set_effort(&mut alice.config.models, Provider::Copilot, Some("max"))
            .unwrap();
        crate::models::set_default(&mut alice.config.models, Provider::Claude, Some("sonnet"))
            .unwrap();
        alice.save().unwrap();
        alice.create_digital_worker("helper", None).unwrap();
        let mut helper = Profile::open_in(root.path(), "helper").unwrap();
        let models = helper.models();
        assert_eq!(models[&Provider::Copilot].default.as_deref(), Some("opus"));
        assert_eq!(models[&Provider::Copilot].effort.as_deref(), Some("max"));
        assert_eq!(
            helper.inherited_models(),
            [Provider::Copilot, Provider::Claude]
        );
        // Its own setting for a provider wins, whole; the others stay its owner's.
        crate::models::set_effort(&mut helper.config.models, Provider::Claude, Some("low"))
            .unwrap();
        helper.save().unwrap();
        let models = helper.models();
        assert_eq!(models[&Provider::Claude].effort.as_deref(), Some("low"));
        assert_eq!(models[&Provider::Claude].default, None);
        assert_eq!(helper.inherited_models(), [Provider::Copilot]);
        // The owner's own models are its own: it inherits nothing.
        assert!(alice.inherited_models().is_empty());
        assert_eq!(alice.models(), alice.config.models);
    }

    #[test]
    fn digital_worker_uses_its_owners_accounts() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = Profile::open_in(root.path(), "alice").unwrap();
        alice.config.claude = Some(ClaudeAuth::Login);
        alice.config.codex = Some(CodexAuth::Login);
        alice.save().unwrap();
        alice
            .create_digital_worker("helper", Some("test engineer".into()))
            .unwrap();
        let helper = Profile::open_in(root.path(), "helper").unwrap();
        assert_eq!(helper.config.owner.as_deref(), Some("alice"));
        assert_eq!(helper.config.role.as_deref(), Some("test engineer"));
        assert!(helper.config.claude.is_none(), "no sign-ins of its own");
        assert_eq!(helper.account_profile().unwrap().name, "alice");

        // Claude/Codex run in the owner's signed-in homes.
        let env = helper
            .bridge_env(&[Provider::Claude, Provider::Codex])
            .unwrap();
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| PathBuf::from(v))
        };
        assert_eq!(
            get("CLAUDE_CONFIG_DIR"),
            Some(root.path().join("alice/claude"))
        );
        assert_eq!(get("CODEX_HOME"), Some(root.path().join("alice/codex")));
        // Not signed in to Copilot: the hint names the owner, the account that matters.
        let err = helper.copilot_credentials().unwrap_err().to_string();
        assert!(err.contains("--profile alice"), "{err}");
        // Its own identity, folders and data stay separate from the owner's.
        assert_ne!(helper.data_folder(), alice.data_folder());
        assert_ne!(helper.trust_path(), alice.trust_path());
    }

    /// Two that both found no identity get the same one, the one kept (#4663): an owner's agent
    /// lists its workers, by their identities, while it creates one.
    #[test]
    fn two_that_find_no_identity_get_the_one_that_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = Profile::open_in(root.path(), "owner").unwrap();
        owner.config.codex = Some(CodexAuth::Login);
        owner.save().unwrap();
        let worker = owner.create_digital_worker("helper", None).unwrap();
        assert!(worker.secret_get("identity").unwrap().is_none());

        // Each has found none by now.
        let lock = root.path().join(".helper.identity.lock");
        let first = worker
            .create_identity(|| {
                assert!(
                    lock.is_file(),
                    "nobody else creates one between the last look and the save"
                );
                iroh::SecretKey::generate()
            })
            .unwrap();
        let second = worker
            .create_identity(|| panic!("a second key was made"))
            .unwrap();
        assert_eq!(second.public(), first.public());
        assert_eq!(worker.identity().unwrap().public(), first.public());
        assert!(!lock.exists(), "released");
    }

    /// The OS credential store may take longer than a lock goes stale to save a key, and nobody
    /// may take the lock over meanwhile.
    #[test]
    fn an_identity_that_takes_long_to_create_keeps_its_lock() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "slow").unwrap();
        let lock = root.path().join(".slow.identity.lock");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        profile
            .create_identity(|| {
                let file = std::fs::OpenOptions::new().write(true).open(&lock);
                file.unwrap().set_modified(old).unwrap();
                let kept = (0..200).any(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let marked = std::fs::metadata(&lock).unwrap().modified().unwrap();
                    marked > old + std::time::Duration::from_secs(1800)
                });
                assert!(kept, "its holder is alive, but it can be taken over");
                iroh::SecretKey::generate()
            })
            .unwrap();
        assert!(!lock.exists(), "released");
    }

    /// Another command may hold the identity's lock for longer than a deletion waits: the
    /// profile then stays signed in.
    #[test]
    fn a_profile_whose_identity_is_locked_keeps_its_secrets_when_its_deletion_fails() {
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(root.path(), "kept").unwrap();
        profile.config.codex = Some(CodexAuth::Login);
        profile.save().unwrap();
        let id = profile.identity().unwrap().public();
        profile.secret_set(ACCOUNT_SIGNING_KEY, "signs").unwrap();
        let lock = profile.lock_identity().unwrap();
        assert!(profile.clone().delete().is_err(), "it didn't wait");
        let kept = profile.secret_get(ACCOUNT_SIGNING_KEY).unwrap();
        assert_eq!(kept.as_deref(), Some("signs"));
        assert_eq!(profile.identity().unwrap().public(), id);
        drop(lock);
        profile.clone().delete().unwrap();
        assert!(!profile.dir.exists());
    }

    /// Issue #4836: a profile's sessions save long outputs beside the profiles, not in one. What
    /// a crash left there goes when the profile is deleted, but nothing that a link leads to.
    #[test]
    fn a_profiles_saved_outputs_are_beside_the_profiles_and_go_when_it_is_deleted() {
        let (machine, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let profiles = machine.path().join("profiles");
        let [desk, lab] = ["desk", "lab"].map(|name| {
            let profile = Profile::open_in(&profiles, name).unwrap();
            profile.save().unwrap();
            profile
        });
        let all = machine.path().join(".proofkin-outputs");
        assert_eq!(desk.outputs_folder(), all.join("desk"));
        let left = |all: &Path, name: &str| {
            let folder = all.join(name).join("outputs-left");
            std::fs::create_dir_all(&folder).unwrap();
            folder
        };
        let (desks, labs) = (left(&all, "desk"), left(&all, "lab"));
        desk.delete().unwrap();
        assert!(!desks.exists() && labs.exists());

        let others = left(elsewhere.path(), "lab");
        std::fs::remove_dir_all(&all).unwrap();
        crate::llm::policy::tests::link_dir(elsewhere.path(), &all);
        lab.delete().unwrap();
        assert!(others.exists());
    }

    /// On Unix a process that ended is listed until its parent reaps it.
    #[test]
    fn a_process_that_ended_doesnt_count_as_running_before_it_is_reaped() {
        let mut command = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" });
        if cfg!(windows) {
            command.args(["/C", "exit"]);
        }
        let mut child = command.spawn().unwrap();
        let ended = (0..300).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            InstanceProcess::of(child.id()).is_none()
        });
        child.wait().unwrap();
        assert!(ended, "it still counts as running");
    }

    /// A list of its owner's workers may still ask for the identity of one that is deleted
    /// meanwhile: that makes no key, which would bring its folder back (#4663).
    #[test]
    fn a_digital_worker_asked_for_its_identity_while_it_is_deleted_stays_deleted() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = Profile::open_in(root.path(), "owner").unwrap();
        owner.config.codex = Some(CodexAuth::Login);
        owner.save().unwrap();
        for _ in 0..20 {
            let worker = owner.create_digital_worker("helper", None).unwrap();
            worker.identity().unwrap();
            let listed = worker.clone();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while listed.dir.is_dir() {
                        let _ = listed.identity();
                    }
                });
                worker.delete().unwrap();
            });
            let refused = listed.identity().unwrap_err().to_string();
            assert_eq!(refused, "digital worker 'helper' was deleted");
            assert!(!listed.dir.exists(), "its name can be used again");
        }
    }

    /// Callers of [`Profile::identity`] at once all get the identity that is kept (#4663).
    #[test]
    fn callers_at_once_get_one_identity() {
        let root = tempfile::tempdir().unwrap();
        for round in 0..20 {
            let profile = Profile::open_in(root.path(), &format!("p{round}")).unwrap();
            let at_once = std::sync::Barrier::new(8);
            let ids: Vec<_> = std::thread::scope(|scope| {
                let callers: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            at_once.wait();
                            profile.identity().unwrap().public()
                        })
                    })
                    .collect();
                callers.into_iter().map(|c| c.join().unwrap()).collect()
            });
            let kept = profile.identity().unwrap().public();
            assert!(ids.iter().all(|id| *id == kept), "{ids:?}, kept {kept}");
        }
    }

    #[test]
    fn digital_workers_cannot_sign_in_or_chain() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = Profile::open_in(root.path(), "alice").unwrap();
        alice.config.codex = Some(CodexAuth::Login);
        alice.save().unwrap();
        let helper = alice.create_digital_worker("helper", None).unwrap();
        assert!(
            helper.create_digital_worker("sub", None).is_err(),
            "no chains"
        );
        assert!(
            alice.create_digital_worker("helper", None).is_err(),
            "exists"
        );
        assert!(alice.create_digital_worker("../x", None).is_err());
        let fresh = Profile::open_in(root.path(), "fresh").unwrap();
        assert!(
            fresh.create_digital_worker("w", None).is_err(),
            "owner must exist"
        );
        assert!(helper.check_can_sign_in().is_err());
        assert!(alice.check_can_sign_in().is_ok());

        // An owner that became a digital worker can't lend its accounts.
        let mut alice = Profile::open_in(root.path(), "alice").unwrap();
        alice.config.owner = Some("someone".into());
        alice.save().unwrap();
        assert!(helper.account_profile().is_err());
    }

    /// `workiq changes on --wait` takes 1 to 10 minutes, as `5m` or `5`; a profile that sets
    /// none waits 5, and one whose file says more than 10 waits 10.
    #[test]
    fn a_changes_sign_off_waits_1_to_10_minutes_given_as_5m_or_5() {
        assert_eq!(WorkIqChanges::parse_wait("5m"), Ok(5));
        assert_eq!(WorkIqChanges::parse_wait(" 10 "), Ok(10));
        assert_eq!(WorkIqChanges::parse_wait("1m"), Ok(1));
        for bad in ["0", "11m", "5h", "m", "", "-1", "5 minutes"] {
            let error = WorkIqChanges::parse_wait(bad).unwrap_err();
            assert!(error.contains("1 to 10 minutes"), "{bad:?}: {error}");
        }
        let unset = WorkIqChanges::default();
        assert_eq!(unset.wait(), std::time::Duration::from_secs(300));
        let edited = WorkIqChanges {
            wait_minutes: Some(60),
        };
        assert_eq!(edited.wait_minutes(), 10);
        let config: ProfileConfig = serde_json::from_str(r#"{"workiq_changes":{}}"#).unwrap();
        assert_eq!(config.workiq_changes, Some(WorkIqChanges::default()));
        let set = serde_json::to_value(WorkIqChanges {
            wait_minutes: Some(3),
        })
        .unwrap();
        assert_eq!(set, serde_json::json!({ "wait_minutes": 3 }));
    }
}
