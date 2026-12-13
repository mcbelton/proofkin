//! Proofkin's rules for the handlers (#2188), the stand-in's own (#1785): a handler acts only
//! for askers in the owner's organization, and only in places people outside it can't read.
//! They run before any model is asked, on each item of a request that triage's cheap rules
//! keep (see [`crate::inbox::triage::skip`]), and on what the request names:
//!
//! - Teams: the Teams source keeps only messages from people of the owner's organization (see
//!   [`crate::inbox::sources::teams`]). Its chat or channel counts only when everyone who can
//!   read it is in the organization too, by its members, read through Work IQ on the handler's
//!   budget as the stand-in reads them (see [`crate::standin::audience`]): a chat's own, a
//!   standard channel's team's, a private channel's own. A shared channel, and a channel
//!   whose team Proofkin doesn't know, count as read by people outside it.
//! - Mail: its sender is in the owner's organization (see [`mail::in_organization`]), whom a
//!   reply goes to. GitHub's and Azure DevOps' notification mail names no one who asked, so it
//!   doesn't count.
//! - GitHub: a notification names no one who asked either: it counts only for a private
//!   repository, where only people the organization let in ask, as its account reads it.
//! - Azure Boards: the person who changed the work item or opened the pull request is in the
//!   owner's organization, and the repository's project is private, as its account reads it.
//!   A work item in a project other than its repository's doesn't count: Proofkin can't tell
//!   who reads that project.
//!
//! The pull requests, issues and repositories a request's items that count name count only in
//! a connected repository that is private, as its account reads it; a work item only when an
//! Azure Boards item that counts is about it; and the repository triage named, the same way.
//! What doesn't count is left out, each with why, in words that name no one. What a look read
//! of a place or a repository is kept for the rest of the look (see [`Rules`]).
//!
//! Before them, an item asked where the handler doesn't take requests (see
//! [`super::Handler::places`]) is left out, with nothing read of it.

use std::collections::HashMap;

use serde_json::Value;

use super::handlers::Where;
use crate::inbox::sources::{self, MAX_PAGES, Meter, Stop, mail};
use crate::inbox::triage::{self, Owner};
use crate::inbox::{InboxRepos, Item, Ref, Request, Source};
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, Cli, CredentialStore, RepoAccounts, RepoHost};
use crate::standin::StandIn;
use crate::standin::audience::{self, Outside, Outsiders, outside_of};
use crate::standin::channels::{channel_id_ok, team_id_ok};
use crate::standin::chats::{next_link, str_of, values};
use crate::workiq::client::Client;
use crate::workiq::notice::check_chat_id;

/// What a handler may act for in a request, by Proofkin's rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allowed {
    /// The items it may act for, by their place among the request's items, oldest first.
    pub items: Vec<usize>,
    /// The things those items name that people outside the organization can't read.
    pub refs: Vec<Ref>,
    /// The repository triage said the request is about, when outsiders can't read it.
    pub repo: Option<String>,
    /// What was left out, and why.
    pub left_out: Vec<String>,
    /// How many of the items left out were asked where the handler doesn't take requests.
    pub elsewhere: usize,
}

/// Whether a place or a repository counts: when only the owner's organization reads it, or
/// else why not.
pub type Fits = Result<(), String>;

/// Proofkin's rules for the handlers of `profile`'s owner, through one look of the engine.
pub struct Rules<'a> {
    profile: &'a Profile,
    owner: Owner,
    /// The owner's organization in Teams.
    tenant: Option<String>,
    /// The Teams channels Proofkin knows, by their team's ID and their own.
    channels: Vec<(String, String)>,
    accounts: RepoAccounts,
    gh: &'a Cli,
    az: &'a Cli,
    store: &'a dyn CredentialStore,
    /// What this look read of each place and repository.
    known: HashMap<String, Fits>,
    /// The repositories whose readers this look read with their accounts, not yet told.
    read: Vec<String>,
}

impl<'a> Rules<'a> {
    /// The rules for `profile`'s owner, reading repositories with `gh` and `az` and the tokens
    /// in `store`: the channels the stand-in looked up and those of the repositories' Inbox
    /// settings, as the Teams source knows them.
    pub fn new(
        profile: &'a Profile,
        gh: &'a Cli,
        az: &'a Cli,
        store: &'a dyn CredentialStore,
    ) -> anyhow::Result<Self> {
        let standin = StandIn::load(&profile.standin_path())?;
        let repos = InboxRepos::load(profile)?;
        let listed = standin
            .channels
            .iter()
            .filter_map(|channel| Some((channel.team_id.clone()?, channel.channel_id.clone()?)));
        let about = repos
            .repos
            .iter()
            .flat_map(|settings| &settings.channels)
            .filter_map(|channel| channel.ids(&standin.channels));
        let mut channels: Vec<(String, String)> = Vec::new();
        for (team, channel) in listed.chain(about) {
            if !channels.iter().any(|(_, known)| known == &channel) {
                channels.push((team, channel));
            }
        }
        Ok(Self {
            profile,
            owner: Owner::of(profile),
            tenant: audience::tenant(profile),
            channels,
            accounts: RepoAccounts::load(&profile.dir)?,
            gh,
            az,
            store,
            known: HashMap::new(),
            read: Vec::new(),
        })
    }

    /// The owner, as the rules know them.
    pub fn owner(&self) -> &Owner {
        &self.owner
    }

    /// The team of the Teams channel `channel`, as Proofkin knows it (see [`Rules::new`]):
    /// none for a chat, or for a channel it doesn't know.
    pub fn team_of(&self, channel: &str) -> Option<&str> {
        self.channels
            .iter()
            .find(|(_, known)| known.eq_ignore_ascii_case(channel.trim()))
            .map(|(team, _)| team.as_str())
    }

    /// The repositories read with their accounts since this was last asked.
    pub fn take_read(&mut self) -> Vec<String> {
        std::mem::take(&mut self.read)
    }

    /// What a handler that takes requests in `places` (none: everywhere) may act for in
    /// `request` (see the module's documentation), reading Teams' members through `client`,
    /// each call taken from `meter`. Stops at the handler's budget, and when Work IQ fails or
    /// can't be reached.
    pub async fn check(
        &mut self,
        request: &Request,
        places: &[Where],
        client: Option<&Client>,
        meter: &mut Meter<'_>,
    ) -> Result<Allowed, Stop> {
        let mut allowed = Allowed::default();
        for (at, item) in request.items.iter().enumerate() {
            if triage::skip(item, &self.owner).is_some() {
                continue;
            }
            let place = Where::of(item);
            if !places.is_empty() && !places.contains(&place) {
                allowed.elsewhere += 1;
                allowed.left_out.push(format!(
                    "{} item {}: asked in {}, where the handler doesn't take requests",
                    item.source.name(),
                    at + 1,
                    place.describe()
                ));
                continue;
            }
            let fits = match item.source {
                Source::Teams => self.teams(item, client, meter).await?,
                Source::Mail => self.mail(item),
                Source::Github => self.github(item).await,
                Source::AzureBoards => self.azure(item).await,
            };
            match fits {
                Ok(()) => allowed.items.push(at),
                Err(why) => {
                    let name = item.source.name();
                    allowed
                        .left_out
                        .push(format!("{name} item {}: {why}", at + 1));
                }
            }
        }
        if allowed.items.is_empty() {
            return Ok(allowed);
        }
        let mut named: Vec<&Ref> = Vec::new();
        for item in allowed.items.iter().map(|&at| &request.items[at]) {
            for found in &item.refs {
                if !named.iter().any(|known| known.same(found)) {
                    named.push(found);
                }
            }
        }
        for named in named {
            let fits = match named {
                Ref::WorkItem { .. } => {
                    let boards = allowed.items.iter().any(|&at| {
                        let item = &request.items[at];
                        item.source == Source::AzureBoards
                            && item.refs.iter().any(|own| own.same(named))
                    });
                    if boards {
                        Ok(())
                    } else {
                        Err("Proofkin can't tell who can read it".to_owned())
                    }
                }
                Ref::Issue { repo, .. }
                | Ref::PullRequest { repo, .. }
                | Ref::Repository { repo } => self.repository(repo).await,
            };
            match fits {
                Ok(()) => allowed.refs.push(named.clone()),
                Err(why) => allowed.left_out.push(format!("{named}: {why}")),
            }
        }
        let triaged = request.triage.as_ref().and_then(|t| t.repo.as_deref());
        if let Some(repo) = triaged {
            match self.repository(repo).await {
                Ok(()) => allowed.repo = Some(repo.to_owned()),
                Err(why) => allowed.left_out.push(format!("repository {repo}: {why}")),
            }
        }
        Ok(allowed)
    }

    /// Whether the Teams chat or channel `item` was asked in counts.
    async fn teams(
        &mut self,
        item: &Item,
        client: Option<&Client>,
        meter: &mut Meter<'_>,
    ) -> Result<Fits, Stop> {
        self.place(item.place.trim(), client, meter).await
    }

    /// Whether only the owner's organization can read the Teams chat or channel `place` now,
    /// as [`Rules::check`] reads it for an item asked there: `Ok`, or why not, in words. Its
    /// members are read through `client`, each call taken from `meter`.
    pub async fn place(
        &mut self,
        place: &str,
        client: Option<&Client>,
        meter: &mut Meter<'_>,
    ) -> Result<Fits, Stop> {
        let place = place.trim();
        let key = format!("teams {place}");
        if let Some(known) = self.known.get(&key) {
            return Ok(known.clone());
        }
        let Some(tenant) = self.tenant.clone() else {
            return Ok(Err(
                "Proofkin doesn't know your organization's Microsoft 365 tenant, so \
                          it can't tell who can read it; sign in to Work IQ again (proofkin \
                          auth login workiq)"
                    .to_owned(),
            ));
        };
        let Some(client) = client else {
            return Err(Stop::Failed {
                why: "Proofkin couldn't connect to Work IQ to read who can read a Teams chat"
                    .to_owned(),
                wait: 0,
            });
        };
        let team = self
            .channels
            .iter()
            .find(|(_, channel)| channel.eq_ignore_ascii_case(place))
            .map(|(team, _)| team.clone());
        let fits = match team {
            Some(team) => channel_readers(client, meter, &team, place, &tenant).await?,
            None => chat_readers(client, meter, place, &tenant).await?,
        };
        self.known.insert(key, fits.clone());
        Ok(fits)
    }

    /// Whether the mail `item` counts: its sender is in the owner's organization.
    fn mail(&self, item: &Item) -> Fits {
        let sender = item.sender.id.trim();
        if mail::notification(sender) {
            return Err("it is notification mail, which names no one who asked".to_owned());
        }
        if !mail::in_organization(sender, self.owner.domain.as_deref()) {
            return Err("its sender isn't in your organization".to_owned());
        }
        Ok(())
    }

    /// Whether the GitHub notification `item` counts: its repository is private.
    async fn github(&mut self, item: &Item) -> Fits {
        let Some(connected) = &item.account else {
            return Err("Proofkin doesn't know the repository it is about".to_owned());
        };
        self.repository(&connected.repo.to_string()).await
    }

    /// Whether the Azure Boards work item or pull request `item` counts: the person who changed
    /// or opened it is in the owner's organization, and its repository's project is private.
    async fn azure(&mut self, item: &Item) -> Fits {
        if !mail::in_organization(&item.sender.id, self.owner.domain.as_deref()) {
            return Err("the person who changed it isn't in your organization".to_owned());
        }
        let Some(connected) = &item.account else {
            return Err("Proofkin doesn't know the repository it is about".to_owned());
        };
        let repo = connected.repo.to_string();
        let place = item.place.trim();
        if !place.eq_ignore_ascii_case(&repo) {
            // A work item: it was asked in its project, which must be its repository's.
            let project = AzureRepo::of_linked(&connected.repo.host, &connected.repo.slug)
                .map(|azure| format!("{}/{}", azure.organization, azure.project));
            if !project.is_ok_and(|project| project.eq_ignore_ascii_case(place)) {
                return Err(format!(
                    "Proofkin can't tell who can read the project {place}"
                ));
            }
        }
        self.repository(&repo).await
    }

    /// Whether the repository `name` (`host/slug`) counts: it is connected, and private, as
    /// its account reads it.
    async fn repository(&mut self, name: &str) -> Fits {
        let name = name.trim();
        let key = format!("repository {}", name.to_ascii_lowercase());
        if let Some(known) = self.known.get(&key) {
            return known.clone();
        }
        let connected = self
            .accounts
            .accounts
            .iter()
            .find(|connected| connected.repo.to_string().eq_ignore_ascii_case(name))
            .cloned();
        let fits = match connected {
            None => Err(format!(
                "{name} isn't connected, so Proofkin can't tell who can read it"
            )),
            Some(connected) => {
                let cli = match connected.repo.host_kind() {
                    RepoHost::Github => self.gh,
                    RepoHost::AzureRepos => self.az,
                };
                self.read.push(connected.repo.to_string());
                let checked = crate::repo_account::account_for(
                    &self.profile.dir,
                    &connected.repo,
                    self.store,
                    cli,
                )
                .await;
                match checked {
                    Ok(checked) if checked.reach.private => Ok(()),
                    Ok(_) => Err(format!("{name} is public: anyone can read it")),
                    Err(e) => Err(format!("Proofkin couldn't tell who can read {name}: {e:#}")),
                }
            }
        };
        self.known.insert(key, fits.clone());
        fits
    }
}

/// Whether the chat `chat` counts: its members, read through `client`, are all of the
/// organization of the tenant `tenant`.
async fn chat_readers(
    client: &Client,
    meter: &mut Meter<'_>,
    chat: &str,
    tenant: &str,
) -> Result<Fits, Stop> {
    if check_chat_id(chat).is_err() {
        return Ok(Err(Outsiders::Chat(Outside::Unknown).describe()));
    }
    let members = collection(client, meter, &audience::chat_members(chat)).await?;
    Ok(readers(members.as_deref(), tenant, Outsiders::Chat))
}

/// Whether the channel `channel` of the team `team` counts: everyone who can read it, read
/// through `client`, is of the organization of the tenant `tenant`: a standard channel's
/// team's members, a private channel's own. A shared channel doesn't.
async fn channel_readers(
    client: &Client,
    meter: &mut Meter<'_>,
    team: &str,
    channel: &str,
    tenant: &str,
) -> Result<Fits, Stop> {
    let unknown = Err(Outsiders::Channel(Outside::Unknown).describe());
    if !team_id_ok(team) || !channel_id_ok(channel) {
        return Ok(unknown);
    }
    meter.take()?;
    let info = audience::channel_info(team, channel);
    let got = sources::fetch(client, &[info.as_str()]).await?;
    let kind = got
        .first()
        .and_then(|data| data.as_ref().ok())
        .and_then(|data| str_of(data, "membershipType"))
        .map(str::to_ascii_lowercase);
    let members = match kind.as_deref() {
        Some("standard") => audience::team_members(team),
        Some("private") => audience::channel_members(team, channel),
        Some("shared") => {
            return Ok(Err(
                "people outside your organization may read this channel (it is \
                           a shared channel, which a handler doesn't act in)"
                    .to_owned(),
            ));
        }
        _ => return Ok(unknown),
    };
    let members = collection(client, meter, &members).await?;
    Ok(readers(members.as_deref(), tenant, Outsiders::Channel))
}

/// Whether `members`, the people who can read a place, are all of the organization of the
/// tenant `tenant`; members not read count as people outside it.
fn readers(members: Option<&[Value]>, tenant: &str, place: fn(Outside) -> Outsiders) -> Fits {
    let outside = match members {
        Some(members) => outside_of(members, tenant),
        None => Some(Outside::Unknown),
    };
    match outside {
        None => Ok(()),
        Some(why) => Err(place(why).describe()),
    }
}

/// The items of the Microsoft Graph collection at `path`, read through `client`, each page a
/// call taken from `meter`, following its next links for at most [`MAX_PAGES`] pages: all of
/// them, or none when Microsoft Graph didn't give them all.
async fn collection(
    client: &Client,
    meter: &mut Meter<'_>,
    path: &str,
) -> Result<Option<Vec<Value>>, Stop> {
    let mut items = Vec::new();
    let mut url = path.to_owned();
    for _ in 0..MAX_PAGES {
        meter.take()?;
        let got = sources::fetch(client, &[url.as_str()]).await?;
        let Some(Ok(data)) = got.into_iter().next() else {
            return Ok(None);
        };
        let Ok(page) = values(&data) else {
            return Ok(None);
        };
        items.extend(page.iter().cloned());
        if data.get("@odata.nextLink").is_none() {
            return Ok(Some(items));
        }
        match next_link(&data, path) {
            Some(next) => url = next,
            None => return Ok(None),
        }
    }
    Ok(None)
}
