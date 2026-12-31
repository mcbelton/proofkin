//! Connect a repository (#1396), on GitHub or Azure DevOps: an existing repository, its account
//! (see [`crate::repo_account`]) and the digital workers or squad that work on it, taken through
//! five stages. Each stage first says what it found and changes nothing ([`Connector::find`]);
//! only the owner's OK makes its change ([`Connector::apply`]):
//!
//! 1. [`Stage::Clone`]: clone the repository on each worker with the repository's account,
//!    link it there and share it as a folder, as a new repository on a worker is (see
//!    [`crate::repo_new::create_for_worker`]): full access for the owner and pull request steps.
//! 2. [`Stage::Checks`]: a model task that follows the `build-run-discovery` skill finds how to
//!    build, test and lint it, starting from the checks its build files propose (see
//!    [`crate::check_detect`]); the checks the owner keeps are saved on each worker's folder.
//! 3. [`Stage::Skill`]: Learn this repository drafts its skill (see [`crate::repo_skill`]),
//!    saved for the folder once the owner OKs it, as they edited it.
//! 4. [`Stage::Ci`]: its CI: the GitHub Actions workflows it has, or Add CI's pull request
//!    (see [`crate::add_ci`]) when it has none. On Azure Repos, its Azure Pipelines: the
//!    pipeline YAML files in it and the pipelines az lists for it (see
//!    [`crate::azure_repos::pipelines`]), and its base branch's policies (see
//!    [`crate::azure_repos::branch_policies`]). When the branch has no build validation, it
//!    offers a [`Starter`] pipeline that runs the folder's checks, and that pipeline as the
//!    branch's blocking build validation, and asks to add them only when the repository's
//!    account may (see [`crate::azure_repos::add_starter_pipeline`]); the owner's OK adds them
//!    only as the stage showed them (see [`Answer::starter`]). What it found is kept for the
//!    fit report (see [`crate::repo_fit`]).
//! 5. [`Stage::Plan`]: a first plan, the `discover` playbook on the first worker's folder,
//!    saved as one of the owner's playbooks.
//!
//! A squad's members (or the workers the owner names) that are the owner's own peers on other
//! machines get it too (#2191): their own agents clone it with the same account signed in
//! there and save the checks and the skill (see [`member`]). One that can't is named with
//! why and what to run there, and the others go on. When only such peers work on it, the
//! stages after the clone read the owner's own copy of it ([`Connector::reading_copy`]).
//!
//! A work repository (#2311, see [`crate::work_guard`]) is cloned only on company-managed
//! machines: the clone stage leaves the others out, a digital worker by this machine and a peer
//! by what its hello last told, naming each one and why.
//!
//! [`recognize`] reads the URL's host: GitHub (github.com or a GitHub Enterprise Server), whose
//! repositories connect to a gh auth account or a GitHub token, or Azure DevOps (dev.azure.com
//! or an organization's visualstudio.com), whose repositories connect to an az login account
//! or an Azure DevOps token and are reached with the Azure CLI ([`cli_for`]). It refuses other
//! hosts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::boundary::{guard, wrap, wrap_limited};
use crate::check_detect::Proposal;
use crate::factory::draft::{DraftModel, Reading, ask_until};
use crate::gh_auth::GhAccount;
use crate::github::{GithubCredentials, Repo, RepoStore, WORKFLOWS_DIR};
use crate::llm::{Executor, Provider};
use crate::plan::{ANY_SQUAD, SquadStore};
use crate::profile::{Profile, validate_name};
use crate::repo_access::RepoPermission;
use crate::repo_account::{
    AzureRepo, Checked, Cli, CredentialStore, Reach, RepoAccount, RepoAccounts, RepoHost, RepoRef,
};
use crate::repo_skill::{Draft, FolderSkill};
use crate::{Access, EndpointId};

pub mod member;

use member::{CloneAsk, MemberAnswer, MemberAsk, Members};

/// The skill the checks stage's model task follows.
pub const DISCOVERY_SKILL: &str = "build-run-discovery";

/// Where in the owner's profile [`Connector::reading_copy`] keeps its copies.
const READING_DIR: &str = "repo-connect";
/// The name of the profile, in [`READING_DIR`], whose folders are the owner's reading copies.
const READING_PROFILE: &str = "reading";

/// The playbook the first plan comes from.
const FIRST_PLAN: &str = "discover";

/// The most of the discovery task's findings kept, in characters.
const MAX_FINDINGS: usize = 8000;
/// The most of a workflow file read to see what it runs on, in bytes.
const MAX_WORKFLOW_BYTES: u64 = 256 * 1024;

/// A stage of Connect a repository, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Clone,
    Checks,
    Skill,
    Ci,
    Plan,
}

/// The stages, in the order the flow takes them.
pub const STAGES: [Stage; 5] = [
    Stage::Clone,
    Stage::Checks,
    Stage::Skill,
    Stage::Ci,
    Stage::Plan,
];

impl Stage {
    pub fn id(self) -> &'static str {
        match self {
            Self::Clone => "clone",
            Self::Checks => "checks",
            Self::Skill => "skill",
            Self::Ci => "ci",
            Self::Plan => "plan",
        }
    }

    /// What the stage does, as the terminal and the web UI title it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Clone => "Clone it on each worker",
            Self::Checks => "Find how to build, test and lint it",
            Self::Skill => "Draft its skill",
            Self::Ci => "Find its CI",
            Self::Plan => "A first plan",
        }
    }

    pub fn parse(input: &str) -> Result<Self> {
        STAGES
            .into_iter()
            .find(|s| s.id() == input.trim())
            .ok_or_else(|| {
                anyhow!(
                    "there is no stage '{input}': the stages are {}",
                    STAGES.map(Stage::id).join(", ")
                )
            })
    }
}

/// The repository at `url`, once its host is recognized: GitHub's (github.com or a GitHub
/// Enterprise Server: `https://host/owner/repo`, `git@host:owner/repo.git`, `host/owner/repo`
/// or `owner/repo` on github.com), or Azure DevOps' (`https://dev.azure.com/<org>/<project>/
/// _git/<repo>`, an organization's visualstudio.com, their ssh forms or a page of the
/// repository; see [`AzureRepo::parse_remote`]). Other hosts are refused.
pub fn recognize(url: &str) -> Result<RepoRef> {
    let input = url.trim();
    if input.is_empty() {
        bail!(
            "give the repository's URL, such as https://github.com/owner/repo or \
             https://dev.azure.com/organization/project/_git/repo"
        );
    }
    let Some((host, path)) = split_url(input) else {
        return RepoRef::parse(input);
    };
    if RepoHost::of_host(&host) == RepoHost::AzureRepos {
        // `dev.azure.com/...` without a scheme is an https URL.
        let url = if input.contains("://") || input.contains('@') {
            input.to_owned()
        } else {
            format!("https://{input}")
        };
        return AzureRepo::parse_remote(&url).map(|azure| azure.repo_ref());
    }
    if matches!(
        host.as_str(),
        "gitlab.com" | "bitbucket.org" | "codeberg.org"
    ) {
        bail!(
            "{input} is on {host}: Connect a repository takes GitHub repositories (github.com \
             or a GitHub Enterprise Server) and Azure DevOps repositories"
        );
    }
    // A page of the repository (`/tree/main`, `/pulls`) names it by its first two parts.
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).take(2).collect();
    RepoRef::parse(&format!("{host}/{}", parts.join("/")))
        .with_context(|| format!("{input} isn't a GitHub repository's URL"))
}

/// The host, in lower case, and the path of `input`, if it names a host: a URL with a scheme
/// (and maybe a user and port), an scp-like `user@host:path`, or `host/path` with a dot in the
/// host. `None` for `owner/repo`.
fn split_url(input: &str) -> Option<(String, String)> {
    let (host, path) = if let Some((_, rest)) = input.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit('@').next().unwrap_or(authority);
        (host.split(':').next().unwrap_or(host), path)
    } else if let Some((user_host, path)) = input.split_once(':')
        && let Some((_, host)) = user_host.split_once('@')
        && !host.contains('/')
    {
        (host, path)
    } else {
        let (first, path) = input.split_once('/')?;
        if !first.contains('.') {
            return None;
        }
        (first, path)
    };
    Some((host.to_ascii_lowercase(), path.to_owned()))
}

/// The command line tool that reaches the host of the repository at `url`: the GitHub CLI for
/// GitHub, the Azure CLI for Azure DevOps.
pub fn cli_for(url: &str) -> Result<Cli> {
    Ok(Cli::for_host(recognize(url)?.host_kind()))
}

/// A repository to connect, as the owner asks for it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    /// The repository's URL (see [`recognize`]).
    pub url: String,
    /// The owner's digital workers, or own peers, that work on it.
    #[serde(default)]
    pub workers: Vec<String>,
    /// A squad whose members that are the owner's digital workers or own peers work on it.
    #[serde(default)]
    pub squad: Option<String>,
    /// The folder it is linked as on each worker (default: the repository's name).
    #[serde(default)]
    pub folder: Option<String>,
}

/// The model that runs the checks stage's task and drafts the skill: `executor` running
/// `provider`, at the owner's default model and effort for it.
pub struct Model<'a> {
    pub executor: &'a dyn Executor,
    pub provider: Provider,
}

/// What a stage found: what it says, and what the owner OKs, if it has something to change.
#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub stage: Stage,
    pub repo: RepoRef,
    /// What it found, a line each.
    pub lines: Vec<String>,
    /// The question the owner answers with their OK; `None`: there is nothing to change.
    pub ask: Option<String>,
    /// What the stage found in detail.
    pub detail: Detail,
}

/// What each stage found in detail.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Detail {
    Clone {
        account: String,
        permission: RepoPermission,
        private: bool,
        /// Each worker, and the folder it has the repository in (or will).
        workers: Vec<OnWorker>,
        /// Members it can't be cloned on, and why.
        skipped: Vec<String>,
    },
    Checks {
        workers: Vec<OnWorker>,
        /// The checks the folder has.
        existing: BTreeMap<String, String>,
        /// The checks proposed, each with where it came from.
        proposals: Vec<Proposal>,
        /// The files the task read.
        read: Vec<String>,
        /// What the task found, in Markdown (secrets redacted).
        findings: Option<String>,
        /// The git hook setups the repository has at its clone's HEAD: none when `setups` is
        /// empty and there is no `error`.
        hooks: crate::hook_setup::Report,
    },
    Skill {
        workers: Vec<OnWorker>,
        draft: Box<Draft>,
    },
    Ci {
        /// The GitHub Actions workflows it has.
        workflows: Vec<Workflow>,
        /// On Azure Repos, the Azure Pipelines pipelines az lists for it.
        pipelines: Vec<crate::azure_repos::Pipeline>,
        /// The Azure Pipelines YAML files it has.
        yaml: Vec<String>,
        /// Pipelines of other CI systems it has: on GitHub, its Azure Pipelines YAML files.
        other: Vec<String>,
        /// Add CI's offer, when it has no workflow.
        add_ci: Option<Box<crate::add_ci::Offer>>,
        /// On Azure Repos whose base branch has no build validation, the starter pipeline it
        /// can add, with whether the repository's account may.
        #[serde(skip_serializing_if = "Option::is_none")]
        starter: Option<Box<Starter>>,
    },
    Plan {
        /// The playbook it is saved as.
        playbook: String,
        description: String,
        /// The plan; `None`: none is offered (see the lines).
        text: Option<String>,
    },
}

/// A worker that works on the repository, and its folder there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnWorker {
    pub worker: String,
    pub folder: String,
    /// The repository is linked there already.
    pub linked: bool,
    /// It is one of the owner's own peers on another machine, not a digital worker.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub peer: bool,
}

/// A GitHub Actions workflow of the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    pub file: String,
    /// It runs on pull requests.
    pub pull_requests: bool,
}

/// The starter pipeline the CI stage can add to a repository on Azure Repos whose base branch
/// has no build validation (#1894): its YAML, the pipeline that runs it, and that pipeline as
/// the branch's blocking build validation (see [`crate::azure_repos::add_starter_pipeline`]).
/// The owner is asked first, and only when the repository's account may add them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Starter {
    #[serde(flatten)]
    pub pipeline: crate::azure_repos::StarterPipeline,
    /// The Microsoft-hosted agent image its jobs run on.
    pub vm_image: String,
    /// The checks it runs, a job each: name and command.
    pub checks: BTreeMap<String, String>,
    /// Whether the repository's account may add them.
    pub may: bool,
    /// Why it may not, when it may not.
    pub why_not: Option<String>,
}

/// The name of the starter pipeline, and of its build validation.
const STARTER_NAME: &str = "Proofkin checks";

/// What the owner's OK goes with: the checks they kept or edited for the checks stage, the
/// skill or plan as they edited it, or the CI stage's [`Starter`] pipeline as they read it (see
/// [`Answer::starter`]).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub checks: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub text: Option<String>,
    /// The CI stage showed the starter pipeline's YAML on the branch already.
    #[serde(default)]
    pub committed: Option<bool>,
}

impl Answer {
    /// The OK of the [`Starter`] pipeline as the CI stage showed it: its YAML (`text`) and
    /// whether it was on the branch already. Its commit goes straight to the branch, with no
    /// pull request to catch a difference, so it is refused when the stage finds them changed.
    pub fn starter(starter: &Starter) -> Self {
        Self {
            text: Some(starter.pipeline.yaml.clone()),
            committed: Some(starter.pipeline.committed),
            ..Self::default()
        }
    }
}

/// What a stage changed after the owner's OK.
#[derive(Debug, Clone, Serialize)]
pub struct Done {
    pub stage: Stage,
    pub lines: Vec<String>,
    /// A pull request it opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A kind of account the flow offers for a repository's host, and what the owner gives for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountChoice {
    /// Its `kind` in [`RepoAccount`] (`gh-auth`).
    pub kind: &'static str,
    pub label: String,
    pub hint: String,
    pub fields: Vec<AccountField>,
}

/// What the owner gives for an [`AccountChoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountField {
    /// Its name in the account (`user`); a secret's goes beside the account (`token`).
    pub name: &'static str,
    pub label: String,
    /// A secret: kept in the OS credential store, never in the profile's files.
    pub secret: bool,
    /// The values to pick from (the GitHub CLI's accounts on the host, or the Azure CLI's
    /// signed-in user); empty: it is typed.
    pub options: Vec<String>,
}

/// The account a repository uses already, and how the owner knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeptAccount {
    pub account: RepoAccount,
    pub label: String,
}

/// A stage as the flow lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StageTitle {
    pub id: &'static str,
    pub title: &'static str,
}

/// What the flow offers for a repository's URL: the accounts its host takes, the one it uses
/// already, and the stages it goes through.
#[derive(Debug, Clone, Serialize)]
pub struct AccountChoices {
    pub repo: RepoRef,
    /// The host's service, as the owner knows it: `GitHub` or `Azure DevOps`.
    pub service: &'static str,
    pub kept: Option<KeptAccount>,
    pub choices: Vec<AccountChoice>,
    pub stages: Vec<StageTitle>,
}

/// The accounts the flow offers for the repository at `url`, by its host, with the one the
/// profile at `profile_dir` keeps for it. `gh` is the GitHub CLI's accounts on this machine:
/// those on a GitHub repository's host are offered. `az` is the user the Azure CLI signed in on
/// this machine (see [`crate::repo_account::az_signed_in`]), offered for an Azure DevOps
/// repository. Changes nothing.
pub fn account_choices(
    profile_dir: &Path,
    url: &str,
    gh: &[GhAccount],
    az: Option<&str>,
) -> Result<AccountChoices> {
    let repo = recognize(url)?;
    let kept = RepoAccounts::load(profile_dir)?
        .get(&repo)
        .cloned()
        .map(|account| KeptAccount {
            label: describe(&account, &repo),
            account,
        });
    let (service, choices) = match repo.host_kind() {
        RepoHost::Github => ("GitHub", github_choices(&repo, gh)),
        RepoHost::AzureRepos => ("Azure DevOps", azure_choices(&repo, az)),
    };
    Ok(AccountChoices {
        repo,
        service,
        kept,
        choices,
        stages: STAGES
            .map(|s| StageTitle {
                id: s.id(),
                title: s.title(),
            })
            .to_vec(),
    })
}

/// A GitHub repository's accounts: one the GitHub CLI signed in on its host, or a token.
fn github_choices(repo: &RepoRef, gh: &[GhAccount]) -> Vec<AccountChoice> {
    let host = &repo.host;
    let logins: Vec<String> = gh
        .iter()
        .filter(|a| a.host.eq_ignore_ascii_case(host))
        .map(|a| a.login.clone())
        .collect();
    let gh_hint = if logins.is_empty() {
        format!(
            "The GitHub CLI has no account signed in on {host}: sign one in with gh auth login \
             --hostname {host}, or use a token"
        )
    } else {
        "gh keeps its token: Proofkin asks gh for it each time it uses it".to_owned()
    };
    vec![
        AccountChoice {
            kind: "gh-auth",
            label: "An account the GitHub CLI signed in".to_owned(),
            hint: gh_hint,
            fields: vec![AccountField {
                name: "user",
                label: "GitHub login".to_owned(),
                secret: false,
                options: logins,
            }],
        },
        AccountChoice {
            kind: "github-token",
            label: "A GitHub token".to_owned(),
            hint: format!(
                "A token that can read {repo}, and write to it for pull requests. It is kept in \
                 the OS credential store, never in the profile's files"
            ),
            fields: vec![AccountField {
                name: "token",
                label: "Token".to_owned(),
                secret: true,
                options: Vec::new(),
            }],
        },
    ]
}

/// An Azure DevOps repository's accounts: the one the Azure CLI signed in (`az`), or a
/// personal access token.
fn azure_choices(repo: &RepoRef, az: Option<&str>) -> Vec<AccountChoice> {
    let az_hint = match az {
        Some(_) => "az keeps its sign-in: Proofkin asks az for an Azure DevOps token each time \
                    it uses it. The Azure CLI needs its azure-devops extension"
            .to_owned(),
        None => "The Azure CLI isn't signed in on this computer: sign in with az login (and add \
                 its extension with az extension add --name azure-devops), or use a token"
            .to_owned(),
    };
    vec![
        AccountChoice {
            kind: "az-login",
            label: "The account the Azure CLI signed in".to_owned(),
            hint: az_hint,
            fields: vec![AccountField {
                name: "user",
                label: "Azure DevOps user name".to_owned(),
                secret: false,
                options: az.map(str::to_owned).into_iter().collect(),
            }],
        },
        AccountChoice {
            kind: "azure-token",
            label: "An Azure DevOps token".to_owned(),
            hint: format!(
                "A personal access token that can read and write {repo}'s code (Code: read & \
                 write), for its clones and pull requests. It is kept in the OS credential store, \
                 never in the profile's files"
            ),
            fields: vec![AccountField {
                name: "token",
                label: "Token".to_owned(),
                secret: true,
                options: Vec::new(),
            }],
        },
    ]
}

/// Connects repositories for `owner` (whose agent's id is `owner_id`), with the accounts kept
/// in `store` and checked with `cli`.
pub struct Connector<'a> {
    owner: &'a Profile,
    owner_id: EndpointId,
    store: &'a dyn CredentialStore,
    cli: &'a Cli,
    /// What each worker clones instead of the repository's URL (tests clone a local one).
    clone_from: Option<String>,
    /// Asks the owner's own peers; `None`: each is named, and left out.
    members: Option<&'a dyn Members>,
}

/// Who works on a repository, as a request names them.
struct Team {
    workers: Vec<Profile>,
    /// The owner's own peers on other machines, by name.
    peers: Vec<String>,
    /// Squad members it isn't cloned on, and why.
    skipped: Vec<String>,
}

/// Who has a repository, for the stages after the clone.
struct Linked {
    /// Each digital worker and its clone; or, when only the owner's own peers work on it, the
    /// owner's reading copy alone (see [`Connector::reading_copy`]).
    clones: Vec<(Profile, Repo)>,
    /// The clone is the owner's reading copy, not a worker's.
    reading: bool,
    /// The owner's own peers that have it, each with its folder there.
    peers: Vec<(String, String)>,
    /// Why each other member doesn't, a line each: also, for a work repository, why the members
    /// whose machines aren't company-managed are left out (see [`Connector::managed_only`]).
    notes: Vec<String>,
}

impl Linked {
    /// The clone the stages read.
    fn first(&self) -> (&Profile, &Repo) {
        let (profile, clone) = &self.clones[0];
        (profile, clone)
    }

    /// The worker the first clone's work goes to, and its folder there: its digital worker,
    /// or the first peer.
    fn first_on(&self) -> (&str, &str) {
        match self.peers.first() {
            Some((peer, folder)) if self.reading => (peer, folder),
            _ => (&self.clones[0].0.name, &self.clones[0].1.name),
        }
    }

    /// The digital workers' clones: none for a reading copy.
    fn workers(&self) -> &[(Profile, Repo)] {
        if self.reading { &[] } else { &self.clones }
    }

    fn on(&self) -> Vec<OnWorker> {
        let mut on = on_workers(self.workers());
        on.extend(self.peers.iter().map(|(peer, folder)| OnWorker {
            worker: peer.clone(),
            folder: folder.clone(),
            linked: true,
            peer: true,
        }));
        on
    }
}

impl<'a> Connector<'a> {
    pub fn new(
        owner: &'a Profile,
        owner_id: EndpointId,
        store: &'a dyn CredentialStore,
        cli: &'a Cli,
    ) -> Self {
        Self {
            owner,
            owner_id,
            store,
            cli,
            clone_from: None,
            members: None,
        }
    }

    /// Reaches the owner's own peers through `members` (see [`member`]).
    pub fn with_members(mut self, members: &'a dyn Members) -> Self {
        self.members = Some(members);
        self
    }

    /// Connects the repository at `url` to `account` (with `token` for a token account), once
    /// it reaches the repository (see [`crate::repo_account::connect`]).
    pub async fn connect_account(
        &self,
        url: &str,
        account: RepoAccount,
        token: Option<&str>,
    ) -> Result<(RepoRef, Reach)> {
        let repo = recognize(url)?;
        let reach = crate::repo_account::connect(
            &self.owner.dir,
            &repo,
            account,
            token,
            self.store,
            self.cli,
        )
        .await?;
        Ok((repo, reach))
    }

    /// What stage `stage` finds for `request`, changing nothing (a draft skill is kept apart,
    /// as Learn this repository keeps one, and is never used). `by` asked for it, and
    /// `progress` hears the model's tries.
    pub async fn find(
        &self,
        stage: Stage,
        request: &Request,
        model: Option<&Model<'_>>,
        by: &str,
        progress: &(dyn Fn(String) + Send + Sync),
    ) -> Result<Found> {
        let repo = recognize(&request.url)?;
        match stage {
            Stage::Clone => self.find_clone(repo, request).await,
            Stage::Checks => self.find_checks(repo, request, model, progress).await,
            Stage::Skill => {
                let model = model.context(
                    "drafting the skill needs a model: sign the profile in to a provider",
                )?;
                self.find_skill(repo, request, model, by, progress).await
            }
            Stage::Ci => self.find_ci(repo, request).await,
            Stage::Plan => self.find_plan(repo, request).await,
        }
    }

    /// Makes stage `stage`'s change for `request`, which the owner OKed with `answer`. Each
    /// stage checks again what it found first.
    pub async fn apply(&self, stage: Stage, request: &Request, answer: &Answer) -> Result<Done> {
        let repo = recognize(&request.url)?;
        let (lines, url) = match stage {
            Stage::Clone => (self.apply_clone(repo, request).await?, None),
            Stage::Checks => {
                let checks = answer.checks.clone().context("say which checks to save")?;
                (self.apply_checks(&repo, request, checks).await?, None)
            }
            Stage::Skill => (
                self.apply_skill(&repo, request, answer.text.as_deref())
                    .await?,
                None,
            ),
            Stage::Ci => {
                let (line, url) = self.apply_ci(repo, request, answer).await?;
                (vec![line], Some(url))
            }
            Stage::Plan => (
                vec![
                    self.apply_plan(repo, request, answer.text.as_deref())
                        .await?,
                ],
                None,
            ),
        };
        Ok(Done { stage, lines, url })
    }

    async fn account(&self, repo: &RepoRef) -> Result<Checked> {
        crate::repo_account::account_for(&self.owner.dir, repo, self.store, self.cli).await
    }

    /// Who `request` names, by name and through its squad: the owner's digital workers and own
    /// peers, and the squad's other members, with why they aren't cloned on.
    fn team(&self, request: &Request) -> Result<Team> {
        let mut names: Vec<String> = request
            .workers
            .iter()
            .map(|w| w.trim().to_owned())
            .filter(|w| !w.is_empty())
            .collect();
        let trust = self.owner.trust()?;
        let own = crate::trust::Own::of(self.owner);
        let own_peer = |name: &str| {
            trust
                .get_by_name(name)
                .is_some_and(|peer| trust.owns(&own, &peer.id))
        };
        let mut skipped = Vec::new();
        if let Some(squad) = request.squad.as_deref().map(str::trim)
            && !squad.is_empty()
        {
            let squads = SquadStore::load(&self.owner.squads_path())?;
            let members = match squads.get(squad) {
                Some(found) => found.members.clone(),
                None if squad == ANY_SQUAD => trust.peers.iter().map(|p| p.name.clone()).collect(),
                None => bail!("there is no squad '{squad}' (see proofkin squad list)"),
            };
            for member in members {
                if crate::workers::worker_of(self.owner, &member).is_ok() || own_peer(&member) {
                    names.push(member);
                } else {
                    skipped.push(format!(
                        "{member} (squad {squad}) isn't a digital worker or one of your own \
                         peers, so it isn't cloned there: link it on its agent"
                    ));
                }
            }
        }
        let (mut workers, mut peers): (Vec<Profile>, Vec<String>) = (Vec::new(), Vec::new());
        for name in names {
            if workers.iter().any(|w| w.name == name) || peers.contains(&name) {
                continue;
            }
            match crate::workers::worker_of(self.owner, &name) {
                Ok(worker) => workers.push(worker),
                Err(_) if own_peer(&name) => peers.push(name),
                Err(_) => bail!(
                    "'{name}' isn't a digital worker or one of your own peers: name your \
                     workers, or link the repository on its agent"
                ),
            }
        }
        if workers.is_empty() && peers.is_empty() {
            bail!(
                "name the digital workers or your own peers that work on it, or a squad with \
                 them"
            );
        }
        Ok(Team {
            workers,
            peers,
            skipped,
        })
    }

    /// The digital workers and own peers of `workers` and `peers` whose machines are
    /// company-managed, which alone get `repo`, a work repository as `reason` says (#2311). Each
    /// other one is named in `skipped`, after a line saying why `repo` is one, with why it is
    /// left out and what to run when its machine is managed after all: a digital worker by this
    /// machine (see [`crate::device::management_of`]), a peer by what its hello last told.
    fn managed_only(
        &self,
        repo: &RepoRef,
        reason: &crate::work_guard::WorkReason,
        workers: Vec<Profile>,
        peers: Vec<String>,
        skipped: &mut Vec<String>,
    ) -> Result<(Vec<Profile>, Vec<String>)> {
        use crate::device::Management;
        use crate::work_guard::{WORK_REPOS_STAY, not_managed};
        // `fix`: what to do when its machine isn't known to be managed, but is.
        let left_out = |name: &str, management: Management, fix: &str| {
            let machine = not_managed(management)?;
            let fix = match management {
                Management::Unknown => format!("; if it is company-managed, {fix}"),
                _ => String::new(),
            };
            Some(format!(
                "{name}: {machine}, so it isn't cloned there: {WORK_REPOS_STAY}{fix}"
            ))
        };
        let mut lines = Vec::new();
        let here = format!(
            "run `proofkin agent device managed --profile {}`, then Connect again",
            self.owner.name
        );
        let mut managed_workers = Vec::new();
        for worker in workers {
            let management = crate::device::management_of(&worker)?;
            match left_out(&worker.name, management, &here) {
                Some(line) => lines.push(line),
                None => managed_workers.push(worker),
            }
        }
        let trust = self.owner.trust()?;
        let there = "run `proofkin agent device managed` there and start its agent again \
                     (upgrading an older release), then Connect again";
        let mut managed_peers = Vec::new();
        for peer in peers {
            match left_out(&peer, trust.management_of(&peer), there) {
                Some(line) => lines.push(line),
                None => managed_peers.push(peer),
            }
        }
        if !lines.is_empty() {
            skipped.push(format!(
                "{repo} is a work repository ({reason}): only managed machines get it"
            ));
            skipped.extend(lines);
        }
        Ok((managed_workers, managed_peers))
    }

    /// Asks the owner's own peer `peer` (see [`member`]): its answer, or why it can't or didn't.
    async fn ask_member(&self, peer: &str, ask: MemberAsk) -> Result<MemberAnswer> {
        let members = self.members.ok_or_else(|| {
            anyhow!(
                "Proofkin can't ask your peers from here: connect it from the web UI, or start \
                 your agent with its web UI first"
            )
        })?;
        members.ask(peer, ask).await?.plain().into_result()
    }

    /// What a peer is asked to clone `repo` as `folder` with, the account `checked`: the same
    /// gh auth or az login account (with az's tenant here), as no token is sent to a peer. Why
    /// not, for a token account.
    async fn clone_ask(&self, repo: &RepoRef, folder: &str, checked: &Checked) -> Result<CloneAsk> {
        let tenant = match &checked.account {
            RepoAccount::GhAuth { .. } => None,
            RepoAccount::AzLogin { .. } => crate::repo_account::az_account(self.cli)
                .await
                .ok()
                .flatten()
                .and_then(|(_, tenant)| tenant),
            RepoAccount::GithubToken | RepoAccount::AzureToken => {
                let login = match repo.host_kind() {
                    RepoHost::Github => "gh auth",
                    RepoHost::AzureRepos => "az login",
                };
                bail!(
                    "{repo} uses {}, which Proofkin doesn't send to other machines: connect it \
                     with {login} to clone it on your peers",
                    describe(&checked.account, repo)
                )
            }
        };
        Ok(CloneAsk {
            repo: repo.clone(),
            folder: folder.to_owned(),
            account: checked.account.clone(),
            tenant,
            // Its account may be one only the owner marks as a work account (#2311).
            work: crate::work_guard::WorkAccounts::of(self.owner)?
                .reason_of(repo)
                .is_some(),
        })
    }

    /// The folder `request` links `repo` as: the one it names, or the repository's name.
    fn folder(&self, request: &Request, repo: &RepoRef) -> Result<String> {
        match request.folder.as_deref().map(str::trim) {
            Some(folder) if !folder.is_empty() => {
                validate_name(folder).map_err(|_| {
                    anyhow!(
                        "a folder name may only use letters, digits, '-', '_' and '.' (at most \
                         64)"
                    )
                })?;
                Ok(folder.to_owned())
            }
            _ => crate::github::default_name(&repo.slug),
        }
    }

    /// Who of `request` has `repo`: each digital worker's clone (an error if one hasn't cloned
    /// it), and each of the owner's own peers that has it, with why each other one doesn't. As
    /// the clone stage does, a work repository leaves out each member whose machine isn't
    /// company-managed, naming it and why, and is refused when that leaves none (#2311). When
    /// only peers work on it, the stages read the owner's reading copy.
    async fn linked(&self, repo: &RepoRef, request: &Request) -> Result<Linked> {
        let Team { workers, peers, .. } = self.team(request)?;
        let mut notes = Vec::new();
        let (workers, peers) =
            match crate::work_guard::WorkAccounts::of(self.owner)?.reason_of(repo) {
                Some(reason) => {
                    let (workers, peers) =
                        self.managed_only(repo, &reason, workers, peers, &mut notes)?;
                    if workers.is_empty() && peers.is_empty() {
                        bail!("{}", notes.join("; "));
                    }
                    (workers, peers)
                }
                None => (workers, peers),
            };
        let mut clones = workers
            .into_iter()
            .map(|worker| {
                let clone = linked_on(&worker, repo)?.with_context(|| {
                    format!(
                        "{} hasn't cloned {repo} yet: OK the clone stage first",
                        worker.name
                    )
                })?;
                Ok((worker, clone))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut has = Vec::new();
        for peer in peers {
            let asked = self
                .ask_member(&peer, MemberAsk::Has { repo: repo.clone() })
                .await;
            match asked {
                Ok(MemberAnswer {
                    linked: true,
                    folder: Some(folder),
                    ..
                }) => has.push((peer, folder)),
                Ok(_) => notes.push(format!(
                    "{peer}: hasn't cloned {repo} yet: OK the clone stage first"
                )),
                Err(why) => notes.push(format!("{peer}: {why:#}")),
            }
        }
        let reading = clones.is_empty();
        if reading {
            if has.is_empty() {
                let why = if notes.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", notes.join("; "))
                };
                bail!("none of your workers has cloned {repo} yet: OK the clone stage first{why}");
            }
            clones.push(self.reading_copy(repo, request).await?);
        }
        Ok(Linked {
            clones,
            reading,
            peers: has,
            notes,
        })
    }

    /// The owner's own copy of `repo`, which the stages after the clone read when only the
    /// owner's own peers work on it, as their clones are on other machines: cloned the first
    /// time with the repository's account into the owner's profile, and shared with no one. A
    /// work repository's is read only on a company-managed machine, as every clone of it is
    /// (#2311): elsewhere it is refused, saying why, and nothing is cloned.
    async fn reading_copy(&self, repo: &RepoRef, request: &Request) -> Result<(Profile, Repo)> {
        crate::work_guard::check_clone(self.owner, repo, false).with_context(|| {
            format!(
                "the stages after the clone read {repo} from a copy on this machine, as only \
                 your peers have it"
            )
        })?;
        let reading = Profile::open_in(&self.owner.dir.join(READING_DIR), READING_PROFILE)?;
        if let Some(clone) = linked_on(&reading, repo)? {
            return Ok((reading, clone));
        }
        let folder = self.folder(request, repo)?;
        let checked = self.account(repo).await?;
        let creds = credentials(&checked, repo);
        let url = match &self.clone_from {
            Some(url) => url.clone(),
            None => clone_url(repo, &creds)?,
        };
        let (clone, _) = crate::github::link_url_unchecked(
            &reading,
            &creds,
            &url,
            &repo.host,
            &repo.slug,
            Some(&folder),
            Access::ReadOnly,
            BTreeMap::new(),
        )
        .await
        .with_context(|| format!("cloning {repo} for the stages to read"))?;
        Ok((reading, clone))
    }

    async fn find_clone(&self, repo: RepoRef, request: &Request) -> Result<Found> {
        let checked = self.account(&repo).await?;
        let account = describe(&checked.account, &repo);
        let Team {
            workers,
            peers,
            mut skipped,
        } = self.team(request)?;
        // A work repository goes only to managed machines (#2311): the others are left out,
        // each named with why.
        let (workers, peers) =
            match crate::work_guard::WorkAccounts::of(self.owner)?.reason_of(&repo) {
                Some(reason) => {
                    let (workers, peers) =
                        self.managed_only(&repo, &reason, workers, peers, &mut skipped)?;
                    if workers.is_empty() && peers.is_empty() {
                        bail!("{}", skipped.join("; "));
                    }
                    (workers, peers)
                }
                None => (workers, peers),
            };
        let folder = self.folder(request, &repo)?;
        let mut on = Vec::new();
        // The peers that have a clone of it they don't share with the owner yet.
        let mut unshared = Vec::new();
        for worker in &workers {
            if let Some(clone) = linked_on(worker, &repo)? {
                on.push(OnWorker {
                    worker: worker.name.clone(),
                    folder: clone.name,
                    linked: true,
                    peer: false,
                });
                continue;
            }
            let taken = RepoStore::load(&worker.repos_path())?
                .repos
                .iter()
                .any(|r| r.name == folder)
                || worker.shares()?.get(&folder).is_some();
            if taken {
                bail!(
                    "{} already has a folder '{folder}': pick another folder name",
                    worker.name
                );
            }
            on.push(OnWorker {
                worker: worker.name.clone(),
                folder: folder.clone(),
                linked: false,
                peer: false,
            });
        }
        if !peers.is_empty() {
            let ask = self.clone_ask(&repo, &folder, &checked).await;
            for peer in peers {
                let answer = match &ask {
                    Ok(ask) => self.ask_member(&peer, MemberAsk::Check(ask.clone())).await,
                    Err(why) => Err(anyhow!("{why:#}")),
                };
                match answer {
                    Ok(answer) => {
                        if !answer.linked && !answer.branch.is_empty() {
                            unshared.push(peer.clone());
                        }
                        on.push(OnWorker {
                            folder: answer.folder.unwrap_or_else(|| folder.clone()),
                            worker: peer,
                            linked: answer.linked,
                            peer: true,
                        })
                    }
                    Err(why) => skipped.push(format!("{peer}: {why:#}")),
                }
            }
        }
        let can = match checked.reach.permission {
            RepoPermission::Write => "read and write",
            _ => "only read",
        };
        let visibility = if checked.reach.private {
            "private"
        } else {
            "public"
        };
        let mut lines = vec![format!(
            "{repo} ({visibility}): {account} reaches it and can {can} it"
        )];
        for w in &on {
            lines.push(if w.linked {
                format!("{}: has it already, as folder {}", w.worker, w.folder)
            } else if unshared.contains(&w.worker) {
                format!(
                    "{}: has it already: share it as folder {}, with full access for you and pull \
                     request steps",
                    w.worker, w.folder
                )
            } else if w.peer {
                format!(
                    "{}: clone it there with its {account} and share it as folder {}, with full \
                     access for you and pull request steps",
                    w.worker, w.folder
                )
            } else {
                format!(
                    "{}: clone it and share it as folder {}, with full access for you and pull \
                     request steps",
                    w.worker, w.folder
                )
            });
        }
        lines.extend(skipped.iter().cloned());
        let new: Vec<&str> = on
            .iter()
            .filter(|w| !w.linked)
            .map(|w| w.worker.as_str())
            .collect();
        let ask = (!new.is_empty()).then(|| {
            format!(
                "Clone {repo} on {} and share it there as folder {folder}?",
                new.join(", ")
            )
        });
        Ok(Found {
            stage: Stage::Clone,
            repo,
            lines,
            ask,
            detail: Detail::Clone {
                account,
                permission: checked.reach.permission,
                private: checked.reach.private,
                workers: on,
                skipped,
            },
        })
    }

    /// Clones the repository on each worker of `request` that hasn't it: a digital worker here,
    /// and each of the owner's own peers through its own agent. A peer that can't is named, and
    /// the others go on; an error only when none could.
    async fn apply_clone(&self, repo: RepoRef, request: &Request) -> Result<Vec<String>> {
        let found = self.find_clone(repo.clone(), request).await?;
        let Detail::Clone {
            workers, skipped, ..
        } = &found.detail
        else {
            unreachable!("the clone stage finds its workers");
        };
        let checked = self.account(&repo).await?;
        let creds = credentials(&checked, &repo);
        let url = match &self.clone_from {
            Some(url) => url.clone(),
            None => clone_url(&repo, &creds)?,
        };
        let mut lines = Vec::new();
        for on in workers.iter().filter(|w| !w.linked && !w.peer) {
            let worker = crate::workers::worker_of(self.owner, &on.worker)?;
            let (clone, _) = crate::github::link_url(
                &worker,
                &creds,
                &url,
                &repo.host,
                &repo.slug,
                Some(&on.folder),
                Access::Full,
                BTreeMap::new(),
            )
            .await
            .with_context(|| format!("cloning {repo} on {}", on.worker))?;
            crate::repo_new::hand_to_owner(&worker, &clone.name, self.owner_id)?;
            let restart = if crate::workers::must_restart(self.owner, &worker).await {
                format!(" Restart {} so it lets you use the folder.", on.worker)
            } else {
                String::new()
            };
            lines.push(format!(
                "{}: cloned {repo} ({}) and shared it as folder {}.{restart}",
                on.worker, clone.branch, clone.name
            ));
        }
        let mut failed = Vec::new();
        for on in workers.iter().filter(|w| !w.linked && w.peer) {
            let ask = self.clone_ask(&repo, &on.folder, &checked).await?;
            match self.ask_member(&on.worker, MemberAsk::Clone(ask)).await {
                Ok(answer) => {
                    let folder = answer.folder.as_deref().unwrap_or(&on.folder);
                    lines.push(if answer.linked {
                        format!(
                            "{}: shared its clone of {repo} as folder {folder}.",
                            on.worker
                        )
                    } else {
                        format!(
                            "{}: cloned {repo} ({}) and shared it as folder {folder}.",
                            on.worker, answer.branch
                        )
                    })
                }
                Err(why) => failed.push(format!("{}: didn't clone it: {why:#}", on.worker)),
            }
        }
        if lines.is_empty() && !failed.is_empty() {
            bail!("{}", failed.join("; "));
        }
        lines.extend(failed);
        lines.extend(skipped.iter().cloned());
        Ok(lines)
    }

    async fn find_checks(
        &self,
        repo: RepoRef,
        request: &Request,
        model: Option<&Model<'_>>,
        progress: &(dyn Fn(String) + Send + Sync),
    ) -> Result<Found> {
        let linked = self.linked(&repo, request).await?;
        let (first, clone) = linked.first();
        let existing = first
            .shares()?
            .get(&clone.name)
            .map(|s| s.checks.clone())
            .unwrap_or_default();
        let detected = crate::check_detect::detect(&clone.path);
        let mut lines = Vec::new();
        let mut proposals = detected.clone();
        let (mut read, mut findings) = (Vec::new(), None);
        match model {
            None => lines.push(format!(
                "The {DISCOVERY_SKILL} task didn't run, as there is no model to run it: the \
                 checks below come from its build files only"
            )),
            Some(model) => {
                match discover(
                    model,
                    self.owner,
                    &clone.path,
                    &clone.name,
                    &detected,
                    progress,
                )
                .await
                {
                    Ok(found) => {
                        lines.push(format!(
                            "The {DISCOVERY_SKILL} task read {} of its files, starting from \
                             the checks its build files propose",
                            found.read.len()
                        ));
                        proposals.extend(found.checks);
                        read = found.read;
                        findings = Some(found.findings).filter(|f| !f.is_empty());
                    }
                    Err(e) => lines.push(format!(
                        "The {DISCOVERY_SKILL} task failed ({e:#}): the checks below come from \
                         its build files only"
                    )),
                }
            }
        }
        let proposals = crate::check_detect::new_to(&existing, proposals);
        for p in &proposals {
            lines.push(format!("{}: {} (from {})", p.name, p.command, p.source));
        }
        if proposals.is_empty() {
            lines.push("No checks to add: none is proposed that the folder doesn't have".into());
        }
        // Its git hook setups, which worktrees don't run, and the hook tools this machine lacks.
        let (hooks, hook_lines) =
            crate::hook_setup::folder_report(&clone.path, &crate::hook_setup::Worker::here());
        lines.extend(hook_lines.iter().map(|line| line.text().to_owned()));
        lines.extend(linked.notes.iter().cloned());
        let on = linked.on();
        let ask = (!proposals.is_empty()).then(|| {
            format!(
                "Save the checks you keep on folder {} of {}?",
                clone.name,
                names(&on)
            )
        });
        Ok(Found {
            stage: Stage::Checks,
            repo,
            lines,
            ask,
            detail: Detail::Checks {
                workers: on,
                existing,
                proposals,
                read,
                findings,
                hooks,
            },
        })
    }

    /// Saves `checks` on each worker's folder: here on a digital worker's (and the owner's
    /// reading copy), through its own agent on each of the owner's own peers. A peer that can't
    /// is named, and the others go on.
    async fn apply_checks(
        &self,
        repo: &RepoRef,
        request: &Request,
        checks: BTreeMap<String, String>,
    ) -> Result<Vec<String>> {
        let checks = crate::shares::valid_checks(checks)?;
        if checks.is_empty() {
            bail!("keep at least one check, or leave this stage out");
        }
        let linked = self.linked(repo, request).await?;
        let mut lines = Vec::new();
        for (worker, clone) in &linked.clones {
            let (all, _, followed) = crate::workers::follow::update_shares(worker, |shares| {
                let mut all = shares
                    .get(&clone.name)
                    .map(|s| s.checks.clone())
                    .unwrap_or_default();
                all.extend(checks.clone());
                shares.set_checks(&clone.name, all.clone())?;
                Ok(all)
            })?;
            lines.extend(followed.told(worker));
            if linked.reading {
                continue;
            }
            lines.push(format!(
                "{}: folder {} has the checks {}",
                worker.name,
                clone.name,
                all.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        for (peer, _) in &linked.peers {
            let ask = MemberAsk::Checks {
                repo: repo.clone(),
                checks: checks.clone(),
            };
            match self.ask_member(peer, ask).await {
                Ok(answer) => {
                    lines.extend(answer.lines.iter().map(|line| format!("{peer}: {line}")))
                }
                Err(why) => lines.push(format!("{peer}: didn't save the checks: {why:#}")),
            }
        }
        lines.extend(linked.notes);
        Ok(lines)
    }

    async fn find_skill(
        &self,
        repo: RepoRef,
        request: &Request,
        model: &Model<'_>,
        by: &str,
        progress: &(dyn Fn(String) + Send + Sync),
    ) -> Result<Found> {
        let started = SystemTime::now();
        let linked = self.linked(&repo, request).await?;
        let (first, clone) = linked.first();
        let saved = first
            .shares()?
            .get(&clone.name)
            .and_then(|s| s.skill.clone());
        let pick = DraftModel::pick(&self.owner.models(), model.provider, None, None)?;
        let draft = crate::repo_skill::draft(
            model.executor,
            pick,
            &clone.path,
            &clone.name,
            saved.as_ref().map(|s| s.text.as_str()),
            None,
            progress,
        )
        .await?;
        for (worker, clone) in &linked.clones {
            crate::repo_skill::save_draft(&worker.dir, &clone.name, &draft)?;
        }
        crate::repo_skill::record(
            self.owner,
            &draft,
            &clone.name,
            by,
            &self.owner_id.to_string(),
            started,
        );
        let on = linked.on();
        let mut lines = vec![
            crate::repo_skill::activity(&draft, &clone.name, by),
            format!("From: {}", draft.files.join(", ")),
        ];
        lines.extend(linked.notes.iter().cloned());
        let ask = Some(format!(
            "Save this skill for folder {} on {}? Its model tasks follow it from then on",
            clone.name,
            names(&on)
        ));
        Ok(Found {
            stage: Stage::Skill,
            repo,
            lines,
            ask,
            detail: Detail::Skill {
                workers: on,
                draft: Box::new(draft),
            },
        })
    }

    /// Saves the skill `text` (or the draft kept) for each worker's folder: here on a digital
    /// worker's (and the owner's reading copy), through its own agent on each of the owner's
    /// own peers. A peer that can't is named, and the others go on.
    async fn apply_skill(
        &self,
        repo: &RepoRef,
        request: &Request,
        text: Option<&str>,
    ) -> Result<Vec<String>> {
        let linked = self.linked(repo, request).await?;
        let text = match text {
            Some(text) => text.to_owned(),
            None => {
                let (first, clone) = linked.first();
                crate::repo_skill::load_draft(&first.dir, &clone.name)?
                    .context("there is no draft to save: draft the skill first")?
                    .text
            }
        };
        let skill = FolderSkill::new(&text)?;
        let mut lines = Vec::new();
        for (worker, clone) in &linked.clones {
            worker.update_shares(|shares| shares.set_skill(&clone.name, Some(skill.clone())))?;
            crate::repo_skill::remove_draft(&worker.dir, &clone.name)?;
            if linked.reading {
                continue;
            }
            lines.push(format!(
                "{}: saved the skill for folder {}: its model tasks follow it, unless their \
                 steps name skills of their own",
                worker.name, clone.name
            ));
        }
        for (peer, _) in &linked.peers {
            let ask = MemberAsk::Skill {
                repo: repo.clone(),
                text: text.clone(),
            };
            match self.ask_member(peer, ask).await {
                Ok(answer) => {
                    lines.extend(answer.lines.iter().map(|line| format!("{peer}: {line}")))
                }
                Err(why) => lines.push(format!("{peer}: didn't save the skill: {why:#}")),
            }
        }
        lines.extend(linked.notes);
        Ok(lines)
    }

    /// What the CI stage finds: on GitHub, its GitHub Actions workflows (or Add CI's offer); on
    /// Azure Repos, its Azure Pipelines.
    async fn find_ci(&self, repo: RepoRef, request: &Request) -> Result<Found> {
        let linked = self.linked(&repo, request).await?;
        let (first, clone) = linked.first();
        match repo.host_kind() {
            RepoHost::Github => self.find_ci_github(repo, first, clone),
            RepoHost::AzureRepos => self.find_pipelines(repo, first, clone).await,
        }
    }

    /// The Azure Pipelines of `repo`, on Azure Repos: the pipeline YAML files in its `clone`
    /// (on worker `first`), and the pipelines az lists for it, with the YAML each runs, and its
    /// base branch's policies. GitHub Actions don't run there, and Add CI writes their
    /// workflows. When the branch has no build validation, it offers the [`Starter`] pipeline,
    /// and asks to add it when the repository's account may.
    async fn find_pipelines(&self, repo: RepoRef, first: &Profile, clone: &Repo) -> Result<Found> {
        let mut yaml = pipeline_yaml(&clone.path);
        let azure = AzureRepo::of_linked(&repo.host, &repo.slug)?;
        let kept =
            crate::repo_account::kept_account(&self.owner.dir, &repo, self.store, self.cli).await;
        let listed = match &kept {
            Ok((account, token)) => {
                crate::azure_repos::pipelines(self.cli, &azure, account, token).await
            }
            Err(e) => Err(anyhow!("{e:#}")),
        };
        let ids = match &kept {
            Ok((account, token)) => {
                crate::azure_repos::repository_ids(self.cli, &azure, account, token).await
            }
            Err(e) => Err(anyhow!("{e:#}")),
        };
        let configs = match (&kept, &ids) {
            (Ok((account, token)), Ok(ids)) => {
                crate::azure_repos::branch_policies(
                    self.cli,
                    &azure,
                    account,
                    token,
                    &ids.repository,
                    &clone.branch,
                )
                .await
            }
            (Err(e), _) | (_, Err(e)) => Err(anyhow!("{e:#}")),
        };
        let policies = match &configs {
            Ok(configs) => crate::repo_fit::azure_rules(configs, &clone.branch),
            Err(e) => Err(anyhow!("{e:#}")),
        };
        let mut lines = Vec::new();
        let mut pipelines_error = None;
        let pipelines = match listed {
            Ok((pipelines, count)) => {
                for p in &pipelines {
                    let name = format!("Azure Pipelines: pipeline {} (#{})", p.name, p.id);
                    lines.push(match &p.yaml {
                        Some(file) if in_clone(&clone.path, file) => {
                            if !yaml.contains(file) {
                                yaml.push(file.clone());
                            }
                            format!("{name} runs {file}")
                        }
                        Some(file) => format!(
                            "{name} runs {file}, which isn't in the repository's {} branch",
                            clone.branch
                        ),
                        None => format!(
                            "{name} is a classic pipeline: Azure Pipelines keeps its steps, not a \
                             YAML file in the repository"
                        ),
                    });
                }
                if count > pipelines.len() {
                    lines.push(format!(
                        "Azure Pipelines: {count} pipelines build it; Proofkin read the first {}",
                        pipelines.len()
                    ));
                }
                for file in &yaml {
                    if !pipelines.iter().any(|p| p.yaml.as_ref() == Some(file)) {
                        lines.push(format!(
                            "Azure Pipelines: {file} is in the repository, but no pipeline runs \
                             it. To make it the pull requests' CI, create a pipeline from it and \
                             add that pipeline to the {} branch's policies as a build validation",
                            clone.branch
                        ));
                    }
                }
                if pipelines.is_empty() && yaml.is_empty() {
                    lines.push(
                        "No Azure Pipelines: the repository has no pipeline YAML, and az lists no \
                         pipeline that builds it"
                            .into(),
                    );
                }
                pipelines
            }
            Err(e) => {
                lines.extend(
                    yaml.iter()
                        .map(|file| format!("Azure Pipelines: {file} is in the repository")),
                );
                lines.push(format!(
                    "Azure Pipelines: az couldn't list the pipelines that build it: {e:#}"
                ));
                pipelines_error = Some(format!("{e:#}"));
                Vec::new()
            }
        };
        yaml.sort();
        let (rules, rules_error) = match policies {
            Ok(rules) => {
                let builds: Vec<&str> = rules
                    .checks
                    .iter()
                    .filter(|c| c.source == crate::repo_fit::CheckSource::BuildValidation)
                    .map(|c| c.name.as_str())
                    .collect();
                if !builds.is_empty() {
                    lines.push(format!(
                        "Azure Repos: the {} branch's build validations: {}",
                        clone.branch,
                        builds.join(", ")
                    ));
                }
                (Some(rules), None)
            }
            Err(e) => {
                lines.push(format!(
                    "Azure Repos: az couldn't list the {} branch's policies: {e:#}",
                    clone.branch
                ));
                (None, Some(format!("{e:#}")))
            }
        };
        lines.push(
            "Azure Repos: a pull request's blocking build validations are its CI. The boss merges \
             a plan's pull request once they pass on its head; one no build validation applies \
             to, on the checks the folder's agent ran, once its branch policies pass"
                .into(),
        );
        let starter = match (&kept, &ids, &configs) {
            (Ok((account, token)), Ok(ids), Ok(configs))
                if pipelines_error.is_none() && !has_build_validation(configs) =>
            {
                let checks = first
                    .shares()?
                    .get(&clone.name)
                    .map(|s| s.checks.clone())
                    .unwrap_or_default();
                let account = (account, token.as_str());
                self.starter(
                    &repo, &azure, account, ids, configs, clone, &checks, &pipelines,
                )
                .await
            }
            _ => None,
        };
        let ask = match &starter {
            Some(starter) => {
                lines.push(starter_line(starter));
                starter.may.then(|| starter_ask(starter, &repo))
            }
            None => None,
        };
        let seen = crate::repo_fit::CiSeen {
            at_ms: crate::check_history::now_ms(),
            workflows: Vec::new(),
            pipelines: pipelines.clone(),
            yaml: yaml.clone(),
            pipelines_error,
            rules_error,
        };
        self.keep_ci(&repo, seen, rules, &mut lines);
        Ok(Found {
            stage: Stage::Ci,
            repo,
            lines,
            ask,
            detail: Detail::Ci {
                workflows: Vec::new(),
                pipelines,
                yaml,
                other: Vec::new(),
                add_ci: None,
                starter: starter.map(Box::new),
            },
        })
    }

    /// The [`Starter`] pipeline for `repo` on Azure Repos (`azure`, whose IDs are `ids`), whose
    /// `clone`'s branch has the policy `configs` and no build validation, running `checks`,
    /// with whether `account` may add it; `None` when there is no check for it to run.
    /// `pipelines` are those az lists for the repository: one that runs its file already isn't
    /// made again.
    #[allow(clippy::too_many_arguments)]
    async fn starter(
        &self,
        repo: &RepoRef,
        azure: &AzureRepo,
        (account, token): (&RepoAccount, &str),
        ids: &crate::azure_repos::RepositoryIds,
        configs: &Value,
        clone: &Repo,
        checks: &BTreeMap<String, String>,
        pipelines: &[crate::azure_repos::Pipeline],
    ) -> Option<Starter> {
        let offer = crate::add_ci::azure_pipeline(&clone.path, &clone.branch, checks).ok()?;
        // Whether its file is on the branch is Azure Repos' to say: the clone doesn't get the
        // commit adding it makes, so an add a later step failed at must not commit it again.
        let on_branch =
            match crate::azure_repos::branch_tip(self.cli, azure, account, token, &clone.branch)
                .await
            {
                Ok(tip) => {
                    crate::azure_repos::file_at(self.cli, azure, account, token, &tip, &offer.path)
                        .await
                }
                Err(e) => Err(e),
            };
        let (committed, yaml, unread) = match on_branch {
            Ok(Some(text)) => (true, text, None),
            Ok(None) => (false, offer.yaml, None),
            Err(e) => (
                false,
                offer.yaml,
                Some(format!(
                    "couldn't read whether {} is on the {} branch: {e:#}",
                    offer.path, clone.branch
                )),
            ),
        };
        let pipeline = crate::azure_repos::StarterPipeline {
            pipeline: pipelines
                .iter()
                .find(|p| p.yaml.as_deref() == Some(offer.path.as_str()))
                .map(|p| p.id),
            path: offer.path,
            yaml,
            name: STARTER_NAME.to_owned(),
            branch: clone.branch.clone(),
            committed,
        };
        let required = configs
            .as_array()
            .is_some_and(|configs| configs.iter().any(crate::azure_repos::blocking));
        let why_not = if unread.is_some() {
            unread
        } else if !committed && required {
            Some(format!(
                "the {} branch's required policies take changes only through pull requests, and \
                 Proofkin doesn't bypass them",
                clone.branch
            ))
        } else {
            let lacking = crate::azure_repos::starter_permissions_lacking(
                self.cli, azure, account, token, ids, &pipeline,
            )
            .await;
            let who = describe(account, repo);
            match lacking {
                Ok(lacking) if lacking.is_empty() => None,
                Ok(lacking) => Some(format!(
                    "{who} lacks {}: {}",
                    if lacking.len() == 1 {
                        "the permission"
                    } else {
                        "the permissions"
                    },
                    lacking.join("; ")
                )),
                Err(e) => Some(format!("couldn't read what {who} may do: {e:#}")),
            }
        };
        Some(Starter {
            pipeline,
            vm_image: offer.vm_image,
            checks: offer.checks,
            may: why_not.is_none(),
            why_not,
        })
    }

    fn find_ci_github(&self, repo: RepoRef, first: &Profile, clone: &Repo) -> Result<Found> {
        let other = other_ci(&clone.path);
        let workflows = workflows(&clone.path);
        let mut lines = Vec::new();
        for w in &workflows {
            lines.push(if w.pull_requests {
                format!("GitHub Actions: {} runs on pull requests", w.file)
            } else {
                format!("GitHub Actions: {} doesn't run on pull requests", w.file)
            });
        }
        if !workflows.is_empty() && !workflows.iter().any(|w| w.pull_requests) {
            lines.push(
                "None of its workflows runs on pull requests, so the boss waits for a person to \
                 merge a plan's pull request"
                    .into(),
            );
        }
        lines.extend(other.iter().cloned());
        let mut add_ci = None;
        if workflows.is_empty() {
            let checks = first
                .shares()?
                .get(&clone.name)
                .map(|s| s.checks.clone())
                .unwrap_or_default();
            match crate::add_ci::offer(&clone.path, &clone.branch, &checks) {
                Ok(Some(offer)) => {
                    lines.push(format!(
                        "No GitHub Actions workflow. {}",
                        offer.summary(&clone.name)
                    ));
                    add_ci = Some(Box::new(offer));
                }
                Ok(None) => {}
                Err(e) => lines.push(format!(
                    "No GitHub Actions workflow, and Add CI has none to offer: {e:#}"
                )),
            }
        }
        let ask = add_ci.as_ref().map(|offer| {
            format!(
                "Open a pull request that adds {} to {repo}, with its account?",
                offer.path
            )
        });
        let yaml = pipeline_yaml(&clone.path);
        let seen = crate::repo_fit::CiSeen {
            at_ms: crate::check_history::now_ms(),
            workflows: workflows.clone(),
            yaml: yaml.clone(),
            ..crate::repo_fit::CiSeen::default()
        };
        self.keep_ci(&repo, seen, None, &mut lines);
        Ok(Found {
            stage: Stage::Ci,
            repo,
            lines,
            ask,
            detail: Detail::Ci {
                workflows,
                pipelines: Vec::new(),
                yaml,
                other,
                add_ci,
                starter: None,
            },
        })
    }

    /// Keeps what the CI stage found of `repo` (and on Azure Repos, its base branch's `rules`)
    /// in the owner's profile, for the fit report (see [`crate::repo_fit`]); says so in `lines`
    /// when it can't.
    fn keep_ci(
        &self,
        repo: &RepoRef,
        seen: crate::repo_fit::CiSeen,
        rules: Option<crate::repo_fit::RulesSeen>,
        lines: &mut Vec<String>,
    ) {
        if let Err(e) = crate::repo_fit::keep_ci(&self.owner.dir, repo, seen, rules) {
            lines.push(format!(
                "Couldn't keep what it found for the fit report: {e:#}"
            ));
        }
    }

    async fn apply_ci(
        &self,
        repo: RepoRef,
        request: &Request,
        answer: &Answer,
    ) -> Result<(String, String)> {
        if repo.host_kind() == RepoHost::AzureRepos {
            return self.apply_starter(repo, request, answer).await;
        }
        let found = self.find_ci(repo.clone(), request).await?;
        if !matches!(
            &found.detail,
            Detail::Ci {
                add_ci: Some(_),
                ..
            }
        ) {
            bail!("{repo} has CI already, or nothing Add CI can run: there is nothing to add");
        }
        let linked = self.linked(&repo, request).await?;
        let (first, clone) = linked.first();
        let checked = self.account(&repo).await?;
        let creds = credentials(&checked, &repo);
        let (offer, url) = crate::add_ci::open_pull_request_as(first, &clone.name, &creds).await?;
        Ok((
            format!(
                "Opened pull request {url}: it adds {} to {repo}. Once it merges, the boss \
                 merges a plan's pull request there once CI has run on its head",
                offer.path
            ),
            url,
        ))
    }

    /// Adds the [`Starter`] pipeline the CI stage offered `repo` on Azure Repos, which the owner
    /// OKed as `answer` says they read it (see [`Answer::starter`]), once it finds again that its
    /// branch has no build validation, the repository's account may add it, and its YAML and
    /// whether it is on the branch are still as the owner read them. What it did, and the
    /// pipeline's web URL.
    async fn apply_starter(
        &self,
        repo: RepoRef,
        request: &Request,
        answer: &Answer,
    ) -> Result<(String, String)> {
        let found = self.find_ci(repo.clone(), request).await?;
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = found.detail
        else {
            bail!(
                "{repo}'s default branch has a build validation already, or Proofkin couldn't \
                 tell (see what the stage found): there is nothing to add"
            );
        };
        if let Some(why) = &starter.why_not {
            bail!("Proofkin can't add a starter pipeline to {repo}: {why}");
        }
        let (Some(read), Some(committed)) = (answer.text.as_deref(), answer.committed) else {
            bail!(
                "say which starter pipeline you OK: its YAML, and whether it was on the {} branch \
                 already, as the CI stage showed them",
                starter.pipeline.branch
            );
        };
        if read != starter.pipeline.yaml || committed != starter.pipeline.committed {
            bail!("the starter pipeline changed since you read it: look at the CI stage again");
        }
        let azure = AzureRepo::of_linked(&repo.host, &repo.slug)?;
        let (account, token) =
            crate::repo_account::kept_account(&self.owner.dir, &repo, self.store, self.cli).await?;
        let ids = crate::azure_repos::repository_ids(self.cli, &azure, &account, &token).await?;
        let starter = &starter.pipeline;
        let id = crate::azure_repos::add_starter_pipeline(
            self.cli, &azure, &account, &token, &ids, starter,
        )
        .await?;
        Ok((
            format!(
                "Added pipeline {} (#{id}), which runs {}, as a blocking build validation of \
                 {repo}'s {} branch: the boss merges a plan's pull request there once it passes \
                 on its head",
                starter.name, starter.path, starter.branch
            ),
            azure.pipeline_url(id),
        ))
    }

    async fn find_plan(&self, repo: RepoRef, request: &Request) -> Result<Found> {
        let linked = self.linked(&repo, request).await?;
        let (first, clone) = linked.first();
        let (on, folder) = linked.first_on();
        let playbook = playbook_name(folder);
        let description = format!(
            "First plan for {}: learn it into the knowledge base, from Connect a repository",
            repo.slug
        );
        let checks = first
            .shares()?
            .get(&clone.name)
            .map(|s| s.checks.clone())
            .unwrap_or_default();
        let mut lines = Vec::new();
        let saved =
            crate::playbooks::find_saved(&self.owner.playbooks_path(), &playbook)?.is_some();
        let text = match checks
            .keys()
            .find(|c| *c == "test")
            .or_else(|| checks.keys().next())
        {
            None => {
                lines.push(format!(
                    "No first plan yet: folder {folder} has no checks, and the plan proves its \
                     test check passes as documented. Save its checks first"
                ));
                None
            }
            Some(test) => {
                let vars = BTreeMap::from([
                    ("peer".to_owned(), on.to_owned()),
                    ("folder".to_owned(), folder.to_owned()),
                    ("project".to_owned(), repo.slug.clone()),
                    ("test".to_owned(), test.clone()),
                    ("approver".to_owned(), "me".to_owned()),
                ]);
                let plan = crate::playbooks::render(FIRST_PLAN, &vars)?;
                lines.push(format!(
                    "The {FIRST_PLAN} playbook on {on}'s folder {folder}: it learns {} into the \
                     knowledge base (architecture, how to build and run it, risks, a glossary), \
                     proves the {test} check passes as documented, and asks you to confirm it",
                    repo.slug
                ));
                Some(plan)
            }
        };
        if saved {
            lines.push(format!("You have it already, as playbook {playbook}"));
        }
        let ask = text
            .as_ref()
            .filter(|_| !saved)
            .map(|_| format!("Save it as your playbook {playbook}, to start from Plan mode?"));
        Ok(Found {
            stage: Stage::Plan,
            repo,
            lines,
            ask,
            detail: Detail::Plan {
                playbook,
                description,
                text,
            },
        })
    }

    async fn apply_plan(
        &self,
        repo: RepoRef,
        request: &Request,
        text: Option<&str>,
    ) -> Result<String> {
        let found = self.find_plan(repo, request).await?;
        let Detail::Plan {
            playbook,
            description,
            text: offered,
        } = found.detail
        else {
            unreachable!("the plan stage finds its plan");
        };
        let text = match text {
            Some(text) => text.to_owned(),
            None => {
                offered.context("there is no first plan to save: save the folder's checks first")?
            }
        };
        crate::playbooks::save(
            &self.owner.playbooks_path(),
            crate::playbooks::Saved {
                name: playbook.clone(),
                description,
                text,
            },
            false,
        )?;
        Ok(format!(
            "Saved the first plan as your playbook {playbook}: start it from Plan mode in the \
             web UI"
        ))
    }
}

/// `worker`'s clone of `repo`, if it has linked it.
fn linked_on(worker: &Profile, repo: &RepoRef) -> Result<Option<Repo>> {
    Ok(RepoStore::load(&worker.repos_path())?
        .repos
        .into_iter()
        .find(|r| {
            r.host.eq_ignore_ascii_case(&repo.host) && r.slug.eq_ignore_ascii_case(&repo.slug)
        }))
}

/// Where `owner`'s reading copies (see [`Connector::reading_copy`]) are linked, each as the
/// folder its own peers were asked to clone it as.
pub(crate) fn reading_copies(owner: &Profile) -> Result<PathBuf> {
    Ok(Profile::open_in(&owner.dir.join(READING_DIR), READING_PROFILE)?.repos_path())
}

fn on_workers(linked: &[(Profile, Repo)]) -> Vec<OnWorker> {
    linked
        .iter()
        .map(|(worker, clone)| OnWorker {
            worker: worker.name.clone(),
            folder: clone.name.clone(),
            linked: true,
            peer: false,
        })
        .collect()
}

fn names(on: &[OnWorker]) -> String {
    on.iter()
        .map(|w| w.worker.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// How the owner knows `account`, for `repo`.
pub(crate) fn describe(account: &RepoAccount, repo: &RepoRef) -> String {
    match account {
        RepoAccount::GhAuth { user } => format!("gh auth account {user}"),
        RepoAccount::GithubToken => format!("the token kept for {repo}"),
        RepoAccount::AzLogin { user } => format!("az login account {user}"),
        RepoAccount::AzureToken => format!("the Azure DevOps token kept for {repo}"),
    }
}

/// git and the GitHub CLI's credentials for `repo`, with the account it uses (`x-access-token`
/// names a token's user, as GitHub does).
fn credentials(checked: &Checked, repo: &RepoRef) -> GithubCredentials {
    GithubCredentials {
        user: checked.account.login(),
        host: repo.host.clone(),
        token: checked.token().clone(),
    }
}

/// The https URL each worker clones `repo` from: GitHub's `https://host/owner/repo.git`, or
/// Azure Repos' `https://dev.azure.com/<org>/<project>/_git/<repo>`. git sends the account's
/// token to that host as a header (see `creds`), never in the URL.
fn clone_url(repo: &RepoRef, creds: &GithubCredentials) -> Result<String> {
    Ok(match repo.host_kind() {
        RepoHost::Github => creds.url(&repo.slug),
        RepoHost::AzureRepos => AzureRepo::of_linked(&repo.host, &repo.slug)?.web_url(),
    })
}

/// The name of the playbook the first plan for folder `folder` is saved as.
fn playbook_name(folder: &str) -> String {
    let name: String = folder
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let name: String = format!("connect-{}", name.trim_matches('-'))
        .chars()
        .take(48)
        .collect();
    name.trim_end_matches('-').to_owned()
}

/// The GitHub Actions workflows of the clone at `root`, by file name, and whether each runs
/// on pull requests.
fn workflows(root: &Path) -> Vec<Workflow> {
    let Ok(entries) = std::fs::read_dir(root.join(WORKFLOWS_DIR)) else {
        return Vec::new();
    };
    let mut found: Vec<Workflow> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.ends_with(".yml") || name.ends_with(".yaml"))
        .map(|name| {
            let path = root.join(WORKFLOWS_DIR).join(&name);
            let mut text = String::new();
            let _ = std::fs::File::open(&path).and_then(|file| {
                std::io::Read::read_to_string(
                    &mut std::io::Read::take(file, MAX_WORKFLOW_BYTES),
                    &mut text,
                )
            });
            Workflow {
                file: format!("{WORKFLOWS_DIR}/{name}"),
                pull_requests: text.contains("pull_request"),
            }
        })
        .collect();
    found.sort_by(|a, b| a.file.cmp(&b.file));
    found
}

/// What the clone at `root` has of CI systems other than GitHub Actions.
fn other_ci(root: &Path) -> Vec<String> {
    pipeline_yaml(root)
        .into_iter()
        .map(|file| {
            format!(
                "Azure Pipelines ({file}): on Azure Repos, the boss follows the runs its branch \
                 policies' build validations queue as a pull request's checks"
            )
        })
        .collect()
}

/// The Azure Pipelines YAML files of the clone at `root`, where Azure Pipelines looks for them:
/// `azure-pipelines.yml` (or `.yaml`) and the YAML files in `.azure-pipelines`.
fn pipeline_yaml(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = ["azure-pipelines.yml", "azure-pipelines.yaml"]
        .into_iter()
        .filter(|file| root.join(file).is_file())
        .map(str::to_owned)
        .collect();
    if let Ok(entries) = std::fs::read_dir(root.join(".azure-pipelines")) {
        let mut nested: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| name.ends_with(".yml") || name.ends_with(".yaml"))
            .map(|name| format!(".azure-pipelines/{name}"))
            .collect();
        nested.sort();
        found.extend(nested);
    }
    found
}

/// Whether `file`, a path from a repository's root as Azure Pipelines gives it, is a file in
/// the clone at `root`. A path that leaves the clone isn't.
fn in_clone(root: &Path, file: &str) -> bool {
    let path = Path::new(file);
    path.components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
        && root.join(path).is_file()
}

/// Whether a branch's policy `configs` (as `az repos policy list` lists them) have a build
/// validation that is on: required or optional.
fn has_build_validation(configs: &Value) -> bool {
    configs.as_array().into_iter().flatten().any(|config| {
        crate::azure_repos::is_build_policy(config)
            && config["isEnabled"].as_bool() != Some(false)
            && config["isDeleted"].as_bool() != Some(true)
    })
}

/// What the CI stage says of the [`Starter`] pipeline: what it adds, or why it can't.
fn starter_line(starter: &Starter) -> String {
    let branch = &starter.pipeline.branch;
    match &starter.why_not {
        None => format!(
            "Azure Pipelines: the {branch} branch has no build validation. Proofkin can add a \
             starter pipeline, {} ({}), that runs the checks {} on {}, a job each, and make it \
             the branch's blocking build validation, with the repository's account",
            starter.pipeline.name,
            starter.pipeline.path,
            starter
                .checks
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            starter.vm_image,
        ),
        Some(why) => format!(
            "Azure Pipelines: the {branch} branch has no build validation, and Proofkin can't \
             add a starter pipeline: {why}"
        ),
    }
}

/// The question the owner OKs before the [`Starter`] pipeline is added to `repo`.
fn starter_ask(starter: &Starter, repo: &RepoRef) -> String {
    let pipeline = &starter.pipeline;
    let mut steps = Vec::new();
    if !pipeline.committed {
        steps.push(format!(
            "commit {} to its {} branch",
            pipeline.path, pipeline.branch
        ));
    }
    if pipeline.pipeline.is_none() {
        steps.push(format!(
            "create the pipeline {} that runs it",
            pipeline.name
        ));
    }
    steps.push(format!(
        "make that pipeline a blocking build validation of the {} branch",
        pipeline.branch
    ));
    format!(
        "Add a starter pipeline to {repo}, with its account: {}?",
        steps.join(", then ")
    )
}

/// What the checks stage's model task found: the checks it proposes, with why, its findings,
/// and the files it read.
struct Discovered {
    checks: Vec<Proposal>,
    findings: String,
    read: Vec<String>,
}

/// Runs the checks stage's task with `model`, following the profile's `build-run-discovery`
/// skill, on what Learn this repository reads of the clone at `root` (shared as `folder`),
/// starting from the checks its build files propose (`detected`). The model runs read-only in
/// an empty folder, and is asked again while its checks can't be used.
async fn discover(
    model: &Model<'_>,
    owner: &Profile,
    root: &Path,
    folder: &str,
    detected: &[Proposal],
    progress: &(dyn Fn(String) + Send + Sync),
) -> Result<Discovered> {
    let skill = owner.skills().text(DISCOVERY_SKILL)?;
    let (sections, read) = crate::repo_skill::read_for_task(root)?;
    let base = discovery_prompt(folder, crate::skills::parse(&skill).1, detected, &sections);
    let read_answer = |answer: &str| match proposed_checks(answer) {
        Ok((checks, problems)) => Reading {
            again: if problems.is_empty() {
                String::new()
            } else {
                again(&base, answer, &problems.join("\n"))
            },
            errors: problems.len(),
            written: Some(checks),
        },
        Err(e) => Reading {
            written: None,
            errors: 1,
            again: again(&base, answer, &format!("{e:#}")),
        },
    };
    let pick = DraftModel::pick(&owner.models(), model.provider, None, None)?;
    let tried = ask_until(
        model.executor,
        pick,
        &base,
        "checks",
        &read_answer,
        progress,
    )
    .await?;
    let (checks, findings) = tried
        .written
        .with_context(|| format!("the model proposed no checks in {} tries", tried.tries))?;
    Ok(Discovered {
        checks,
        findings,
        read,
    })
}

fn discovery_prompt(folder: &str, skill: &str, detected: &[Proposal], sections: &str) -> String {
    let os = if cfg!(windows) {
        "Windows"
    } else {
        "Linux or macOS"
    };
    let mut out = format!(
        "{}\n### Skill: {DISCOVERY_SKILL}\n{}\n\n---\nFind out how to build, test and lint the \
         repository shared as folder `{folder}`, for the checks Proofkin runs on the work done \
         in it: each check is one shell command, run at the repository's top on {os}, that \
         exits 0 when the work is good.\n\n",
        crate::repo_skill::INSTRUCTIONS,
        skill.trim()
    );
    if detected.is_empty() {
        out.push_str("Its build files propose no checks.\n");
    } else {
        let list: String = detected
            .iter()
            .map(|p| format!("- {}: {} (from {})\n", p.name, p.command, p.source))
            .collect();
        out.push_str(&format!(
            "Its build files propose these checks: start from them.\n{}\n",
            wrap("checks its build files propose", &list)
        ));
    }
    out.push_str(
        "\nBelow is what you may use: the repository's instructions for agents, its docs, its \
         build and CI files, and the names in its layout. The folder you run in is empty: \
         don't run commands, and don't create or change files.\n",
    );
    out.push_str(sections);
    out.push_str(
        "\n## Your answer\n\nWrite what you found, as the skill says. Then end with the checks \
         in one block fenced with ```json: {\"checks\": [{\"name\": \"test\", \"command\": \
         \"...\", \"why\": \"...\"}]}. Name each check with letters, digits, '-' or '_' \
         (build, test, lint...). Keep the proposed checks that are right, correct those that \
         are wrong, and add those that are missing, such as a lint or a build its CI runs. \
         `why` says in a sentence where the command comes from.",
    );
    guard(&out)
}

fn again(base: &str, answer: &str, problems: &str) -> String {
    guard(&format!(
        "{base}\n\n## Your last answer can't be used\n\n{problems}\n\n{}\n\nAnswer again, \
         with all the checks in one block fenced with ```json.",
        wrap_limited("your last answer", answer, 8000)
    ))
}

/// The checks the model proposed, and its findings.
type Proposed = (Vec<Proposal>, String);

/// The checks in the model's `answer` (its last ```json block), each with where it came from,
/// with what is wrong with those that can't be used; and its findings, the text before the
/// block (secrets redacted). An error when there is no block to read.
fn proposed_checks(answer: &str) -> Result<(Proposed, Vec<String>)> {
    let start = answer
        .rfind("```json")
        .context("the answer has no ```json block with the checks")?;
    let body = &answer[start + "```json".len()..];
    let body = body.split("```").next().unwrap_or(body);
    let value: Value = serde_json::from_str(body.trim())
        .map_err(|e| anyhow!("its ```json block isn't JSON: {e}"))?;
    let list = value
        .get("checks")
        .and_then(Value::as_array)
        .context("its ```json block has no \"checks\" list")?;
    let (mut checks, mut problems) = (Vec::new(), Vec::new());
    for item in list {
        let text = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned()
        };
        let (name, command, why) = (text("name"), text("command"), text("why"));
        if validate_name(&name).is_err() {
            problems.push(format!(
                "{name:?} can't name a check: use letters, digits, '-' or '_'"
            ));
            continue;
        }
        if command.is_empty() || command.contains(['\n', '\r']) {
            problems.push(format!("check {name} needs a command on one line"));
            continue;
        }
        let why: String = why.chars().take(200).collect();
        let source = if why.is_empty() {
            format!("the {DISCOVERY_SKILL} task")
        } else {
            format!("the {DISCOVERY_SKILL} task: {why}")
        };
        checks.push(Proposal {
            name,
            command,
            source,
        });
    }
    let (findings, _) = crate::redact::redact(answer[..start].trim());
    let findings: String = findings.chars().take(MAX_FINDINGS).collect();
    Ok(((checks, findings), problems))
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::factory::draft::tests::Scripted;
    use crate::llm::Access as ModelAccess;

    /// A credential store a gh auth account never uses.
    pub(super) struct NoStore;

    impl CredentialStore for NoStore {
        fn get(&self, _key: &str) -> Result<Option<String>> {
            Ok(None)
        }

        fn set(&self, _key: &str, _secret: &str) -> Result<()> {
            bail!("a gh auth account keeps no token")
        }

        fn delete(&self, _key: &str) -> Result<()> {
            Ok(())
        }
    }

    /// The tests' fake gh (`tests/fixtures/repo_account_gh.cjs`): gh has signed in octo, and
    /// GitHub has octo/app.
    pub(super) fn fake_gh(log: &Path) -> Cli {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("repo_account_gh.cjs");
        Cli::with_program(
            "node",
            vec![script.display().to_string(), log.display().to_string()],
        )
    }

    pub(super) fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            // The files are committed as written, whatever line endings the machine converts.
            .args(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// The repository GitHub has as octo/app: a Makefile with build, test and lint targets, a
    /// README and a CI workflow that runs on pull requests.
    pub(super) fn origin(dir: &Path) {
        for (path, text) in [
            ("README.md", "# App\nRun `make build`, then `make test`.\n"),
            (
                "Makefile",
                "build:\n\tcc app.c\ntest:\n\t./test.sh\nlint:\n\t./lint.sh\n",
            ),
            (
                ".github/workflows/ci.yml",
                "on: [push, pull_request]\njobs:\n  test:\n    steps:\n      - run: make test\n",
            ),
        ] {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-q", "-m", "first"]);
    }

    pub(super) fn quiet() -> impl Fn(String) + Send + Sync {
        |_| {}
    }

    #[test]
    fn the_flow_takes_github_and_azure_devops_urls_and_refuses_other_hosts() {
        for url in [
            "https://github.com/octo/app",
            "https://github.com/octo/app.git",
            "https://someone@github.com/octo/app/tree/main",
            "git@github.com:octo/app.git",
            "ssh://git@github.com/octo/app",
            "github.com/octo/app",
            "octo/app",
        ] {
            let repo = recognize(url).unwrap_or_else(|e| panic!("{url}: {e:#}"));
            assert_eq!(repo.to_string(), "github.com/octo/app", "{url}");
            assert_eq!(repo.host_kind(), RepoHost::Github, "{url}");
        }
        let enterprise = recognize("https://ghe.example.com/team/svc").unwrap();
        assert_eq!(enterprise.to_string(), "ghe.example.com/team/svc");
        for url in [
            "https://dev.azure.com/org/proj/_git/app",
            "https://org@dev.azure.com/org/proj/_git/app",
            "https://dev.azure.com/org/proj/_git/app/pullrequest/7",
            "dev.azure.com/org/proj/_git/app",
            "git@ssh.dev.azure.com:v3/org/proj/app",
            "https://org.visualstudio.com/proj/_git/app",
        ] {
            let repo = recognize(url).unwrap_or_else(|e| panic!("{url}: {e:#}"));
            assert_eq!(repo.to_string(), "dev.azure.com/org/proj/app", "{url}");
            assert_eq!(repo.host_kind(), RepoHost::AzureRepos, "{url}");
        }
        let project = format!(
            "{:#}",
            recognize("https://dev.azure.com/org/proj").unwrap_err()
        );
        assert!(
            project.contains("isn't an Azure Repos repository's URL"),
            "{project}"
        );
        let gitlab = format!("{:#}", recognize("https://gitlab.com/o/r").unwrap_err());
        assert!(gitlab.contains("takes GitHub repositories"), "{gitlab}");
    }

    #[test]
    fn the_flow_offers_the_accounts_of_the_urls_host_and_the_one_the_repository_keeps() {
        let dir = tempfile::tempdir().unwrap();
        let gh = |login: &str, host: &str| GhAccount {
            login: login.to_owned(),
            host: host.to_owned(),
            active: false,
            scopes: Vec::new(),
        };
        let accounts = [gh("octo", "github.com"), gh("worker", "ghe.example.com")];
        let offered =
            account_choices(dir.path(), "https://github.com/octo/app", &accounts, None).unwrap();
        assert_eq!(offered.repo.to_string(), "github.com/octo/app");
        assert_eq!(offered.service, "GitHub");
        assert_eq!(offered.kept, None);
        let kinds: Vec<&str> = offered.choices.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, ["gh-auth", "github-token"]);
        // Only gh's accounts on the repository's host are offered; the token is a secret.
        assert_eq!(offered.choices[0].fields[0].options, ["octo"]);
        assert!(!offered.choices[0].fields[0].secret);
        assert_eq!(offered.choices[1].fields[0].name, "token");
        assert!(offered.choices[1].fields[0].secret);
        let ids: Vec<&str> = offered.stages.iter().map(|s| s.id).collect();
        assert_eq!(ids, ["clone", "checks", "skill", "ci", "plan"]);

        // Without gh's accounts on its host, the choice says how to sign one in.
        let enterprise =
            account_choices(dir.path(), "ghe.example.com/team/svc", &accounts[..1], None).unwrap();
        assert!(enterprise.choices[0].fields[0].options.is_empty());
        assert!(
            enterprise.choices[0]
                .hint
                .contains("gh auth login --hostname ghe.example.com"),
            "{}",
            enterprise.choices[0].hint
        );

        // The account the repository uses already is offered to keep.
        std::fs::write(
            RepoAccounts::path(dir.path()),
            r#"{"accounts":[{"host":"github.com","slug":"octo/app","account":{"kind":"gh-auth","user":"octo"}}]}"#,
        )
        .unwrap();
        let kept = account_choices(dir.path(), "octo/app", &accounts, None)
            .unwrap()
            .kept;
        assert_eq!(
            kept,
            Some(KeptAccount {
                account: RepoAccount::GhAuth {
                    user: "octo".to_owned()
                },
                label: "gh auth account octo".to_owned(),
            })
        );

        // Azure DevOps: the account the Azure CLI signed in, or an Azure DevOps token kept as
        // a secret; gh's accounts aren't offered.
        let url = "https://dev.azure.com/acme/app/_git/app";
        let azure = account_choices(dir.path(), url, &accounts, Some("ada@example.com")).unwrap();
        assert_eq!(azure.repo.to_string(), "dev.azure.com/acme/app/app");
        assert_eq!(azure.service, "Azure DevOps");
        assert_eq!(azure.kept, None);
        let kinds: Vec<&str> = azure.choices.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, ["az-login", "azure-token"]);
        assert_eq!(azure.choices[0].fields[0].options, ["ada@example.com"]);
        assert!(!azure.choices[0].fields[0].secret);
        assert_eq!(azure.choices[1].fields[0].name, "token");
        assert!(azure.choices[1].fields[0].secret);
        assert_eq!(azure.stages.len(), STAGES.len());
        // Without az's sign-in, the choice says how to sign in.
        let signed_out = account_choices(dir.path(), url, &accounts, None).unwrap();
        assert!(signed_out.choices[0].fields[0].options.is_empty());
        assert!(
            signed_out.choices[0].hint.contains("sign in with az login"),
            "{}",
            signed_out.choices[0].hint
        );

        // Other hosts are refused, before any account is offered.
        let err =
            account_choices(dir.path(), "https://gitlab.com/o/r", &accounts, None).unwrap_err();
        assert!(format!("{err:#}").contains("takes GitHub repositories"));
    }

    /// The clone stage beside the running worker (#4420): the worker lets its owner use the
    /// folder at once, so the stage asks for no restart.
    #[tokio::test]
    async fn a_running_worker_lets_its_owner_use_the_clone_without_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        let id = iroh::SecretKey::generate().public();
        let spec = crate::workers::WorkerSpec {
            name: "builder".into(),
            ..Default::default()
        };
        let created =
            crate::workers::create(&owner, id.into(), &owner.trust().unwrap(), &spec).unwrap();
        let worker = created.worker;
        let _lock = worker.lock_instance().unwrap();
        let mut config = crate::AgentConfig::new("builder", iroh::SecretKey::generate());
        config.network = crate::Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.trust = worker.trust().unwrap();
        let (agent, _events) = crate::Agent::bind(config).await.unwrap();
        agent.watch_peer_control_commands(worker.clone(), None);

        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        let gh = fake_gh(&tmp.path().join("gh.log"));
        let mut connector = Connector::new(&owner, id, &NoStore, &gh);
        connector.clone_from = Some(repo_dir.display().to_string());
        let request = Request {
            url: "https://github.com/octo/app".into(),
            workers: vec!["builder".into()],
            ..Request::default()
        };
        let octo = RepoAccount::GhAuth {
            user: "octo".into(),
        };
        connector
            .connect_account(&request.url, octo, None)
            .await
            .unwrap();
        let done = connector
            .apply(Stage::Clone, &request, &Answer::default())
            .await
            .unwrap();
        let line = &done.lines[0];
        assert!(line.contains("shared it as folder app"), "{line}");
        assert!(!line.contains("Restart"), "{line}");
        for trust in [agent.trusted(), worker.trust().unwrap()] {
            let entry = trust.get(&id).unwrap();
            assert!(entry.shares.contains(&"app".to_owned()), "{entry:?}");
            assert_eq!(entry.access, Access::Full);
        }
        agent.shutdown().await;
    }

    #[tokio::test]
    async fn connecting_a_github_repository_proposes_checks_from_its_build_files_saves_them_after_the_ok_and_drafts_its_skill()
     {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        let worker = owner.create_digital_worker("builder", None).unwrap();
        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        let gh = fake_gh(&tmp.path().join("gh.log"));
        let mut connector =
            Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &gh);
        connector.clone_from = Some(repo_dir.display().to_string());
        let request = Request {
            url: "https://github.com/octo/app".into(),
            workers: vec!["builder".into()],
            ..Request::default()
        };
        let octo = RepoAccount::GhAuth {
            user: "octo".into(),
        };
        connector
            .connect_account(&request.url, octo, None)
            .await
            .unwrap();
        let shared = |name: &str| worker.shares().unwrap().get(name).cloned();

        // Clone: it says what it would do, and does it only after the OK.
        let found = connector
            .find(Stage::Clone, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.lines[0].contains("gh auth account octo reaches it"));
        assert_eq!(
            found.ask.as_deref(),
            Some("Clone github.com/octo/app on builder and share it there as folder app?")
        );
        assert!(shared("app").is_none());
        connector
            .apply(Stage::Clone, &request, &Answer::default())
            .await
            .unwrap();
        let share = shared("app").expect("the clone is shared as folder app");
        assert!(share.pull_requests);
        assert!(share.path.join("Makefile").is_file());
        assert!(share.checks.is_empty());

        // Checks: the build-run-discovery task starts from the build files' checks.
        let answer = "## Build\nRun `make build`.\n\n```json\n{\"checks\": [\
            {\"name\": \"test\", \"command\": \"make test\", \"why\": \"the Makefile\"},\
            {\"name\": \"build\", \"command\": \"make build\", \"why\": \"the README builds first\"}\
            ]}\n```\n";
        let model = Scripted::new(&[answer.to_owned()]);
        let with = Model {
            executor: &model,
            provider: Provider::Copilot,
        };
        let found = connector
            .find(Stage::Checks, &request, Some(&with), "boss", &quiet())
            .await
            .unwrap();
        let Detail::Checks {
            proposals,
            findings,
            read,
            hooks,
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        let proposed: Vec<(&str, &str, &str)> = proposals
            .iter()
            .map(|p| (p.name.as_str(), p.command.as_str(), p.source.as_str()))
            .collect();
        assert_eq!(
            proposed,
            [
                ("test", "make test", "Makefile target \"test\""),
                ("lint", "make lint", "Makefile target \"lint\""),
                (
                    "build",
                    "make build",
                    "the build-run-discovery task: the README builds first"
                ),
            ]
        );
        assert_eq!(findings.as_deref(), Some("## Build\nRun `make build`."));
        assert!(read.iter().any(|f| f == "Makefile"), "{read:?}");
        // It says the repository's git hook setup: none here, in its lines and in the result's
        // own field for the web UI.
        assert!(
            found
                .lines
                .iter()
                .any(|l| l.starts_with("Git hooks: none (no pre-commit, husky or lefthook")),
            "{:?}",
            found.lines
        );
        assert_eq!(hooks, &crate::hook_setup::Report::default());
        let detail = serde_json::to_value(&found.detail).unwrap();
        assert_eq!(detail["hooks"], serde_json::json!({ "setups": [] }));
        let (task, ctx) = &model.asked()[0];
        assert_eq!(ctx.access, ModelAccess::ReadOnly);
        assert!(task.prompt.contains("### Skill: build-run-discovery"));
        assert!(
            task.prompt
                .contains("- test: make test (from Makefile target \"test\")")
        );
        assert!(
            task.prompt
                .contains("<external_content source=\"file Makefile\">")
        );
        assert!(found.ask.is_some());
        assert!(
            shared("app").unwrap().checks.is_empty(),
            "nothing is saved before the OK"
        );
        let kept: BTreeMap<String, String> = proposals
            .iter()
            .filter(|p| p.name != "lint")
            .map(|p| (p.name.clone(), p.command.clone()))
            .collect();
        connector
            .apply(
                Stage::Checks,
                &request,
                &Answer {
                    checks: Some(kept.clone()),
                    ..Answer::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(shared("app").unwrap().checks, kept);

        // Skill: Learn this repository drafts it; only the OK saves it.
        let skill = "## Layout\nOne Makefile.\n\n```sh\nmake test\n```";
        let model = Scripted::new(&[format!("````markdown\n{skill}\n````\n")]);
        let with = Model {
            executor: &model,
            provider: Provider::Copilot,
        };
        let found = connector
            .find(Stage::Skill, &request, Some(&with), "boss", &quiet())
            .await
            .unwrap();
        let Detail::Skill { draft, .. } = &found.detail else {
            panic!("{found:?}");
        };
        assert_eq!(draft.text, skill);
        assert!(draft.files.iter().any(|f| f == "Makefile"));
        assert_eq!(
            crate::repo_skill::load_draft(&worker.dir, "app").unwrap(),
            Some((**draft).clone())
        );
        assert!(shared("app").unwrap().skill.is_none());
        connector
            .apply(Stage::Skill, &request, &Answer::default())
            .await
            .unwrap();
        assert_eq!(shared("app").unwrap().skill.unwrap().text, skill);
        assert!(!crate::repo_skill::has_draft(&worker.dir, "app"));

        // CI: GitHub Actions, with nothing to add.
        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.lines,
            ["GitHub Actions: .github/workflows/ci.yml runs on pull requests"]
        );
        assert!(found.ask.is_none());
        // What it found is kept for the fit report, whose CI row uses it.
        let kept = crate::repo_fit::Saved::load(&owner.dir).unwrap();
        let ci = &kept.ci[&crate::repo_fit::repo_key(&recognize(&request.url).unwrap())];
        assert_eq!(
            ci.workflows,
            [Workflow {
                file: ".github/workflows/ci.yml".into(),
                pull_requests: true,
            }]
        );
        let fit = crate::repo_fit::fit(&owner, "app").unwrap();
        assert_eq!(fit.rows[2].status, crate::repo_fit::Status::WorksFully);

        // A first plan on the worker's folder, saved as a playbook only after the OK.
        let found = connector
            .find(Stage::Plan, &request, None, "boss", &quiet())
            .await
            .unwrap();
        let Detail::Plan { text, .. } = &found.detail else {
            panic!("{found:?}");
        };
        let text = text.as_deref().unwrap();
        assert!(text.contains("build @builder:app skill=build-run-discovery verify=test"));
        assert!(
            crate::playbooks::saved(&owner.playbooks_path())
                .unwrap()
                .is_empty()
        );
        connector
            .apply(Stage::Plan, &request, &Answer::default())
            .await
            .unwrap();
        let saved = crate::playbooks::saved(&owner.playbooks_path()).unwrap();
        assert_eq!(saved[0].name, "connect-app");
    }

    /// The account the fake az has signed in.
    pub(super) const AZ_USER: &str = "worker@example.com";

    /// The tests' fake Azure CLI (`tests/fixtures/azure_repos_az.cjs`) in `dir`, run with node:
    /// az has signed in [`AZ_USER`], and Azure Repos has acme/app/app. Each call it gets is a
    /// line of `dir/calls.jsonl`.
    pub(super) fn fake_az(dir: &Path) -> Cli {
        std::fs::create_dir_all(dir).unwrap();
        let script = dir.join("fake-az.cjs");
        std::fs::write(
            &script,
            include_str!("../tests/fixtures/azure_repos_az.cjs"),
        )
        .unwrap();
        let state = serde_json::json!({ "user": AZ_USER, "prs": [] });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        Cli::az_with_program("node", vec![script.display().to_string()])
    }

    #[tokio::test]
    async fn connecting_an_azure_devops_repository_with_az_login_clones_it_and_proposes_its_checks()
    {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        // A work repository: its digital worker is on this machine, which is company-managed.
        owner
            .set_device(Some(crate::device::Management::Managed))
            .unwrap();
        let worker = owner.create_digital_worker("builder", None).unwrap();
        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        std::fs::write(
            repo_dir.join("azure-pipelines.yml"),
            "steps:\n- script: make\n",
        )
        .unwrap();
        git(&repo_dir, &["add", "-A"]);
        git(&repo_dir, &["commit", "-q", "-m", "pipeline"]);
        let az_dir = tmp.path().join("az");
        let az = fake_az(&az_dir);
        // Azure Repos has the branches of the repository the workers clone.
        let mut state: Value =
            serde_json::from_str(&std::fs::read_to_string(az_dir.join("state.json")).unwrap())
                .unwrap();
        state["origin"] = repo_dir.join(".git").display().to_string().into();
        std::fs::write(az_dir.join("state.json"), state.to_string()).unwrap();
        let mut connector =
            Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        connector.clone_from = Some(repo_dir.display().to_string());
        let request = Request {
            url: "https://dev.azure.com/acme/app/_git/app".into(),
            workers: vec!["builder".into()],
            ..Request::default()
        };

        // The account: az's own sign-in reaches the repository, and keeps no token.
        let az_login = RepoAccount::AzLogin {
            user: AZ_USER.into(),
        };
        let (repo, reach) = connector
            .connect_account(&request.url, az_login.clone(), None)
            .await
            .unwrap();
        assert_eq!(repo.to_string(), "dev.azure.com/acme/app/app");
        assert_eq!(reach.permission, RepoPermission::Write);
        assert_eq!(
            RepoAccounts::load(&owner.dir).unwrap().get(&repo),
            Some(&az_login)
        );
        let calls: Vec<Value> = std::fs::read_to_string(az_dir.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let commands: Vec<String> = calls
            .iter()
            .map(|call| {
                let args: Vec<&str> = call["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap())
                    .collect();
                args.join(" ")
            })
            .collect();
        assert_eq!(
            commands,
            [
                "account show --output json".to_owned(),
                "account get-access-token --resource 499b84ac-1321-427f-aa17-267ca6975798 \
                 --output json"
                    .to_owned(),
                "repos show --organization=https://dev.azure.com/acme --project=app \
                 --repository=app --output json"
                    .to_owned(),
            ]
        );
        assert!(calls.iter().all(|call| call["pat"].is_null()), "{calls:?}");

        // Clone: it says what it would do, and clones on the worker only after the OK.
        let found = connector
            .find(Stage::Clone, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.lines[0],
            "dev.azure.com/acme/app/app (private): az login account worker@example.com reaches \
             it and can read and write it"
        );
        assert_eq!(
            found.ask.as_deref(),
            Some("Clone dev.azure.com/acme/app/app on builder and share it there as folder app?")
        );
        assert!(worker.shares().unwrap().get("app").is_none());
        connector
            .apply(Stage::Clone, &request, &Answer::default())
            .await
            .unwrap();
        let share = worker.shares().unwrap().get("app").cloned().unwrap();
        assert!(share.pull_requests);
        assert!(share.path.join("Makefile").is_file());
        // Linked as the Azure Repos repository, so its pull request steps go through az.
        let linked = linked_on(&worker, &repo).unwrap().unwrap();
        assert_eq!(
            (linked.host.as_str(), linked.slug.as_str()),
            ("dev.azure.com", "acme/app/app")
        );
        // Without a local stand-in, each worker clones the repository's https URL.
        let creds = GithubCredentials {
            user: AZ_USER.into(),
            host: repo.host.clone(),
            token: "fake-aad-token".into(),
        };
        assert_eq!(
            clone_url(&repo, &creds).unwrap(),
            "https://dev.azure.com/acme/app/_git/app"
        );

        // Checks: proposed from its build files, and saved only after the OK.
        let found = connector
            .find(Stage::Checks, &request, None, "boss", &quiet())
            .await
            .unwrap();
        let Detail::Checks { proposals, .. } = &found.detail else {
            panic!("{found:?}");
        };
        let proposed: Vec<(&str, &str)> = proposals
            .iter()
            .map(|p| (p.name.as_str(), p.command.as_str()))
            .collect();
        assert_eq!(proposed, [("test", "make test"), ("lint", "make lint")]);
        assert!(found.ask.is_some());
        assert!(
            worker
                .shares()
                .unwrap()
                .get("app")
                .unwrap()
                .checks
                .is_empty()
        );
        let kept = BTreeMap::from([("test".to_owned(), "make test".to_owned())]);
        connector
            .apply(
                Stage::Checks,
                &request,
                &Answer {
                    checks: Some(kept.clone()),
                    ..Answer::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(worker.shares().unwrap().get("app").unwrap().checks, kept);

        // CI: its Azure Pipelines YAML is named, which no pipeline az lists runs; GitHub
        // Actions don't run there, and Add CI has nothing to offer.
        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        let Detail::Ci {
            workflows, add_ci, ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(workflows.is_empty() && add_ci.is_none(), "{found:?}");
        assert!(
            found.lines[0]
                .starts_with("Azure Pipelines: azure-pipelines.yml is in the repository, but no"),
            "{found:?}"
        );
        // Its main branch has no build validation: it asks to add a starter pipeline.
        assert!(
            found
                .ask
                .as_deref()
                .is_some_and(|ask| ask.starts_with("Add a starter pipeline")),
            "{found:?}"
        );

        // A first plan, as for a GitHub repository.
        let found = connector
            .find(Stage::Plan, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.ask.is_some(), "{found:?}");
    }

    /// The CI stage of a repository on Azure Repos finds its Azure Pipelines: the pipelines az
    /// lists for it, each with the YAML file it runs (`az pipelines show`), and the pipeline YAML
    /// in its clone that no pipeline runs. It says what it found, asks nothing and changes
    /// nothing.
    #[tokio::test]
    async fn connecting_an_azure_devops_repository_finds_its_azure_pipelines_from_its_yaml_and_the_pipelines_az_lists()
     {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        // A work repository: its digital worker is on this machine, which is company-managed
        // (#2311).
        owner
            .set_device(Some(crate::device::Management::Managed))
            .unwrap();
        let worker = owner.create_digital_worker("builder", None).unwrap();
        let az_dir = tmp.path().join("az");
        let az = fake_az(&az_dir);
        let mut state: Value =
            serde_json::from_str(&std::fs::read_to_string(az_dir.join("state.json")).unwrap())
                .unwrap();
        state["definitions"] = serde_json::json!([
            { "id": 12, "name": "app CI", "yamlFilename": "/azure-pipelines.yml" },
            { "id": 13, "name": "nightly", "yamlFilename": "/ci/nightly.yml" },
            { "id": 14, "name": "release\u{1b}[31m" },
        ]);
        let policy = |kind: &str, settings: Value| {
            serde_json::json!({
                "isBlocking": true,
                "isEnabled": true,
                "type": { "displayName": kind },
                "settings": settings,
            })
        };
        state["branchPolicies"] = serde_json::json!([
            policy("Build", serde_json::json!({ "displayName": "app CI" })),
            policy("Work item linking", serde_json::json!({})),
        ]);
        std::fs::write(az_dir.join("state.json"), state.to_string()).unwrap();
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let request = Request {
            url: "https://dev.azure.com/acme/app/_git/app".into(),
            workers: vec!["builder".into()],
            ..Request::default()
        };
        let account = RepoAccount::AzLogin {
            user: AZ_USER.into(),
        };
        let (repo, _) = connector
            .connect_account(&request.url, account, None)
            .await
            .unwrap();

        // The worker's clone, as the clone stage links it: two pipeline YAML files.
        let clone = tmp.path().join("clone");
        for file in ["azure-pipelines.yml", ".azure-pipelines/docs.yml"] {
            let path = clone.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "steps:\n- script: make test\n").unwrap();
        }
        let linked = Repo {
            name: "app".into(),
            slug: repo.slug.clone(),
            host: repo.host.clone(),
            path: clone.clone(),
            branch: "main".into(),
        };
        RepoStore {
            repos: vec![linked.clone()],
        }
        .save(&worker.repos_path())
        .unwrap();
        let before = std::fs::read_to_string(az_dir.join("calls.jsonl")).unwrap();

        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.lines,
            [
                "Azure Pipelines: pipeline app CI (#12) runs azure-pipelines.yml",
                "Azure Pipelines: pipeline nightly (#13) runs ci/nightly.yml, which isn't in the \
                 repository's main branch",
                "Azure Pipelines: pipeline release [31m (#14) is a classic pipeline: Azure \
                 Pipelines keeps its steps, not a YAML file in the repository",
                "Azure Pipelines: .azure-pipelines/docs.yml is in the repository, but no pipeline \
                 runs it. To make it the pull requests' CI, create a pipeline from it and add \
                 that pipeline to the main branch's policies as a build validation",
                "Azure Repos: the main branch's build validations: Build (app CI)",
                "Azure Repos: a pull request's blocking build validations are its CI. The boss \
                 merges a plan's pull request once they pass on its head; one no build \
                 validation applies to, on the checks the folder's agent ran, once its branch \
                 policies pass",
            ]
        );
        assert!(found.ask.is_none(), "{found:?}");
        let Detail::Ci {
            workflows,
            pipelines,
            yaml,
            add_ci,
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(workflows.is_empty() && add_ci.is_none(), "{found:?}");
        let pipeline = |id: u64, name: &str, yaml: Option<&str>| crate::azure_repos::Pipeline {
            id,
            name: name.into(),
            yaml: yaml.map(str::to_owned),
        };
        assert_eq!(
            pipelines,
            &[
                pipeline(12, "app CI", Some("azure-pipelines.yml")),
                pipeline(13, "nightly", Some("ci/nightly.yml")),
                pipeline(14, "release [31m", None),
            ]
        );
        assert_eq!(yaml, &[".azure-pipelines/docs.yml", "azure-pipelines.yml"]);

        // What it asked az, with az's own sign-in: the pipelines that build the repository, and
        // each one's YAML file.
        let calls = std::fs::read_to_string(az_dir.join("calls.jsonl")).unwrap();
        let calls: Vec<Value> = calls[before.len()..]
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(calls.iter().all(|call| call["pat"].is_null()), "{calls:?}");
        let commands: Vec<String> = calls
            .iter()
            .map(|call| {
                let args: Vec<&str> = call["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap())
                    .collect();
                args.join(" ")
            })
            .filter(|command| command.starts_with("pipelines"))
            .collect();
        let show = |id: u64| {
            format!(
                "pipelines show --id={id} --organization=https://dev.azure.com/acme \
                 --project=app --output json"
            )
        };
        assert_eq!(
            commands,
            [
                "pipelines list --organization=https://dev.azure.com/acme --project=app \
                 --repository=app --repository-type=tfsgit --output json"
                    .to_owned(),
                show(12),
                show(13),
                show(14),
            ]
        );
        // And the main branch's policies, by the repository's ID.
        assert!(
            calls.iter().any(|call| call["args"]
                == serde_json::json!([
                    "repos",
                    "policy",
                    "list",
                    "--organization=https://dev.azure.com/acme",
                    "--project=app",
                    "--repository-id=app-id",
                    "--branch=refs/heads/main",
                    "--output",
                    "json",
                ])),
            "{calls:?}"
        );
        // What it found is kept for the fit report: its CI and its merge rules.
        let fit = crate::repo_fit::fit(&owner, "app").unwrap();
        let statuses: Vec<crate::repo_fit::Status> = fit.rows.iter().map(|r| r.status).collect();
        use crate::repo_fit::Status::*;
        assert_eq!(
            statuses,
            [WorksPartly, Missing, WorksFully, NeedsAPerson, Missing],
            "{fit:#?}"
        );
        assert!(fit.rows[3].why.starts_with("Check for linked work items"));
        // Nothing changed: the clone and its link are as they were.
        assert_eq!(linked_on(&worker, &repo).unwrap(), Some(linked));
        assert!(worker.shares().unwrap().get("app").is_none());
    }

    const AZURE_URL: &str = "https://dev.azure.com/acme/app/_git/app";

    /// A repository on Azure Repos whose main branch has no policy, connected to az's own
    /// sign-in and linked on worker builder as the clone stage links it: its clone has a
    /// Makefile with test and lint targets, and is the fake az's origin, so the branch's tip on
    /// Azure Repos is the clone's. `change` changes the fake's state first. The owner, the fake
    /// az and its folder.
    async fn starter_setup(
        tmp: &Path,
        change: impl FnOnce(&mut Value),
    ) -> (Profile, Cli, std::path::PathBuf) {
        let owner = Profile::open_in(&tmp.join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        // A work repository: its digital worker is on this machine, which is company-managed
        // (#2311).
        owner
            .set_device(Some(crate::device::Management::Managed))
            .unwrap();
        let worker = owner.create_digital_worker("builder", None).unwrap();
        let clone = tmp.join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        origin(&clone);
        let az_dir = tmp.join("az");
        let az = fake_az(&az_dir);
        let state_path = az_dir.join("state.json");
        let mut state: Value =
            serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
        state["origin"] = clone.join(".git").display().to_string().into();
        change(&mut state);
        std::fs::write(&state_path, state.to_string()).unwrap();
        let account = RepoAccount::AzLogin {
            user: AZ_USER.into(),
        };
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let (repo, _) = connector
            .connect_account(AZURE_URL, account, None)
            .await
            .unwrap();
        RepoStore {
            repos: vec![Repo {
                name: "app".into(),
                slug: repo.slug.clone(),
                host: repo.host.clone(),
                path: clone,
                branch: "main".into(),
            }],
        }
        .save(&worker.repos_path())
        .unwrap();
        (owner, az, az_dir)
    }

    fn starter_request() -> Request {
        Request {
            url: AZURE_URL.into(),
            workers: vec!["builder".into()],
            ..Request::default()
        }
    }

    /// The lines of `name` in the fake az's folder, each as JSON; none when it has none.
    fn az_lines(az_dir: &Path, name: &str) -> Vec<Value> {
        std::fs::read_to_string(az_dir.join(name))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// The az commands of each call the fake got, without their options.
    fn az_commands(az_dir: &Path) -> Vec<String> {
        az_lines(az_dir, "calls.jsonl")
            .iter()
            .map(|call| {
                let args = call["args"].as_array().unwrap().iter();
                let words: Vec<&str> = args
                    .map(|a| a.as_str().unwrap())
                    .take_while(|a| !a.starts_with('-'))
                    .collect();
                let invoked = call["args"]
                    .as_array()
                    .unwrap()
                    .windows(2)
                    .find(|pair| pair[0] == "--resource")
                    .map(|pair| format!(" {}", pair[1].as_str().unwrap()))
                    .unwrap_or_default();
                format!("{}{invoked}", words.join(" "))
            })
            .collect()
    }

    /// What adds a starter pipeline: a push, a pipeline or a build validation policy.
    const ADDING: [&str; 3] = [
        "devops invoke pushes",
        "pipelines create",
        "repos policy build create",
    ];

    /// Issue #1894: on Azure Repos, a repository whose main branch has no build validation is
    /// offered a starter pipeline that runs the folder's checks. When the repository's account
    /// may add it (as Azure DevOps' security API says), the CI stage asks, and once the owner
    /// agrees, it commits the pipeline's YAML to the branch at its tip, creates the pipeline
    /// without running it, and makes it the branch's blocking build validation. Then the
    /// branch's build validation is the repository's CI, and nothing more is offered.
    #[tokio::test]
    async fn on_azure_repos_the_ci_stage_adds_a_starter_pipeline_and_its_build_validation_once_the_owner_agrees()
     {
        let tmp = tempfile::tempdir().unwrap();
        let (owner, az, az_dir) = starter_setup(tmp.path(), |_| {}).await;
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let request = starter_request();

        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.ask.as_deref(),
            Some(
                "Add a starter pipeline to dev.azure.com/acme/app/app, with its account: commit \
                 .azure-pipelines/proofkin-checks.yml to its main branch, then create the \
                 pipeline Proofkin checks that runs it, then make that pipeline a blocking build \
                 validation of the main branch?"
            )
        );
        assert!(
            found.lines.contains(
                &"Azure Pipelines: the main branch has no build validation. Proofkin can add a \
                  starter pipeline, Proofkin checks (.azure-pipelines/proofkin-checks.yml), that \
                  runs the checks lint, test on ubuntu-latest, a job each, and make it the \
                  branch's blocking build validation, with the repository's account"
                    .to_owned()
            ),
            "{:#?}",
            found.lines
        );
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(starter.may && starter.why_not.is_none(), "{starter:?}");
        let yaml = "# Added by Proofkin: a starter pipeline that runs the folder's checks, a job \
                    each.\n# The branch's build validation runs it on each pull request.\n\
                    trigger:\n  branches:\n    include:\n      - \"main\"\n\n\
                    pool:\n  vmImage: ubuntu-latest\n\njobs:\n  \
                    - job: lint\n    displayName: \"lint\"\n    steps:\n      - checkout: self\n      \
                    - script: |\n          make lint\n        displayName: \"lint\"\n  \
                    - job: test\n    displayName: \"test\"\n    steps:\n      - checkout: self\n      \
                    - script: |\n          make test\n        displayName: \"test\"\n";
        assert_eq!(starter.pipeline.yaml, yaml);
        // The UI hears whether the account may, with what it would add.
        let detail = serde_json::to_value(&found.detail).unwrap();
        assert_eq!(detail["starter"]["may"], true);
        assert_eq!(
            detail["starter"]["path"],
            ".azure-pipelines/proofkin-checks.yml"
        );
        // It asked Azure DevOps what the account may do: push to the repository, create a
        // pipeline in the project, and edit the repository's policies. It added nothing yet.
        let asked: Vec<(String, String, String)> = az_lines(&az_dir, "invoked.jsonl")
            .iter()
            .filter(|call| call["area"] == "security")
            .map(|call| {
                let text = |v: &Value| v.as_str().unwrap().to_owned();
                (
                    text(&call["route"]["securityNamespaceId"]),
                    text(&call["route"]["permissions"]),
                    text(&call["query"]["tokens"]),
                )
            })
            .collect();
        let git = "2e9eb7ed-3c0a-47d4-87c1-0ffdcd83602d";
        let build = "33344d9c-fc72-4d6f-aba5-fa317101a7e9";
        let owned = |(a, b, c): (&str, &str, &str)| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            asked,
            [
                owned((git, "4", "repoV2/project-id/app-id")),
                owned((build, "2048", "project-id")),
                owned((git, "2048", "repoV2/project-id/app-id")),
            ]
        );
        assert!(az_lines(&az_dir, "added.jsonl").is_empty());
        let tip = Command::new("git")
            .arg("-C")
            .arg(tmp.path().join("clone"))
            .args(["rev-parse", "main"])
            .output()
            .unwrap();
        let tip = String::from_utf8(tip.stdout).unwrap().trim().to_owned();

        // The owner agrees: it is added, with az's own sign-in.
        let done = connector
            .apply(Stage::Ci, &request, &Answer::starter(starter))
            .await
            .unwrap();
        assert_eq!(
            done.lines,
            ["Added pipeline Proofkin checks (#1), which runs \
              .azure-pipelines/proofkin-checks.yml, as a blocking build validation of \
              dev.azure.com/acme/app/app's main branch: the boss merges a plan's pull request \
              there once it passes on its head"]
        );
        assert_eq!(
            done.url.as_deref(),
            Some("https://dev.azure.com/acme/app/_build?definitionId=1")
        );
        let added = az_lines(&az_dir, "added.jsonl");
        assert_eq!(added.len(), 3, "{added:#?}");
        let push = &added[0]["push"];
        assert_eq!(
            push["refUpdates"],
            serde_json::json!([{ "name": "refs/heads/main", "oldObjectId": tip }])
        );
        let change = &push["commits"][0]["changes"][0];
        assert_eq!(change["changeType"], "add");
        assert_eq!(
            change["item"]["path"],
            "/.azure-pipelines/proofkin-checks.yml"
        );
        assert_eq!(change["newContent"]["content"], yaml);
        let on_main = Command::new("git")
            .arg("-C")
            .arg(tmp.path().join("clone"))
            .args(["show", "main:.azure-pipelines/proofkin-checks.yml"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(on_main.stdout).unwrap(), yaml);
        assert_eq!(
            added[1]["pipeline"],
            serde_json::json!({
                "id": 1,
                "name": "Proofkin checks",
                "yamlFilename": ".azure-pipelines/proofkin-checks.yml",
                "branch": "main",
            })
        );
        let policy = &added[2]["policy"];
        assert_eq!(
            (&policy["isBlocking"], &policy["isEnabled"]),
            (&Value::Bool(true), &Value::Bool(true))
        );
        assert_eq!(policy["settings"]["buildDefinitionId"], 1);
        assert_eq!(policy["settings"]["displayName"], "Proofkin checks");
        assert_eq!(policy["settings"]["manualQueueOnly"], false);
        assert_eq!(policy["settings"]["scope"][0]["refName"], "refs/heads/main");
        let calls = az_lines(&az_dir, "calls.jsonl");
        assert!(calls.iter().all(|call| call["pat"].is_null()), "{calls:?}");

        // Now the branch's build validation is its CI: nothing more is offered.
        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.ask.is_none(), "{found:?}");
        assert!(
            matches!(&found.detail, Detail::Ci { starter: None, .. }),
            "{found:?}"
        );
        assert!(
            found.lines.contains(
                &"Azure Repos: the main branch's build validations: Build (Proofkin checks)"
                    .to_owned()
            ),
            "{:#?}",
            found.lines
        );
        let fit = crate::repo_fit::fit(&owner, "app").unwrap();
        assert_eq!(
            fit.rows[2].status,
            crate::repo_fit::Status::WorksFully,
            "{fit:#?}"
        );
    }

    /// Issue #1894: when the repository's account may not add the starter pipeline (Azure
    /// DevOps says it lacks a permission, or the branch's required policies take changes only
    /// through pull requests, which Proofkin doesn't bypass), the CI stage says why, tells the
    /// UI it may not, and asks nothing; adding it anyway is refused, and nothing is added.
    #[tokio::test]
    async fn on_azure_repos_a_starter_pipeline_the_account_may_not_add_is_not_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let (owner, az, az_dir) = starter_setup(tmp.path(), |state| {
            state["deniedPermissions"] =
                serde_json::json!(["2e9eb7ed-3c0a-47d4-87c1-0ffdcd83602d:2048"]);
        })
        .await;
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let request = starter_request();

        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.ask.is_none(), "{found:?}");
        let why = "az login account worker@example.com lacks the permission: Edit policies, on \
                   the repository";
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(!starter.may, "{starter:?}");
        assert_eq!(starter.why_not.as_deref(), Some(why));
        let detail = serde_json::to_value(&found.detail).unwrap();
        assert_eq!(detail["starter"]["may"], false);
        assert!(
            found.lines.contains(&format!(
                "Azure Pipelines: the main branch has no build validation, and Proofkin can't \
                 add a starter pipeline: {why}"
            )),
            "{:#?}",
            found.lines
        );
        let refused = connector
            .apply(Stage::Ci, &request, &Answer::default())
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            format!("Proofkin can't add a starter pipeline to dev.azure.com/acme/app/app: {why}")
        );

        // With every permission, but a required reviewers policy on the branch: the YAML can't
        // be committed to it without a pull request.
        let state_path = az_dir.join("state.json");
        let mut state: Value =
            serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
        state["deniedPermissions"] = serde_json::json!([]);
        state["branchPolicies"] = serde_json::json!([{
            "isBlocking": true,
            "isEnabled": true,
            "type": { "displayName": "Minimum number of reviewers" },
            "settings": { "minimumApproverCount": 1 },
        }]);
        std::fs::write(&state_path, state.to_string()).unwrap();
        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.ask.is_none(), "{found:?}");
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(!starter.may, "{starter:?}");
        assert_eq!(
            starter.why_not.as_deref(),
            Some(
                "the main branch's required policies take changes only through pull requests, \
                 and Proofkin doesn't bypass them"
            )
        );
        assert!(
            connector
                .apply(Stage::Ci, &request, &Answer::default())
                .await
                .is_err()
        );

        let commands = az_commands(&az_dir);
        assert!(
            !commands.iter().any(|c| ADDING.contains(&c.as_str())),
            "{commands:#?}"
        );
        assert!(az_lines(&az_dir, "added.jsonl").is_empty());
    }

    /// Issue #1894: the starter pipeline is offered, but the owner declines (Skip: change
    /// nothing in the web UI, no at the terminal): only its OK adds it, so nothing is added and
    /// the repository still has no CI.
    #[tokio::test]
    async fn on_azure_repos_declining_the_starter_pipeline_adds_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (owner, az, az_dir) = starter_setup(tmp.path(), |_| {}).await;
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let request = starter_request();

        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.ask.is_some(), "{found:?}");

        let commands = az_commands(&az_dir);
        assert!(
            commands.iter().any(|c| c == "devops invoke permissions"),
            "{commands:#?}"
        );
        assert!(
            !commands.iter().any(|c| ADDING.contains(&c.as_str())),
            "{commands:#?}"
        );
        assert!(az_lines(&az_dir, "added.jsonl").is_empty());
        let state: Value =
            serde_json::from_str(&std::fs::read_to_string(az_dir.join("state.json")).unwrap())
                .unwrap();
        assert!(state["definitions"].is_null() && state["branchPolicies"].is_null());
        let fit = crate::repo_fit::fit(&owner, "app").unwrap();
        assert_eq!(
            fit.rows[2].status,
            crate::repo_fit::Status::Missing,
            "{fit:#?}"
        );
    }

    /// Issue #1894: when adding the starter pipeline fails part way (here Azure DevOps fails to
    /// make the build validation, once the YAML is committed and the pipeline made), the CI
    /// stage finds what is on Azure Repos, not in the worker's clone, which doesn't get that
    /// commit: it asks only for what is left, and the owner's OK finishes it without committing
    /// the file or making the pipeline again.
    #[tokio::test]
    async fn on_azure_repos_adding_the_starter_pipeline_again_after_a_failure_adds_only_what_is_left()
     {
        let tmp = tempfile::tempdir().unwrap();
        let (owner, az, az_dir) = starter_setup(tmp.path(), |state| {
            state["failing"] = serde_json::json!(["repos policy build create"]);
        })
        .await;
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let request = starter_request();
        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(found.ask.is_some(), "{found:?}");
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        let failed = connector
            .apply(Stage::Ci, &request, &Answer::starter(starter))
            .await
            .unwrap_err();
        assert!(
            format!("{failed:#}").starts_with(
                "making pipeline 1 a build validation of the main branch (the pipeline is made)"
            ),
            "{failed:#}"
        );
        let added = az_lines(&az_dir, "added.jsonl");
        assert_eq!(added.len(), 2, "{added:#?}");
        let yaml = added[0]["push"]["commits"][0]["changes"][0]["newContent"]["content"].clone();
        assert!(
            !tmp.path()
                .join("clone/.azure-pipelines/proofkin-checks.yml")
                .exists()
        );

        // Azure DevOps works again: only the build validation is left to add.
        let state_path = az_dir.join("state.json");
        let mut state: Value =
            serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
        state["failing"] = serde_json::json!([]);
        std::fs::write(&state_path, state.to_string()).unwrap();
        let found = connector
            .find(Stage::Ci, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.ask.as_deref(),
            Some(
                "Add a starter pipeline to dev.azure.com/acme/app/app, with its account: make \
                 that pipeline a blocking build validation of the main branch?"
            )
        );
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(starter.pipeline.committed, "{starter:?}");
        assert_eq!(starter.pipeline.pipeline, Some(1));
        assert_eq!(Value::from(starter.pipeline.yaml.clone()), yaml);
        let done = connector
            .apply(Stage::Ci, &request, &Answer::starter(starter))
            .await
            .unwrap();
        assert_eq!(
            done.url.as_deref(),
            Some("https://dev.azure.com/acme/app/_build?definitionId=1")
        );
        let added = az_lines(&az_dir, "added.jsonl");
        assert_eq!(added.len(), 3, "{added:#?}");
        assert_eq!(added[2]["policy"]["settings"]["buildDefinitionId"], 1);
    }

    /// The owner's OK of the starter pipeline the CI stage offers now, as they read it.
    async fn starter_read(connector: &Connector<'_>, request: &Request) -> Answer {
        let found = connector
            .find(Stage::Ci, request, None, "boss", &quiet())
            .await
            .unwrap();
        let Detail::Ci {
            starter: Some(starter),
            ..
        } = &found.detail
        else {
            panic!("{found:?}");
        };
        assert!(starter.may, "{starter:?}");
        Answer::starter(starter)
    }

    /// Issue #1894: the starter pipeline's commit goes straight to the branch, with no pull
    /// request to catch a difference, so the owner's OK adds it only as the CI stage showed it.
    /// When the stage finds it changed since (the folder's checks changed, so its YAML would; a
    /// file the owner didn't read landed at its path on the branch; or the file they read there
    /// is gone, so the OK would commit it), the OK is refused, as is one that doesn't say what
    /// was read, and nothing is committed or made.
    #[tokio::test]
    async fn on_azure_repos_the_starter_pipeline_is_added_only_as_the_owner_read_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (owner, az, az_dir) = starter_setup(tmp.path(), |_| {}).await;
        let connector = Connector::new(&owner, iroh::SecretKey::generate().public(), &NoStore, &az);
        let request = starter_request();
        let clone = tmp.path().join("clone");
        let file = clone.join(crate::add_ci::AZURE_PIPELINE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let changed = "the starter pipeline changed since you read it: look at the CI stage again";

        // The folder's checks change once the owner read its YAML.
        let read = starter_read(&connector, &request).await;
        crate::workers::worker_of(&owner, "builder")
            .unwrap()
            .update_shares(|shares| {
                let checks = BTreeMap::from([("test".to_owned(), "make check".to_owned())]);
                shares
                    .add_with("app", &clone, Access::Full, checks, false)
                    .map(|_| ())
            })
            .unwrap();
        let refused = connector
            .apply(Stage::Ci, &request, &read)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), changed);

        // Another file lands at its path on the branch.
        let read = starter_read(&connector, &request).await;
        assert_eq!(read.committed, Some(false));
        std::fs::write(&file, "steps:\n  - script: ./deploy.sh\n").unwrap();
        git(&clone, &["add", "-A"]);
        git(&clone, &["commit", "-q", "-m", "a pipeline of its own"]);
        let refused = connector
            .apply(Stage::Ci, &request, &read)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), changed);

        // The owner reads the YAML on the branch, which is then removed: the same YAML would
        // be committed, which they weren't asked.
        std::fs::write(&file, read.text.as_deref().unwrap()).unwrap();
        git(&clone, &["commit", "-q", "-am", "the starter pipeline"]);
        let read_on_branch = starter_read(&connector, &request).await;
        assert_eq!(
            (read_on_branch.text.as_deref(), read_on_branch.committed),
            (read.text.as_deref(), Some(true))
        );
        git(&clone, &["rm", "-q", crate::add_ci::AZURE_PIPELINE]);
        git(&clone, &["commit", "-q", "-m", "no starter pipeline"]);
        let refused = connector
            .apply(Stage::Ci, &request, &read_on_branch)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), changed);

        let refused = connector
            .apply(Stage::Ci, &request, &Answer::default())
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "say which starter pipeline you OK: its YAML, and whether it was on the main branch \
             already, as the CI stage showed them"
        );

        let commands = az_commands(&az_dir);
        assert!(
            !commands.iter().any(|c| ADDING.contains(&c.as_str())),
            "{commands:#?}"
        );
        assert!(az_lines(&az_dir, "added.jsonl").is_empty());
    }
}
