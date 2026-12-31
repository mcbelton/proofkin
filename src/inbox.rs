//! The Inbox (#2192): what people ask the owner for in Teams, mail, GitHub and Azure Boards,
//! gathered into requests that wait for the owner. This part keeps them:
//!
//! - an [`Item`] is one message or notification as the Inbox keeps it: its source, its ID
//!   there, when it was asked, its sender, where it was asked, its subject and its text, cut
//!   and with secrets redacted (see [`crate::redact`]), and the refs found in it: the work
//!   items, pull requests, issues and repositories it links to or names (see [`refs`]);
//! - items with the same ref join one [`requests::Request`], which remembers every place it
//!   was asked, its state, its triage and the owner's grades of it. One that needs action
//!   waits for the owner: nothing acts on it. One whose pull request, issue or work item ended
//!   or no longer asks the owner is done elsewhere (see [`sources::elsewhere`]);
//! - each connected repository's Inbox settings (see [`repos`]);
//! - the sources that feed it, Teams, mail, GitHub notifications and Azure Boards, each with
//!   its checkpoint and its share of a daily budget (see [`sources`]);
//! - triage, which sorts each request once, and again when it changes: cheap rules first,
//!   then the owner's model, given the request as data only; and the owner's grades of it,
//!   counted per kind (see [`triage`]);
//! - the handlers the owner configures for the kinds triage names, which run on the requests
//!   of their kind and propose the actions they may take, by Proofkin's rules (see
//!   [`actions`]);
//! - how the requests show, to the owner alone: `proofkin inbox`, and the web UI's API (see
//!   [`view`]);
//! - a daily digest to the owner, by mail or in Teams (see [`digest`]).
//!
//! The Inbox is the owner's: a digital worker has none (see [`owners_only`]).
//!
//! The requests stay on the owner's machine, in owner-only files of the profile's `inbox`
//! folder: they are never sent to peers, and never go into evidence runs or the audit log. An
//! item is kept no longer than the stand-in log's retention period (see
//! [`crate::standin::StandIn::retention`]), and a handler's run too; the agent removes the
//! rest when it starts and once a day (see [`keep_pruned`]). A request the owner deleted is
//! kept whole only until its Undo window ends, across restarts; then only hashes of what it
//! was about are kept, until the retention period ends (see [`requests::Gone`] and
//! [`keep_deletes_purged`]).

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::profile::Profile;
use crate::redact::redact;
use crate::repo_account::Connected;
use crate::store::FileLock;

pub mod actions;
pub mod digest;
pub mod refs;
pub mod repos;
pub mod requests;
pub mod sources;
pub mod triage;
pub mod view;

pub use refs::Ref;
pub use repos::{ChannelRef, InboxRepos, RepoChange, RepoSettings, WorkItems};
pub use requests::{
    Added, Archived, Back, Deleted, DoneElsewhere, Each, Fact, Gone, Grade, Held, Place, Reason,
    Request, Requests, Snooze, State, Triage, UNDO_MS, Verdict, Watch,
};

/// A day, in seconds.
const DAY_SECS: u64 = 24 * 60 * 60;

/// The most of an item's text kept, in characters.
pub const MAX_TEXT_CHARS: usize = 4000;
/// The most of an item's subject kept, in characters.
pub const MAX_SUBJECT_CHARS: usize = 300;
/// The most of an item's ID, sender and where it was asked kept, in characters each.
const MAX_NAME_CHARS: usize = 300;
/// The longest link to an item's source kept, in characters: a longer one isn't kept, as a cut
/// link would lead nowhere.
const MAX_LINK_CHARS: usize = 2000;
/// The most refs an item keeps.
pub const MAX_REFS: usize = 20;

/// Where an item came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// Teams: an @mention, a 1:1 chat or a listed place, read by the stand-in's watcher.
    Teams,
    /// New mail in the owner's inbox, read through Work IQ.
    Mail,
    /// A GitHub notification.
    Github,
    /// An Azure Boards work item, or an Azure Repos pull request.
    AzureBoards,
}

impl Source {
    /// Its name, as the Inbox shows it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Teams => "Teams",
            Self::Mail => "mail",
            Self::Github => "GitHub",
            Self::AzureBoards => "Azure Boards",
        }
    }
}

/// How an item asks the owner directly (#2669): what brings back a request they ignored (see
/// [`requests::Requests::add`]). An item without one is chatter: a comment, a reply, a channel
/// message that doesn't name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// An @mention of the owner: in Teams, or an Outlook @mention in mail.
    Mention,
    /// A review requested of the owner: on GitHub, or a pull request in Azure Repos that lists
    /// them as a reviewer.
    ReviewRequest,
    /// A message to the owner alone: in their 1:1 Teams chat, or mail to them only.
    DirectMessage,
    /// An issue, pull request or work item assigned to the owner.
    Assignment,
}

impl Ask {
    /// What it was, in words: "a new mention".
    pub fn words(self) -> &'static str {
        match self {
            Self::Mention => "a new mention",
            Self::ReviewRequest => "a new review request",
            Self::DirectMessage => "a new message to you alone",
            Self::Assignment => "a new assignment",
        }
    }
}

/// Who sent an item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sender {
    /// Their ID: an email address, a Teams user ID or a login.
    pub id: String,
    /// Their name, as they showed.
    pub name: String,
}

/// An item as a source read it, before the Inbox keeps it (see [`Item::keep`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrived {
    /// Its ID in its source: the message's, the notification's or the work item's.
    pub id: String,
    /// When it was asked, in seconds since the Unix epoch.
    pub at: u64,
    pub sender: Sender,
    /// Where it was asked: the chat's or channel's ID, the mail folder, or the repository.
    pub place: String,
    /// Where it was asked, as the owner reads it, when the place is an ID that means nothing
    /// to them: a Teams chat's or channel's name (#2564), like `your chat with Ana`.
    pub place_name: Option<String>,
    /// A link that opens it in its source, if the source gave one.
    pub link: Option<String>,
    pub subject: String,
    pub text: String,
    /// The refs its source knows it is about, such as a notification's pull request; the
    /// refs found in its subject, text and link are added to them.
    pub refs: Vec<Ref>,
    /// The connected repository whose account read it, to act with later: a GitHub
    /// notification's, or an Azure Boards work item's or pull request's.
    pub account: Option<Connected>,
    /// Whether it is mail that has the owner on its Cc line only, not on its To line.
    pub cc_only: bool,
    /// Whether the owner already answered it: they wrote after it in its Teams chat or
    /// thread (see [`requests::Requests::answered`]).
    pub answered: bool,
    /// How it asks the owner directly, if it does (see [`Ask`]).
    pub ask: Option<Ask>,
    /// What its source says it is about for the owner, even when it doesn't ask again itself:
    /// a GitHub notification's review request or assignment, a comment on it included. Done
    /// elsewhere reads whether that still holds (#2892).
    pub standing_ask: Option<Ask>,
    /// A mail's conversation (Microsoft Graph's `conversationId`): its reply drafts read it.
    pub conversation: Option<String>,
}

/// One message or notification, as the Inbox keeps it: cut, with secrets redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub source: Source,
    /// Its ID in its source.
    pub id: String,
    /// When it was asked, in seconds since the Unix epoch.
    pub at: u64,
    /// When the Inbox kept it, in seconds since the Unix epoch: its retention counts from then.
    pub seen: u64,
    pub sender: Sender,
    /// Where it was asked.
    #[serde(rename = "where")]
    pub place: String,
    /// Where it was asked, in words (see [`Arrived::place_name`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_name: Option<String>,
    /// A link that opens it in its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub subject: String,
    /// Its text, at most [`MAX_TEXT_CHARS`] characters.
    pub text: String,
    /// The work items, pull requests, issues and repositories it is about, at most
    /// [`MAX_REFS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<Ref>,
    /// The connected repository whose account read it (see [`Arrived::account`]); never a
    /// token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Connected>,
    /// Whether it is mail with the owner on its Cc line only (see [`Arrived::cc_only`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub cc_only: bool,
    /// Whether the owner already answered it (see [`Arrived::answered`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub answered: bool,
    /// How it asks the owner directly, if it does (see [`Arrived::ask`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
    /// What its source says it is about for the owner (see [`Arrived::standing_ask`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_ask: Option<Ask>,
    /// A mail's conversation (see [`Arrived::conversation`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Item {
    /// `arrived` from `source`, as the Inbox keeps it at `seen`: secrets redacted from each of
    /// its texts, then each cut; its refs, those its source gave first, then those found in
    /// its subject, its whole text and its link (see [`refs::find`]).
    pub fn keep(source: Source, arrived: Arrived, seen: u64) -> Self {
        let subject = redacted(&arrived.subject);
        let text = redacted(&arrived.text);
        let link = arrived
            .link
            .as_deref()
            .map(redacted)
            .filter(|link| !link.is_empty() && link.chars().count() <= MAX_LINK_CHARS);
        let mut refs = arrived.refs;
        for found in [&subject, &text]
            .into_iter()
            .chain(link.as_ref())
            .flat_map(|text| refs::find(text))
        {
            if !refs.contains(&found) {
                refs.push(found);
            }
        }
        refs.truncate(MAX_REFS);
        Self {
            source,
            id: cut(&redacted(&arrived.id), MAX_NAME_CHARS),
            at: arrived.at,
            seen,
            sender: Sender {
                id: cut(&redacted(&arrived.sender.id), MAX_NAME_CHARS),
                name: cut(&redacted(&arrived.sender.name), MAX_NAME_CHARS),
            },
            place: cut(&redacted(&arrived.place), MAX_NAME_CHARS),
            place_name: arrived
                .place_name
                .as_deref()
                .map(|name| cut(&redacted(name), MAX_NAME_CHARS))
                .filter(|name| !name.is_empty()),
            link,
            subject: cut(&subject, MAX_SUBJECT_CHARS),
            text: cut(&text, MAX_TEXT_CHARS),
            refs,
            account: arrived.account,
            cc_only: arrived.cc_only,
            answered: arrived.answered,
            ask: arrived.ask,
            standing_ask: arrived.standing_ask,
            conversation: arrived
                .conversation
                .filter(|id| !id.trim().is_empty() && id.chars().count() <= MAX_LINK_CHARS),
        }
    }

    /// Whether it is the same message as `other`: the same ID in the same source.
    pub fn same(&self, other: &Self) -> bool {
        self.source == other.source && self.id == other.id
    }

    /// Where it was asked, as the owner reads it (see [`Place::shown`]).
    pub fn place_shown(&self) -> String {
        let place = Place {
            source: self.source,
            place: &self.place,
            name: self.place_name.as_deref(),
            link: None,
            at: self.at,
        };
        place.shown()
    }
}

/// `text` with its secrets redacted.
fn redacted(text: &str) -> String {
    redact(text).0
}

/// `text`, trimmed, cut to at most `max` characters, the last an ellipsis when it was cut.
fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(max.saturating_sub(1)).collect();
    kept.push('…');
    kept
}

/// Takes the lock on the Inbox's file at `path`, making its folder first, owner-only (0700 on
/// Unix), so that changes from separate processes never overwrite each other.
fn lock(path: &Path) -> Result<FileLock> {
    let dir = path.parent().context("the Inbox's file has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("making {} owner-only", dir.display()))?;
    }
    FileLock::acquire(path)
}

/// The JSON file at `path`, or its default when there is none yet.
pub(crate) fn read<T: Default + serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes `value` to `path` atomically as JSON, owner-only.
pub(crate) fn write<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    crate::store::write_atomic_private(path, text.as_bytes())
}

/// Refuses `profile` if it is a digital worker: the Inbox is its owner's alone.
pub fn owners_only(profile: &Profile) -> Result<()> {
    if let Some(owner) = &profile.config.owner {
        anyhow::bail!(
            "'{}' is a digital worker of '{owner}': the Inbox is its owner's alone; use it on \
             '{owner}'",
            profile.name
        );
    }
    Ok(())
}

/// [`requests::prune`] now, with the retention period of `profile`'s stand-in log, and the
/// handlers' runs with it (see [`actions::prune`]). Returns how many items it removed.
pub fn prune_now(profile: &Profile) -> Result<usize> {
    let standin = crate::standin::StandIn::load(&profile.standin_path())?;
    let now = crate::standin::log::retention_now();
    let removed = requests::prune(profile, now, standin.retention_secs())?;
    actions::prune(profile, now, standin.retention_secs())?;
    Ok(removed)
}

/// Prunes `profile`'s Inbox now and then once a day, for as long as the agent runs (see
/// [`prune_now`]). A failure is reported, and the next day's try goes ahead.
pub async fn keep_pruned(profile: Profile) {
    loop {
        match prune_now(&profile) {
            Ok(0) => {}
            Ok(removed) => println!(
                "inbox: removed {removed} item{} older than the retention period",
                if removed == 1 { "" } else { "s" }
            ),
            Err(e) => eprintln!("warning: could not prune the Inbox: {e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(DAY_SECS)).await;
    }
}

/// Deletes for good each of `profile`'s deleted requests once its Undo window ends, for as long
/// as the agent runs (see [`requests::purge_deleted`]): those whose window ended while it was
/// down at once, then each when its window ends, woken by a new delete. A failure is reported,
/// and it tries again within the window's length.
pub async fn keep_deletes_purged(profile: Profile) {
    let window = requests::UNDO_MS / 1000;
    loop {
        let now = crate::runs::unix_now();
        let next = match requests::purge_deleted(&profile, now) {
            Ok((purged, next)) => {
                if purged > 0 {
                    println!(
                        "inbox: deleted {purged} request{} for good, its time to undo ended",
                        if purged == 1 { "" } else { "s" }
                    );
                }
                next
            }
            Err(e) => {
                eprintln!("warning: could not delete the Inbox's deleted requests: {e:#}");
                None
            }
        };
        let wait = next.map_or(window, |next| next.saturating_sub(now).clamp(1, window));
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            _ = requests::PURGE.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrived(text: &str) -> Arrived {
        Arrived {
            id: "msg-1".into(),
            at: 1_000,
            sender: Sender {
                id: "ada@example.com".into(),
                name: "Ada".into(),
            },
            place: "chat-1".into(),
            place_name: None,
            link: None,
            subject: "A review".into(),
            text: text.into(),
            refs: Vec::new(),
            account: None,
            cc_only: false,
            answered: false,
            ask: None,
            standing_ask: None,
            conversation: None,
        }
    }

    /// An item keeps its texts with secrets redacted, then cut: its text to 4,000 characters,
    /// ending in an ellipsis. A secret past the cut is redacted too, and the refs come from
    /// the whole text, the part past the cut included.
    #[test]
    fn an_item_keeps_its_text_cut_with_secrets_redacted() {
        let token = format!("ghp_{}", "a".repeat(36));
        let tail = "https://github.com/contoso-labs/widgets/pull/12";
        let text = format!("token {token} {} {token} {tail}", "x".repeat(5000));
        let mut arrived = arrived(&text);
        arrived.subject = format!("password={token}");
        arrived.link = Some(format!("https://example.com/x?sig={}", "b".repeat(40)));
        let item = Item::keep(Source::Mail, arrived, 2_000);

        assert_eq!(item.text.chars().count(), MAX_TEXT_CHARS);
        assert!(item.text.ends_with('…'), "{}", item.text);
        assert!(item.text.starts_with("token [REDACTED:github-token] x"));
        assert!(!item.text.contains("ghp_"), "{}", item.text);
        assert_eq!(item.subject, "password=[REDACTED:password]");
        assert_eq!(
            item.link.as_deref(),
            Some("https://example.com/x?sig=[REDACTED:azure-sas]")
        );
        assert_eq!(
            item.refs,
            [Ref::PullRequest {
                repo: "github.com/contoso-labs/widgets".into(),
                number: 12,
            }]
        );
        assert_eq!((item.at, item.seen), (1_000, 2_000));
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(json["where"], "chat-1");
        assert_eq!(json["source"], "mail");
    }

    /// The refs a source gives come first, then those found in the subject, text and link,
    /// each once.
    #[test]
    fn an_item_keeps_its_sources_refs_then_those_found_once_each() {
        let given = Ref::Issue {
            repo: "github.com/contoso-labs/widgets".into(),
            number: 3,
        };
        let mut arrived = arrived("see AB#77 and AB#77");
        arrived.refs = vec![given.clone()];
        arrived.subject = "AB#77 https://github.com/contoso-labs/widgets/issues/3".into();
        let item = Item::keep(Source::Teams, arrived, 2_000);
        let work_item = Ref::WorkItem {
            organization: None,
            id: 77,
        };
        assert_eq!(item.refs, [given, work_item]);
    }
}
