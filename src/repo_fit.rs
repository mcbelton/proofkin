//! How well Proofkin fits a connected repository (#1893): a row each for its host, its
//! tracker, its CI, its merge rules and the workers that work on it, each saying whether it
//! works fully, works partly, needs a person or is missing, why, and the fix.
//!
//! [`fit`] builds the report from what Connect a repository and `proofkin doctor` read
//! already, as they kept it ([`Saved`], `repo-fit.json` in the profile that read it):
//!
//! - Connect's CI stage keeps the GitHub Actions workflows, the Azure Pipelines and pipeline
//!   YAML it found ([`CiSeen`]) and, on Azure Repos, the base branch's policies ([`RulesSeen`]);
//! - `proofkin doctor --profile <worker>` keeps the base branch's merge rules from the rulesets
//!   and classic branch protection it reads for signed commits (on GitHub), and the tools each
//!   shared folder's checks need there ([`ToolsSeen`]).
//!
//! It also reads the repository's link, its account, the owner's tracker and each folder's
//! pull request settings from the profiles. It reads nothing else, asks no host and changes
//! nothing: a row whose results Connect or Doctor hasn't kept says so, and its fix is to run
//! them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::{Repo, RepoStore};
use crate::profile::Profile;
use crate::protocol::{ShareTool, ShareToolchain};
use crate::repo_account::{AzureRepo, RepoAccounts, RepoHost, RepoRef};
use crate::repo_connect::Workflow;
use crate::tracker::{BoardsProject, Slot, TrackerConfig};

/// Where a profile keeps what Connect and Doctor read for the fit report.
pub const FIT_FILE: &str = "repo-fit.json";

/// Where the app links its docs.
const DOCS: &str = "https://github.com/mcbelton/proofkin/blob/main/";
/// The README, for its sections' anchors.
const README: &str = "https://github.com/mcbelton/proofkin#";
/// The GitHub App ID of GitHub Actions, as rulesets and branch protection name a required
/// check's source.
const GITHUB_ACTIONS_APP: u64 = 15368;

/// How well a part of the repository works with Proofkin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    WorksFully,
    WorksPartly,
    NeedsAPerson,
    Missing,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::WorksFully => "Works fully",
            Self::WorksPartly => "Works partly",
            Self::NeedsAPerson => "Needs a person",
            Self::Missing => "Missing",
        }
    }
}

/// A row of the report, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Host,
    Tracker,
    Ci,
    MergeRules,
    Workers,
}

impl Area {
    pub fn title(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::Tracker => "Tracker",
            Self::Ci => "CI",
            Self::MergeRules => "Merge rules",
            Self::Workers => "Workers",
        }
    }
}

/// What to do about a row, with a link to the setting or the doc that explains it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fix {
    pub text: String,
    pub link: Option<String>,
}

/// One row of the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub area: Area,
    pub title: &'static str,
    pub status: Status,
    pub status_label: &'static str,
    /// Why, in one sentence.
    pub why: String,
    /// The fix; none when it works fully.
    pub fix: Option<Fix>,
}

/// How well Proofkin fits a connected repository: its rows, Host, Tracker, CI, Merge rules and
/// Workers, in that order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The folder it is linked as.
    pub folder: String,
    /// `host/slug`.
    pub repo: String,
    /// Its web page.
    pub url: String,
    pub rows: Vec<Row>,
}

impl Report {
    /// The report as `proofkin repo show` prints it: a line per row, and its fix below it.
    pub fn text(&self) -> String {
        let mut text = format!("{} ({}):\n", self.folder, self.repo);
        for row in &self.rows {
            text.push_str(&format!(
                "  {:<12} {:<15} {}\n",
                row.title, row.status_label, row.why
            ));
            if let Some(fix) = &row.fix {
                let link = fix
                    .link
                    .as_ref()
                    .map(|link| format!(" ({link})"))
                    .unwrap_or_default();
                text.push_str(&format!("  {:<28} fix: {}{link}\n", "", fix.text));
            }
        }
        text
    }
}

/// What Connect a repository's CI stage found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiSeen {
    /// When, in Unix milliseconds.
    pub at_ms: u64,
    /// The GitHub Actions workflows it has.
    #[serde(default)]
    pub workflows: Vec<Workflow>,
    /// On Azure Repos, the Azure Pipelines pipelines az lists for it.
    #[serde(default)]
    pub pipelines: Vec<crate::azure_repos::Pipeline>,
    /// The Azure Pipelines YAML files it has.
    #[serde(default)]
    pub yaml: Vec<String>,
    /// On Azure Repos, why az couldn't list its pipelines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipelines_error: Option<String>,
    /// On Azure Repos, why az couldn't list the base branch's policies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules_error: Option<String>,
}

/// Where a check the base branch requires comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckSource {
    /// GitHub Actions' app.
    GithubActions,
    /// Another GitHub App: another CI service's check or commit status.
    OtherApp,
    /// Any source GitHub takes (the rule names none).
    AnySource,
    /// An Azure Pipelines build validation.
    BuildValidation,
    /// A status check another service posts (an Azure DevOps status policy).
    StatusPolicy,
}

/// A check the base branch requires before a pull request merges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredCheck {
    pub name: String,
    pub source: CheckSource,
}

/// The base branch's merge rules, as Doctor read them from its rulesets and classic branch
/// protection (GitHub), or Connect from its branch policies (Azure Repos).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesSeen {
    pub at_ms: u64,
    pub branch: String,
    /// Approvals a pull request needs.
    #[serde(default)]
    pub reviewers: u32,
    /// Code owners must approve the paths they own (GitHub).
    #[serde(default)]
    pub code_owners: bool,
    /// Required reviewers policies, by name (Azure Repos).
    #[serde(default)]
    pub named_reviewers: Vec<String>,
    /// Conversations or comments must be resolved.
    #[serde(default)]
    pub conversations: bool,
    /// A pull request must link a work item (Azure Repos).
    #[serde(default)]
    pub work_items: bool,
    /// The checks it requires.
    #[serde(default)]
    pub checks: Vec<RequiredCheck>,
    /// What couldn't be read, in words.
    #[serde(default)]
    pub unreadable: Vec<String>,
}

impl RulesSeen {
    /// What of them needs a person, in words.
    fn people(&self) -> Vec<String> {
        let mut people = Vec::new();
        match self.reviewers {
            0 => {}
            1 => people.push("1 required reviewer".to_owned()),
            n => people.push(format!("{n} required reviewers")),
        }
        if self.code_owners {
            people.push("code owners' review".to_owned());
        }
        if !self.named_reviewers.is_empty() {
            people.push(format!(
                "required reviewers ({})",
                self.named_reviewers.join(", ")
            ));
        }
        if self.conversations {
            people.push("comment resolution".to_owned());
        }
        people
    }
}

/// The tools a shared folder's checks need on its worker, as Doctor found them there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsSeen {
    pub at_ms: u64,
    /// The Rust toolchain of its Cargo checks; none when no check runs Cargo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<ShareToolchain>,
    /// The other tools its checks need.
    #[serde(default)]
    pub tools: Vec<ShareTool>,
}

impl ToolsSeen {
    /// What will fail there, each with its fix: Rust's warning, then each tool's.
    fn lacks(&self) -> Vec<(String, Option<String>)> {
        let rust = self.toolchain.as_ref().and_then(|t| {
            let warning = t.warning()?;
            Some((
                warning,
                Some("rustup update, or install the toolchain it needs".into()),
            ))
        });
        let tools = self.tools.iter().filter_map(|tool| {
            let warning = tool.warning()?;
            Some((warning, tool.fix.clone()))
        });
        rust.into_iter().chain(tools).collect()
    }
}

/// What Connect and Doctor kept in a profile for the fit report (`repo-fit.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// By repository ([`repo_key`]): what Connect's CI stage found.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ci: BTreeMap<String, CiSeen>,
    /// By repository: its base branch's merge rules.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rules: BTreeMap<String, RulesSeen>,
    /// By shared folder: the tools its checks need.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tools: BTreeMap<String, ToolsSeen>,
}

impl Saved {
    pub fn path(profile_dir: &Path) -> PathBuf {
        profile_dir.join(FIT_FILE)
    }

    pub fn load(profile_dir: &Path) -> Result<Self> {
        let path = Self::path(profile_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Changes the file under its lock.
    fn update(profile_dir: &Path, change: impl FnOnce(&mut Self)) -> Result<()> {
        let path = Self::path(profile_dir);
        let _lock = crate::store::FileLock::acquire(&path)?;
        let mut saved = Self::load(profile_dir)?;
        change(&mut saved);
        crate::store::write_atomic(&path, &serde_json::to_vec_pretty(&saved)?)
    }
}

/// How [`Saved`] names a repository: `host/slug`, in lower case.
pub fn repo_key(repo: &RepoRef) -> String {
    format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase()
}

/// Keeps what Connect's CI stage found of `repo` in the profile at `profile_dir`, with the base
/// branch's policies it read (Azure Repos).
pub fn keep_ci(
    profile_dir: &Path,
    repo: &RepoRef,
    ci: CiSeen,
    rules: Option<RulesSeen>,
) -> Result<()> {
    let key = repo_key(repo);
    Saved::update(profile_dir, |saved| {
        saved.ci.insert(key.clone(), ci);
        if let Some(rules) = rules {
            saved.rules.insert(key, rules);
        }
    })
}

/// Keeps the merge rules Doctor read for `repo` in the profile at `profile_dir`.
pub fn keep_rules(profile_dir: &Path, repo: &RepoRef, rules: RulesSeen) -> Result<()> {
    let key = repo_key(repo);
    Saved::update(profile_dir, |saved| {
        saved.rules.insert(key, rules);
    })
}

/// Keeps the tools Doctor found for each of the profile's shared folders, by name; forgets
/// those of folders it no longer has.
pub fn keep_tools(profile_dir: &Path, tools: BTreeMap<String, ToolsSeen>) -> Result<()> {
    Saved::update(profile_dir, |saved| saved.tools = tools)
}

/// The merge rules of branch `branch` of GitHub repository `slug`, from its rulesets and its
/// classic branch protection, as `hub` answers them: the reads Doctor makes for signed
/// commits (see [`crate::pulls::approvals::signatures_required`]). What it can't read is
/// noted, not failed.
pub(crate) async fn github_rules(
    hub: &dyn crate::pulls::approvals::Hub,
    slug: &str,
    branch: &str,
) -> RulesSeen {
    use crate::pulls::approvals::{Policy, add_protection, add_rules, branch_path, said};
    let path = branch_path(branch);
    let mut policy = Policy::default();
    let mut seen = RulesSeen {
        at_ms: crate::check_history::now_ms(),
        branch: branch.to_owned(),
        ..RulesSeen::default()
    };
    let source = |app: &Value| match app.as_u64() {
        Some(GITHUB_ACTIONS_APP) => CheckSource::GithubActions,
        Some(_) => CheckSource::OtherApp,
        None => CheckSource::AnySource,
    };
    let require = |seen: &mut RulesSeen, name: &Value, app: &Value| {
        let Some(name) = name.as_str().filter(|n| !n.trim().is_empty()) else {
            return;
        };
        let check = RequiredCheck {
            name: plain(name),
            source: source(app),
        };
        if !seen.checks.contains(&check) {
            seen.checks.push(check);
        }
    };
    match hub
        .get(&format!("repos/{slug}/rules/branches/{path}"))
        .await
    {
        Ok(rules) => {
            add_rules(&mut policy, &rules);
            for rule in rules.as_array().into_iter().flatten() {
                let p = &rule["parameters"];
                match rule["type"].as_str() {
                    Some("pull_request") => {
                        seen.conversations |= p["required_review_thread_resolution"] == true;
                    }
                    Some("required_status_checks") => {
                        for check in p["required_status_checks"].as_array().into_iter().flatten() {
                            require(&mut seen, &check["context"], &check["integration_id"]);
                        }
                    }
                    _ => {}
                }
            }
        }
        Err(error) => seen
            .unreadable
            .push(format!("the {branch} branch's rulesets: {}", said(&error))),
    }
    match hub
        .get(&format!("repos/{slug}/branches/{path}/protection"))
        .await
    {
        Ok(protection) => {
            add_protection(&mut policy, &protection);
            seen.conversations |= protection["required_conversation_resolution"]["enabled"] == true;
            let required = &protection["required_status_checks"];
            let checks = required["checks"].as_array();
            for check in checks.into_iter().flatten() {
                require(&mut seen, &check["context"], &check["app_id"]);
            }
            if checks.is_none() {
                for context in required["contexts"].as_array().into_iter().flatten() {
                    require(&mut seen, context, &Value::Null);
                }
            }
        }
        Err(error) if format!("{error:#}").contains("Branch not protected") => {}
        Err(error) => seen
            .unreadable
            .push(format!("its classic branch protection: {}", said(&error))),
    }
    seen.reviewers = policy.required;
    seen.code_owners = policy.code_owners;
    seen
}

/// Azure DevOps' policy types the fit report knows, by their IDs.
const MINIMUM_REVIEWERS: &str = "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd";
const REQUIRED_REVIEWERS: &str = "fd2167ab-b0be-447a-8ec8-39368250530e";
const COMMENT_REQUIREMENTS: &str = "c6a1889d-b943-4856-b76f-9e46bb6b0df2";
const WORK_ITEM_LINKING: &str = "40e92b44-2fe1-4dd6-b3d8-74a9c21d0c6e";
const STATUS_POLICY: &str = "cbdc66da-9728-4af8-aada-9a5a32e4a226";

/// The merge rules of branch `branch` from its policy configurations, as
/// `az repos policy list` lists them: only the blocking ones count, as when Azure DevOps
/// completes a pull request.
pub fn azure_rules(configs: &Value, branch: &str) -> Result<RulesSeen> {
    let configs = configs
        .as_array()
        .context("az repos policy list didn't answer a list")?;
    let mut seen = RulesSeen {
        at_ms: crate::check_history::now_ms(),
        branch: branch.to_owned(),
        ..RulesSeen::default()
    };
    for config in configs.iter().filter(|c| crate::azure_repos::blocking(c)) {
        let id = config["type"]["id"].as_str().unwrap_or_default();
        let kind = config["type"]["displayName"].as_str().unwrap_or_default();
        let is = |known: &str, name: &str| id.eq_ignore_ascii_case(known) || kind == name;
        let settings = &config["settings"];
        let name = crate::azure_repos::policy_name(config);
        if crate::azure_repos::is_build_policy(config) {
            seen.checks.push(RequiredCheck {
                name,
                source: CheckSource::BuildValidation,
            });
        } else if is(MINIMUM_REVIEWERS, "Minimum number of reviewers") {
            let count = settings["minimumApproverCount"].as_u64().unwrap_or(1);
            seen.reviewers = seen.reviewers.max(u32::try_from(count).unwrap_or(u32::MAX));
        } else if is(REQUIRED_REVIEWERS, "Required reviewers") {
            seen.named_reviewers.push(name);
        } else if is(COMMENT_REQUIREMENTS, "Comment requirements") {
            seen.conversations = true;
        } else if is(WORK_ITEM_LINKING, "Work item linking") {
            seen.work_items = true;
        } else if is(STATUS_POLICY, "Status") {
            let status = match (
                settings["statusGenre"].as_str(),
                settings["statusName"].as_str(),
            ) {
                (Some(genre), Some(status)) if !genre.is_empty() => {
                    plain(&format!("{genre}/{status}"))
                }
                (_, Some(status)) if !status.is_empty() => plain(status),
                _ => name,
            };
            seen.checks.push(RequiredCheck {
                name: status,
                source: CheckSource::StatusPolicy,
            });
        }
    }
    Ok(seen)
}

/// `text` on one line, without control characters, at most 100 characters.
fn plain(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(100)
        .collect();
    crate::runs::one_line(&text)
}

/// A profile that works on the repository, its folder there, and the tools Doctor found it
/// has for the folder's checks (none: Doctor hasn't checked them there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSeen {
    pub worker: String,
    pub folder: String,
    pub tools: Option<ToolsSeen>,
}

/// Everything the report is built from: what the profiles keep of the repository, and what
/// Connect and Doctor read of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// The owner's profile.
    pub owner: String,
    pub folder: String,
    pub repo: RepoRef,
    /// Its base branch.
    pub branch: String,
    /// The account it is connected to, as the owner knows it; none: the profile's GitHub
    /// account.
    pub account: Option<String>,
    /// The owner's tracker.
    pub tracker: Option<TrackerConfig>,
    /// The Azure DevOps project whose Azure Boards the owner's tracker link names instead of a
    /// GitHub repository (#1891).
    pub boards: Option<BoardsProject>,
    pub ci: Option<CiSeen>,
    pub rules: Option<RulesSeen>,
    /// The boss may merge its pull requests on the workers' checks without CI.
    pub merge_without_ci: bool,
    pub workers: Vec<WorkerSeen>,
}

/// How well Proofkin fits the repository `owner` or one of their digital workers links as
/// folder `input` (or names by its URL or `owner/repo`): built from what Connect and Doctor
/// kept (see [`gather`] and [`report`]). Reads no host and changes nothing.
pub fn fit(owner: &Profile, input: &str) -> Result<Report> {
    Ok(report(&gather(owner, input)?))
}

/// What the report of the repository named `input` is built from, read from `owner`'s
/// profile and their digital workers' profiles. Changes nothing.
pub fn gather(owner: &Profile, input: &str) -> Result<Seen> {
    let input = input.trim();
    let mut profiles = vec![owner.clone()];
    profiles.extend(crate::workers::workers_of(owner)?);
    let mut linked: Vec<(Profile, Vec<Repo>)> = Vec::new();
    for profile in profiles {
        let repos = RepoStore::load(&profile.repos_path())?.repos;
        linked.push((profile, repos));
    }
    let named = linked
        .iter()
        .flat_map(|(_, repos)| repos)
        .find(|r| r.name == input)
        .map(|r| RepoRef {
            host: r.host.clone(),
            slug: r.slug.clone(),
        });
    let repo = match named {
        Some(repo) => repo,
        None => match crate::repo_connect::recognize(input) {
            Ok(repo) => repo,
            Err(_) => bail!(
                "there is no linked repository '{input}' on profile '{}' or its digital workers",
                owner.name
            ),
        },
    };
    let same = |r: &Repo| {
        r.host.eq_ignore_ascii_case(&repo.host) && r.slug.eq_ignore_ascii_case(&repo.slug)
    };
    let mut places: Vec<(Profile, Repo)> = linked
        .into_iter()
        .filter_map(|(profile, repos)| Some((profile, repos.into_iter().find(same)?)))
        .collect();
    if places.is_empty() {
        bail!(
            "there is no linked repository '{input}' on profile '{}' or its digital workers",
            owner.name
        );
    }
    // The folder named `input` first.
    places.sort_by_key(|(_, r)| r.name != input);
    let key = repo_key(&repo);
    let mut ci: Option<CiSeen> = None;
    let mut rules: Option<RulesSeen> = None;
    let mut workers = Vec::new();
    let mut merge_without_ci = false;
    let mut read = |saved: &Saved| {
        if let Some(seen) = saved.ci.get(&key)
            && ci.as_ref().is_none_or(|ci| ci.at_ms < seen.at_ms)
        {
            ci = Some(seen.clone());
        }
        if let Some(seen) = saved.rules.get(&key)
            && rules.as_ref().is_none_or(|rules| rules.at_ms < seen.at_ms)
        {
            rules = Some(seen.clone());
        }
    };
    if !places.iter().any(|(p, _)| p.name == owner.name) {
        read(&Saved::load(&owner.dir)?);
    }
    for (profile, clone) in &places {
        let saved = Saved::load(&profile.dir)?;
        read(&saved);
        merge_without_ci |= profile
            .shares()?
            .get(&clone.name)
            .is_some_and(|s| s.merge_without_ci);
        workers.push(WorkerSeen {
            worker: profile.name.clone(),
            folder: clone.name.clone(),
            tools: saved.tools.get(&clone.name).cloned(),
        });
    }
    let account = RepoAccounts::load(&owner.dir)?
        .get(&repo)
        .map(|account| crate::repo_connect::describe(account, &repo));
    let (_, first) = &places[0];
    Ok(Seen {
        owner: owner.name.clone(),
        folder: first.name.clone(),
        branch: first.branch.clone(),
        repo,
        account,
        tracker: TrackerConfig::load(&owner.tracker_path())?,
        boards: crate::tracker::boards_link(owner, Slot::Main)?.map(|link| link.project),
        ci,
        rules,
        merge_without_ci,
        workers,
    })
}

/// The report of `seen`: its five rows, Host, Tracker, CI, Merge rules and Workers.
pub fn report(seen: &Seen) -> Report {
    let on = Host::of(&seen.repo);
    Report {
        folder: seen.folder.clone(),
        repo: format!("{}/{}", seen.repo.host, seen.repo.slug),
        url: on.url(&seen.repo),
        rows: vec![
            host_row(seen, &on),
            tracker_row(seen, &on),
            ci_row(seen, &on),
            merge_rules_row(seen, &on),
            workers_row(seen),
        ],
    }
}

/// The repository's host, for its rows' words and links.
enum Host {
    Github,
    Azure(Option<AzureRepo>),
}

impl Host {
    fn of(repo: &RepoRef) -> Self {
        match repo.host_kind() {
            RepoHost::Github => Self::Github,
            RepoHost::AzureRepos => Self::Azure(AzureRepo::of_linked(&repo.host, &repo.slug).ok()),
        }
    }

    fn url(&self, repo: &RepoRef) -> String {
        match self {
            Self::Github => format!("https://{}/{}", repo.host, repo.slug),
            Self::Azure(Some(azure)) => azure.web_url(),
            Self::Azure(None) => format!("https://{}/{}", repo.host, repo.slug),
        }
    }

    /// Where its branch rules are set: the repository's rulesets on GitHub, its repositories'
    /// settings (with their branch policies) on Azure DevOps.
    fn rules_link(&self, repo: &RepoRef) -> String {
        match self {
            Self::Github => format!("https://{}/{}/settings/rules", repo.host, repo.slug),
            Self::Azure(Some(azure)) => format!(
                "{}/{}/_settings/repositories",
                azure.organization_url(),
                azure.project
            ),
            Self::Azure(None) => self.url(repo),
        }
    }
}

fn row(area: Area, status: Status, why: String, fix: Option<Fix>) -> Row {
    Row {
        area,
        title: area.title(),
        status,
        status_label: status.label(),
        why,
        fix,
    }
}

fn fix(text: impl Into<String>, link: impl Into<String>) -> Option<Fix> {
    Some(Fix {
        text: text.into(),
        link: Some(link.into()),
    })
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// How the owner runs Connect a repository again on the repository.
fn connect_command(seen: &Seen, url: &str) -> String {
    let worker = seen
        .workers
        .iter()
        .find(|w| w.worker != seen.owner)
        .map(|w| format!(" --worker {}", w.worker))
        .unwrap_or_default();
    format!(
        "proofkin repo connect {url}{worker} --profile {}",
        seen.owner
    )
}

/// The profile Doctor runs for: the first worker's.
fn doctor_command(seen: &Seen) -> String {
    let profile = seen
        .workers
        .first()
        .map_or(seen.owner.as_str(), |w| w.worker.as_str());
    format!("proofkin doctor --profile {profile}")
}

fn host_row(seen: &Seen, on: &Host) -> Row {
    let with = seen
        .account
        .as_ref()
        .map(|account| format!(", with {account}"))
        .unwrap_or_default();
    match on {
        Host::Github => row(
            Area::Host,
            Status::WorksFully,
            format!(
                "GitHub ({}{with}): pull requests, checks, CI-fix and review rounds, \
                 merge-queue batches and the boss's merge all work",
                seen.repo.host
            ),
            None,
        ),
        Host::Azure(_) if seen.account.is_none() => row(
            Area::Host,
            Status::Missing,
            "Azure Repos: no Azure DevOps account is connected for it, so its workers can't \
             push or open pull requests"
                .into(),
            fix(
                format!(
                    "Connect its account: {} --az-user <you> (or --token)",
                    connect_command(seen, &on.url(&seen.repo))
                ),
                format!("{DOCS}docs/azure-devops.md#the-account"),
            ),
        ),
        Host::Azure(_) => row(
            Area::Host,
            Status::WorksPartly,
            format!(
                "Azure Repos{with}: pull requests, CI-fix and review rounds and the boss's merge \
                 work; merge-queue batches, Copilot reviews, the boss's fallbacks and pull \
                 request labels are GitHub's only, and merged pull requests' evidence doesn't \
                 record their builds"
            ),
            fix(
                "See what doesn't work on Azure Repos yet",
                format!("{DOCS}docs/azure-devops.md#not-yet"),
            ),
        ),
    }
}

fn tracker_row(seen: &Seen, on: &Host) -> Row {
    if let Some(boards) = &seen.boards {
        return row(
            Area::Tracker,
            Status::WorksFully,
            format!(
                "Azure Boards: each plan run is a work item in Azure DevOps project {} and each \
                 step a Task under it",
                boards.name()
            ),
            None,
        );
    }
    match (on, &seen.tracker) {
        (_, Some(tracker)) => row(
            Area::Tracker,
            Status::WorksFully,
            format!(
                "GitHub issues: each plan run is an issue in {} and each step a sub-issue",
                tracker.repo
            ),
            None,
        ),
        (Host::Github, None) => row(
            Area::Tracker,
            Status::Missing,
            "No tracker: plan runs aren't tracked as GitHub issues".into(),
            fix(
                format!(
                    "Link a GitHub repository as the tracker: proofkin tracker link <owner/repo> \
                     --profile {}",
                    seen.owner
                ),
                format!("{README}tracked-work"),
            ),
        ),
        (Host::Azure(azure), None) => {
            let project = azure.as_ref().map_or_else(
                || "ado:<organization>/<project>".to_owned(),
                |azure| {
                    let named = format!("ado:{}/{}", azure.organization, azure.project);
                    if named.contains(' ') {
                        format!("\"{named}\"")
                    } else {
                        named
                    }
                },
            );
            row(
                Area::Tracker,
                Status::Missing,
                "No tracker: plan runs aren't tracked in Azure Boards or as GitHub issues".into(),
                fix(
                    format!(
                        "Link the project's Azure Boards as the tracker: proofkin tracker link \
                         {project} --profile {}",
                        seen.owner
                    ),
                    format!("{DOCS}docs/azure-devops.md#tracking-a-run-there"),
                ),
            )
        }
    }
}

fn ci_row(seen: &Seen, on: &Host) -> Row {
    let Some(ci) = &seen.ci else {
        return row(
            Area::Ci,
            Status::Missing,
            "Connect a repository hasn't looked for its CI yet, so Proofkin can't say".into(),
            fix(
                format!(
                    "Run its Find its CI stage: {}",
                    connect_command(seen, &on.url(&seen.repo))
                ),
                format!("{DOCS}docs/connect-repository.md#the-stages"),
            ),
        );
    };
    match on {
        Host::Github => github_ci_row(seen, ci),
        Host::Azure(_) => azure_ci_row(seen, ci, on),
    }
}

/// The CI row when nothing runs on its pull requests: the boss merges on the workers' checks
/// when the folder lets it, else nothing merges by itself.
fn no_ci_row(seen: &Seen, why: &str, fix_text: &str, link: String) -> Row {
    if seen.merge_without_ci {
        return row(
            Area::Ci,
            Status::WorksPartly,
            format!(
                "{why}: workers run the folder's checks, and the boss merges on them \
                 (--merge-without-ci)"
            ),
            fix(fix_text, link),
        );
    }
    row(
        Area::Ci,
        Status::Missing,
        format!("{why}: the boss doesn't merge a plan's pull request by itself"),
        fix(
            format!(
                "{fix_text}, or let the boss merge on the workers' checks: proofkin share \
                 pull-requests {} --merge-without-ci",
                seen.folder
            ),
            link,
        ),
    )
}

/// Checks of other CI services the base branch requires, as `name (what)`.
fn other_ci(rules: Option<&RulesSeen>, actions: bool) -> Vec<String> {
    rules
        .map(|rules| &rules.checks[..])
        .unwrap_or_default()
        .iter()
        .filter_map(|check| match check.source {
            CheckSource::OtherApp => Some(format!("{} (a commit status)", check.name)),
            CheckSource::AnySource if !actions => Some(format!("{} (a commit status)", check.name)),
            CheckSource::StatusPolicy => Some(format!("{} (a status check)", check.name)),
            _ => None,
        })
        .collect()
}

fn github_ci_row(seen: &Seen, ci: &CiSeen) -> Row {
    let actions: Vec<String> = ci
        .workflows
        .iter()
        .filter(|w| w.pull_requests)
        .map(|w| w.file.clone())
        .collect();
    let mut others = other_ci(seen.rules.as_ref(), !actions.is_empty());
    others.extend(
        ci.yaml
            .iter()
            .map(|file| format!("Azure Pipelines ({file}, a GitHub app's checks)")),
    );
    if !others.is_empty() {
        let also = if actions.is_empty() {
            String::new()
        } else {
            format!("; GitHub Actions ({}) works fully", and_list(&actions))
        };
        return row(
            Area::Ci,
            Status::WorksPartly,
            format!(
                "{}: gates the merge; Proofkin can't read its logs, so a CI-fix round sees only \
                 that it failed{also}",
                and_list(&others)
            ),
            fix(
                "Run those checks in GitHub Actions too, so CI-fix rounds read their logs, or fix \
                 their failures by hand",
                format!("{DOCS}docs/ci-fix-logs.md"),
            ),
        );
    }
    if !actions.is_empty() {
        return row(
            Area::Ci,
            Status::WorksFully,
            format!(
                "GitHub Actions ({}) runs on pull requests: Proofkin follows its checks, reads a \
                 failed job's log in its CI-fix round, and the boss merges once they pass",
                and_list(&actions)
            ),
            None,
        );
    }
    let link = format!("{README}repositories-without-ci");
    if ci.workflows.is_empty() {
        return no_ci_row(
            seen,
            "No CI: it has no GitHub Actions workflow",
            &format!("Add CI: proofkin repo add-ci {}", seen.folder),
            link,
        );
    }
    let files: Vec<String> = ci.workflows.iter().map(|w| w.file.clone()).collect();
    no_ci_row(
        seen,
        &format!(
            "None of its workflows ({}) runs on pull requests",
            and_list(&files)
        ),
        "Run a workflow on pull_request",
        link,
    )
}

fn azure_ci_row(seen: &Seen, ci: &CiSeen, on: &Host) -> Row {
    let Some(rules) = &seen.rules else {
        let why = ci
            .rules_error
            .as_deref()
            .map(|e| format!(": {e}"))
            .unwrap_or_default();
        return row(
            Area::Ci,
            Status::Missing,
            format!(
                "Connect a repository couldn't read the {} branch's policies, so Proofkin can't \
                 tell which build validations run on pull requests{why}",
                seen.branch
            ),
            fix(
                format!(
                    "Run its Find its CI stage again with an account that can read them: {}",
                    connect_command(seen, &on.url(&seen.repo))
                ),
                format!("{DOCS}docs/azure-devops.md#the-permissions-it-needs"),
            ),
        );
    };
    let builds: Vec<String> = rules
        .checks
        .iter()
        .filter(|c| c.source == CheckSource::BuildValidation)
        .map(|c| c.name.clone())
        .collect();
    let others = other_ci(Some(rules), true);
    if !others.is_empty() {
        let also = if builds.is_empty() {
            String::new()
        } else {
            format!("; Azure Pipelines ({}) works fully", and_list(&builds))
        };
        return row(
            Area::Ci,
            Status::WorksPartly,
            format!(
                "{}: gates the merge; Proofkin can't read its logs, so a CI-fix round sees only \
                 that it failed{also}",
                and_list(&others)
            ),
            fix(
                "Run those checks in an Azure Pipelines build validation too, so CI-fix rounds \
                 read their logs, or fix their failures by hand",
                format!("{DOCS}docs/azure-devops.md#azure-pipelines-as-ci"),
            ),
        );
    }
    if !builds.is_empty() {
        return row(
            Area::Ci,
            Status::WorksFully,
            format!(
                "Azure Pipelines ({}) validates pull requests: Proofkin follows its builds, reads \
                 a failed run's log in its CI-fix round, and the boss merges once they pass",
                and_list(&builds)
            ),
            None,
        );
    }
    let pipelines: Vec<String> = ci.pipelines.iter().map(|p| p.name.clone()).collect();
    let why = if pipelines.is_empty() {
        "No CI: no build validation runs on its pull requests".to_owned()
    } else {
        format!(
            "No build validation runs on its pull requests, though Azure Pipelines ({}) builds \
             it",
            and_list(&pipelines)
        )
    };
    no_ci_row(
        seen,
        &why,
        &format!(
            "Add a pipeline to the {} branch's policies as a build validation",
            seen.branch
        ),
        on.rules_link(&seen.repo),
    )
}

/// Whether the owner's plan runs link their pull requests to work items, as a branch policy
/// that checks for linked work items needs: they are tracked in the Azure Boards of a project of
/// the repository's organization, where a pull request step links its pull request to its Task
/// (#1891).
fn links_work_items(seen: &Seen, on: &Host) -> bool {
    match (on, &seen.boards) {
        (Host::Azure(Some(azure)), Some(boards)) => boards
            .organization
            .eq_ignore_ascii_case(&azure.organization),
        _ => false,
    }
}

fn merge_rules_row(seen: &Seen, on: &Host) -> Row {
    let Some(rules) = &seen.rules else {
        let (why, fix_text, link) = match on {
            Host::Github => (
                format!(
                    "Doctor hasn't read the {} branch's rulesets and branch protection yet, so \
                     Proofkin can't say what a merge waits for",
                    seen.branch
                ),
                format!("Run {}", doctor_command(seen)),
                format!("{DOCS}docs/connect-repository.md#what-it-reads"),
            ),
            Host::Azure(_) => (
                format!(
                    "Connect a repository hasn't read the {} branch's policies{}, so Proofkin \
                     can't say what a merge waits for",
                    seen.branch,
                    seen.ci
                        .as_ref()
                        .and_then(|ci| ci.rules_error.as_deref())
                        .map(|e| format!(" ({e})"))
                        .unwrap_or_default()
                ),
                format!(
                    "Run its Find its CI stage: {}",
                    connect_command(seen, &on.url(&seen.repo))
                ),
                format!("{DOCS}docs/connect-repository.md#the-stages"),
            ),
        };
        return row(Area::MergeRules, Status::Missing, why, fix(fix_text, link));
    };
    let settings = on.rules_link(&seen.repo);
    if rules.work_items && !links_work_items(seen, on) {
        return row(
            Area::MergeRules,
            Status::NeedsAPerson,
            "Check for linked work items: every Proofkin pull request waits for a person to link \
             a work item, as Proofkin links them only for plan runs tracked in the Azure Boards \
             of the repository's organization, to their steps' Tasks"
                .into(),
            fix(
                format!(
                    "Track plan runs in the Azure Boards of a project of the repository's \
                     organization (proofkin tracker link ado:<organization>/<project>), link a \
                     work item to each pull request, or make the {} branch's work item policy \
                     optional",
                    rules.branch
                ),
                format!("{DOCS}docs/azure-devops.md#linking-pull-requests-to-their-tasks"),
            ),
        );
    }
    let people = rules.people();
    if !people.is_empty() {
        return row(
            Area::MergeRules,
            Status::NeedsAPerson,
            format!("{}: pull requests wait for people", and_list(&people)),
            fix(
                format!(
                    "Ask people to review Proofkin's pull requests, or change the {} branch's \
                     rules",
                    rules.branch
                ),
                settings,
            ),
        );
    }
    if !rules.unreadable.is_empty() {
        return row(
            Area::MergeRules,
            Status::WorksPartly,
            format!(
                "Proofkin couldn't read {}: a rule it can't see may hold its pull requests",
                and_list(&rules.unreadable)
            ),
            fix(
                format!(
                    "Run {} with an account that can read them",
                    doctor_command(seen)
                ),
                settings,
            ),
        );
    }
    row(
        Area::MergeRules,
        Status::WorksFully,
        format!(
            "No rule on {} needs a person: the boss merges once CI passes",
            rules.branch
        ),
        None,
    )
}

fn workers_row(seen: &Seen) -> Row {
    let mut lacking = Vec::new();
    let mut unread = Vec::new();
    let mut ready = Vec::new();
    for worker in &seen.workers {
        match &worker.tools {
            None => unread.push(worker),
            Some(tools) => match tools.lacks().into_iter().next() {
                Some(lack) => lacking.push((worker, lack)),
                None => ready.push(worker),
            },
        }
    }
    let can_build = format!("{DOCS}docs/troubleshooting.md#a-worker-that-cant-build");
    if let Some((worker, (warning, how))) = lacking.first() {
        let mut why: Vec<String> = lacking
            .iter()
            .map(|(w, (warning, _))| format!("{} lacks what its checks need: {warning}", w.worker))
            .collect();
        why.extend(
            unread
                .iter()
                .map(|w| format!("Doctor hasn't checked {}'s tools", w.worker)),
        );
        let status = if ready.is_empty() {
            Status::Missing
        } else {
            Status::WorksPartly
        };
        let how = how.as_deref().unwrap_or(warning.as_str());
        return row(
            Area::Workers,
            status,
            why.join("; "),
            fix(
                format!(
                    "On {}: {how}, then run proofkin doctor --profile {} again",
                    worker.worker, worker.worker
                ),
                can_build,
            ),
        );
    }
    if let Some(first) = unread.first() {
        let names: Vec<String> = unread.iter().map(|w| w.worker.clone()).collect();
        let status = if ready.is_empty() {
            Status::Missing
        } else {
            Status::WorksPartly
        };
        return row(
            Area::Workers,
            status,
            format!(
                "Doctor hasn't checked the tools of {}'s folder's checks yet",
                and_list(&names)
            ),
            fix(
                format!("Run proofkin doctor --profile {}", first.worker),
                can_build,
            ),
        );
    }
    if ready.is_empty() {
        return row(
            Area::Workers,
            Status::Missing,
            "No digital worker has cloned it".into(),
            fix(
                "Run Connect a repository's clone stage on your workers",
                format!("{DOCS}docs/connect-repository.md#the-stages"),
            ),
        );
    }
    let names: Vec<String> = ready.iter().map(|w| w.worker.clone()).collect();
    row(
        Area::Workers,
        Status::WorksFully,
        format!(
            "{} {} the tools its checks need",
            and_list(&names),
            if names.len() == 1 { "has" } else { "have" }
        ),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::azure_repos::Pipeline;
    use serde_json::json;

    const GITHUB: &str = "https://github.com/mcbelton/proofkin";

    fn tracker(repo: &str) -> TrackerConfig {
        TrackerConfig {
            repo: repo.into(),
            host: "github.com".into(),
            project: None,
            open_runs: Vec::new(),
            hide_plan_details: false,
        }
    }

    fn workflow(file: &str, pull_requests: bool) -> Workflow {
        Workflow {
            file: file.into(),
            pull_requests,
        }
    }

    fn ready_tools() -> ToolsSeen {
        ToolsSeen {
            at_ms: 1,
            toolchain: None,
            tools: vec![ShareTool {
                tool: "Node".into(),
                version: Some("22.1.0".into()),
                ..ShareTool::default()
            }],
        }
    }

    fn no_dotnet() -> ToolsSeen {
        ToolsSeen {
            at_ms: 1,
            toolchain: None,
            tools: vec![ShareTool {
                tool: ".NET SDK".into(),
                version: None,
                needs: None,
                fix: Some(
                    "install the .NET SDK 9.0.100 (https://dotnet.microsoft.com/download)".into(),
                ),
                failing: vec!["test".into()],
            }],
        }
    }

    /// A GitHub repository Connect and Doctor read: a pull request workflow, no rule that needs
    /// a person, a tracker and a worker with its tools.
    fn github() -> Seen {
        Seen {
            owner: "boss".into(),
            folder: "shop".into(),
            repo: RepoRef {
                host: "github.com".into(),
                slug: "acme/shop".into(),
            },
            branch: "main".into(),
            account: Some("gh auth account alice".into()),
            tracker: Some(tracker("acme/shop")),
            boards: None,
            ci: Some(CiSeen {
                at_ms: 1,
                workflows: vec![workflow(".github/workflows/ci.yml", true)],
                ..CiSeen::default()
            }),
            rules: Some(RulesSeen {
                at_ms: 1,
                branch: "main".into(),
                ..RulesSeen::default()
            }),
            merge_without_ci: false,
            workers: vec![WorkerSeen {
                worker: "builder".into(),
                folder: "shop".into(),
                tools: Some(ready_tools()),
            }],
        }
    }

    /// The same on Azure Repos: an Azure Pipelines build validation, and no other policy.
    fn azure() -> Seen {
        let mut seen = github();
        seen.repo = RepoRef {
            host: "dev.azure.com".into(),
            slug: "acme/shop/shop".into(),
        };
        seen.account = Some("az login account alice@example.com".into());
        seen.ci = Some(CiSeen {
            at_ms: 1,
            pipelines: vec![Pipeline {
                id: 12,
                name: "shop CI".into(),
                yaml: Some("azure-pipelines.yml".into()),
            }],
            yaml: vec!["azure-pipelines.yml".into()],
            ..CiSeen::default()
        });
        seen.rules = Some(RulesSeen {
            at_ms: 1,
            branch: "main".into(),
            checks: vec![RequiredCheck {
                name: "Build (shop CI)".into(),
                source: CheckSource::BuildValidation,
            }],
            ..RulesSeen::default()
        });
        seen
    }

    fn row_of(seen: &Seen, area: Area) -> Row {
        report(seen)
            .rows
            .into_iter()
            .find(|r| r.area == area)
            .unwrap()
    }

    fn link(row: &Row) -> &str {
        row.fix.as_ref().unwrap().link.as_deref().unwrap()
    }

    #[test]
    fn the_report_has_its_five_rows_in_order_and_works_fully_when_everything_does() {
        let report = report(&github());
        let areas: Vec<&str> = report.rows.iter().map(|r| r.title).collect();
        assert_eq!(areas, ["Host", "Tracker", "CI", "Merge rules", "Workers"]);
        assert!(
            report
                .rows
                .iter()
                .all(|r| r.status == Status::WorksFully && r.fix.is_none()),
            "{report:#?}"
        );
        assert_eq!(report.url, "https://github.com/acme/shop");
        assert_eq!(report.repo, "github.com/acme/shop");
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["rows"][3]["area"], "merge_rules");
        assert_eq!(json["rows"][3]["status"], "works_fully");
        assert_eq!(json["rows"][3]["status_label"], "Works fully");
    }

    #[test]
    fn the_host_row_works_fully_on_github_and_partly_on_azure_repos_and_is_missing_without_an_azure_account()
     {
        let row = row_of(&github(), Area::Host);
        assert_eq!(row.status, Status::WorksFully);
        assert!(
            row.why
                .starts_with("GitHub (github.com, with gh auth account alice)")
        );

        let row = row_of(&azure(), Area::Host);
        assert_eq!(row.status, Status::WorksPartly);
        assert!(
            row.why.contains("merge-queue batches, Copilot reviews"),
            "{row:?}"
        );
        assert_eq!(
            link(&row),
            format!("{GITHUB}/blob/main/docs/azure-devops.md#not-yet")
        );

        let mut seen = azure();
        seen.account = None;
        let row = row_of(&seen, Area::Host);
        assert_eq!(row.status, Status::Missing);
        assert!(row.fix.unwrap().text.contains(
            "proofkin repo connect https://dev.azure.com/acme/shop/_git/shop --worker \
                 builder --profile boss --az-user"
        ));
    }

    /// The tracker row says where plan runs are tracked: as GitHub issues in the tracker's
    /// repository, on GitHub or Azure Repos alike, or in the Azure Boards of the Azure DevOps
    /// project the tracker link names (#1891). Without a tracker, its fix links one: a GitHub
    /// repository for a repository on GitHub, the project's Azure Boards on Azure Repos.
    #[test]
    fn the_tracker_row_names_github_issues_or_azure_boards_and_when_no_tracker_is_linked() {
        assert_eq!(row_of(&github(), Area::Tracker).status, Status::WorksFully);
        let mut seen = github();
        seen.tracker = None;
        let row = row_of(&seen, Area::Tracker);
        assert_eq!(row.status, Status::Missing);
        assert_eq!(link(&row), format!("{GITHUB}#tracked-work"));

        let row = row_of(&azure(), Area::Tracker);
        assert_eq!(row.status, Status::WorksFully);
        assert_eq!(
            row.why,
            "GitHub issues: each plan run is an issue in acme/shop and each step a sub-issue"
        );
        let mut seen = azure();
        seen.tracker = None;
        seen.boards = Some(BoardsProject::parse("ado:acme/shop").unwrap());
        let row = row_of(&seen, Area::Tracker);
        assert_eq!(row.status, Status::WorksFully);
        assert_eq!(
            row.why,
            "Azure Boards: each plan run is a work item in Azure DevOps project acme/shop and \
             each step a Task under it"
        );
        assert_eq!(row.fix, None);
        seen.boards = None;
        let row = row_of(&seen, Area::Tracker);
        assert_eq!(row.status, Status::Missing);
        assert_eq!(
            row.why,
            "No tracker: plan runs aren't tracked in Azure Boards or as GitHub issues"
        );
        assert_eq!(
            row.fix.as_ref().unwrap().text,
            "Link the project's Azure Boards as the tracker: proofkin tracker link ado:acme/shop \
             --profile boss"
        );
        assert_eq!(
            link(&row),
            format!("{GITHUB}/blob/main/docs/azure-devops.md#tracking-a-run-there")
        );
    }

    #[test]
    fn the_ci_row_on_github_covers_actions_another_ci_apps_status_and_no_ci() {
        // Another CI app's commit status the rules require: it gates the merge, unread.
        let mut seen = github();
        seen.rules.as_mut().unwrap().checks = vec![
            RequiredCheck {
                name: "test".into(),
                source: CheckSource::GithubActions,
            },
            RequiredCheck {
                name: "Jenkins".into(),
                source: CheckSource::OtherApp,
            },
        ];
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::WorksPartly);
        assert!(
            row.why.starts_with(
                "Jenkins (a commit status): gates the merge; Proofkin can't read its logs"
            ),
            "{row:?}"
        );
        assert_eq!(
            link(&row),
            format!("{GITHUB}/blob/main/docs/ci-fix-logs.md")
        );

        // A check of any source, without a workflow on pull requests: another CI's status.
        let mut seen = github();
        seen.ci.as_mut().unwrap().workflows = Vec::new();
        seen.rules.as_mut().unwrap().checks = vec![RequiredCheck {
            name: "ci/circleci".into(),
            source: CheckSource::AnySource,
        }];
        assert_eq!(row_of(&seen, Area::Ci).status, Status::WorksPartly);

        // No CI: missing, unless the boss merges on the workers' checks.
        let mut seen = github();
        seen.ci.as_mut().unwrap().workflows = Vec::new();
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::Missing);
        let fix = row.fix.unwrap();
        assert!(fix.text.contains("proofkin repo add-ci shop"), "{fix:?}");
        assert!(fix.text.contains("--merge-without-ci"), "{fix:?}");
        assert_eq!(
            fix.link.unwrap(),
            format!("{GITHUB}#repositories-without-ci")
        );
        seen.merge_without_ci = true;
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::WorksPartly);
        assert!(row.why.ends_with("(--merge-without-ci)"), "{row:?}");

        // Workflows that don't run on pull requests are no CI for them.
        let mut seen = github();
        seen.ci.as_mut().unwrap().workflows =
            vec![workflow(".github/workflows/nightly.yml", false)];
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::Missing);
        assert!(
            row.why
                .starts_with("None of its workflows (.github/workflows/nightly.yml)")
        );

        // Connect hasn't looked: the row says so, and its fix is to run the stage.
        let mut seen = github();
        seen.ci = None;
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::Missing);
        assert!(
            row.why
                .starts_with("Connect a repository hasn't looked for its CI yet")
        );
        assert_eq!(
            row.fix.unwrap().text,
            "Run its Find its CI stage: proofkin repo connect https://github.com/acme/shop \
             --worker builder --profile boss"
        );
    }

    #[test]
    fn the_ci_row_on_azure_repos_covers_build_validations_status_checks_and_no_ci() {
        let row = row_of(&azure(), Area::Ci);
        assert_eq!(row.status, Status::WorksFully);
        assert!(
            row.why
                .starts_with("Azure Pipelines (Build (shop CI)) validates pull requests")
        );

        let mut seen = azure();
        seen.rules.as_mut().unwrap().checks.push(RequiredCheck {
            name: "jenkins/ci".into(),
            source: CheckSource::StatusPolicy,
        });
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::WorksPartly);
        assert!(
            row.why
                .starts_with("jenkins/ci (a status check): gates the merge")
        );

        let mut seen = azure();
        seen.rules.as_mut().unwrap().checks = Vec::new();
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::Missing);
        assert!(
            row.why.starts_with(
                "No build validation runs on its pull requests, though Azure Pipelines (shop CI)"
            ),
            "{row:?}"
        );
        assert_eq!(
            link(&row),
            "https://dev.azure.com/acme/shop/_settings/repositories"
        );
        seen.merge_without_ci = true;
        assert_eq!(row_of(&seen, Area::Ci).status, Status::WorksPartly);

        // The policies couldn't be read: the row says why, and to run the stage again.
        let mut seen = azure();
        seen.rules = None;
        seen.ci.as_mut().unwrap().rules_error = Some("az repos policy list failed".into());
        let row = row_of(&seen, Area::Ci);
        assert_eq!(row.status, Status::Missing);
        assert!(
            row.why.ends_with(": az repos policy list failed"),
            "{row:?}"
        );
        seen.ci = None;
        assert_eq!(row_of(&seen, Area::Ci).status, Status::Missing);
    }

    #[test]
    fn the_merge_rules_row_says_which_rules_need_a_person_on_github() {
        let mut seen = github();
        seen.rules.as_mut().unwrap().reviewers = 2;
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::NeedsAPerson);
        assert_eq!(
            row.why,
            "2 required reviewers: pull requests wait for people"
        );
        assert_eq!(link(&row), "https://github.com/acme/shop/settings/rules");

        let rules = seen.rules.as_mut().unwrap();
        rules.reviewers = 1;
        rules.code_owners = true;
        rules.conversations = true;
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(
            row.why,
            "1 required reviewer, code owners' review and comment resolution: pull requests \
             wait for people"
        );

        let mut seen = github();
        seen.rules.as_mut().unwrap().unreadable =
            vec!["its classic branch protection: Not Found".into()];
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::WorksPartly);

        let mut seen = github();
        seen.rules = None;
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::Missing);
        assert!(
            row.why
                .starts_with("Doctor hasn't read the main branch's rulesets")
        );
        assert_eq!(
            row.fix.as_ref().unwrap().text,
            "Run proofkin doctor --profile builder"
        );
        assert_eq!(
            link(&row),
            format!("{GITHUB}/blob/main/docs/connect-repository.md#what-it-reads")
        );
    }

    #[test]
    fn the_merge_rules_row_on_azure_repos_names_linked_work_items_reviewers_and_comments() {
        assert_eq!(
            row_of(&azure(), Area::MergeRules).status,
            Status::WorksFully
        );

        let mut seen = azure();
        seen.rules.as_mut().unwrap().work_items = true;
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::NeedsAPerson);
        assert!(
            row.why
                .starts_with("Check for linked work items: every Proofkin pull request")
        );

        let mut seen = azure();
        let rules = seen.rules.as_mut().unwrap();
        rules.reviewers = 2;
        rules.named_reviewers = vec!["Required reviewers (Security)".into()];
        rules.conversations = true;
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::NeedsAPerson);
        assert_eq!(
            row.why,
            "2 required reviewers, required reviewers (Required reviewers (Security)) and \
             comment resolution: pull requests wait for people"
        );

        let mut seen = azure();
        seen.rules = None;
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::Missing);
        assert!(
            row.why
                .starts_with("Connect a repository hasn't read the main branch's policies")
        );
    }

    /// Issue #1891: Check for linked work items needs no person once the owner's plan runs are
    /// tracked in the Azure Boards of a project of the repository's organization, whose pull
    /// request steps link their pull requests to their Tasks; in another organization's, or on
    /// GitHub, it still does, and the fix says how to track the runs there.
    #[test]
    fn linked_work_items_need_no_person_once_runs_are_tracked_in_azure_boards_of_its_organization()
    {
        let mut seen = azure();
        seen.rules.as_mut().unwrap().work_items = true;
        seen.boards = Some(BoardsProject::parse("ado:Acme/planning").unwrap());
        let row = row_of(&seen, Area::MergeRules);
        assert_eq!(row.status, Status::WorksFully, "{row:#?}");

        for boards in [Some("ado:contoso/shop"), None] {
            seen.boards = boards.map(|named| BoardsProject::parse(named).unwrap());
            let row = row_of(&seen, Area::MergeRules);
            assert_eq!(row.status, Status::NeedsAPerson, "{boards:?}");
            assert!(
                row.why.ends_with(
                    "as Proofkin links them only for plan runs tracked in the Azure Boards of \
                     the repository's organization, to their steps' Tasks"
                ),
                "{row:#?}"
            );
            let fix = row.fix.as_ref().unwrap();
            assert!(
                fix.text.starts_with("Track plan runs in the Azure Boards"),
                "{fix:#?}"
            );
            assert!(
                link(&row).ends_with("docs/azure-devops.md#linking-pull-requests-to-their-tasks")
            );
        }
    }

    #[test]
    fn the_workers_row_names_a_toolchain_a_worker_lacks_and_workers_doctor_hasnt_checked() {
        for mut seen in [github(), azure()] {
            assert_eq!(row_of(&seen, Area::Workers).status, Status::WorksFully);

            seen.workers[0].tools = Some(no_dotnet());
            let row = row_of(&seen, Area::Workers);
            assert_eq!(row.status, Status::Missing);
            assert_eq!(
                row.why,
                "builder lacks what its checks need: .NET SDK isn't installed: its test check \
                 will fail"
            );
            assert_eq!(
                row.fix.as_ref().unwrap().text,
                "On builder: install the .NET SDK 9.0.100 (https://dotnet.microsoft.com/download), \
                 then run proofkin doctor --profile builder again"
            );

            seen.workers.push(WorkerSeen {
                worker: "helper".into(),
                folder: "shop".into(),
                tools: Some(ready_tools()),
            });
            assert_eq!(row_of(&seen, Area::Workers).status, Status::WorksPartly);

            seen.workers[0].tools = None;
            let row = row_of(&seen, Area::Workers);
            assert_eq!(row.status, Status::WorksPartly);
            assert_eq!(
                row.why,
                "Doctor hasn't checked the tools of builder's folder's checks yet"
            );
            assert_eq!(
                link(&row),
                format!("{GITHUB}/blob/main/docs/troubleshooting.md#a-worker-that-cant-build")
            );
            seen.workers.remove(1);
            assert_eq!(row_of(&seen, Area::Workers).status, Status::Missing);
        }
    }

    #[test]
    fn azure_branch_policies_read_into_merge_rules_and_required_checks() {
        let policy = |kind: &str, settings: Value| {
            json!({
                "isBlocking": true,
                "isEnabled": true,
                "type": { "displayName": kind },
                "settings": settings,
            })
        };
        let mut optional = policy(
            "Minimum number of reviewers",
            json!({"minimumApproverCount": 3}),
        );
        optional["isBlocking"] = json!(false);
        let configs = json!([
            policy(
                "Minimum number of reviewers",
                json!({"minimumApproverCount": 2})
            ),
            optional,
            policy("Required reviewers", json!({"displayName": "Security"})),
            policy("Comment requirements", json!({})),
            policy("Work item linking", json!({})),
            policy("Build", json!({"displayName": "shop CI"})),
            policy(
                "Status",
                json!({"statusGenre": "jenkins", "statusName": "ci"})
            ),
        ]);
        let rules = azure_rules(&configs, "main").unwrap();
        assert_eq!(rules.reviewers, 2);
        assert_eq!(rules.named_reviewers, ["Required reviewers (Security)"]);
        assert!(rules.conversations && rules.work_items);
        assert_eq!(
            rules.checks,
            [
                RequiredCheck {
                    name: "Build (shop CI)".into(),
                    source: CheckSource::BuildValidation,
                },
                RequiredCheck {
                    name: "jenkins/ci".into(),
                    source: CheckSource::StatusPolicy,
                },
            ]
        );
        assert!(azure_rules(&json!({}), "main").is_err());
    }

    /// A fake GitHub for Doctor's reads: REST answers by endpoint; any other branch isn't
    /// protected.
    struct Rules(BTreeMap<String, Value>);

    #[async_trait::async_trait]
    impl crate::pulls::approvals::Hub for Rules {
        async fn get(&self, endpoint: &str) -> Result<Value> {
            match self.0.get(endpoint) {
                Some(answer) => Ok(answer.clone()),
                None => bail!("GET {endpoint}: Branch not protected (HTTP 404)"),
            }
        }

        async fn graphql(&self, _query: &str, _variables: Value) -> Result<crate::tracker::Reply> {
            bail!("no GraphQL here")
        }

        async fn post(&self, _endpoint: &str, _body: Value) -> Result<()> {
            bail!("no posts here")
        }
    }

    #[tokio::test]
    async fn github_rulesets_and_branch_protection_read_into_merge_rules_and_required_checks() {
        let hub = Rules(BTreeMap::from([
            (
                "repos/acme/shop/rules/branches/main".to_owned(),
                json!([
                    {"type": "pull_request", "parameters": {
                        "required_approving_review_count": 2,
                        "require_code_owner_review": true,
                        "required_review_thread_resolution": true,
                    }},
                    {"type": "required_status_checks", "parameters": {
                        "required_status_checks": [
                            {"context": "test", "integration_id": 15368},
                            {"context": "Jenkins", "integration_id": 99},
                        ],
                    }},
                ]),
            ),
            (
                "repos/acme/shop/branches/main/protection".to_owned(),
                json!({
                    "required_status_checks": { "contexts": ["ci/circleci"] },
                    "required_conversation_resolution": { "enabled": false },
                }),
            ),
        ]));
        let rules = github_rules(&hub, "acme/shop", "main").await;
        assert_eq!(rules.reviewers, 2);
        assert!(rules.code_owners && rules.conversations);
        let checks: Vec<(&str, CheckSource)> = rules
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.source))
            .collect();
        assert_eq!(
            checks,
            [
                ("test", CheckSource::GithubActions),
                ("Jenkins", CheckSource::OtherApp),
                ("ci/circleci", CheckSource::AnySource),
            ]
        );
        assert!(rules.unreadable.is_empty());

        // Rulesets it can't read are noted; an unprotected branch isn't.
        let rules = github_rules(&Rules(BTreeMap::new()), "acme/shop", "main").await;
        assert_eq!(rules.unreadable.len(), 1, "{rules:?}");
        assert!(rules.unreadable[0].starts_with("the main branch's rulesets: "));
        assert_eq!(rules.reviewers, 0);
    }

    /// Every file under `dir`, with its bytes.
    fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
        found
    }

    /// The report comes from what the profiles keep: the link on the worker, the owner's
    /// account and tracker, Connect's CI on the owner and Doctor's rules and tools on the
    /// worker. Building it, by folder or URL, writes nothing.
    #[test]
    fn the_report_is_built_from_what_connect_and_doctor_kept_and_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        let worker = owner.create_digital_worker("builder", None).unwrap();
        for (host, slug, name) in [
            ("github.com", "acme/shop", "shop"),
            ("dev.azure.com", "acme/app/app", "app"),
        ] {
            let mut store = RepoStore::load(&worker.repos_path()).unwrap();
            store.repos.push(Repo {
                name: name.into(),
                slug: slug.into(),
                host: host.into(),
                path: tmp.path().join(name),
                branch: "main".into(),
            });
            store.save(&worker.repos_path()).unwrap();
        }
        let shop = RepoRef {
            host: "github.com".into(),
            slug: "acme/shop".into(),
        };
        tracker("acme/shop").save(&owner.tracker_path()).unwrap();
        keep_ci(&owner.dir, &shop, github().ci.unwrap(), None).unwrap();
        let mut rules = github().rules.unwrap();
        rules.reviewers = 2;
        keep_rules(&worker.dir, &shop, rules).unwrap();
        keep_tools(
            &worker.dir,
            BTreeMap::from([("shop".to_owned(), no_dotnet())]),
        )
        .unwrap();
        let before = files(tmp.path());

        let fit = fit(&owner, "shop").unwrap();
        let statuses: Vec<Status> = fit.rows.iter().map(|r| r.status).collect();
        use Status::*;
        assert_eq!(
            statuses,
            [WorksFully, WorksFully, WorksFully, NeedsAPerson, Missing],
            "{fit:#?}"
        );
        assert!(
            fit.rows[4]
                .why
                .starts_with("builder lacks what its checks need")
        );
        let by_url = super::fit(&owner, "https://github.com/acme/shop").unwrap();
        assert_eq!(by_url, fit);

        // On Azure Repos, without Connect's or Doctor's results: each row says so (the tracker
        // is GitHub's, which tracks the runs there too).
        let app = super::fit(&owner, "app").unwrap();
        let statuses: Vec<Status> = app.rows.iter().map(|r| r.status).collect();
        assert_eq!(
            statuses,
            [Missing, WorksFully, Missing, Missing, Missing],
            "{app:#?}"
        );
        assert!(
            app.rows[2]
                .why
                .starts_with("Connect a repository hasn't looked")
        );
        assert!(app.rows[4].why.starts_with("Doctor hasn't checked"));

        let unknown = super::fit(&owner, "nope").unwrap_err();
        assert!(format!("{unknown:#}").contains("there is no linked repository 'nope'"));
        assert_eq!(
            files(tmp.path()),
            before,
            "building the report changed a file"
        );

        // A tracker link to the project's Azure Boards in its place (#1891): the runs are
        // tracked there.
        std::fs::remove_file(owner.tracker_path()).unwrap();
        std::fs::write(
            Slot::Main.boards_path(&owner),
            r#"{"organization": "acme", "project": "app"}"#,
        )
        .unwrap();
        let tracker = &super::fit(&owner, "app").unwrap().rows[1];
        assert_eq!(tracker.status, WorksFully);
        assert!(
            tracker.why.starts_with(
                "Azure Boards: each plan run is a work item in Azure DevOps project acme/app"
            ),
            "{tracker:#?}"
        );
    }

    #[test]
    fn the_command_prints_each_row_with_its_status_and_fix() {
        let mut seen = github();
        seen.rules.as_mut().unwrap().reviewers = 2;
        let text = report(&seen).text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "shop (github.com/acme/shop):");
        assert!(lines[1].starts_with("  Host         Works fully     GitHub (github.com"));
        assert_eq!(
            lines[4],
            "  Merge rules  Needs a person  2 required reviewers: pull requests wait for people"
        );
        assert_eq!(
            lines[5],
            "                               fix: Ask people to review Proofkin's pull requests, \
             or change the main branch's rules (https://github.com/acme/shop/settings/rules)"
        );
        assert!(lines[6].starts_with("  Workers      Works fully     builder has"));
    }
}
