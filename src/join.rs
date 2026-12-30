//! Review, prepare and redeem a machine invite on the worker.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use clap::Args;
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::auth::ProviderTools;
use crate::evidence::sha256_hex;
use crate::gh_auth::{Gh, GhCli};
use crate::github::{CloneUpdate, GithubCredentials, Repo, RepoStore, parse_repo};
use crate::invite::{Invite, InvitedShare};
use crate::profile::{ClaudeAuth, DEFAULT_GITHUB_HOST, GithubAuth, validate_name};
use crate::shares::DATA_SHARE;
use crate::store::write_atomic;
use crate::trust::OWN_TASKS_PER_HOUR;
use crate::{Access, Network, Profile, Provider, TrustedPeer};

#[derive(Args)]
pub struct JoinArgs {
    /// The one-time code from the boss's `proofkin invite` command.
    #[arg(value_name = "CODE")]
    code: String,
    /// Profile to set up (default: the name on the invite).
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
    /// Skip the confirmation prompt, but still show the setup and check prerequisites.
    #[arg(long)]
    yes: bool,
    /// Start serving tasks as soon as the boss accepts the invite.
    #[arg(long)]
    pub start: bool,
}

pub struct Joined {
    pub boss: String,
    pub profile: String,
    pub provider: Provider,
    pub network: Network,
}

/// The file in the profile's folder where a join that didn't finish keeps the folders it
/// prepared, by their paths, until it is run again.
pub(crate) const PENDING_FILE: &str = "join-pending.json";

#[derive(Deserialize, Serialize)]
struct PendingJoin {
    boss_id: EndpointId,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_hash: Option<String>,
    /// The canonical paths of the invited folders we prepared, by name.
    folders: BTreeMap<String, PathBuf>,
    /// The folder reserved by this join but not yet ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    preparing: Option<String>,
}

impl PendingJoin {
    fn new(invite: &Invite) -> Self {
        Self {
            boss_id: invite.boss.addr.id,
            name: invite.name.clone(),
            secret_hash: Some(sha256_hex(invite.secret())),
            folders: BTreeMap::new(),
            preparing: None,
        }
    }

    fn matches(&self, invite: &Invite) -> bool {
        self.boss_id == invite.boss.addr.id
            && self.name == invite.name
            && self
                .secret_hash
                .as_ref()
                .is_none_or(|hash| *hash == sha256_hex(invite.secret()))
    }

    fn load(path: &Path) -> Result<Option<Self>> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    fn abandon_folder(&mut self, name: &str, path: &Path) -> Result<()> {
        self.folders.remove(name);
        self.preparing = None;
        if self.folders.is_empty() {
            Self::remove(path)
        } else {
            self.save(path)
        }
    }

    fn remove(path: &Path) -> Result<()> {
        fs::remove_file(path).with_context(|| format!("removing {}", path.display()))
    }
}

impl JoinArgs {
    /// A restart of `join --start` must not redeem the already-used invite again.
    pub fn restart(&self) -> Result<Option<Joined>> {
        if !self.start || !crate::upgrade::is_restart() {
            return Ok(None);
        }
        let invite = Invite::parse_signed(&self.code)?;
        let name = self.profile.as_deref().unwrap_or(&invite.name);
        if !crate::upgrade::restarting_profile(name) {
            return Ok(None);
        }
        let profile = Profile::open(name)?;
        ensure!(
            profile.trust()?.get(&invite.boss.addr.id).is_some(),
            "the inviting boss is no longer on the allowlist"
        );
        Ok(Some(Joined {
            provider: join_provider(&profile),
            network: invite.network(),
            boss: invite.boss.name,
            profile: profile.name,
        }))
    }

    pub async fn join(self, bridge: &Path) -> Result<Joined> {
        let invite = Invite::parse(&self.code)?;
        let name = self.profile.as_deref().unwrap_or(&invite.name);
        validate_name(name)?;
        ensure!(
            !name
                .trim_end_matches('.')
                .eq_ignore_ascii_case(&invite.boss.name),
            "use a profile name other than the boss's name"
        );
        let mut profile = Profile::open(name)?;
        profile.check_can_sign_in()?;
        let network = invite.network();
        let provider = join_provider(&profile);
        let can_upgrade = review(&invite, &profile, provider, self.yes)?;

        // Neither the profile, its identity nor the shared folders are written during preflight.
        let pending_path = profile.dir.join(PENDING_FILE);
        check_target(&profile, &invite, &pending_path)?;
        require_program("git", "install Git and put it on PATH").await?;
        review_check_versions(&invite.setup.checks).await?;
        let github = if invite.setup.shares.iter().any(|f| f.repo.is_some()) {
            Some(github_account(&mut profile).await?)
        } else {
            None
        };
        check_work_repos(&profile, &invite, github.as_ref()).await?;
        check_provider(&profile, provider, bridge).await?;
        let models = &mut profile.config.models;
        if let Some(model) = &invite.setup.model {
            crate::models::set_default(models, provider, Some(model))?;
        }
        if let Some(effort) = &invite.setup.effort {
            crate::models::set_effort(models, provider, Some(effort))?;
        }

        let _instance = profile.lock_instance()?;
        let (pending, repos) = check_target(&profile, &invite, &pending_path)?;
        let key = profile.identity()?;
        ensure!(
            key.public() != invite.boss.addr.id,
            "this is the boss's own profile"
        );
        profile.save()?;
        refresh_folders(&repos, github.as_ref()).await?;
        prepare_folders(&profile, &invite, github.as_ref(), &pending_path, pending).await?;
        let services = profile.network_services();
        invite.submit(key, network, &services).await.map_err(|e| {
            if e.is::<crate::invite::Refused>() {
                e
            } else {
                anyhow!(
                    "the boss didn't answer ({:#}); run the same proofkin join command again",
                    e
                )
            }
        })?;

        // A refusal (or loss of the reply) must not leave the boss with task access here.
        profile.update_trust(|trust| {
            ensure!(
                trust.peers.is_empty(),
                "the profile's allowlist changed during join"
            );
            trust.allow(TrustedPeer {
                name: invite.boss.name.clone(),
                id: invite.boss.addr.id,
                addrs: invite.boss.addr.addrs.clone(),
                can_delegate: true,
                can_upgrade,
                can_control: false,
                paused: false,
                tasks_per_hour: OWN_TASKS_PER_HOUR,
                access: Access::Full,
                shares: invite.setup.shares.iter().map(|f| f.name.clone()).collect(),
                m365: None,
                // Join adds a machine of the boss's owner: among other things, its
                // repositories' folders are the owner's own, without a GitHub check (see
                // `crate::repo_access`).
                own: true,
                github: None,
                agents: Vec::new(),
            });
            Ok(())
        })?;
        PendingJoin::remove(&pending_path)?;
        Ok(Joined {
            boss: invite.boss.name,
            profile: profile.name,
            provider,
            network,
        })
    }
}

fn join_provider(profile: &Profile) -> Provider {
    [Provider::Copilot, Provider::Claude, Provider::Codex]
        .into_iter()
        .find(|p| profile.is_configured(*p))
        .unwrap_or(Provider::Copilot)
}

fn github_selection(profile: &Profile) -> (&str, Option<&str>) {
    match &profile.config.github {
        Some(GithubAuth::Gh { host, user }) => (host, Some(user)),
        None => (DEFAULT_GITHUB_HOST, None),
    }
}

fn review(invite: &Invite, profile: &Profile, provider: Provider, yes: bool) -> Result<bool> {
    println!(
        "Boss: {} (endpoint id {})",
        invite.boss.name, invite.boss.addr.id
    );
    println!("Worker profile: '{}' ({provider})", profile.name);
    if let Some(model) = &invite.setup.model {
        println!("Default model: {model}");
    }
    if let Some(effort) = &invite.setup.effort {
        println!("Default effort: {effort}");
    }
    if invite.setup.shares.is_empty() {
        println!("No folders will be shared.");
    } else {
        println!("The boss can delegate tasks with full access in these folders:");
        for folder in &invite.setup.shares {
            match &folder.repo {
                Some(repo) => println!(
                    "  {}: clone {}/{} (worktrees and pull requests enabled)",
                    folder.name,
                    github_selection(profile).0,
                    repo
                ),
                None => println!("  {}: create an empty folder", folder.name),
            }
        }
        println!("Each folder will run at most one editing task at a time.");
    }
    if !invite.setup.checks.is_empty() {
        println!("These check commands can run on this machine with your rights:");
        for (name, command) in &invite.setup.checks {
            println!("  {name}: {command:?}");
        }
        println!("Join will run the check programs with --version before setting anything up.");
    }
    println!("Only join if you trust this boss and the setup above.");
    if yes {
        println!("Upgrades from this boss: off.");
        return Ok(false);
    }
    ensure!(
        confirm("Join this boss?")?,
        "Join cancelled; nothing changed."
    );
    confirm("Allow this boss to ask this agent to install a newer Proofkin release and restart?")
}

fn confirm(question: &str) -> Result<bool> {
    println!("{question} [y/N]");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(["y", "yes"]
        .iter()
        .any(|a| answer.trim().eq_ignore_ascii_case(a)))
}

async fn review_check_versions(checks: &BTreeMap<String, String>) -> Result<()> {
    if checks.is_empty() {
        return Ok(());
    }
    println!("Check program versions:");
    let mut probes = BTreeMap::new();
    for (name, command) in checks {
        let Some((program, subcommand)) = check_program(command) else {
            println!("  {name}: {command:?} (not checked)");
            continue;
        };
        let mut details = Vec::new();
        for subcommand in std::iter::once(None).chain(subcommand.map(Some)) {
            let (version, needed_by) = match probes.entry((program, subcommand)) {
                Entry::Occupied(probe) => probe.into_mut(),
                Entry::Vacant(probe) => {
                    probe.insert((program_version(program, subcommand).await, Vec::new()))
                }
            };
            match version {
                Ok(version) => details.push(version.escape_debug().to_string()),
                Err(_) => {
                    needed_by.push(name.as_str());
                    details.push("missing prerequisite".to_owned());
                    break;
                }
            }
        }
        println!("  {name}: {command:?} ({})", details.join("; "));
    }

    let mut missing = String::new();
    for ((program, subcommand), (version, checks)) in probes {
        if let Err(error) = version {
            let requirement = match subcommand {
                Some(subcommand) => format!("{program} {subcommand}"),
                None => program.to_owned(),
            };
            let hint = match subcommand {
                Some("clippy") => "check the Rust clippy component: rustup component add clippy",
                Some("fmt") => "check the Rust rustfmt component: rustup component add rustfmt",
                Some(_) => "install or fix this Cargo subcommand",
                None => "install or fix this program on PATH",
            };
            if missing.is_empty() {
                writeln!(missing, "Missing check prerequisites:")?;
            }
            writeln!(
                missing,
                "  {requirement} (checks: {}): {error:#}; {hint}",
                checks.join(", ")
            )?;
        }
    }
    ensure!(missing.is_empty(), "{}", missing.trim_end());
    Ok(())
}

fn check_program(command: &str) -> Option<(&str, Option<&str>)> {
    let mut words = command.split_whitespace();
    // Only probe literal program names, without interpreting shell quoting or expansions.
    let program = words.next().filter(|word| {
        word.chars().all(|c| {
            c.is_alphanumeric()
                || std::path::is_separator(c)
                || matches!(c, '.' | '_' | '-' | '+')
                || cfg!(windows) && c == ':'
        })
    })?;
    if shell_builtin(program) {
        return None;
    }
    let path = Path::new(program);
    let cargo = if cfg!(windows) {
        path.file_stem()?.to_str()?.eq_ignore_ascii_case("cargo")
    } else {
        path.file_name()? == "cargo"
    };
    let subcommand = if cargo {
        words.next().filter(|word| {
            !word.starts_with('-')
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
    } else {
        None
    };
    Some((program, subcommand))
}

fn shell_builtin(program: &str) -> bool {
    if cfg!(windows) {
        "assoc break call cd chdir cls color copy date del dir echo endlocal erase exit for ftype
         goto if md mkdir mklink move path pause popd prompt pushd rd rem ren rename rmdir set
         setlocal shift start time title type ver verify vol"
            .split_ascii_whitespace()
            .any(|builtin| builtin.eq_ignore_ascii_case(program))
    } else {
        ". alias bg break cd command continue echo eval exec exit export false fc fg getopts hash
         jobs kill local printf pwd read readonly return set shift test times trap true type
         ulimit umask unalias unset wait"
            .split_ascii_whitespace()
            .any(|builtin| builtin == program)
    }
}

fn folder_conflict(profile: &Profile, name: &str) -> anyhow::Error {
    anyhow!(
        "folder '{name}' already exists for profile '{}'; choose a fresh worker profile",
        profile.name
    )
}

fn check_target(
    profile: &Profile,
    invite: &Invite,
    pending_path: &Path,
) -> Result<(Option<PendingJoin>, RepoStore)> {
    ensure!(
        profile.trust()?.peers.is_empty(),
        "profile '{}' already has peers; choose a fresh worker profile",
        profile.name
    );
    let pending = PendingJoin::load(pending_path)?;
    ensure!(
        pending
            .as_ref()
            .is_none_or(|pending| pending.matches(invite)),
        "profile '{}' has a pending join for another invite; choose a fresh worker profile",
        profile.name
    );
    let changed = || {
        anyhow!(
            "folders for profile '{}' no longer match the pending join; choose a fresh worker profile",
            profile.name
        )
    };
    let preparing = if let Some(record) = &pending
        && let Some(name) = record.preparing.as_deref()
    {
        ensure!(
            record.secret_hash.is_some()
                && invite
                    .setup
                    .shares
                    .iter()
                    .find(|f| !record.folders.contains_key(&f.name))
                    .is_some_and(|f| f.name == name),
            changed()
        );
        Some((name, interrupted_folder_path(profile, name)?))
    } else {
        None
    };
    let preparing_name = preparing.as_ref().map(|(name, _)| *name);
    let check_folder = |name: &str, path: &Path| -> Result<()> {
        if let Some((preparing, expected)) = &preparing
            && name == *preparing
        {
            ensure!(
                points_to_folder(path, expected),
                folder_conflict(profile, name)
            );
            return Ok(());
        }
        if let Some(expected) = pending.as_ref().and_then(|p| p.folders.get(name))
            && canonical_folder(path)? == *expected
        {
            return Ok(());
        }
        Err(folder_conflict(profile, name))
    };

    let shares = profile.shares()?;
    for share in shares.shares.iter().filter(|s| s.name != DATA_SHARE) {
        check_folder(&share.name, &share.path)?;
    }
    let mut repos = RepoStore::load(&profile.repos_path())?;
    for repo in &repos.repos {
        check_folder(&repo.name, &repo.path)?;
    }
    // Only completed clones can be fast-forwarded.
    repos
        .repos
        .retain(|r| Some(r.name.as_str()) != preparing_name);

    let root = profile.repos_dir();
    let mut remaining: BTreeSet<_> = pending
        .as_ref()
        .map(|p| p.folders.values().map(PathBuf::as_path).collect())
        .unwrap_or_default();
    match fs::read_dir(&root) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                ensure!(
                    entry.file_type()?.is_dir()
                        && (preparing_name.is_some_and(|preparing| name == preparing)
                            || !remaining.is_empty()
                                && remaining.remove(canonical_folder(&entry.path())?.as_path())),
                    folder_conflict(profile, &name.to_string_lossy())
                );
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("reading {}", root.display())),
    }

    let Some(record) = &pending else {
        return Ok((None, repos));
    };
    let completed_shares = shares
        .shares
        .iter()
        .filter(|s| Some(s.name.as_str()) != preparing_name)
        .count();
    ensure!(
        remaining.is_empty() && completed_shares == record.folders.len() + 1,
        changed()
    );
    // Older join records don't have a hash and always describe a complete setup.
    ensure!(
        record.secret_hash.is_some() || record.folders.len() == invite.setup.shares.len(),
        changed()
    );
    let mut linked = 0;
    for (name, path) in &record.folders {
        let folder = invite
            .setup
            .shares
            .iter()
            .find(|f| f.name == *name)
            .ok_or_else(changed)?;
        ensure!(
            shares.get(name).is_some() && canonical_folder(&root.join(name))? == *path,
            changed()
        );
        if let Some(slug) = &folder.repo {
            let repo = repos.get(name).map_err(|_| changed())?;
            let (host, slug) = parse_repo(slug, github_selection(profile).0)?;
            ensure!(repo.host == host && repo.slug == slug, changed());
            linked += 1;
        }
    }
    ensure!(repos.repos.len() == linked, changed());
    Ok((pending, repos))
}

fn canonical_folder(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .with_context(|| format!("finding {}", path.display()))
}

fn interrupted_folder_path(profile: &Profile, name: &str) -> Result<PathBuf> {
    let root = profile.repos_dir();
    let path = root.join(name);
    let expected = match root.canonicalize() {
        Ok(root) => root.join(name),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
        Err(e) => return Err(e).with_context(|| format!("finding {}", root.display())),
    };
    match fs::symlink_metadata(&path) {
        Ok(metadata) => ensure!(
            metadata.is_dir() && canonical_folder(&path)? == expected,
            folder_conflict(profile, name)
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("finding {}", path.display())),
    }
    Ok(expected)
}

fn points_to_folder(path: &Path, expected: &Path) -> bool {
    // The folder may already have been deleted, and its stored share path may omit
    // the Windows verbatim prefix. Canonicalize only the parent in that case.
    path == expected
        || path.file_name() == expected.file_name()
            && path
                .parent()
                .and_then(|parent| parent.canonicalize().ok())
                .as_deref()
                == expected.parent()
}

async fn program_version(program: &str, subcommand: Option<&str>) -> Result<String> {
    let mut command = version_command(program);
    command
        .args(subcommand)
        .arg("--version")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if subcommand.is_some() {
        command.envs([("CARGO_TERM_COLOR", "never")]);
    }
    let deadline = Duration::from_secs(10);
    let out = tokio::time::timeout(deadline, command.output())
        .await
        .map_err(|_| {
            anyhow!(
                "did not answer --version within {} seconds",
                deadline.as_secs()
            )
        })?
        .context("could not run --version")?;
    // Cargo built-ins like test may reject --version rather than print their own version.
    // Cargo itself already reported its version.
    if subcommand.is_some()
        && !out.status.success()
        && String::from_utf8_lossy(&out.stderr).contains("unexpected argument '--version' found")
    {
        return Ok("subcommand has no version flag".to_owned());
    }
    ensure!(out.status.success(), "--version failed ({})", out.status);
    [&out.stdout, &out.stderr]
        .into_iter()
        .find_map(|bytes| {
            String::from_utf8_lossy(bytes)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_owned)
        })
        .context("--version printed no version")
}

fn version_command(program: &str) -> Command {
    #[cfg(windows)]
    {
        // cmd checks the current directory and PATH for scripts as well as .exe files.
        let path = Path::new(program);
        let path_env =
            std::env::var_os("PATH").filter(|_| path.file_name() == Some(path.as_os_str()));
        let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let search = std::iter::once(PathBuf::from("."))
            .chain(path_env.iter().flat_map(std::env::split_paths));
        for dir in search {
            if path.extension().is_some() {
                let candidate = dir.join(path);
                if candidate.is_file() {
                    return Command::new(candidate);
                }
            } else {
                for ext in extensions.split(';').filter(|ext| ext.starts_with('.')) {
                    let candidate = dir.join(format!("{program}{ext}"));
                    if candidate.is_file() {
                        return Command::new(candidate);
                    }
                }
            }
        }
    }
    Command::new(program)
}

async fn require_program(program: &str, hint: &str) -> Result<()> {
    let status = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .with_context(|| format!("could not run {program}; {hint}"))?;
    ensure!(status.success(), "{program} --version failed; {hint}");
    Ok(())
}

async fn github_account(profile: &mut Profile) -> Result<GithubCredentials> {
    let (host, user) = github_selection(profile);
    let accounts = GhCli::new().accounts().await.with_context(|| {
        format!("install the GitHub CLI (gh) and sign in with: gh auth login --hostname {host}")
    })?;
    let account = accounts
        .iter()
        .find(|a| a.host == host && user.map_or(a.active, |user| a.login == user));
    let account = account.with_context(|| {
        format!("no required GitHub account is signed in; run: gh auth login --hostname {host}")
    })?;
    profile.config.github = Some(GithubAuth::Gh {
        user: account.login.clone(),
        host: account.host.clone(),
    });
    profile.github()?.with_token().await
}

/// That this machine may clone each repository `invite` has it clone with `github` (#2311, see
/// [`crate::work_guard::check_clone`]): a work repository, by this profile's accounts or as the
/// invite says (the boss's accounts make it one), only where it is company-managed, as its owner
/// set it or, when they set nothing, as it is found out now. Writes nothing.
async fn check_work_repos(
    profile: &Profile,
    invite: &Invite,
    github: Option<&GithubCredentials>,
) -> Result<()> {
    let Some(github) = github else {
        return Ok(());
    };
    let work = crate::work_guard::WorkAccounts::of(profile)?;
    let mut found = false;
    for folder in &invite.setup.shares {
        let Some(repo) = folder.repo.as_deref() else {
            continue;
        };
        let (host, slug) = parse_repo(repo, &github.host)?;
        let repo = crate::repo_account::RepoRef { host, slug };
        if !folder.work && work.reason_of(&repo).is_none() {
            continue;
        }
        if !found && profile.reload()?.machine_settings()?.device.is_none() {
            let management = crate::device::detect().await.unwrap_or_else(|error| {
                eprintln!(
                    "could not tell whether this machine is company-managed, so a work \
                     repository isn't cloned here (set it with proofkin agent device): {error:#}"
                );
                crate::device::Management::Unknown
            });
            crate::device::remember_found(management);
            found = true;
        }
        crate::work_guard::check_clone(profile, &repo, folder.work)?;
    }
    Ok(())
}

async fn check_provider(profile: &Profile, provider: Provider, bridge: &Path) -> Result<()> {
    if !profile.is_configured(provider) {
        return Err(profile.not_signed_in(provider));
    }
    let tools = ProviderTools::new(bridge);
    if provider != Provider::Copilot {
        require_program("node", "install Node.js and put it on PATH").await?;
        ensure!(
            bridge.is_file(),
            "the provider bridge is missing; run: proofkin setup"
        );
        if provider == Provider::Claude {
            tools.claude_program()?;
        }
    }
    // The sign-in command creates these homes. Don't create one during a join preflight.
    if (provider != Provider::Claude || profile.config.claude == Some(ClaudeAuth::Login))
        && !profile.dir.join(provider.to_string()).is_dir()
    {
        return Err(profile.not_signed_in(provider));
    }
    tools.check(profile, provider).await.with_context(|| {
        format!(
            "could not use {provider} on this profile; check: {}",
            profile.login_hint(provider)
        )
    })?;
    Ok(())
}

async fn prepare_folders(
    profile: &Profile,
    invite: &Invite,
    github: Option<&GithubCredentials>,
    pending_path: &Path,
    pending: Option<PendingJoin>,
) -> Result<()> {
    let mut pending = match pending {
        Some(pending) => pending,
        None if invite.setup.shares.is_empty() => {
            return PendingJoin::new(invite).save(pending_path);
        }
        None => PendingJoin::new(invite),
    };
    for folder in &invite.setup.shares {
        if pending.folders.contains_key(&folder.name) {
            continue;
        }
        prepare_folder(
            profile,
            folder,
            &invite.setup.checks,
            github,
            pending_path,
            &mut pending,
        )
        .await
        .with_context(|| {
            format!(
                "could not prepare folder '{}'; run the same proofkin join command again",
                folder.name
            )
        })?;
    }
    Ok(())
}

async fn prepare_folder(
    profile: &Profile,
    folder: &InvitedShare,
    checks: &BTreeMap<String, String>,
    github: Option<&GithubCredentials>,
    pending_path: &Path,
    pending: &mut PendingJoin,
) -> Result<()> {
    let name = folder.name.as_str();
    if pending.preparing.as_deref() == Some(name) {
        discard_interrupted_folder(profile, name)?;
    }
    let root = profile.repos_dir();
    let path = root.join(name);
    fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    match fs::symlink_metadata(&path) {
        Ok(_) => return Err(folder_conflict(profile, name)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("finding {}", path.display())),
    }
    // Reserve the name before creating the directory, even if a clone is interrupted.
    if pending.preparing.is_none() {
        pending.preparing = Some(name.to_owned());
        pending.save(pending_path)?;
    }

    let repos_path = profile.repos_path();
    let mut created = false;
    let mut shared_path = None;
    let mut linked_repo = None;
    let prepared = async {
        fs::create_dir(&path).with_context(|| format!("creating {}", path.display()))?;
        created = true;
        let repo = if let Some(repo) = &folder.repo {
            let github = github.context("missing GitHub account for the invited repository")?;
            let (host, slug) = parse_repo(repo, &github.host)?;
            let branch = github.clone_into_empty(&github.url(&slug), &path).await?;
            Some((host, slug, branch))
        } else {
            None
        };
        let canonical = canonical_folder(&path)?;
        let mut repos = RepoStore::load(&repos_path)?;
        ensure!(repos.get(name).is_err(), folder_conflict(profile, name));
        let (shared, _) = profile.update_shares(|shares| {
            ensure!(shares.get(name).is_none(), folder_conflict(profile, name));
            let shared = shares
                .add_with(name, &path, Access::Full, checks.clone(), repo.is_some())?
                .path
                .clone();
            if repo.is_some() {
                shares.set_pull_requests(name, true, false)?;
            }
            shares.set_task_limit(name, Some(NonZeroU32::MIN))?;
            Ok(shared)
        })?;
        shared_path = Some(shared.clone());
        if let Some((host, slug, branch)) = repo {
            let repo = Repo {
                name: name.to_owned(),
                path: shared,
                host,
                slug,
                branch,
            };
            repos.repos.push(repo.clone());
            repos.save(&repos_path)?;
            linked_repo = Some(repo);
        }
        pending.folders.insert(name.to_owned(), canonical);
        pending.preparing = None;
        pending.save(pending_path)
    }
    .await;
    if let Err(error) = prepared {
        let cleaned = if created {
            discard_folder(
                profile,
                name,
                &path,
                shared_path.as_deref(),
                linked_repo.as_ref(),
            )
        } else {
            Ok(())
        };
        // Keep the reservation if cleanup fails, so a retry can finish it.
        return match cleaned.and_then(|()| pending.abandon_folder(name, pending_path)) {
            Ok(()) => Err(error),
            Err(cleanup) => {
                Err(error.context(format!("could not clean up folder '{name}': {cleanup:#}")))
            }
        };
    }
    Ok(())
}

fn discard_interrupted_folder(profile: &Profile, name: &str) -> Result<()> {
    let path = interrupted_folder_path(profile, name)?;
    let shares = profile.shares()?;
    let repos = RepoStore::load(&profile.repos_path())?;
    let shared = shares.get(name).map(|s| s.path.as_path());
    let linked = repos.get(name).ok();
    ensure!(
        shared.is_none_or(|s| points_to_folder(s, &path))
            && linked.is_none_or(|r| points_to_folder(&r.path, &path)),
        folder_conflict(profile, name)
    );
    discard_folder(profile, name, &path, shared, linked)
}

fn discard_folder(
    profile: &Profile,
    name: &str,
    path: &Path,
    shared: Option<&Path>,
    linked: Option<&Repo>,
) -> Result<()> {
    // Free disk space before updating the stores, but try all three cleanup steps.
    let removed = match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("could not remove {}", path.display()))
        }
        _ => Ok(()),
    };
    let unshared = if let Some(shared) = shared {
        profile
            .update_shares(|shares| {
                if shares.get(name).is_some_and(|s| s.path == shared) {
                    shares.remove(name)?;
                }
                Ok(())
            })
            .map(drop)
            .context("could not remove the failed folder's share")
    } else {
        Ok(())
    };
    let unlink = || -> Result<()> {
        if let Some(repo) = linked {
            let repos_path = profile.repos_path();
            let mut repos = RepoStore::load(&repos_path)?;
            repos.repos.retain(|r| r != repo);
            repos.save(&repos_path)?;
        }
        Ok(())
    };
    let unlinked = unlink().context("could not remove the failed repository link");
    removed.and(unshared).and(unlinked)
}

async fn refresh_folders(repos: &RepoStore, github: Option<&GithubCredentials>) -> Result<()> {
    for repo in &repos.repos {
        let github = github.context("missing GitHub account for the invited repository")?;
        let updated = github
            .update_clone(repo, Duration::ZERO)
            .await
            .with_context(|| {
                format!(
                    "could not update the clone for folder '{}'; run the same proofkin join command again",
                    repo.name
                )
            })?;
        if let CloneUpdate::Kept { head, why } = updated {
            eprintln!("Keeping folder '{}' at {head}: {why}", repo.name);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::Management;
    use crate::invite::{DEFAULT_LIFETIME, Setup, create_with_ticket};
    use crate::repo_account::{Connected, RepoAccount, RepoAccounts, RepoRef, WorkAccount};

    /// `proofkin join` never clones on a personal machine a repository the boss's accounts make
    /// a work repository (#2311), here one on github.com connected to an account the boss marks
    /// as work, though the joining profile, a fresh one, marks no account: the boss's invite
    /// says it is one. A managed machine may clone it, and a personal one the boss's personal
    /// repositories.
    #[tokio::test]
    async fn join_refuses_a_work_repo_only_its_inviter_marks() {
        let home = tempfile::tempdir().unwrap();
        let mut boss = Profile::open_in(&home.path().join("boss"), "boss").unwrap();
        boss.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: DEFAULT_GITHUB_HOST.into(),
        });
        boss.save().unwrap();
        let connected = RepoAccounts {
            accounts: vec![Connected {
                repo: RepoRef {
                    host: DEFAULT_GITHUB_HOST.into(),
                    slug: "contoso/app".into(),
                },
                account: RepoAccount::GhAuth {
                    user: "alice-contoso".into(),
                },
            }],
        };
        fs::write(
            RepoAccounts::path(&boss.dir),
            serde_json::to_string(&connected).unwrap(),
        )
        .unwrap();
        let work = WorkAccount::new(DEFAULT_GITHUB_HOST, "alice-contoso").unwrap();
        assert!(boss.mark_work_account(&work, true).unwrap());
        let invite = |name: &str, shares: &[&str]| {
            let shares: Vec<String> = shares.iter().map(|s| (*s).to_owned()).collect();
            let setup = Setup::from_args(&shares, &[], None, None).unwrap();
            let code = create_with_ticket(&boss, Some(name), setup, DEFAULT_LIFETIME, |id| {
                Ok(crate::Ticket {
                    name: "boss".into(),
                    addr: id.into(),
                })
            })
            .unwrap();
            Invite::parse(&code).unwrap()
        };
        let both = invite("laptop", &["app=contoso/app", "blog=alice/blog"]);
        let marked: Vec<(&str, bool)> = both
            .setup
            .shares
            .iter()
            .map(|folder| (folder.name.as_str(), folder.work))
            .collect();
        assert_eq!(marked, [("app", true), ("blog", false)]);

        let github = GithubCredentials {
            user: "alice-contoso".into(),
            host: DEFAULT_GITHUB_HOST.into(),
            token: "join-token".into(),
        };
        let laptop = Profile::open_in(&home.path().join("machines"), "laptop").unwrap();
        laptop.save().unwrap();
        laptop.set_device(Some(Management::Personal)).unwrap();
        assert!(
            crate::work_guard::WorkAccounts::of(&laptop)
                .unwrap()
                .reason(DEFAULT_GITHUB_HOST, "contoso/app")
                .is_none(),
            "the joining profile can't tell by itself"
        );
        let refused = check_work_repos(&laptop, &both, Some(&github))
            .await
            .unwrap_err();
        assert_eq!(
            format!("{refused:#}"),
            "github.com/contoso/app is a work repository (the agent that asks for it says so), \
             and this is a personal machine: work repositories stay on managed machines."
        );
        let personal = invite("laptop2", &["blog=alice/blog"]);
        check_work_repos(&laptop, &personal, Some(&github))
            .await
            .unwrap();
        laptop.set_device(Some(Management::Managed)).unwrap();
        check_work_repos(&laptop, &both, Some(&github))
            .await
            .unwrap();
    }
}
