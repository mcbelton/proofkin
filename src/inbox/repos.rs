//! Each connected repository's Inbox settings: `inbox/repos.json` in the owner's profile,
//! owner-only. Only a repository connected to an account (see [`crate::repo_account`]) gets
//! them, and only one that is on and still connected is the Inbox's (see [`InboxRepos::on`]):
//!
//! - whether it is on;
//! - a one-line description, for triage's repositories catalog;
//! - where its work items are: an Azure Boards project and its area paths, or a GitHub
//!   repository; left out, its own (its project's on Azure Repos, itself on GitHub);
//! - the Teams channels about it;
//! - keywords that name it;
//! - whether it is a work repository.

use std::path::PathBuf;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoAccount, RepoAccounts, RepoHost, RepoRef};

/// The settings' file in the Inbox's folder.
pub const FILE: &str = "repos.json";

/// The longest description, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 200;
/// The most keywords a repository has.
pub const MAX_KEYWORDS: usize = 30;
/// The longest keyword, in characters.
pub const MAX_KEYWORD_CHARS: usize = 60;
/// The most Teams channels a repository has.
pub const MAX_CHANNELS: usize = 20;
/// The most area paths a repository has.
pub const MAX_AREA_PATHS: usize = 20;
/// The longest area path, team, channel or ID, in characters.
const MAX_NAME_CHARS: usize = 400;

/// Where a repository's work items are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WorkItems {
    /// An Azure Boards project, and the area paths in it that are the repository's; none: the
    /// whole project.
    AzureBoards {
        organization: String,
        project: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        area_paths: Vec<String>,
    },
    /// A GitHub repository's issues (`owner/repo`, on the connected repository's host).
    Github { repo: String },
}

/// Settings that aren't valid: why, in words that show what was typed as it was typed, and the
/// field they are in, as the web UI's API names it (`work_items.area_paths`), so the page can
/// mark and focus that field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub field: &'static str,
    pub why: String,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Invalid {}

impl Invalid {
    /// The settings' field an error names, if it is one of these.
    pub fn field_of(error: &anyhow::Error) -> Option<&'static str> {
        error
            .chain()
            .find_map(|cause| cause.downcast_ref::<Self>())
            .map(|invalid| invalid.field)
    }
}

/// An [`Invalid`] error in `field`.
fn invalid(field: &'static str, why: impl Into<String>) -> anyhow::Error {
    Invalid {
        field,
        why: why.into(),
    }
    .into()
}

impl WorkItems {
    fn validate(&self) -> Result<()> {
        match self {
            Self::AzureBoards {
                organization,
                project,
                area_paths,
            } => {
                // The organization alone first, with a project name that is one, so the error
                // names the field that is wrong.
                crate::repo_account::check_azure_project(organization, "Project")
                    .map_err(|e| invalid("work_items.organization", format!("{e:#}")))?;
                crate::repo_account::check_azure_project(organization, project)
                    .map_err(|e| invalid("work_items.project", format!("{e:#}")))?;
                if area_paths.len() > MAX_AREA_PATHS {
                    return Err(invalid(
                        "work_items.area_paths",
                        format!("a repository has at most {MAX_AREA_PATHS} area paths"),
                    ));
                }
                for path in area_paths {
                    let root = path.split('\\').next().unwrap_or_default();
                    if !root.eq_ignore_ascii_case(project) || !name_ok(path) {
                        return Err(invalid(
                            "work_items.area_paths",
                            format!(
                                "“{path}” isn't an area path of the project {project}: an area \
                                 path starts with its project's name, like {project}\\Team"
                            ),
                        ));
                    }
                }
            }
            Self::Github { repo } => {
                if !crate::github::valid_repo_slug(repo) {
                    return Err(invalid(
                        "work_items.repo",
                        format!("“{repo}” isn't a GitHub repository (owner/repo)"),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// A Teams channel about a repository: its team's and its own name, and their IDs once known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRef {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub team: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
}

impl ChannelRef {
    /// It without the spaces typed around its names and IDs.
    pub(crate) fn trimmed(self) -> Self {
        Self {
            team: self.team.trim().to_owned(),
            team_id: self.team_id.map(|id| id.trim().to_owned()),
            channel: self.channel.trim().to_owned(),
            channel_id: self.channel_id.map(|id| id.trim().to_owned()),
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.channel.is_empty() && self.channel_id.is_none() {
            return Err(invalid(
                "channels",
                "a Teams channel needs its name or its ID",
            ));
        }
        let names = [&self.team, &self.channel]
            .into_iter()
            .chain(self.team_id.as_ref())
            .chain(self.channel_id.as_ref());
        for name in names {
            if !name.is_empty() && !name_ok(name) {
                return Err(invalid(
                    "channels",
                    format!("“{name}” isn't a Teams team's or channel's name or ID"),
                ));
            }
        }
        Ok(())
    }

    /// Its team's ID and its own: those it has, or else those of the channel `listed` (the
    /// stand-in's, which `proofkin standin channel add` looks up) that is the same, by its
    /// channel's ID, or by its team's and its own names in any case; a channel named without
    /// its team only when one listed channel has that name.
    pub fn ids(&self, listed: &[crate::standin::channels::Channel]) -> Option<(String, String)> {
        if let (Some(team), Some(channel)) = (&self.team_id, &self.channel_id) {
            return Some((team.clone(), channel.clone()));
        }
        let same = |a: &str, b: &str| !a.is_empty() && a.eq_ignore_ascii_case(b);
        let mut found = listed.iter().filter_map(|other| {
            let ids = (other.team_id.clone()?, other.channel_id.clone()?);
            let matches = match &self.channel_id {
                Some(id) => *id == ids.1,
                None => {
                    same(&self.channel, &other.channel)
                        && (self.team.is_empty() || same(&self.team, &other.team))
                }
            };
            matches.then_some(ids)
        });
        let first = found.next()?;
        found.all(|other| other == first).then_some(first)
    }

    /// It in words: its team and its name, or its ID while its name isn't known.
    pub fn describe(&self) -> String {
        let channel = match (&self.channel_id, self.channel.is_empty()) {
            (Some(id), true) => id.as_str(),
            _ => self.channel.as_str(),
        };
        if self.team.is_empty() {
            channel.to_owned()
        } else {
            format!("{}/{channel}", self.team)
        }
    }
}

/// Whether `name` can be an area path, a team's or channel's name or an ID: one trimmed line
/// of at most [`MAX_NAME_CHARS`] characters.
fn name_ok(name: &str) -> bool {
    !name.trim().is_empty()
        && name.trim() == name
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.chars().any(char::is_control)
}

/// A connected repository's Inbox settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSettings {
    #[serde(flatten)]
    pub repo: RepoRef,
    /// Whether it is the Inbox's.
    #[serde(default)]
    pub on: bool,
    /// One line, at most [`MAX_DESCRIPTION_CHARS`] characters.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Where its work items are; none: its own (see [`RepoSettings::work_items`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_items: Option<WorkItems>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<ChannelRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// Whether it is a work repository.
    #[serde(default)]
    pub work: bool,
}

impl RepoSettings {
    /// `repo`'s settings before the owner set any: off, with nothing set.
    pub fn new(repo: RepoRef) -> Self {
        Self {
            repo,
            on: false,
            description: String::new(),
            work_items: None,
            channels: Vec::new(),
            keywords: Vec::new(),
            work: false,
        }
    }

    /// Where its work items are: those set, or its own: on Azure Repos its project's, on
    /// GitHub its own issues.
    pub fn work_items(&self) -> Result<WorkItems> {
        if let Some(set) = &self.work_items {
            return Ok(set.clone());
        }
        Ok(match self.repo.host_kind() {
            RepoHost::AzureRepos => {
                let repo = AzureRepo::of_linked(&self.repo.host, &self.repo.slug)?;
                WorkItems::AzureBoards {
                    organization: repo.organization,
                    project: repo.project,
                    area_paths: Vec::new(),
                }
            }
            RepoHost::Github => WorkItems::Github {
                repo: self.repo.slug.clone(),
            },
        })
    }

    /// Makes `change`, trimming what was typed and keeping each keyword once, then checks
    /// what it makes. On an error, nothing changed.
    fn apply(&mut self, change: RepoChange) -> Result<()> {
        let mut next = self.clone();
        if let Some(on) = change.on {
            next.on = on;
        }
        if let Some(description) = change.description {
            next.description = description.trim().to_owned();
        }
        if let Some(work_items) = change.work_items {
            next.work_items = work_items.map(|work_items| match work_items {
                WorkItems::AzureBoards {
                    organization,
                    project,
                    area_paths,
                } => WorkItems::AzureBoards {
                    organization: organization.trim().to_owned(),
                    project: project.trim().to_owned(),
                    area_paths: area_paths
                        .iter()
                        .map(|path| path.trim().to_owned())
                        .filter(|path| !path.is_empty())
                        .collect(),
                },
                WorkItems::Github { repo } => WorkItems::Github {
                    repo: repo.trim().to_owned(),
                },
            });
        }
        if let Some(channels) = change.channels {
            next.channels = channels.into_iter().map(ChannelRef::trimmed).collect();
        }
        if let Some(keywords) = change.keywords {
            next.keywords = Vec::new();
            for keyword in keywords.iter().map(|keyword| keyword.trim()) {
                let seen = next
                    .keywords
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(keyword));
                if !keyword.is_empty() && !seen {
                    next.keywords.push(keyword.to_owned());
                }
            }
        }
        if let Some(work) = change.work {
            next.work = work;
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        if self.description.chars().count() > MAX_DESCRIPTION_CHARS
            || self.description.chars().any(char::is_control)
        {
            return Err(invalid(
                "description",
                format!(
                    "a repository's Inbox description is one line of at most \
                     {MAX_DESCRIPTION_CHARS} characters"
                ),
            ));
        }
        if let Some(work_items) = &self.work_items {
            work_items.validate()?;
        }
        if self.channels.len() > MAX_CHANNELS {
            return Err(invalid(
                "channels",
                format!("a repository has at most {MAX_CHANNELS} Teams channels"),
            ));
        }
        for channel in &self.channels {
            channel.validate()?;
        }
        if self.keywords.len() > MAX_KEYWORDS {
            return Err(invalid(
                "keywords",
                format!("a repository has at most {MAX_KEYWORDS} keywords"),
            ));
        }
        for keyword in &self.keywords {
            if keyword.chars().count() > MAX_KEYWORD_CHARS || keyword.chars().any(char::is_control)
            {
                return Err(invalid(
                    "keywords",
                    format!("a keyword is one line of at most {MAX_KEYWORD_CHARS} characters"),
                ));
            }
        }
        Ok(())
    }
}

/// A change to a repository's Inbox settings: each field given is set, the others stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoChange {
    pub on: Option<bool>,
    pub description: Option<String>,
    /// `Some(None)` goes back to the repository's own work items.
    pub work_items: Option<Option<WorkItems>>,
    pub channels: Option<Vec<ChannelRef>>,
    pub keywords: Option<Vec<String>>,
    pub work: Option<bool>,
}

/// The connected repositories' Inbox settings, as their file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRepos {
    #[serde(default)]
    pub repos: Vec<RepoSettings>,
}

impl InboxRepos {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s settings: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        super::read(&Self::path(profile))
    }

    /// Changes `profile`'s settings with `change` under their lock, and writes them,
    /// owner-only, when it succeeds and changed them.
    pub fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let path = Self::path(profile);
        let _lock = super::lock(&path)?;
        let mut repos: Self = super::read(&path)?;
        let before = repos.clone();
        let result = change(&mut repos)?;
        if repos != before {
            super::write(&path, &repos)?;
        }
        Ok(result)
    }

    /// `repo`'s settings, if the owner set any.
    pub fn get(&self, repo: &RepoRef) -> Option<&RepoSettings> {
        self.repos.iter().find(|settings| &settings.repo == repo)
    }

    /// Makes `change` to the settings of `repo`, which `accounts` must have connected, and
    /// returns them. On an error, nothing changed.
    pub fn set(
        &mut self,
        accounts: &RepoAccounts,
        repo: &RepoRef,
        change: RepoChange,
    ) -> Result<&RepoSettings> {
        if accounts.get(repo).is_none() {
            bail!("{repo} isn't connected: connect it first, then set its Inbox settings");
        }
        let at = match self.repos.iter().position(|s| &s.repo == repo) {
            Some(at) => at,
            None => {
                let mut settings = RepoSettings::new(repo.clone());
                settings.apply(change)?;
                self.repos.push(settings);
                return Ok(&self.repos[self.repos.len() - 1]);
            }
        };
        self.repos[at].apply(change)?;
        Ok(&self.repos[at])
    }

    /// The Inbox's repositories: those on that `accounts` still has connected, each with its
    /// account.
    pub fn on<'a>(
        &'a self,
        accounts: &'a RepoAccounts,
    ) -> Vec<(&'a RepoSettings, &'a RepoAccount)> {
        self.repos
            .iter()
            .filter(|settings| settings.on)
            .filter_map(|settings| Some((settings, accounts.get(&settings.repo)?)))
            .collect()
    }
}

/// The connected repository `name` names: as the Inbox shows it (`host/slug`, in any case), or
/// as `proofkin repo connect` takes it (a URL, or `owner/repo` on github.com). Fails for one
/// that `accounts` hasn't connected.
pub fn named(accounts: &RepoAccounts, name: &str) -> Result<RepoRef> {
    let name = name.trim().trim_end_matches('/');
    let shown = accounts
        .accounts
        .iter()
        .find(|connected| connected.repo.to_string().eq_ignore_ascii_case(name));
    if let Some(connected) = shown {
        return Ok(connected.repo.clone());
    }
    let found = crate::repo_connect::recognize(name)
        .ok()
        .filter(|repo| accounts.get(repo).is_some());
    match found {
        Some(repo) => Ok(repo),
        None => bail!(
            "{name:?} isn't a connected repository: connect it first (proofkin repo connect \
             <url>), then set its Inbox settings"
        ),
    }
}

/// Makes `change` to the Inbox settings of `repo` in `profile`, which must have it connected,
/// and returns them.
pub fn set(profile: &Profile, repo: &RepoRef, change: RepoChange) -> Result<RepoSettings> {
    let accounts = RepoAccounts::load(&profile.dir)?;
    InboxRepos::update(profile, |repos| repos.set(&accounts, repo, change).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo_account::Connected;

    fn widgets() -> RepoRef {
        RepoRef {
            host: "github.com".into(),
            slug: "contoso-labs/widgets".into(),
        }
    }

    fn gadgets() -> RepoRef {
        RepoRef {
            host: "dev.azure.com".into(),
            slug: "fabrikam-dev/Gadgets/app".into(),
        }
    }

    fn accounts(repos: &[RepoRef]) -> RepoAccounts {
        RepoAccounts {
            accounts: repos
                .iter()
                .map(|repo| Connected {
                    repo: repo.clone(),
                    account: RepoAccount::GhAuth { user: "ada".into() },
                })
                .collect(),
        }
    }

    /// A connected repository's settings keep each field the owner sets, trimmed, with each
    /// keyword once, and its work items default to its own: its project's on Azure Repos,
    /// its issues on GitHub. They are kept owner-only in the profile.
    #[test]
    fn a_connected_repository_keeps_its_inbox_settings() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let accounts = accounts(&[widgets(), gadgets()]);
        std::fs::create_dir_all(&profile.dir).unwrap();
        std::fs::write(
            RepoAccounts::path(&profile.dir),
            serde_json::to_string(&accounts).unwrap(),
        )
        .unwrap();
        let change = RepoChange {
            on: Some(true),
            description: Some("  The widget service  ".into()),
            channels: Some(vec![ChannelRef {
                team: " Widgets ".into(),
                channel: "General".into(),
                ..ChannelRef::default()
            }]),
            keywords: Some(vec!["widget".into(), " Widget ".into(), String::new()]),
            work: Some(true),
            ..RepoChange::default()
        };
        let set = set(&profile, &gadgets(), change).unwrap();
        assert_eq!(set.description, "The widget service");
        assert_eq!(set.keywords, ["widget"]);
        assert_eq!(set.channels[0].team, "Widgets");
        assert!(set.on && set.work);
        assert_eq!(
            set.work_items().unwrap(),
            WorkItems::AzureBoards {
                organization: "fabrikam-dev".into(),
                project: "Gadgets".into(),
                area_paths: Vec::new(),
            }
        );
        let boards = WorkItems::AzureBoards {
            organization: "fabrikam-dev".into(),
            project: "Gadgets".into(),
            area_paths: vec!["Gadgets\\Widgets".into()],
        };
        let change = RepoChange {
            work_items: Some(Some(boards.clone())),
            ..RepoChange::default()
        };
        super::set(&profile, &widgets(), change).unwrap();

        let repos = InboxRepos::load(&profile).unwrap();
        assert_eq!(repos.get(&widgets()).unwrap().work_items().unwrap(), boards);
        assert!(!repos.get(&widgets()).unwrap().on);
        assert_eq!(repos.get(&gadgets()), Some(&set));
        let github = RepoSettings::new(widgets()).work_items().unwrap();
        assert_eq!(
            github,
            WorkItems::Github {
                repo: "contoso-labs/widgets".into()
            }
        );
    }

    /// Only a connected repository gets settings, and a change that isn't valid changes
    /// nothing: a description of more than one line, an area path outside its project, a
    /// GitHub repository that isn't owner/repo, or a channel with no name or ID. Only the
    /// repositories on and still connected are the Inbox's.
    #[test]
    fn only_a_connected_repository_s_valid_settings_are_kept_and_only_those_on_count() {
        let mut repos = InboxRepos::default();
        let connected = accounts(&[widgets()]);
        let error = repos
            .set(&connected, &gadgets(), RepoChange::default())
            .unwrap_err();
        assert!(error.to_string().contains("isn't connected"), "{error}");

        let on = RepoChange {
            on: Some(true),
            description: Some("Widgets".into()),
            ..RepoChange::default()
        };
        repos.set(&connected, &widgets(), on).unwrap();
        let before = repos.clone();
        for change in [
            RepoChange {
                description: Some("two\nlines".into()),
                ..RepoChange::default()
            },
            RepoChange {
                work_items: Some(Some(WorkItems::AzureBoards {
                    organization: "fabrikam-dev".into(),
                    project: "Gadgets".into(),
                    area_paths: vec!["Other\\Team".into()],
                })),
                ..RepoChange::default()
            },
            RepoChange {
                work_items: Some(Some(WorkItems::Github {
                    repo: "not a repo".into(),
                })),
                ..RepoChange::default()
            },
            RepoChange {
                channels: Some(vec![ChannelRef::default()]),
                ..RepoChange::default()
            },
        ] {
            assert!(repos.set(&connected, &widgets(), change).is_err());
            assert_eq!(repos, before);
        }

        assert_eq!(repos.on(&connected).len(), 1);
        assert!(repos.on(&accounts(&[])).is_empty());
        let off = RepoChange {
            on: Some(false),
            ..RepoChange::default()
        };
        repos.set(&connected, &widgets(), off).unwrap();
        assert!(repos.on(&connected).is_empty());
    }

    /// An area path outside its project is refused in words that show it as it was typed, with
    /// one backslash and no quotes escaped, and the refusal names the area paths as its field,
    /// not the organization or the project; a wrong organization, project or GitHub repository
    /// names its own field.
    #[test]
    fn a_wrong_area_path_is_refused_as_typed_naming_the_area_paths_field() {
        let mut repos = InboxRepos::default();
        let connected = accounts(&[widgets()]);
        let boards = |organization: &str, project: &str, path: &str| RepoChange {
            work_items: Some(Some(WorkItems::AzureBoards {
                organization: organization.into(),
                project: project.into(),
                area_paths: vec![path.into()],
            })),
            ..RepoChange::default()
        };
        let error = repos
            .set(
                &connected,
                &widgets(),
                boards("fabrikam-dev", "Gadgets", "Other\\Team \"A\""),
            )
            .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "“Other\\Team \"A\"” isn't an area path of the project Gadgets: an area path starts \
             with its project's name, like Gadgets\\Team"
        );
        assert_eq!(
            format!("{error:#}").matches('\\').count(),
            2,
            "one backslash each, as typed"
        );
        assert_eq!(Invalid::field_of(&error), Some("work_items.area_paths"));

        let mut field = |change: RepoChange| {
            let error = repos.set(&connected, &widgets(), change).unwrap_err();
            Invalid::field_of(&error)
        };
        assert_eq!(
            field(boards("-bad", "Gadgets", "Gadgets")),
            Some("work_items.organization")
        );
        assert_eq!(
            field(boards("fabrikam-dev", "Bad/Project", "Bad/Project")),
            Some("work_items.project")
        );
        let github = RepoChange {
            work_items: Some(Some(WorkItems::Github {
                repo: "not a repo".into(),
            })),
            ..RepoChange::default()
        };
        assert_eq!(field(github), Some("work_items.repo"));
        let unconnected = repos
            .set(&connected, &gadgets(), RepoChange::default())
            .unwrap_err();
        assert_eq!(Invalid::field_of(&unconnected), None);
        assert!(repos.repos.is_empty());
    }

    /// A repository's Teams channel named without its IDs takes them from the channel the
    /// stand-in looked up: by its team's and its own names in any case, by its channel's ID,
    /// or by its name alone when one looked-up channel has it. Its own IDs win; a name two
    /// teams' channels have, or one the stand-in hasn't looked up, gives none.
    #[test]
    fn a_repository_s_channel_takes_its_ids_from_the_stand_in_s_looked_up_channel() {
        let listed = |team: &str, team_id: &str, channel: &str, channel_id: Option<&str>| {
            crate::standin::channels::Channel {
                team: team.into(),
                team_id: Some(team_id.into()),
                channel: channel.into(),
                channel_id: channel_id.map(Into::into),
                ..crate::standin::channels::Channel::default()
            }
        };
        let stand_in = [
            listed("Widgets", "t-w", "General", Some("19:w-general")),
            listed("Widgets", "t-w", "Releases", Some("19:w-releases")),
            listed("Gadgets", "t-g", "General", Some("19:g-general")),
            listed("Gadgets", "t-g", "Unresolved", None),
        ];
        let named = |team: &str, channel: &str| ChannelRef {
            team: team.into(),
            channel: channel.into(),
            ..ChannelRef::default()
        };
        let ids = |team: &str, channel: &str| Some((team.to_owned(), channel.to_owned()));

        assert_eq!(
            named("widgets", "GENERAL").ids(&stand_in),
            ids("t-w", "19:w-general")
        );
        assert_eq!(
            named("", "Releases").ids(&stand_in),
            ids("t-w", "19:w-releases")
        );
        assert_eq!(named("", "General").ids(&stand_in), None);
        assert_eq!(named("Gadgets", "Unresolved").ids(&stand_in), None);
        assert_eq!(named("Other", "General").ids(&stand_in), None);
        let by_id = ChannelRef {
            channel_id: Some("19:g-general".into()),
            ..ChannelRef::default()
        };
        assert_eq!(by_id.ids(&stand_in), ids("t-g", "19:g-general"));
        assert_eq!(by_id.ids(&[]), None);
        let own = ChannelRef {
            team_id: Some("t-own".into()),
            channel_id: Some("19:own".into()),
            ..named("Widgets", "General")
        };
        assert_eq!(own.ids(&stand_in), ids("t-own", "19:own"));
    }
}
