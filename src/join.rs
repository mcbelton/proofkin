//! Review, prepare and redeem a machine invite on the worker.

use std::collections::{BTreeMap, BTreeSet};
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
use crate::gh_auth::{Gh, GhCli};
use crate::github::{CloneUpdate, GithubCredentials, RepoStore, link_url, parse_repo};
use crate::invite::Invite;
use crate::profile::{ClaudeAuth, DEFAULT_GITHUB_HOST, GithubAuth, validate_name};
use crate::shares::DATA_SHARE;
use crate::store::write_atomic;
use crate::trust::DEFAULT_TASKS_PER_HOUR;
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

#[derive(Deserialize, Serialize)]
struct PendingJoin {
    boss_id: EndpointId,
    name: String,
    /// The canonical paths of the invited folders we prepared, by name.
    folders: BTreeMap<String, PathBuf>,
}

impl PendingJoin {
    fn load(path: &Path) -> Result<Option<Self>> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .with_context(|| format!("parsing {}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
}

impl JoinArgs {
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
        let provider = [Provider::Copilot, Provider::Claude, Provider::Codex]
            .into_iter()
            .find(|p| profile.is_configured(*p))
            .unwrap_or(Provider::Copilot);
        review(&invite, &profile, provider, self.yes)?;

        // Neither the profile, its identity nor the shared folders are written during preflight.
        let pending_path = profile.dir.join("join-pending.json");
        check_target(&profile, &invite, &pending_path)?;
        require_program("git", "install Git and put it on PATH").await?;
        let github = if invite.setup.shares.iter().any(|f| f.repo.is_some()) {
            Some(github_account(&mut profile).await?)
        } else {
            None
        };
        check_provider(&profile, provider, bridge).await?;
        let models = &mut profile.config.models;
        if let Some(model) = &invite.setup.model {
            crate::models::set_default(models, provider, Some(model))?;
        }
        if let Some(effort) = &invite.setup.effort {
            crate::models::set_effort(models, provider, Some(effort))?;
        }

        let _instance = profile.lock_instance()?;
        let prepared = check_target(&profile, &invite, &pending_path)?;
        let key = profile.identity()?;
        ensure!(
            key.public() != invite.boss.addr.id,
            "this is the boss's own profile"
        );
        profile.save()?;
        if let Some(repos) = prepared {
            refresh_folders(&repos, github.as_ref()).await?;
        } else {
            let folders = prepare_folders(&profile, &invite, github.as_ref()).await?;
            let pending = PendingJoin {
                boss_id: invite.boss.addr.id,
                name: invite.name.clone(),
                folders,
            };
            write_atomic(&pending_path, &serde_json::to_vec_pretty(&pending)?)?;
        }
        invite.submit(key, network).await.map_err(|e| {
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
                tasks_per_hour: DEFAULT_TASKS_PER_HOUR,
                access: Access::Full,
                shares: invite.setup.shares.iter().map(|f| f.name.clone()).collect(),
                m365: None,
                github: None,
                agents: Vec::new(),
            });
            Ok(())
        })?;
        fs::remove_file(&pending_path)
            .with_context(|| format!("removing {}", pending_path.display()))?;
        Ok(Joined {
            boss: invite.boss.name,
            profile: profile.name,
            provider,
            network,
        })
    }
}

fn github_selection(profile: &Profile) -> (&str, Option<&str>) {
    match &profile.config.github {
        Some(GithubAuth::Gh { host, user }) => (host, Some(user)),
        None => (DEFAULT_GITHUB_HOST, None),
    }
}

fn review(invite: &Invite, profile: &Profile, provider: Provider, yes: bool) -> Result<()> {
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
    }
    println!("Only join if you trust this boss and the setup above.");
    if !yes {
        println!("Join this boss? [y/N]");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        ensure!(
            ["y", "yes"]
                .iter()
                .any(|a| answer.trim().eq_ignore_ascii_case(a)),
            "Join cancelled; nothing changed."
        );
    }
    Ok(())
}

fn check_target(
    profile: &Profile,
    invite: &Invite,
    pending_path: &Path,
) -> Result<Option<RepoStore>> {
    ensure!(
        profile.trust()?.peers.is_empty(),
        "profile '{}' already has peers; choose a fresh worker profile",
        profile.name
    );
    let pending = PendingJoin::load(pending_path)?;
    if let Some(pending) = &pending {
        ensure!(
            pending.boss_id == invite.boss.addr.id && pending.name == invite.name,
            "profile '{}' has a pending join for another invite; choose a fresh worker profile",
            profile.name
        );
    }
    let conflict = |name: &str| {
        anyhow!(
            "folder '{name}' already exists for profile '{}'; choose a fresh worker profile",
            profile.name
        )
    };
    let check_folder = |name: &str, path: &Path| -> Result<()> {
        if let Some(expected) = pending.as_ref().and_then(|p| p.folders.get(name))
            && canonical_folder(path)? == *expected
        {
            return Ok(());
        }
        Err(conflict(name))
    };

    let shares = profile.shares()?;
    for share in shares.shares.iter().filter(|s| s.name != DATA_SHARE) {
        check_folder(&share.name, &share.path)?;
    }
    let repos = RepoStore::load(&profile.repos_path())?;
    for repo in &repos.repos {
        check_folder(&repo.name, &repo.path)?;
    }

    let root = profile.repos_dir();
    let mut remaining: BTreeSet<_> = pending
        .as_ref()
        .map(|p| p.folders.values().map(PathBuf::as_path).collect())
        .unwrap_or_default();
    match fs::read_dir(&root) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                ensure!(
                    !remaining.is_empty()
                        && entry.file_type()?.is_dir()
                        && remaining.remove(canonical_folder(&entry.path())?.as_path()),
                    conflict(&entry.file_name().to_string_lossy())
                );
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("reading {}", root.display())),
    }

    let Some(pending) = &pending else {
        return Ok(None);
    };
    let changed = || {
        anyhow!(
            "folders for profile '{}' no longer match the pending join; choose a fresh worker profile",
            profile.name
        )
    };
    ensure!(
        remaining.is_empty()
            && pending.folders.len() == invite.setup.shares.len()
            && shares.shares.len() == pending.folders.len() + 1
            && repos.repos.len()
                == invite
                    .setup
                    .shares
                    .iter()
                    .filter(|f| f.repo.is_some())
                    .count(),
        changed()
    );
    for folder in &invite.setup.shares {
        ensure!(shares.get(&folder.name).is_some(), changed());
        if let Some(slug) = &folder.repo {
            let repo = repos.get(&folder.name).map_err(|_| changed())?;
            let (host, slug) = parse_repo(slug, github_selection(profile).0)?;
            ensure!(repo.host == host && repo.slug == slug, changed());
        }
    }
    Ok(Some(repos))
}

fn canonical_folder(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .with_context(|| format!("finding {}", path.display()))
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
    profile.github()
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
) -> Result<BTreeMap<String, PathBuf>> {
    let root = profile.repos_dir();
    let checks = &invite.setup.checks;
    let mut folders = BTreeMap::new();
    for folder in &invite.setup.shares {
        let path = root.join(&folder.name);
        if let Some(repo) = &folder.repo {
            let github = github.context("missing GitHub account for the invited repository")?;
            let (host, slug) = parse_repo(repo, &github.host)?;
            link_url(
                profile,
                github,
                &github.url(&slug),
                &host,
                &slug,
                Some(&folder.name),
                Access::Full,
                checks.clone(),
            )
            .await?;
        } else {
            fs::create_dir_all(&root)?;
            fs::create_dir(&path).with_context(|| format!("creating {}", path.display()))?;
        }
        folders.insert(folder.name.clone(), canonical_folder(&path)?);
    }
    if !invite.setup.shares.is_empty() {
        profile.update_shares(|shares| {
            for folder in &invite.setup.shares {
                let name = &folder.name;
                if folder.repo.is_some() {
                    shares.set_pull_requests(name, true, false)?;
                } else {
                    ensure!(
                        shares.get(name).is_none(),
                        "folder '{name}' is already shared"
                    );
                    shares.add_with(name, &root.join(name), Access::Full, checks.clone(), false)?;
                }
                shares.set_task_limit(name, Some(NonZeroU32::MIN))?;
            }
            Ok(())
        })?;
    }
    Ok(folders)
}

async fn refresh_folders(repos: &RepoStore, github: Option<&GithubCredentials>) -> Result<()> {
    for repo in &repos.repos {
        let github = github.context("missing GitHub account for the invited repository")?;
        let updated = github
            .update_clone(repo, Duration::ZERO)
            .await
            .with_context(|| format!("updating the clone for folder '{}'", repo.name))?;
        if let CloneUpdate::Kept { head, why } = updated {
            eprintln!("Keeping folder '{}' at {head}: {why}", repo.name);
        }
    }
    Ok(())
}
