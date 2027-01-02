//! Who a code owner is in Teams and mail (#4783): for a login on a host, the name and the
//! address the owner confirmed. They are kept once for the profile, for all its repositories,
//! in [`FILE`] in the owner's profile on the boss, owner-only.
//!
//! An address counts only when the directory of the Work IQ account's organization has a member
//! with it ([`check`]), and is never guessed from a login or taken from a commit. The entry
//! found there is whom a message in Teams mentions. Removing a person ([`remove`]) deletes
//! their address, also from the settings history. On Azure Repos the login is an address too, so
//! nothing of them stays there.
//!
//! A CODEOWNERS entry given by email names no login, so it isn't matched with anyone here.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::message::{PullRequest, Rendered, shown_name};
use super::settings::owners_only;
use crate::inbox::repos::Invalid;
use crate::plan::boss_hub::{BossAccount, boss_account};
use crate::profile::Profile;
use crate::pulls::approval_need::ApprovalNeeded;
use crate::pulls::approvals::{self, Reviewer};
use crate::repo_account::{AZURE_HOST, RepoHost, RepoRef};
use crate::settings_history::{self, Origin, Values};
use crate::store::FileLock;
use crate::tracker::GhApi;
use crate::workiq::account::CLI_TENANT;
use crate::workiq::notice;

/// The people's file in the profile's folder.
pub const FILE: &str = "approval-people.json";
/// What the settings history's keys of people start with: `approval_people.HOST/LOGIN`, in
/// lower case.
pub const HISTORY_KEY: &str = "approval_people.";
/// Why the settings history doesn't restore a person.
pub const NOT_RESTORED: &str = "who a code owner is isn't restored from the history, as each \
                                person is confirmed anew: set them again with `proofkin repo \
                                notify people set`";

const MAX_NAME_CHARS: usize = 100;
/// How long reading a repository's CODEOWNERS may take.
const OWNERS_TIMEOUT: Duration = Duration::from_secs(30);

/// Someone the owner confirmed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub host: String,
    pub login: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Their Microsoft Entra object ID, as the directory gave it for `address`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) user_id: Option<String>,
    /// The organization whose directory has them (see [`organization`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    organization: Option<String>,
    /// What a newer version keeps of them.
    #[serde(flatten)]
    newer: Map<String, Value>,
}

impl Person {
    fn is(&self, host: &str, login: &str) -> bool {
        self.host == host_of(host) && self.login.eq_ignore_ascii_case(login)
    }

    fn history_key(&self) -> String {
        let login = self.login.to_ascii_lowercase();
        format!("{HISTORY_KEY}{}/{login}", self.host)
    }

    /// Whom a message of an account in `organization` mentions for them, or why it only names
    /// them.
    pub(super) fn mention(&self, organization: Option<&str>) -> Result<&str, &'static str> {
        match &self.user_id {
            None => Err("no address is confirmed for them"),
            Some(_) if organization.is_none() => Err("no Work IQ account is signed in"),
            Some(_) if self.organization.as_deref() != organization => Err(
                "they were confirmed in another organization than the Work IQ account's: set \
                 them again",
            ),
            Some(id) => Ok(id),
        }
    }

    fn shown(&self, organization: Option<&str>) -> Shown {
        let why_not = self.mention(organization).err();
        Shown {
            host: self.host.clone(),
            login: self.login.clone(),
            name: self.name.clone(),
            address: self.address.clone(),
            mentioned: why_not.is_none(),
            why_not,
        }
    }
}

/// `host` as people are kept by it: every host of Azure Repos is one.
fn host_of(host: &str) -> String {
    match RepoHost::of_host(host) {
        RepoHost::AzureRepos => AZURE_HOST.to_owned(),
        RepoHost::Github => host.trim().to_ascii_lowercase(),
    }
}

/// The organization of `profile`'s Work IQ account: its tenant, or its address's domain when
/// the sign-in doesn't say the tenant. None without an account.
pub(super) fn organization(profile: &Profile) -> Option<String> {
    let (_, account) = profile.workiq_account().ok()?;
    let tenant = account.tenant_id.trim();
    if !tenant.is_empty() && tenant != CLI_TENANT {
        return Some(tenant.to_ascii_lowercase());
    }
    let domain = account.upn.rsplit_once('@').map(|(_, domain)| domain);
    Some(domain.unwrap_or(CLI_TENANT).to_ascii_lowercase())
}

/// A person as the web UI and the CLI show them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shown {
    pub host: String,
    pub login: String,
    pub name: String,
    pub address: Option<String>,
    /// Messages in Teams mention them where they can approve.
    pub mentioned: bool,
    /// Why messages only name them.
    pub why_not: Option<&'static str>,
}

impl Shown {
    pub fn describe(&self) -> String {
        let address = self.address.as_deref().unwrap_or("no address");
        let (login, host, name) = (&self.login, &self.host, &self.name);
        let mut text = format!("{login} on {host}: {name}, {address}\n");
        if let Some(why) = self.why_not {
            let _ = writeln!(text, "  messages name them without a mention: {why}");
        }
        text
    }
}

/// The people the owner confirmed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct People {
    #[serde(default)]
    people: Vec<Person>,
    /// What a newer version keeps beside them.
    #[serde(flatten)]
    newer: Map<String, Value>,
}

impl People {
    pub fn path(profile: &Profile) -> PathBuf {
        profile.dir.join(FILE)
    }

    pub fn load(profile: &Profile) -> Result<Self> {
        crate::inbox::read(&Self::path(profile))
    }

    pub(super) fn find(&self, host: &str, login: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.is(host, login))
    }

    /// Each person's value in the settings history.
    fn values(&self) -> Values {
        let value = |person: &Person| json!({ "name": person.name, "address": person.address });
        self.people
            .iter()
            .map(|person| (person.history_key(), value(person)))
            .collect()
    }

    /// Gives those of `needed` the owner confirmed their name in `pull`, its message's facts,
    /// and a mention where an account in `organization` can mention them.
    fn name(
        &self,
        organization: Option<&str>,
        repo: &RepoRef,
        needed: &ApprovalNeeded,
        pull: &mut PullRequest,
    ) {
        for (known, named) in needed.people.iter().zip(&mut pull.people) {
            if known.team {
                continue;
            }
            if let Some(person) = self.find(&repo.host, &known.name) {
                named.name = person.name.clone();
                named.user_id = person.mention(organization).ok().map(str::to_owned);
                named.login = Some(person.login.clone());
            }
        }
    }
}

/// The name of someone whom `message`, of `repo`, names as the owner confirmed them, and who
/// isn't confirmed like that in `profile` any more.
pub(super) fn changed_since(
    profile: &Profile,
    repo: &RepoRef,
    message: &Rendered,
) -> Result<Option<String>> {
    if message.confirmed.is_empty() {
        return Ok(None);
    }
    let (known, organization) = (People::load(profile)?, organization(profile));
    let changed = message.confirmed.iter().find(|person| {
        let login = person.login.as_deref().unwrap_or_default();
        !known.find(&repo.host, login).is_some_and(|now| {
            shown_name(&now.name) == person.name
                && now.mention(organization.as_deref()).ok() == person.user_id.as_deref()
        })
    });
    Ok(changed.map(|person| person.name.clone()))
}

/// The facts of `needed`, of `repo`, for the message that asks for it, with whom the owner of
/// `profile` confirmed. While the people can't be read, they stay plain names: that never keeps
/// a message from being sent.
pub(super) fn message(profile: &Profile, repo: &RepoRef, needed: &ApprovalNeeded) -> PullRequest {
    let mut pull = needed.message();
    let known = profile
        .reload()
        .and_then(|profile| Ok((People::load(&profile)?, organization(&profile))));
    match known {
        Ok((people, organization)) => {
            people.name(organization.as_deref(), repo, needed, &mut pull);
        }
        Err(error) => eprintln!("messages to code owners name people by login: {error:#}"),
    }
    pull
}

/// Who the owner says a login is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    pub host: String,
    pub login: String,
    pub name: String,
    /// Left out, they are named in messages but not mentioned, and get no mail.
    #[serde(default)]
    pub address: Option<String>,
}

/// A person that was checked, for the owner to confirm.
pub struct Checked {
    person: Person,
    /// Who the login was before.
    before: Option<Person>,
    /// What the owner confirms.
    pub says: String,
}

fn invalid(field: &'static str, why: impl Into<String>) -> anyhow::Error {
    let why = why.into();
    anyhow!(Invalid { field, why })
}

/// `host` and `login` as people are kept by them, when one person can have that login there.
fn account_of(host: &str, login: &str) -> Result<(String, String)> {
    let (host, login) = (host_of(host), login.trim());
    if !crate::trust::host_ok(&host) {
        return Err(invalid(
            "host",
            format!("“{host}” isn't a host's name, such as github.com"),
        ));
    }
    let login = login.strip_prefix('@').unwrap_or(login);
    if login.contains('/') {
        return Err(invalid(
            "login",
            format!("“{login}” is a team: only a person can be confirmed"),
        ));
    }
    let ok = match RepoHost::of_host(&host) {
        RepoHost::Github => crate::github::login_ok(login),
        // Azure Repos names a person by their sign-in address.
        RepoHost::AzureRepos => crate::chat_actions::is_address(login),
    };
    if !ok {
        return Err(invalid(
            "login",
            format!("“{login}” isn't a login on {host}"),
        ));
    }
    Ok((host, login.to_owned()))
}

fn name_of(name: &str) -> Result<String> {
    let name = name.trim();
    let hidden = |c: char| c.is_control() || crate::hidden::is_format(c);
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(hidden) {
        return Err(invalid(
            "name",
            format!("the name is one line of 1 to {MAX_NAME_CHARS} characters"),
        ));
    }
    // Messages and their log hold the name, and no address.
    let bare = |word: &str| word.trim_matches(|c| "<>()[],;\"".contains(c)).to_owned();
    if name
        .split_whitespace()
        .any(|word| crate::chat_actions::is_address(&bare(word)))
    {
        return Err(invalid(
            "name",
            "the name can't have an email address in it: give that as their address",
        ));
    }
    Ok(name.to_owned())
}

/// Checks whom `given` names, and that an address is a member's of the organization of
/// `profile`'s Work IQ account, as its directory says. It saves nothing: [`save`] does, once
/// the owner confirmed what this says.
pub async fn check(profile: &Profile, given: &Given) -> Result<Checked> {
    owners_only(profile)?;
    let (host, login) = account_of(&given.host, &given.login)?;
    let mut person = Person {
        name: name_of(&given.name)?,
        host,
        login,
        ..Person::default()
    };
    let before = People::load(profile)?
        .find(&person.host, &person.login)
        .cloned();
    let who = format!("{} on {} is {}", person.login, person.host, person.name);
    let address = given.address.as_deref().map(str::trim);
    let mut says = match address.filter(|address| !address.is_empty()) {
        None => format!(
            "{who}, without an address: messages to code owners name them, but don't mention them."
        ),
        Some(address) => {
            if !crate::chat_actions::is_address(address) {
                return Err(invalid(
                    "address",
                    format!("“{address}” isn't an email address"),
                ));
            }
            profile.workiq_account()?;
            let found = crate::workiq::people::member(profile, address).await;
            let member = found
                .map_err(|error| {
                    invalid(
                        "address",
                        format!(
                            "whether {address} is in your organization couldn't be checked, so \
                             nothing was changed: {error:#}"
                        ),
                    )
                })?
                .ok_or_else(|| {
                    invalid(
                        "address",
                        format!(
                            "{address} isn't the address of a member of your Work IQ account's \
                             organization (a guest isn't one), so nothing was changed"
                        ),
                    )
                })?;
            let says = format!(
                "{who}, with the address {}: {} in your organization's directory. Messages to \
                 code owners in Teams mention them where they can approve, and go to them by mail \
                 in repositories where you turn mail on.",
                member.address, member.name
            );
            person.address = Some(member.address);
            person.user_id = Some(member.id);
            person.organization = organization(profile);
            says
        }
    };
    if let Some(before) = before.as_ref().filter(|before| **before != person) {
        let address = before.address.as_deref().unwrap_or("no address");
        let _ = write!(says, " It replaces {}, {address}.", before.name);
    }
    Ok(Checked {
        person,
        before,
        says,
    })
}

/// Saves the person `checked`, whom the owner confirmed, recorded in the settings history as
/// made by `origin`. Refused once the login was changed since it was checked.
pub fn save(profile: &Profile, checked: Checked, origin: &Origin) -> Result<Shown> {
    owners_only(profile)?;
    let Checked { person, before, .. } = checked;
    let path = People::path(profile);
    let _lock = FileLock::acquire(&path)?;
    let mut all: People = crate::inbox::read(&path)?;
    ensure!(
        all.find(&person.host, &person.login) == before.as_ref(),
        "nothing was changed: {} on {} was changed meanwhile, so look at it again",
        person.login,
        person.host
    );
    let was = all.values();
    all.people
        .retain(|other| !other.is(&person.host, &person.login));
    all.people.push(person.clone());
    all.people.sort_by_key(Person::history_key);
    crate::inbox::write(&path, &all)?;
    settings_history::record(&profile.dir, origin, &was, &all.values());
    Ok(person.shown(organization(profile).as_deref()))
}

/// The person that is kept for `login` on `host`.
pub fn kept(profile: &Profile, host: &str, login: &str) -> Result<Person> {
    let (host, login) = account_of(host, login)?;
    let people = People::load(profile)?;
    people.find(&host, &login).cloned().ok_or_else(|| {
        invalid(
            "login",
            format!("no one is confirmed for {login} on {host}"),
        )
    })
}

/// Removes the person of `login` on `host`, and deletes their address, also from the settings
/// history. That keeps that `origin` removed them, unless the login is itself an address.
pub fn remove(profile: &Profile, host: &str, login: &str, origin: &Origin) -> Result<Person> {
    owners_only(profile)?;
    let path = People::path(profile);
    let _lock = FileLock::acquire(&path)?;
    let person = kept(profile, host, login)?;
    // First, so that a failure leaves someone to remove again, not an address no one finds.
    let named_by_address = crate::chat_actions::is_address(&person.login);
    let field = (!named_by_address).then_some("address");
    settings_history::forget(&profile.dir, &person.history_key(), field).context(
        "no one was removed, as their address couldn't be deleted from the settings history",
    )?;
    let mut all: People = crate::inbox::read(&path)?;
    all.people.retain(|other| *other != person);
    crate::inbox::write(&path, &all)?;
    if !named_by_address {
        let was = Values::from([(person.history_key(), json!({ "name": person.name }))]);
        settings_history::record(&profile.dir, origin, &was, &Values::new());
    }
    Ok(person)
}

/// What the API and the CLI answer once `person` was removed.
pub fn removed_json(person: &Person) -> Value {
    json!({ "removed": { "host": person.host, "login": person.login, "name": person.name } })
}

/// How far the people a repository's CODEOWNERS names are confirmed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Owners {
    pub repo: String,
    /// How many people it names.
    pub people: usize,
    pub confirmed: usize,
    /// The confirmed ones without an address, by login.
    pub without_address: Vec<String>,
    /// The ones no one confirmed, by login.
    pub unconfirmed: Vec<String>,
    /// The teams it names, which aren't expanded into their members.
    pub teams: Vec<String>,
    /// Why its CODEOWNERS couldn't be read; the rest is empty then.
    pub unread: Option<String>,
    /// It in words.
    pub text: String,
}

impl Owners {
    fn of(repo: &RepoRef, entries: &[Reviewer], known: &People) -> Self {
        let mut owners = Self {
            repo: repo.to_string(),
            ..Self::default()
        };
        for entry in entries {
            let Reviewer::User(login) = entry else {
                owners.teams.push(entry.name());
                continue;
            };
            owners.people += 1;
            match known.find(&repo.host, login) {
                None => owners.unconfirmed.push(login.clone()),
                Some(person) => {
                    owners.confirmed += 1;
                    if person.address.is_none() {
                        owners.without_address.push(login.clone());
                    }
                }
            }
        }
        owners.text = owners.describe();
        owners
    }

    fn unread(repo: &RepoRef, why: String) -> Self {
        Self {
            repo: repo.to_string(),
            text: format!("The CODEOWNERS of {repo} couldn't be read: {why}"),
            unread: Some(why),
            ..Self::default()
        }
    }

    fn describe(&self) -> String {
        let listed = |count: usize, what: &str, names: &[String]| match names.is_empty() {
            true => format!("{count} {what}"),
            false => format!("{count} {what} ({})", names.join(", ")),
        };
        let without = self.without_address.len();
        let mut text = format!(
            "CODEOWNERS of {}: {} confirmed, {}, {}",
            self.repo,
            self.confirmed,
            listed(without, "without an address", &self.without_address),
            listed(self.unconfirmed.len(), "not confirmed", &self.unconfirmed),
        );
        if !self.teams.is_empty() {
            let _ = write!(
                text,
                "; teams, which are only named: {}",
                self.teams.join(", ")
            );
        }
        text
    }
}

/// How far the owners in `repo`'s CODEOWNERS are confirmed, read with the boss's account.
async fn owners(profile: &Profile, repo: &RepoRef, known: &People) -> Owners {
    if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos {
        let why = "Azure Repos names its reviewers in branch policies, not in CODEOWNERS";
        return Owners::unread(repo, why.to_owned());
    }
    let reading = async {
        let creds = match boss_account(profile, &repo.host, &repo.slug).await? {
            BossAccount::Ready(creds) => creds,
            BossAccount::Missing(why) | BossAccount::Unusable(why) => return Err(anyhow!(why)),
        };
        approvals::all_owners(&GhApi::new(creds), &repo.slug).await
    };
    let read = tokio::time::timeout(OWNERS_TIMEOUT, reading)
        .await
        .unwrap_or_else(|_| Err(anyhow!("it took too long")));
    match read {
        Ok(Some(entries)) => Owners::of(repo, &entries, known),
        Ok(None) => Owners::unread(repo, "its default branch has none".to_owned()),
        Err(error) => Owners::unread(repo, notice::clean(&format!("{error:#}"))),
    }
}

/// The people of a profile, and how far a repository's owners are among them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub people: Vec<Shown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owners: Option<Owners>,
}

impl Listing {
    pub fn describe(&self) -> String {
        let mut text: String = match self.people.is_empty() {
            true => "No one is confirmed: messages to code owners name people by login.\n".into(),
            false => self.people.iter().map(Shown::describe).collect(),
        };
        if let Some(owners) = &self.owners {
            let _ = writeln!(text, "{}", owners.text);
        }
        text
    }
}

/// Everyone the owner of `profile` confirmed, and with `repo`, how far its owners are.
pub async fn list(profile: &Profile, repo: Option<&RepoRef>) -> Result<Listing> {
    let known = People::load(profile)?;
    let organization = organization(profile);
    let shown = |person: &Person| person.shown(organization.as_deref());
    Ok(Listing {
        people: known.people.iter().map(shown).collect(),
        owners: match repo {
            Some(repo) => Some(owners(profile, repo, &known).await),
            None => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(host: &str, login: &str, address: Option<&str>) -> Person {
        Person {
            host: host.into(),
            login: login.into(),
            name: format!("{login} on {host}"),
            address: address.map(str::to_owned),
            user_id: address.map(|_| "a11a0000-0000-4000-8000-00000000a11a".to_owned()),
            organization: address.map(|_| "tenant".to_owned()),
            newer: Map::new(),
        }
    }

    /// #4783: each CODEOWNERS entry is looked up on its repository's host alone. A team is
    /// named apart, and never counted as someone to confirm.
    #[test]
    fn a_repositorys_owners_are_counted_by_who_is_confirmed_on_its_host() {
        let known = People {
            people: vec![
                person("github.com", "alice", Some("ana@contoso.example")),
                person("github.com", "bob", None),
                person("corp.ghe.com", "carol", Some("carol@contoso.example")),
            ],
            newer: Map::new(),
        };
        let entries = [
            Reviewer::User("Alice".into()),
            Reviewer::User("bob".into()),
            Reviewer::User("carol".into()),
            Reviewer::Team {
                org: "acme".into(),
                slug: "web".into(),
            },
        ];
        let repo = RepoRef {
            host: "github.com".into(),
            slug: "acme/web".into(),
        };
        let owners = Owners::of(&repo, &entries, &known);
        assert_eq!((owners.people, owners.confirmed), (3, 2));
        assert_eq!(
            owners.text,
            "CODEOWNERS of github.com/acme/web: 2 confirmed, 1 without an address (bob), 1 not \
             confirmed (carol); teams, which are only named: acme/web"
        );
    }

    /// #4783: on Azure Repos a login is an address, so a removal leaves nothing of the person in
    /// the settings history either, and another person's stays. A name never holds an address.
    #[test]
    fn removing_someone_of_azure_repos_leaves_no_address_of_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        for person in [
            person(
                AZURE_HOST,
                "ana@contoso.example",
                Some("ana@contoso.example"),
            ),
            person("github.com", "bob", None),
        ] {
            let (before, says) = (None, String::new());
            let checked = Checked {
                person,
                before,
                says,
            };
            save(&profile, checked, &Origin::cli()).unwrap();
        }
        let history = || {
            let path = settings_history::History::path(&profile.dir);
            std::fs::read_to_string(path).unwrap()
        };
        assert!(history().contains("ana@contoso.example"));
        remove(&profile, AZURE_HOST, "Ana@contoso.example", &Origin::cli()).unwrap();
        let kept = std::fs::read_to_string(People::path(&profile)).unwrap();
        for text in [kept, history()] {
            assert!(!text.contains("contoso"), "{text}");
            assert!(text.contains("bob"), "{text}");
        }
        assert!(name_of("Ana Silva <ana@contoso.example>").is_err());
        assert_eq!(name_of("Ana @ Web").unwrap(), "Ana @ Web");
    }

    /// #4783: someone confirmed in one organization isn't mentioned by an account of another,
    /// whose directory doesn't have them.
    #[test]
    fn only_someone_of_the_accounts_own_organization_is_mentioned() {
        let ana = person("github.com", "alice", Some("ana@contoso.example"));
        assert!(ana.mention(Some("tenant")).is_ok());
        assert!(ana.mention(Some("fabrikam")).is_err());
        assert!(ana.mention(None).is_err());
        let bob = person("github.com", "bob", None);
        assert!(bob.mention(Some("tenant")).is_err());
    }
}
