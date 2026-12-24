//! The Inbox's requests: `inbox/requests.json` in the owner's profile, owner-only. Items with
//! the same ref join one request (see [`Requests::add`]), which remembers every place it was
//! asked (see [`Request::places`]), its state, its triage and the owner's grades of it.
//!
//! A request is triaged once, and again each time it changes: an item joins it, or one leaves
//! it at the end of its retention (see [`Request::needs_triage`]). Triage that says it needs
//! action makes it wait for the owner ([`State::Waiting`]): nothing acts on it. The owner can
//! ignore it, or have it triaged again. An ignored request stays ignored through chatter, but a
//! new direct ask brings it back (#2669): an item that @mentions the owner, requests their
//! review, writes to them alone or assigns them something (see [`super::Ask`]) makes it wait
//! for them again, to be triaged again, and it says who asked (see [`Back`]). The owner can also
//! stop ignoring it themselves (see [`Requests::unignore`]). The owner can also snooze it
//! (#2621): it leaves the list until a time, or until something new comes to it, and then comes
//! back on its own (see [`Snooze`]).
//!
//! The owner can mark a request done (#3566, see [`Requests::done`]). It leaves the counts
//! but stays until its retention ends. Undo restores its own prior state; a new direct ask
//! brings it back to wait for the owner, as it does an ignored request.
//!
//! A request waiting or new whose pull request merged or closed, whose review is no longer
//! requested of the owner, or whose issue or work item closed or is no longer assigned to them
//! is done elsewhere (#2892, see [`State::DoneElsewhere`] and [`Requests::done_elsewhere`]): it
//! leaves the counts and stays until its retention ends. The owner can bring it back (see
//! [`Requests::unignore_at`]), and then only what happens after that moves it again; a new
//! direct ask brings it back too. A handler's follow that
//! stops at its bounds hands its request over to the owner, and so does a built-in handler that
//! declines one, such as a pull request too big to review (see [`Held`]).
//!
//! An item is kept no longer than the retention period, counted from when the Inbox kept it;
//! a request goes with its last item, and a grade at the end of its own retention (see
//! [`Requests::prune`]).
//!
//! The owner can archive a request (#3523, see [`State::Archived`]): it leaves every other list
//! and every count, keeping its items, triage and grades until the retention period ends, and
//! [`Requests::unarchive`] returns it to the state it had; a new direct ask brings it back, as
//! it does an ignored one. The owner can delete requests, one, many, or all of a state (see
//! [`Requests::delete`] and [`Requests::delete_in`]): each leaves every list and count at once,
//! and is kept whole, marked with when, until its Undo window of [`UNDO_MS`] ends, across
//! restarts, so that [`Requests::undo_delete`] brings it back exactly. Then it goes, with its
//! items, triage and grades, and what the handlers kept of it: their runs, follows and answers
//! (see [`purge_deleted`]). Only the hashes of its refs that join requests and of its items'
//! IDs are kept, until the retention period ends (see [`Gone`]), so that chatter about it stays
//! out; a new direct ask still comes in, as a new request. A request a handler's run or a
//! follow still works on isn't deleted, and says why (see [`delete`]).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Ask, Item, Ref, Source, cut, redacted};
use crate::audit::{AuditLog, InboxDoneEvent, InboxDoneRecord, InboxFrom};
use crate::profile::Profile;

/// The requests' file in the Inbox's folder.
pub const FILE: &str = "requests.json";

/// How long the owner can undo a delete (#3523), in milliseconds: 10 minutes. The one place
/// its length is kept: the web UI's API serves it to the page.
pub const UNDO_MS: u64 = 10 * 60 * 1000;
/// [`UNDO_MS`] in seconds, as the requests count time.
const UNDO_SECS: u64 = UNDO_MS / 1000;

/// What an operation on a list of requests did with each of them, once each, in the order
/// first given: done, or refused with why.
pub type Each = Vec<(String, Result<()>)>;

/// The requests a handler's run or a follow still works on, by ID, each with why it isn't
/// deleted (see [`crate::inbox::actions::at_work`]).
pub type AtWork = BTreeMap<String, String>;

/// The most of a triage's summary and why kept, in characters each.
const MAX_TRIAGE_CHARS: usize = 1000;

/// Where a request stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Not triaged yet, or asked to be triaged again.
    #[default]
    New,
    /// Triage said it needs action: it waits for the owner.
    Waiting,
    /// Triage said it is for the owner's information, or needs nothing.
    Triaged,
    /// The owner marked it done (see [`Requests::done_at`]).
    Done,
    /// Done elsewhere (#2892): what it is about ended, or no longer asks the owner, as
    /// [`Request::done_elsewhere`] says.
    DoneElsewhere,
    /// The owner ignored it.
    Ignored,
    /// The owner archived it (#3523): it is out of every other list and every count, until they
    /// unarchive it or a new direct ask brings it back (see [`Archived`]).
    Archived,
}

/// The owner archived a request (#3523): what [`Requests::unarchive`] returns it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archived {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The state it had.
    pub was: State,
}

/// A request the owner deleted (#3523), kept whole until its Undo window ends: out of every
/// list and count, so that [`Requests::undo_delete`] brings it back exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleted {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    pub request: Request,
}

impl Deleted {
    /// When its Undo window ends, in seconds since the Unix epoch.
    pub fn ends(&self) -> u64 {
        self.at.saturating_add(UNDO_SECS)
    }
}

/// What the Inbox keeps of a deleted request once its Undo window ended (#3523): the SHA-256 of
/// each name its refs that join requests are kept under (see [`Ref::kept_as`]) and of each of
/// its items' source and ID, never what they say, until the retention period ends. An item
/// about the same thing that doesn't ask the owner directly is left out, as chatter about an
/// ignored request joins it unseen, and keeps it longer, as it would keep that request, with
/// the names of what else it is about, hashed; one read again is left out too. A new direct ask
/// comes in as a new request, and it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gone {
    pub keys: Vec<String>,
    /// When the Inbox last kept one of its items, or left one out, in seconds since the Unix
    /// epoch: its retention counts from then.
    pub seen: u64,
}

impl Gone {
    /// What is kept of `request`.
    fn of(request: &Request) -> Self {
        let mut gone = Self {
            keys: Vec::new(),
            seen: request.last_seen(),
        };
        let names = request
            .refs()
            .into_iter()
            .filter(|r| r.joins())
            .flat_map(Ref::kept_as)
            .chain(request.items.iter().map(item_name));
        gone.keep_names(names);
        gone
    }

    /// Keeps the names of `names` it doesn't have yet, hashed.
    fn keep_names(&mut self, names: impl IntoIterator<Item = String>) {
        for key in names.into_iter().map(|name| hashed(&name)) {
            if !self.keys.contains(&key) {
                self.keys.push(key);
            }
        }
    }

    /// Keeps what it left out of `item`, never what it says: the names its refs that join
    /// requests are kept under and its source and ID, so that chatter about what it named
    /// besides stays out too; and when it was seen.
    fn left_out(&mut self, item: &Item) {
        let refs = item
            .refs
            .iter()
            .filter(|r| r.joins())
            .flat_map(Ref::kept_as);
        self.keep_names(refs.chain(std::iter::once(item_name(item))));
        self.seen = self.seen.max(item.seen);
    }

    /// Whether it has one of `keys`.
    fn has(&self, keys: &[String]) -> bool {
        keys.iter().any(|key| self.keys.contains(key))
    }
}

/// The name `item` is known by among what deleted requests keep: its source and its ID there.
fn item_name(item: &Item) -> String {
    format!("item:{}:{}", item.source.name(), item.id)
}

/// The keys `item`'s refs that join requests are looked up by among what deleted requests keep
/// (see [`Ref::looked_up_as`]).
fn lookups(item: &Item) -> Vec<String> {
    let names = item.refs.iter().filter(|r| r.joins());
    names
        .flat_map(Ref::looked_up_as)
        .map(|name| hashed(&name))
        .collect()
}

/// `name` hashed, as [`Gone`] keeps it: the first 128 bits of its SHA-256, in hexadecimal.
fn hashed(name: &str) -> String {
    let digest = Sha256::digest(format!("proofkin inbox deleted {name}").as_bytes());
    data_encoding::HEXLOWER.encode(&digest[..16])
}

/// Why a request is done elsewhere (#2892).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Its pull request merged.
    Merged,
    /// Its pull request closed without merging.
    Closed,
    /// Its pull request no longer requests the owner's review, nor a team of theirs.
    ReviewNotRequested,
    /// Its issue closed.
    IssueClosed,
    /// Its work item closed.
    WorkItemClosed,
    /// Its issue or work item is no longer assigned to the owner.
    Unassigned,
}

impl Reason {
    /// Its name, as the API and the CLI show it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::ReviewNotRequested => "review_not_requested",
            Self::IssueClosed => "issue_closed",
            Self::WorkItemClosed => "work_item_closed",
            Self::Unassigned => "unassigned",
        }
    }

    /// What happened, in words: "merged", "no longer requests your review".
    pub fn words(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Closed => "closed without merging",
            Self::ReviewNotRequested => "no longer requests your review",
            Self::IssueClosed | Self::WorkItemClosed => "closed",
            Self::Unassigned => "is no longer assigned to you",
        }
    }
}

/// What showed a request was done elsewhere (#2892).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoneElsewhere {
    pub reason: Reason,
    /// What it is about: `github.com/owner/repo#8`, or `organization/project#4521` for a work
    /// item.
    #[serde(rename = "ref")]
    pub what: String,
    /// When, in seconds since the Unix epoch: when it merged or closed, as its source says,
    /// else when Proofkin read it.
    pub at: u64,
}

/// What Proofkin keeps of its reads of what a request is about, for it to be done elsewhere
/// (#2892): no more than times and flags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    /// When it was last read, in seconds since the Unix epoch: a failed read isn't one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<u64>,
    /// When the owner, or a new direct ask, last brought it back from done elsewhere: only
    /// what happens after then moves it again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub back: Option<u64>,
    /// Whether a read since then found it open.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    /// Whether a read since then found it asking the owner again, or the new review request
    /// or assignment that brought it back asks them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
}

impl Watch {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// It came back from done elsewhere at `at`: only what happens after then moves it again.
    fn came_back(&mut self, at: u64) {
        *self = Self {
            read: self.read,
            back: Some(at),
            open: false,
            asked: false,
        };
    }
}

/// What a read found of what a request is about (see [`Requests::done_elsewhere`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    /// What it is about (see [`DoneElsewhere::what`]).
    pub what: String,
    /// How it ended, and when if its source said: none while it is open.
    pub ended: Option<(Reason, Option<u64>)>,
    /// Why it no longer asks the owner, when each thing the request asked of them (a review,
    /// an assignment) is known to be gone.
    pub dropped: Option<Reason>,
    /// Whether one is known to still ask them.
    pub asked: bool,
}

/// What triage said a request needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Action: one of the actions in the catalog.
    Act,
    /// The owner's information only.
    Fyi,
    /// Nothing.
    None,
}

/// What triage said of a request, as the Inbox keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triage {
    pub verdict: Verdict,
    /// The kind of action, from the actions catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The connected repository it is for, as [`crate::repo_account::RepoRef`] shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// What is missing to act on it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// How sure triage was, 0 to 100.
    pub confidence: u8,
    pub summary: String,
    pub why: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The provider and the model that triaged it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The request's revision it triaged (see [`Request::revision`]).
    pub revision: u32,
}

/// The owner's grade of a request's triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grade {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The request's revision whose triage was graded.
    pub revision: u32,
    /// What the triage graded said.
    pub verdict: Verdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Whether its kind was right.
    pub kind_right: bool,
    /// Whether its repository was right.
    pub repo_right: bool,
    /// The kind the owner says was right, when triage's was wrong (#2564): a kind of the
    /// actions catalog, or a verdict that names no kind (`act`, `fyi` or `none`). Triage reads
    /// it when it triages the request again (see [`super::triage::prompt`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_kind: Option<String>,
}

/// A place a request was asked: the source and where there, with a link to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Place<'a> {
    pub source: Source,
    #[serde(rename = "where")]
    pub place: &'a str,
    /// Where, in words, if its items named it (see [`super::Arrived::place_name`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<&'a str>,
    /// When it was last asked there, in seconds since the Unix epoch.
    pub at: u64,
}

impl Place<'_> {
    /// Where, as the owner reads it: its name, or else, for a Teams chat or channel (whose
    /// place is an ID that means nothing to them, like `19:…@thread.v2`), what kind of place it
    /// is, or else the place itself, such as a mail folder or a repository (#2564).
    pub fn shown(&self) -> String {
        if let Some(name) = self.name.filter(|name| !name.trim().is_empty()) {
            return name.to_owned();
        }
        if self.source != Source::Teams {
            return self.place.to_owned();
        }
        let id = self.place.trim().to_ascii_lowercase();
        let kind = if id.ends_with("@unq.gbl.spaces") {
            "a 1:1 chat"
        } else if id.starts_with("19:meeting_") {
            "a meeting chat"
        } else if crate::standin::channels::is_channel(&id) {
            "a Teams channel"
        } else {
            "a group chat"
        };
        kind.to_owned()
    }
}

/// A request a handler handed over to the owner (see [`crate::inbox::actions::follows`]), as its
/// follow does at its bounds, or as a built-in handler does with one it declines to take, such
/// as a pull request too big to review (see [`crate::inbox::actions::Declined`]): it waits for
/// them, and no handler runs on it again until they have it triaged again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// The handler that handed it over, by the kind it handles.
    pub handler: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// Why, in a line: "its follow reached its time bound".
    pub why: String,
}

/// What brought a request back (#2669): a new direct ask (see [`Requests::add`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Back {
    /// Who asked, by name, or by ID when their source gave no name.
    pub by: String,
    /// How they asked.
    pub kind: Ask,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
}

impl Back {
    /// What brought `item` back, if it asks directly.
    fn of(item: &Item) -> Option<Self> {
        let kind = item.ask?;
        let by = if item.sender.name.trim().is_empty() {
            &item.sender.id
        } else {
            &item.sender.name
        };
        Some(Self {
            by: by.clone(),
            kind,
            at: item.at,
        })
    }
}

/// The owner snoozed a request (#2621): it leaves the Inbox's list until its time, or, with
/// none, until something new comes to it; a direct ask ends either (see [`Requests::add`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snooze {
    /// When it comes back, in seconds since the Unix epoch: none, when something new comes to
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    /// When the owner snoozed it.
    pub at: u64,
}

impl Snooze {
    /// Whether it still holds at `now`.
    pub fn holds(&self, now: u64) -> bool {
        self.until.is_none_or(|until| now < until)
    }
}

/// Items about one thing, and what became of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Its ID in the Inbox: 8 hexadecimal digits.
    pub id: String,
    #[serde(default)]
    pub state: State,
    /// Counts its changes: an item joining it or leaving it.
    #[serde(default)]
    pub revision: u32,
    /// Its items, oldest first.
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<Triage>,
    /// The owner's grades of its triage, oldest first, one for each revision graded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grades: Vec<Grade>,
    /// Whether a handler handed it over to the owner, who has it now (see [`Held`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Held>,
    /// What brought it back after it was put away (see [`Back`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<Back>,
    /// When the owner marked it done, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<u64>,
    /// The name of the owner's profile that marked it done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_by: Option<String>,
    /// The state to restore on Undo (see [`Requests::undone_one`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_state: Option<State>,
    /// What brought it back and any snooze still due if the owner undoes Mark done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_back: Option<Back>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_snooze: Option<Snooze>,
    /// What showed it was done elsewhere, while it is (see [`State::DoneElsewhere`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_elsewhere: Option<DoneElsewhere>,
    /// Proofkin's reads of what it is about, for it to be done elsewhere (see [`Watch`]).
    #[serde(default, skip_serializing_if = "Watch::is_empty")]
    pub elsewhere: Watch,
    /// The owner's Context choice for its reply drafts: what they read around the message
    /// they answer (see [`crate::draft_context::Choice`]).
    #[serde(
        default,
        skip_serializing_if = "crate::draft_context::Choice::is_default"
    )]
    pub context: crate::draft_context::Choice,
    /// The owner's snooze of it, kept after its time until something changes it (see
    /// [`Request::snoozed_at`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed: Option<Snooze>,
    /// When the owner archived it and the state it had, while it is archived (see
    /// [`State::Archived`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<Archived>,
}

impl Request {
    /// Its snooze, if it holds at `now`: the request is out of the Inbox's list.
    pub fn snoozed_at(&self, now: u64) -> Option<&Snooze> {
        self.snoozed.as_ref().filter(|snooze| snooze.holds(now))
    }

    /// Its items' refs, each once, in the order they came.
    pub fn refs(&self) -> Vec<&Ref> {
        let mut refs: Vec<&Ref> = Vec::new();
        for r in self.items.iter().flat_map(|item| &item.refs) {
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
        refs
    }

    /// Every place it was asked, each once, in the order it was first asked there, with the
    /// last time and link.
    pub fn places(&self) -> Vec<Place<'_>> {
        let mut places: Vec<Place> = Vec::new();
        for item in &self.items {
            let link = item.link.as_deref();
            let name = item.place_name.as_deref();
            match places
                .iter_mut()
                .find(|p| p.source == item.source && p.place == item.place)
            {
                Some(place) => {
                    place.at = item.at;
                    place.link = link.or(place.link);
                    place.name = name.or(place.name);
                }
                None => places.push(Place {
                    source: item.source,
                    place: &item.place,
                    name,
                    link,
                    at: item.at,
                }),
            }
        }
        places
    }

    /// When it was last asked, in seconds since the Unix epoch.
    pub fn last_asked(&self) -> u64 {
        self.items.iter().map(|item| item.at).max().unwrap_or(0)
    }

    /// The connected repository whose account read its newest item that has one, to act on
    /// it with (see [`super::Arrived::account`]).
    pub fn account(&self) -> Option<&crate::repo_account::Connected> {
        self.items
            .iter()
            .rev()
            .find_map(|item| item.account.as_ref())
    }

    /// When the Inbox last kept one of its items, in seconds since the Unix epoch.
    pub fn last_seen(&self) -> u64 {
        self.items.iter().map(|item| item.seen).max().unwrap_or(0)
    }

    /// Whether it is put away: ignored, done here or elsewhere, or archived. Triage,
    /// a handler's hand-over and retention leave it so.
    pub fn put_away(&self) -> bool {
        matches!(
            self.state,
            State::Ignored | State::Done | State::DoneElsewhere | State::Archived
        )
    }

    fn clear_done(&mut self) {
        self.done_at = None;
        self.done_by = None;
        self.prior_state = None;
        self.prior_back = None;
        self.prior_snooze = None;
    }

    fn add_item(&mut self, item: Item) {
        // Undo must not revive an activity snooze after new chatter.
        if matches!(self.prior_snooze, Some(Snooze { until: None, .. })) {
            self.prior_snooze = None;
        }
        self.items.push(item);
        self.changed();
    }

    /// Whether it is done elsewhere, or the owner put it away from there.
    fn elsewhere(&self) -> bool {
        self.state == State::DoneElsewhere
            || self.prior_state == Some(State::DoneElsewhere)
            || self
                .archived
                .is_some_and(|archived| archived.was == State::DoneElsewhere)
    }

    /// Whether triage should run on it: it isn't put away, and it has no triage of its
    /// revision.
    pub fn needs_triage(&self) -> bool {
        !self.put_away()
            && self
                .triage
                .as_ref()
                .is_none_or(|triage| triage.revision != self.revision)
    }

    /// Whether `item` joins it: they share a ref that joins requests (see [`Ref::joins`]).
    fn joins(&self, item: &Item) -> bool {
        let mut mine = self
            .items
            .iter()
            .flat_map(|i| &i.refs)
            .filter(|r| r.joins());
        mine.any(|r| item.refs.iter().any(|other| other.joins() && r.same(other)))
    }

    /// Notes a change: its revision goes up, and its triage is stale.
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.items.sort_by_key(|item| item.at);
    }
}

/// What [`Requests::add`] did with an item, and the request's ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// It started a new request.
    New(String),
    /// It joined a request that shares a ref with it.
    Joined(String),
    /// The request already had it: nothing changed.
    Seen(String),
    /// It is about a deleted request, and is left out (see [`Gone`]): it has no request.
    Deleted,
}

impl Added {
    /// The request's ID: empty for an item left out as a deleted request's.
    pub fn id(&self) -> &str {
        match self {
            Self::New(id) | Self::Joined(id) | Self::Seen(id) => id,
            Self::Deleted => "",
        }
    }
}

/// The Inbox's requests, as its file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requests {
    #[serde(default)]
    pub requests: Vec<Request>,
    /// The requests the owner deleted whose delete can still be undone, or whose Undo window
    /// ended since the Inbox last purged them (see [`Requests::purge_deleted`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<Deleted>,
    /// What is kept of the requests deleted for good, until the retention period ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<Gone>,
}

impl Requests {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s requests: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        super::read(&Self::path(profile))
    }

    /// Changes `profile`'s requests with `change` under their lock, and writes them,
    /// owner-only, when it succeeds and changed them.
    pub fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let path = Self::path(profile);
        let _lock = super::lock(&path)?;
        let mut requests: Self = super::read(&path)?;
        let before = requests.clone();
        let result = change(&mut requests)?;
        if requests != before {
            super::write(&path, &requests)?;
        }
        Ok(result)
    }

    /// The request with ID `id`.
    pub fn get(&self, id: &str) -> Option<&Request> {
        self.requests.iter().find(|request| request.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Request> {
        match self.requests.iter_mut().find(|request| request.id == id) {
            Some(request) => Ok(request),
            None => bail!("there is no request {id:?} in the Inbox"),
        }
    }

    /// Adds `item`. One a request already has (the same ID in the same source) changes
    /// nothing. Otherwise it joins the request that shares a ref with it, or starts one. An
    /// item that shares refs with several requests joins them into the oldest: they were
    /// about one thing. Chatter doesn't merge away a request the owner marked done.
    /// Requests all ignored or all archived stay so; else
    /// the result is triaged again. An item that asks the owner directly (see [`super::Ask`])
    /// brings an ignored, done or archived request back: it waits for them, to
    /// be triaged again, and says who asked (see [`Back`]). So does one asked after the read
    /// that moved a request done elsewhere, which then moves again only on what happens after
    /// it came back (see [`Watch::back`]). Other items leave it put away.
    /// An item that joins a request ends its snooze until something new comes, and
    /// one that asks directly ends any snooze (see [`Snooze`]). An item of a deleted request,
    /// or one that would join it and doesn't ask the owner directly, is left out (see
    /// [`Gone`]); while the delete can be undone, the latter joins it.
    pub fn add(&mut self, item: Item) -> Added {
        if let Some(request) = self
            .requests
            .iter()
            .find(|request| request.items.iter().any(|kept| kept.same(&item)))
        {
            return Added::Seen(request.id.clone());
        }
        // A deleted request's item read again stays out, as it would join it unseen.
        let name = hashed(&item_name(&item));
        let deleted = self.deleted.iter();
        if deleted
            .flat_map(|deleted| &deleted.request.items)
            .any(|kept| kept.same(&item))
            || self.gone.iter().any(|gone| gone.keys.contains(&name))
        {
            return Added::Deleted;
        }
        let mut matched: Vec<usize> = (0..self.requests.len())
            .filter(|&at| self.requests[at].joins(&item))
            .collect();
        let back = Back::of(&item);
        if back.is_none() && matched.len() > 1 {
            // Keep each completion and its Undo. Attach chatter to the unfinished work
            // if any, otherwise to the oldest of the completed requests.
            let oldest = matched[0];
            matched.retain(|&at| self.requests[at].state != State::Done);
            if matched.is_empty() {
                matched.push(oldest);
            }
        }
        let Some((&first, rest)) = matched.split_first() else {
            let keys = lookups(&item);
            if back.is_some() {
                // A new direct ask comes in, and what a deleted request left is done with.
                self.gone.retain(|gone| !gone.has(&keys));
            } else if let Some(deleted) = self
                .deleted
                .iter_mut()
                .find(|deleted| deleted.request.joins(&item))
            {
                // Chatter joins a request whose delete can be undone, to come back with it.
                deleted.request.add_item(item);
                return Added::Deleted;
            } else if let Some(gone) = self.gone.iter_mut().find(|gone| gone.has(&keys)) {
                gone.left_out(&item);
                return Added::Deleted;
            }
            let id = self.new_id();
            self.requests.push(Request {
                id: id.clone(),
                state: State::New,
                revision: 0,
                items: vec![item],
                triage: None,
                grades: Vec::new(),
                held: None,
                back: None,
                done_at: None,
                done_by: None,
                prior_state: None,
                prior_back: None,
                prior_snooze: None,
                done_elsewhere: None,
                elsewhere: Watch::default(),
                context: Default::default(),
                snoozed: None,
                archived: None,
            });
            return Added::New(id);
        };
        // Something new ends a snooze until there is; a direct ask ends any snooze.
        let wakes = back.is_some();
        let mut merged = Vec::new();
        for &at in rest.iter().rev() {
            merged.push(self.requests.remove(at));
        }
        let request = &mut self.requests[first];
        // A direct ask can join a done request to an open one. Remember it before the
        // merge resets their shared state to New.
        let was_done =
            request.state == State::Done || merged.iter().any(|r| r.state == State::Done);
        if !merged.is_empty() {
            let put_away = matches!(request.state, State::Ignored | State::Archived)
                && merged.iter().all(|other| other.state == request.state);
            for other in merged.into_iter().rev() {
                request.items.extend(other.items);
                request.grades.extend(other.grades);
                request.revision = request.revision.max(other.revision);
                request.back = request.back.take().or(other.back);
            }
            request.grades.sort_by_key(|grade| grade.at);
            request.triage = None;
            if !put_away {
                request.state = State::New;
                request.archived = None;
                request.clear_done();
            }
            if request.prior_state != Some(State::DoneElsewhere) {
                request.done_elsewhere = None;
            }
        }
        // A done-elsewhere request comes back only on an ask made after the read that moved
        // it: the notification of the merge that moved it may ask too.
        let after_move = request.elsewhere.read.is_none_or(|read| item.at > read);
        let elsewhere = request.elsewhere();
        let returns = match request.state {
            State::Ignored => true,
            State::DoneElsewhere => after_move,
            State::Archived => !elsewhere || after_move,
            _ => was_done,
        };
        if returns && let Some(back) = back {
            if elsewhere || was_done {
                request.done_elsewhere = None;
                request.elsewhere.came_back(item.seen);
                // A new review request or assignment that a read checks asks the owner again,
                // as a read that found it would: once it is gone, the request moves again.
                request.elsewhere.asked = matches!(
                    (item.source, back.kind),
                    (Source::Github, Ask::ReviewRequest | Ask::Assignment)
                        | (Source::AzureBoards, Ask::Assignment)
                );
            }
            request.state = State::Waiting;
            request.back = Some(back);
            request.archived = None;
            request.clear_done();
        }
        if wakes || request.snoozed.as_ref().is_some_and(|s| s.until.is_none()) {
            request.snoozed = None;
        }
        request.add_item(item);
        Added::Joined(request.id.clone())
    }

    /// The owner answered in the Teams chat or thread `conversation` at `at` (seconds since the
    /// Unix epoch): each item of `source` asked there before then is answered. A request that
    /// had one marked changes, and is triaged again. Returns how many items it marked.
    pub fn answered(&mut self, source: Source, conversation: &str, at: u64) -> usize {
        let mut marked = 0;
        for request in &mut self.requests {
            let before = marked;
            for item in &mut request.items {
                let there = item.id == conversation
                    || item
                        .id
                        .strip_prefix(conversation)
                        .is_some_and(|rest| rest.starts_with('/'));
                if item.source == source && there && item.at < at && !item.answered {
                    item.answered = true;
                    marked += 1;
                }
            }
            if marked > before {
                request.changed();
            }
        }
        marked
    }

    /// Keeps `triage` for request `id`, with secrets redacted and its texts cut: one that says
    /// it needs action makes it wait for the owner. A request put away stays so.
    pub fn record_triage(&mut self, id: &str, triage: Triage) -> Result<()> {
        let request = self.get_mut(id)?;
        if !request.put_away() {
            request.state = match triage.verdict {
                Verdict::Act => State::Waiting,
                Verdict::Fyi | Verdict::None => State::Triaged,
            };
        }
        request.triage = Some(Triage {
            kind: triage.kind.as_deref().map(redacted),
            repo: triage.repo.as_deref().map(redacted),
            missing: triage
                .missing
                .iter()
                .map(|text| cut(&redacted(text), MAX_TRIAGE_CHARS))
                .collect(),
            confidence: triage.confidence.min(100),
            summary: cut(&redacted(&triage.summary), MAX_TRIAGE_CHARS),
            why: cut(&redacted(&triage.why), MAX_TRIAGE_CHARS),
            ..triage
        });
        Ok(())
    }

    /// The owner ignores request `id`, until a new direct ask brings it back (see
    /// [`Requests::add`]). Its snooze ends.
    pub fn ignore(&mut self, id: &str) -> Result<()> {
        let request = self.get_mut(id)?;
        request.state = State::Ignored;
        request.back = None;
        request.clear_done();
        request.done_elsewhere = None;
        request.snoozed = None;
        request.archived = None;
        Ok(())
    }

    /// Marks each of `ids` done by `owner` at `now`, as [`Requests::done_at`] does.
    pub fn done(&mut self, ids: &[String], now: u64, owner: &str) -> Each {
        each(ids, |id| self.done_at(id, now, owner))
    }

    /// The owner marks request `id` done at `now` (seconds since the Unix epoch).
    /// Its snooze is set aside. An archived request must be unarchived first, and a second
    /// mark must not overwrite what Undo will restore.
    pub fn done_at(&mut self, id: &str, now: u64, owner: &str) -> Result<()> {
        let request = self.get_mut(id)?;
        match request.state {
            State::Done => bail!("request {id} is done already"),
            State::Archived => bail!("request {id} is archived"),
            _ => {}
        }
        request.prior_state = Some(request.state);
        request.done_at = Some(now);
        request.done_by = Some(owner.to_owned());
        request.state = State::Done;
        request.prior_snooze = request.snoozed.take();
        request.prior_back = request.back.take();
        Ok(())
    }

    /// Undoes marking each of `ids` done, as [`Requests::undone_one`] does.
    pub fn undone(&mut self, ids: &[String]) -> Each {
        each(ids, |id| self.undone_one(id))
    }

    /// Restores the state request `id` had when the owner marked it done.
    pub fn undone_one(&mut self, id: &str) -> Result<()> {
        let request = self.get_mut(id)?;
        if request.state != State::Done {
            bail!("request {id} isn't marked done");
        }
        let Some(prior) = request.prior_state else {
            bail!("request {id} has no state to restore");
        };
        request.state = prior;
        request.snoozed = request.prior_snooze.take();
        request.back = request.prior_back.take();
        request.clear_done();
        Ok(())
    }

    /// The owner archives each of `ids` at `now` (seconds since the Unix epoch), as
    /// [`Requests::archive_at`] does.
    pub fn archive(&mut self, ids: &[String], now: u64) -> Each {
        each(ids, |id| self.archive_at(id, now))
    }

    /// The owner archives request `id` at `now` (#3523, see [`State::Archived`]): it keeps
    /// everything it has but its snooze, which ends. Fails for one archived already.
    pub fn archive_at(&mut self, id: &str, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        if request.state == State::Archived {
            bail!("request {id} is archived already");
        }
        request.archived = Some(Archived {
            at: now,
            was: request.state,
        });
        request.state = State::Archived;
        request.snoozed = None;
        Ok(())
    }

    /// The owner unarchives each of `ids`, as [`Requests::unarchive_one`] does.
    pub fn unarchive(&mut self, ids: &[String]) -> Each {
        each(ids, |id| self.unarchive_one(id))
    }

    /// The owner unarchives request `id`: it has the state it had when they archived it, or is
    /// new when that can't be had again, such as done elsewhere after a merge cleared why.
    /// Fails for one not archived.
    pub fn unarchive_one(&mut self, id: &str) -> Result<()> {
        let request = self.get_mut(id)?;
        let Some(archived) = request
            .archived
            .take()
            .filter(|_| request.state == State::Archived)
        else {
            bail!("request {id} isn't archived");
        };
        request.state = match archived.was {
            State::Archived => State::New,
            State::DoneElsewhere if request.done_elsewhere.is_none() => State::New,
            was => was,
        };
        Ok(())
    }

    /// The owner deletes each of `ids` at `now` (seconds since the Unix epoch), as
    /// [`Requests::delete_one`] does.
    pub fn delete(&mut self, ids: &[String], now: u64, at_work: &AtWork) -> Each {
        each(ids, |id| self.delete_one(id, now, at_work))
    }

    /// The owner deletes every request of `state` at `now`: only ignored, done-elsewhere and
    /// archived requests are deleted so, each as [`Requests::delete_one`] does.
    pub fn delete_in(&mut self, state: State, now: u64, at_work: &AtWork) -> Result<Each> {
        if !matches!(
            state,
            State::Ignored | State::DoneElsewhere | State::Archived
        ) {
            bail!("only ignored, done-elsewhere or archived requests are deleted all at once");
        }
        let ids: Vec<String> = (self.requests.iter())
            .filter(|request| request.state == state)
            .map(|request| request.id.clone())
            .collect();
        Ok(self.delete(&ids, now, at_work))
    }

    /// The owner deletes request `id` at `now` (#3523): it leaves every list and count at once,
    /// and is kept whole until its Undo window ends (see [`Deleted`]). Fails for one deleted
    /// already, and for one in `at_work`, with why.
    pub fn delete_one(&mut self, id: &str, now: u64, at_work: &AtWork) -> Result<()> {
        if self.deleted.iter().any(|deleted| deleted.request.id == id) {
            bail!("request {id} is deleted already");
        }
        let Some(at) = self.requests.iter().position(|request| request.id == id) else {
            bail!("there is no request {id:?} in the Inbox");
        };
        if let Some(why) = at_work.get(id) {
            bail!("request {id} isn't deleted: {why}");
        }
        let request = self.requests.remove(at);
        self.deleted.push(Deleted { at: now, request });
        Ok(())
    }

    /// The owner undoes deleting each of `ids` at `now`, as [`Requests::undo_delete_one`] does.
    pub fn undo_delete(&mut self, ids: &[String], now: u64) -> Each {
        each(ids, |id| self.undo_delete_one(id, now))
    }

    /// The owner undoes deleting request `id` at `now`: it is back as it was, with any item
    /// that joined it since. Fails once its Undo window ended.
    pub fn undo_delete_one(&mut self, id: &str, now: u64) -> Result<()> {
        let Some(at) = (self.deleted.iter()).position(|deleted| deleted.request.id == id) else {
            if self.get(id).is_some() {
                bail!("request {id} isn't deleted");
            }
            bail!("there is no deleted request {id:?} to bring back");
        };
        if now >= self.deleted[at].ends() {
            bail!("the time to undo deleting request {id} has ended");
        }
        let deleted = self.deleted.remove(at);
        self.requests.push(deleted.request);
        Ok(())
    }

    /// Deletes for good at `now` each deleted request whose Undo window ended: only what
    /// [`Gone`] says is kept of it. Returns how many it deleted.
    pub fn purge_deleted(&mut self, now: u64) -> usize {
        let (ended, kept) = std::mem::take(&mut self.deleted)
            .into_iter()
            .partition::<Vec<_>, _>(|deleted| now >= deleted.ends());
        self.deleted = kept;
        self.gone
            .extend(ended.iter().map(|deleted| Gone::of(&deleted.request)));
        ended.len()
    }

    /// When the next Undo window ends, in seconds since the Unix epoch, if a delete can still
    /// be undone.
    pub fn next_purge(&self) -> Option<u64> {
        self.deleted.iter().map(Deleted::ends).min()
    }

    /// The owner snoozes request `id` at `now` (#2621), until `until` (seconds since the Unix
    /// epoch), or with none until something new comes to it (see [`Snooze`]): it leaves the
    /// Inbox's list until then. Snoozing it again sets its time again. Fails for a request
    /// put away, or a time not to come.
    pub fn snooze_at(&mut self, id: &str, until: Option<u64>, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        match request.state {
            State::Ignored => bail!("request {id} is ignored"),
            State::Done => bail!("request {id} is done"),
            State::DoneElsewhere => bail!("request {id} is done elsewhere"),
            State::Archived => bail!("request {id} is archived"),
            _ => {}
        }
        if until.is_some_and(|until| until <= now) {
            bail!("a snooze ends at a time to come");
        }
        request.snoozed = Some(Snooze { until, at: now });
        Ok(())
    }

    /// The owner ends the snooze of request `id` at `now`: it is back in the Inbox's list.
    /// Fails for a request not snoozed then.
    pub fn unsnooze_at(&mut self, id: &str, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        if request.snoozed_at(now).is_none() {
            bail!("request {id} isn't snoozed");
        }
        request.snoozed = None;
        Ok(())
    }

    /// [`Requests::unignore_at`] now.
    pub fn unignore(&mut self, id: &str) -> Result<()> {
        self.unignore_at(id, crate::runs::unix_now())
    }

    /// The owner stops ignoring request `id`, or brings it back from done elsewhere, at `now`
    /// (seconds since the Unix epoch): it stands where it stood before, as its triage and its
    /// handler say. One a handler handed over to them waits for them; one with a triage of its
    /// revision waits if that triage said it needs action, or is triaged; any other is triaged
    /// again. One brought back from done elsewhere moves there again only on what happens
    /// after `now` (see [`Watch::back`]). Fails for a request that is neither.
    pub fn unignore_at(&mut self, id: &str, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        match request.state {
            State::Ignored => {}
            State::DoneElsewhere => {
                request.done_elsewhere = None;
                request.elsewhere.came_back(now);
            }
            _ => bail!("request {id} isn't ignored or done elsewhere"),
        }
        let current = request
            .triage
            .as_ref()
            .filter(|triage| triage.revision == request.revision);
        request.state = match (&request.held, current) {
            (Some(_), _) => State::Waiting,
            (None, Some(triage)) if triage.verdict == Verdict::Act => State::Waiting,
            (None, Some(_)) => State::Triaged,
            (None, None) => State::New,
        };
        request.back = None;
        Ok(())
    }

    /// [`Requests::retriage_at`] now.
    pub fn retriage(&mut self, id: &str) -> Result<()> {
        self.retriage_at(id, crate::runs::unix_now())
    }

    /// The owner has request `id` triaged again at `now`, put away or not:
    /// one a handler handed over to them goes back to the handlers (see [`Held`]), and one
    /// done elsewhere comes back as [`Requests::unignore_at`] brings it back.
    pub fn retriage_at(&mut self, id: &str, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        if request.elsewhere() {
            request.done_elsewhere = None;
            request.elsewhere.came_back(now);
        }
        request.triage = None;
        request.state = State::New;
        request.clear_done();
        request.held = None;
        request.archived = None;
        Ok(())
    }

    /// What a read at `now` (seconds since the Unix epoch) found of what request `id` is
    /// about (#2892), if it still waits for the owner or is new. A read is kept as one (see
    /// [`Watch::read`]). The request is done elsewhere when its pull request merged or closed,
    /// or its issue or work item closed, or when each thing it asked of the owner is gone (see
    /// [`Fact`]); but after the owner brought it back, only once it closes after then, or
    /// closes or stops asking them after a read found it open or asking again. Whether it
    /// moved.
    pub fn done_elsewhere(&mut self, id: &str, fact: &Fact, now: u64) -> bool {
        let Ok(request) = self.get_mut(id) else {
            return false;
        };
        if !matches!(request.state, State::Waiting | State::New) {
            return false;
        }
        let watch = &mut request.elsewhere;
        watch.read = Some(now);
        let moved = match (fact.ended, fact.dropped) {
            (Some((reason, at)), _) => {
                let new = match watch.back {
                    None => true,
                    Some(back) => watch.open || at.is_some_and(|at| at > back),
                };
                new.then(|| (reason, at.unwrap_or(now)))
            }
            (None, Some(reason)) if watch.back.is_none() || watch.asked => Some((reason, now)),
            (None, _) => None,
        };
        if let Some((reason, at)) = moved {
            request.state = State::DoneElsewhere;
            request.back = None;
            request.snoozed = None;
            request.done_elsewhere = Some(DoneElsewhere {
                reason,
                what: fact.what.clone(),
                at,
            });
            request.elsewhere = Watch {
                read: Some(now),
                ..Watch::default()
            };
            return true;
        }
        if watch.back.is_some() {
            watch.open |= fact.ended.is_none();
            watch.asked |= fact.asked;
        }
        false
    }

    /// A query at `now` answered, but said nothing of what request `id` is about (#2892), such
    /// as a pull request GitHub can't find: if it still waits for the owner or is new, it is
    /// read again only after the hour, as after a read that found it.
    pub fn read_nothing(&mut self, id: &str, now: u64) {
        if let Ok(request) = self.get_mut(id)
            && matches!(request.state, State::Waiting | State::New)
        {
            request.elsewhere.read = Some(now);
        }
    }

    /// The owner's Context choice for request `id`'s reply drafts (see [`Request::context`]):
    /// it is triaged again, so its handlers draft again with it.
    pub fn choose_context(&mut self, id: &str, choice: crate::draft_context::Choice) -> Result<()> {
        choice.check().map_err(anyhow::Error::msg)?;
        self.get_mut(id)?.context = choice;
        self.retriage(id)
    }

    /// The handler of the kind `handler` hands request `id` over to the owner at `at`, for
    /// `why`, as its follow does at its bounds or its built-in does with a request it declines:
    /// it waits for them (unless put away), and no handler runs on it again until they have
    /// it triaged again.
    pub fn hold(&mut self, id: &str, handler: &str, at: u64, why: &str) -> Result<()> {
        let request = self.get_mut(id)?;
        if !request.put_away() {
            request.state = State::Waiting;
        }
        request.held = Some(Held {
            handler: handler.to_owned(),
            at,
            why: cut(&redacted(why), MAX_TRIAGE_CHARS),
        });
        Ok(())
    }

    /// The owner grades request `id`'s triage at `at`: whether its kind and its repository
    /// were right. A grade of the same triage replaces the one before. Fails for a request
    /// with no triage.
    pub fn grade(&mut self, id: &str, at: u64, kind_right: bool, repo_right: bool) -> Result<()> {
        self.grade_with(id, at, kind_right, repo_right, None)
    }

    /// [`Requests::grade`], with the kind the owner says was right when triage's was wrong
    /// (`right_kind`, see [`Grade::right_kind`]), which only a wrong kind may have.
    pub fn grade_with(
        &mut self,
        id: &str,
        at: u64,
        kind_right: bool,
        repo_right: bool,
        right_kind: Option<String>,
    ) -> Result<()> {
        if kind_right && right_kind.is_some() {
            bail!("only a wrong kind can be given the right one");
        }
        let request = self.get_mut(id)?;
        let Some(triage) = &request.triage else {
            bail!("request {id} has no triage to grade yet");
        };
        let grade = Grade {
            at,
            revision: triage.revision,
            verdict: triage.verdict,
            kind: triage.kind.clone(),
            repo: triage.repo.clone(),
            kind_right,
            repo_right,
            right_kind,
        };
        request
            .grades
            .retain(|other| other.revision != grade.revision);
        request.grades.push(grade);
        Ok(())
    }

    /// Removes at `now` each item kept longer ago than the retention period of
    /// `retention_secs`, and each grade given longer ago. A request that loses an item but
    /// keeps others loses its triage, which may tell of what left, and is triaged again; one
    /// that loses its last item goes. What is kept of a request deleted for good goes once the
    /// retention period has passed since it was last seen (see [`Gone`]); the deleted requests
    /// are purged apart, with what the handlers kept of them (see [`purge_deleted`]). Returns
    /// how many items it removed.
    pub fn prune(&mut self, now: u64, retention_secs: u64) -> usize {
        let kept = |at: u64| now.saturating_sub(at) <= retention_secs;
        self.gone.retain(|gone| kept(gone.seen));
        let mut removed = 0;
        for request in &mut self.requests {
            let before = request.items.len();
            request.items.retain(|item| kept(item.seen));
            request.grades.retain(|grade| kept(grade.at));
            if request.items.len() < before {
                removed += before - request.items.len();
                request.triage = None;
                if !request.put_away() {
                    request.state = State::New;
                }
                request.changed();
            }
        }
        self.requests.retain(|request| !request.items.is_empty());
        removed
    }

    /// A new request ID: 8 hexadecimal digits that no request has, deleted or not.
    fn new_id(&self) -> String {
        loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
            let deleted = self.deleted.iter().any(|deleted| deleted.request.id == id);
            if self.get(&id).is_none() && !deleted {
                return id;
            }
        }
    }
}

/// `one` on each of `ids`, trimmed, once each, in the order first given.
fn each(ids: &[String], mut one: impl FnMut(&str) -> Result<()>) -> Each {
    let mut done: Each = Vec::new();
    for id in ids.iter().map(|id| id.trim()) {
        if done.iter().any(|(seen, _)| seen == id) {
            continue;
        }
        let result = one(id);
        done.push((id.to_owned(), result));
    }
    done
}

/// Wakes [`crate::inbox::keep_deletes_purged`] when a delete starts an Undo window.
pub(super) static PURGE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// The owner deletes each of `ids` from `profile`'s Inbox at `now` (seconds since the Unix
/// epoch), as [`Requests::delete`] does: one a handler's run or a follow still works on isn't
/// deleted, and says why (see [`crate::inbox::actions::at_work`]).
pub fn delete(profile: &Profile, ids: &[String], now: u64) -> Result<Each> {
    let ids: Vec<String> = ids.iter().map(|id| id.trim().to_owned()).collect();
    let picked = |request: &Request| ids.contains(&request.id);
    deleting(profile, now, picked, |requests, at_work| {
        Ok(requests.delete(&ids, now, at_work))
    })
}

/// The owner deletes every request of `state` from `profile`'s Inbox at `now`, as
/// [`Requests::delete_in`] does, and as [`delete`] says.
pub fn delete_in(profile: &Profile, state: State, now: u64) -> Result<Each> {
    let picked = |request: &Request| request.state == state;
    deleting(profile, now, picked, |requests, at_work| {
        requests.delete_in(state, now, at_work)
    })
}

/// Runs `delete` on `profile`'s requests with those `picked` that a handler's run or a follow
/// still works on at `now`, and wakes the purge for the Undo windows it starts. It looks under
/// the requests' lock, under which a handler's run marks its request as it starts (see
/// [`crate::inbox::actions::working`]), so none starts on one of them meanwhile.
fn deleting(
    profile: &Profile,
    now: u64,
    picked: impl Fn(&Request) -> bool,
    delete: impl FnOnce(&mut Requests, &AtWork) -> Result<Each>,
) -> Result<Each> {
    let each = Requests::update(profile, |requests| {
        let picked: Vec<&Request> = requests.requests.iter().filter(|r| picked(r)).collect();
        let at_work = crate::inbox::actions::at_work(profile, &picked, now)?;
        delete(requests, &at_work)
    })?;
    PURGE.notify_one();
    Ok(each)
}

/// Deletes for good at `now` each of `profile`'s deleted requests whose Undo window ended (see
/// [`Requests::purge_deleted`]), with what the handlers kept of it (see
/// [`crate::inbox::actions::forget`]): that first, so a failure leaves the request to try again.
/// Returns how many it deleted, and when the next Undo window ends, if one is open; with no
/// requests, it deletes none.
pub fn purge_deleted(profile: &Profile, now: u64) -> Result<(usize, Option<u64>)> {
    if !Requests::path(profile).exists() {
        return Ok((0, None));
    }
    // A request whose window ended can't be brought back, so this is what the update purges.
    let ended: Vec<String> = (Requests::load(profile)?.deleted.into_iter())
        .filter(|deleted| now >= deleted.ends())
        .map(|deleted| deleted.request.id)
        .collect();
    crate::inbox::actions::forget(profile, &ended)?;
    Requests::update(profile, |requests| {
        Ok((requests.purge_deleted(now), requests.next_purge()))
    })
}

/// The owner undoes deleting each of `ids` from `profile`'s Inbox at `now`, as
/// [`Requests::undo_delete`] does.
pub fn undo_delete(profile: &Profile, ids: &[String], now: u64) -> Result<Each> {
    Requests::update(profile, |requests| Ok(requests.undo_delete(ids, now)))
}

/// Marks requests done or restores them, then audits only the IDs that changed.
pub fn set_done(
    profile: &Profile,
    ids: &[String],
    event: InboxDoneEvent,
    from: InboxFrom,
) -> Result<Each> {
    let each = Requests::update(profile, |requests| {
        Ok(match event {
            InboxDoneEvent::Done => requests.done(ids, crate::runs::unix_now(), &profile.name),
            InboxDoneEvent::Undone => requests.undone(ids),
        })
    })?;
    let requests = successful_ids(&each);
    if !requests.is_empty() {
        AuditLog::new(profile.audit_path()).record_inbox_done(InboxDoneRecord {
            ts_ms: 0,
            inbox_done: event,
            count: requests.len(),
            requests,
            from,
        });
    }
    Ok(each)
}

fn successful_ids(each: &Each) -> Vec<String> {
    each.iter()
        .filter(|(_, result)| result.is_ok())
        .map(|(id, _)| id.clone())
        .collect()
}

/// Notes in `profile`'s audit log the requests of `each` the owner deleted, or brought back
/// (`event`), from `from`: how many and their IDs, never what they say (see
/// [`crate::audit::InboxDeleteRecord`]); with `state`, the state all were deleted from. Those
/// refused aren't noted, and nothing is when all were.
pub fn audit_deletes(
    profile: &Profile,
    event: crate::audit::InboxDeleteEvent,
    from: InboxFrom,
    state: Option<State>,
    each: &Each,
) {
    let done = successful_ids(each);
    if done.is_empty() {
        return;
    }
    let record = crate::audit::InboxDeleteRecord {
        ts_ms: 0,
        inbox_delete: event,
        count: done.len(),
        requests: done,
        state: state.map(|state| crate::inbox::view::state_name(state).to_owned()),
        from,
    };
    AuditLog::new(profile.audit_path()).record_inbox_delete(record);
}

/// Removes from `profile`'s Inbox at `now` what is older than the retention period of
/// `retention_secs` (see [`Requests::prune`]), and the deleted requests whose Undo window ended
/// (see [`purge_deleted`]). Returns how many items it removed; with no requests, it makes none.
pub fn prune(profile: &Profile, now: u64, retention_secs: u64) -> Result<usize> {
    if !Requests::path(profile).exists() {
        return Ok(0);
    }
    purge_deleted(profile, now)?;
    Requests::update(profile, |requests| Ok(requests.prune(now, retention_secs)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::{Arrived, Sender};

    const DAY: u64 = 24 * 60 * 60;
    const NOW: u64 = 1_800_000_000;
    const WIDGETS_PR: &str = "https://github.com/contoso-labs/widgets/pull/12";

    fn item(source: Source, id: &str, place: &str, text: &str, seen: u64) -> Item {
        let arrived = Arrived {
            id: id.into(),
            at: seen,
            sender: Sender {
                id: "ada@example.com".into(),
                name: "Ada".into(),
            },
            place: place.into(),
            place_name: None,
            link: None,
            subject: String::new(),
            text: text.into(),
            refs: Vec::new(),
            account: None,
            cc_only: false,
            answered: false,
            ask: None,
            standing_ask: None,
            conversation: None,
        };
        Item::keep(source, arrived, seen)
    }

    fn triage(verdict: Verdict, revision: u32) -> Triage {
        Triage {
            verdict,
            kind: Some("review".into()),
            repo: Some("github.com/contoso-labs/widgets".into()),
            missing: Vec::new(),
            confidence: 80,
            summary: "Ada asks for a review".into(),
            why: "a review request".into(),
            at: NOW,
            model: None,
            revision,
        }
    }

    /// A mail, a Teams message and a GitHub notification about one pull request join one
    /// request, which remembers each place it was asked; the same notification read again
    /// changes nothing, and an item about something else starts a request of its own, as one
    /// that names only a repository does.
    #[test]
    fn items_with_the_same_ref_join_one_request_that_remembers_each_place() {
        let mut requests = Requests::default();
        let mail = item(
            Source::Mail,
            "m1",
            "inbox",
            &format!("Review {WIDGETS_PR}?"),
            NOW,
        );
        let Added::New(id) = requests.add(mail) else {
            panic!("a new request")
        };
        let teams = item(
            Source::Teams,
            "t1",
            "chat-7",
            &format!("ping {WIDGETS_PR}/files"),
            NOW + 1,
        );
        assert_eq!(requests.add(teams), Added::Joined(id.clone()));
        let mut arrived = Arrived {
            id: "n1".into(),
            at: NOW + 2,
            place: "github.com/contoso-labs/widgets".into(),
            link: Some("https://github.com/contoso-labs/widgets/issues/12".into()),
            ..Arrived::default()
        };
        let notification = Item::keep(Source::Github, arrived.clone(), NOW + 2);
        assert_eq!(requests.add(notification), Added::Joined(id.clone()));
        arrived.text = "read again".into();
        let again = Item::keep(Source::Github, arrived, NOW + 3);
        assert_eq!(requests.add(again), Added::Seen(id.clone()));

        let request = requests.get(&id).unwrap();
        assert_eq!(request.items.len(), 3);
        assert_eq!(request.revision, 2);
        let places: Vec<(Source, &str)> = request
            .places()
            .iter()
            .map(|place| (place.source, place.place))
            .collect();
        assert_eq!(
            places,
            [
                (Source::Mail, "inbox"),
                (Source::Teams, "chat-7"),
                (Source::Github, "github.com/contoso-labs/widgets"),
            ]
        );

        let other = item(Source::Mail, "m2", "inbox", "Fix AB#4521 please", NOW);
        assert!(matches!(requests.add(other), Added::New(other) if other != id));
        let repo_only = "See https://github.com/contoso-labs/widgets";
        let first = requests.add(item(Source::Mail, "m3", "inbox", repo_only, NOW));
        let second = requests.add(item(Source::Mail, "m4", "inbox", repo_only, NOW));
        assert!(matches!((&first, &second), (Added::New(a), Added::New(b)) if a != b));
        assert_eq!(requests.requests.len(), 4);
    }

    /// A place shows its name, the latest its items gave; a Teams place with none shows what
    /// kind of chat it is, never its ID; another source's place shows as it is.
    #[test]
    fn a_place_shows_its_name_or_what_kind_of_teams_chat_it_is_never_its_id() {
        let mut requests = Requests::default();
        let text = format!("Review {WIDGETS_PR}?");
        let mut named = item(Source::Teams, "t1", "19:abc@thread.v2", &text, NOW);
        named.place_name = Some("the group chat \"Old\"".into());
        let Added::New(id) = requests.add(named) else {
            panic!("a new request")
        };
        let mut renamed = item(Source::Teams, "t2", "19:abc@thread.v2", &text, NOW + 1);
        renamed.place_name = Some("the group chat \"Release\"".into());
        requests.add(renamed);
        let request = requests.get(&id).unwrap();
        let places = request.places();
        assert_eq!(places[0].shown(), "the group chat \"Release\"");
        assert_eq!(request.items[0].place_shown(), "the group chat \"Old\"");

        let shown = |source: Source, place: &str| {
            let place = Place {
                source,
                place,
                name: None,
                link: None,
                at: NOW,
            };
            place.shown()
        };
        let one_on_one = "19:a_b@unq.gbl.spaces";
        assert_eq!(shown(Source::Teams, one_on_one), "a 1:1 chat");
        let meeting = "19:meeting_xyz@thread.v2";
        assert_eq!(shown(Source::Teams, meeting), "a meeting chat");
        assert_eq!(
            shown(Source::Teams, "19:abc@thread.tacv2"),
            "a Teams channel"
        );
        assert_eq!(shown(Source::Teams, "19:abc@thread.v2"), "a group chat");
        assert_eq!(shown(Source::Mail, "inbox"), "inbox");
    }

    /// An item that names the things of two requests joins them into the oldest, which is
    /// triaged again with every item and grade of both.
    #[test]
    fn an_item_naming_two_requests_things_joins_them_into_one() {
        let mut requests = Requests::default();
        let pull = requests.add(item(Source::Mail, "m1", "inbox", WIDGETS_PR, NOW));
        let work = requests.add(item(Source::Teams, "t1", "chat-7", "AB#4521", NOW + 1));
        requests
            .record_triage(pull.id(), triage(Verdict::Act, 0))
            .unwrap();
        requests.grade(pull.id(), NOW, true, false).unwrap();
        let both = format!("{WIDGETS_PR} fixes AB#4521");
        let added = requests.add(item(Source::Mail, "m2", "inbox", &both, NOW + 2));

        assert_eq!(added, Added::Joined(pull.id().to_owned()));
        assert!(requests.get(work.id()).is_none());
        let request = requests.get(pull.id()).unwrap();
        assert_eq!(request.items.len(), 3);
        assert_eq!(request.grades.len(), 1);
        assert_eq!(request.state, State::New);
        assert!(request.triage.is_none() && request.needs_triage());
    }

    /// Triage that says a request needs action makes it wait for the owner; a new item makes
    /// it need triage again. The owner's ignore holds through a new item, and retriage clears
    /// it. A grade keeps what it graded, and replaces an earlier grade of the same triage.
    #[test]
    fn a_request_waits_for_the_owner_and_keeps_its_triage_and_grades() {
        let mut requests = Requests::default();
        let id = requests
            .add(item(Source::Mail, "m1", "inbox", WIDGETS_PR, NOW))
            .id()
            .to_owned();
        assert!(requests.get(&id).unwrap().needs_triage());
        assert!(requests.grade(&id, NOW, true, true).is_err());
        let mut answer = triage(Verdict::Act, 0);
        answer.confidence = 250;
        answer.why = format!("token ghp_{}", "a".repeat(36));
        requests.record_triage(&id, answer).unwrap();
        let request = requests.get(&id).unwrap();
        assert_eq!(request.state, State::Waiting);
        assert!(!request.needs_triage());
        let kept = request.triage.as_ref().unwrap();
        assert_eq!(kept.confidence, 100);
        assert_eq!(kept.why, "token [REDACTED:github-token]");

        requests.grade(&id, NOW, false, true).unwrap();
        requests.grade(&id, NOW + 1, true, true).unwrap();
        let grades = &requests.get(&id).unwrap().grades;
        assert_eq!(grades.len(), 1);
        assert!(grades[0].kind_right && grades[0].repo_right);
        assert_eq!(grades[0].kind.as_deref(), Some("review"));

        requests.add(item(Source::Teams, "t1", "chat-7", WIDGETS_PR, NOW + 5));
        let request = requests.get(&id).unwrap();
        assert!(request.needs_triage());
        assert_eq!(request.state, State::Waiting);

        requests.ignore(&id).unwrap();
        requests.add(item(Source::Teams, "t2", "chat-7", WIDGETS_PR, NOW + 6));
        requests
            .record_triage(&id, triage(Verdict::Fyi, 2))
            .unwrap();
        let request = requests.get(&id).unwrap();
        assert_eq!(request.state, State::Ignored);
        assert!(!request.needs_triage());

        requests.retriage(&id).unwrap();
        let request = requests.get(&id).unwrap();
        assert_eq!(request.state, State::New);
        assert!(request.needs_triage());
        assert!(requests.ignore("nope").is_err());
    }

    /// Each kind of direct ask brings an ignored request back (#2669): a new @mention, review
    /// request, message to the owner alone or assignment makes it wait for them, to be
    /// triaged again, and says who asked, how and when. Triage then decides where it stands;
    /// ignoring it again forgets what brought it back.
    #[test]
    fn a_new_direct_ask_brings_an_ignored_request_back_to_be_triaged_again() {
        let asks = [
            Ask::Mention,
            Ask::ReviewRequest,
            Ask::DirectMessage,
            Ask::Assignment,
        ];
        for ask in asks {
            let mut requests = Requests::default();
            let id = requests
                .add(item(Source::Mail, "m1", "inbox", WIDGETS_PR, NOW))
                .id()
                .to_owned();
            requests
                .record_triage(&id, triage(Verdict::Act, 0))
                .unwrap();
            requests.ignore(&id).unwrap();

            let mut asked = item(Source::Teams, "t1", "chat-7", WIDGETS_PR, NOW + 60);
            asked.sender.name = "Bob".into();
            asked.ask = Some(ask);
            assert_eq!(requests.add(asked), Added::Joined(id.clone()));
            let request = requests.get(&id).unwrap();
            assert_eq!(request.state, State::Waiting, "{ask:?}");
            assert!(request.needs_triage(), "{ask:?}");
            let back = Back {
                by: "Bob".into(),
                kind: ask,
                at: NOW + 60,
            };
            assert_eq!(request.back.as_ref(), Some(&back), "{ask:?}");
            let shown = crate::inbox::view::request_json(request, false, None);
            let at_ms = (NOW + 60) * 1000;
            let json = serde_json::json!({ "by": "Bob", "kind": ask, "at_ms": at_ms });
            assert_eq!(shown["back"], json);
            let described = crate::inbox::view::describe(request, &chrono::Utc);
            assert!(
                described.contains("back: Bob asked you again") && described.contains(ask.words()),
                "{described}"
            );

            requests
                .record_triage(&id, triage(Verdict::Fyi, 1))
                .unwrap();
            let request = requests.get(&id).unwrap();
            assert_eq!(request.state, State::Triaged, "{ask:?}");
            assert!(!request.needs_triage());
            requests.ignore(&id).unwrap();
            assert_eq!(requests.get(&id).unwrap().back, None);
        }

        let mut requests = Requests::default();
        let id = requests
            .add(item(Source::Mail, "m1", "inbox", WIDGETS_PR, NOW))
            .id()
            .to_owned();
        requests.ignore(&id).unwrap();
        let mut nameless = item(Source::Github, "n1", "widgets", WIDGETS_PR, NOW + 1);
        nameless.sender = Sender {
            id: "bob-gh".into(),
            name: String::new(),
        };
        nameless.ask = Some(Ask::ReviewRequest);
        requests.add(nameless);
        let back = requests.get(&id).unwrap().back.clone().unwrap();
        assert_eq!(back.by, "bob-gh");
    }

    /// Chatter leaves an ignored request ignored (#2669): a comment, a reply or a message that
    /// doesn't ask the owner joins it, untriaged. A direct ask that starts a request of its
    /// own, or joins one that isn't ignored, says nothing came back.
    #[test]
    fn chatter_leaves_an_ignored_request_ignored() {
        let mut requests = Requests::default();
        let id = requests
            .add(item(Source::Mail, "m1", "inbox", WIDGETS_PR, NOW))
            .id()
            .to_owned();
        requests.ignore(&id).unwrap();
        for (at, source) in [
            Source::Teams,
            Source::Github,
            Source::AzureBoards,
            Source::Mail,
        ]
        .into_iter()
        .enumerate()
        {
            let chatter = item(source, &format!("c{at}"), "x", WIDGETS_PR, NOW + 1);
            assert_eq!(requests.add(chatter), Added::Joined(id.clone()));
        }
        let request = requests.get(&id).unwrap();
        assert_eq!(request.state, State::Ignored);
        assert!(!request.needs_triage());
        assert_eq!(request.back, None);

        let mut fresh = item(Source::Teams, "t9", "chat-7", "AB#4521", NOW);
        fresh.ask = Some(Ask::Mention);
        let new = requests.add(fresh);
        assert!(matches!(&new, Added::New(other) if *other != id));
        let mut again = item(Source::Teams, "t10", "chat-7", "AB#4521", NOW + 1);
        again.ask = Some(Ask::Mention);
        requests.add(again);
        let request = requests.get(new.id()).unwrap();
        assert_eq!(request.state, State::New);
        assert_eq!(request.back, None);
    }

    /// A snooze (#2621) holds a request out of the list until its time, and the counts leave it
    /// out until then; one until something new ends when an item joins it, while one until a
    /// time outlasts chatter and ends only on a direct ask. A snooze ending before now, or of a
    /// request ignored, is refused, and ignoring a snoozed request ends its snooze.
    #[test]
    fn a_snooze_holds_until_its_time_or_until_something_new_comes() {
        let mut requests = Requests::default();
        let id = requests
            .add(item(Source::Mail, "m1", "inbox", WIDGETS_PR, NOW))
            .id()
            .to_owned();
        requests
            .record_triage(&id, triage(Verdict::Act, 0))
            .unwrap();
        let waiting = |requests: &Requests, now| {
            crate::inbox::view::counts(&requests.requests, now)["waiting"].clone()
        };
        requests.snooze_at(&id, Some(NOW + DAY), NOW).unwrap();
        let request = requests.get(&id).unwrap();
        assert!(request.snoozed_at(NOW + DAY - 1).is_some());
        assert!(request.snoozed_at(NOW + DAY).is_none());
        assert_eq!(waiting(&requests, NOW + 1), 0);
        assert_eq!(waiting(&requests, NOW + DAY), 1);

        let chatter = item(Source::Teams, "t1", "chat-7", WIDGETS_PR, NOW + 60);
        requests.add(chatter);
        assert!(requests.get(&id).unwrap().snoozed_at(NOW + 61).is_some());
        let mut asked = item(Source::Teams, "t2", "chat-7", WIDGETS_PR, NOW + 120);
        asked.ask = Some(Ask::Mention);
        requests.add(asked);
        assert_eq!(requests.get(&id).unwrap().snoozed, None);

        requests.snooze_at(&id, None, NOW + 180).unwrap();
        assert!(
            requests
                .get(&id)
                .unwrap()
                .snoozed_at(NOW + 10 * DAY)
                .is_some()
        );
        let more = item(Source::Github, "g1", "widgets", WIDGETS_PR, NOW + 240);
        requests.add(more);
        assert_eq!(requests.get(&id).unwrap().snoozed, None);

        let past = requests.snooze_at(&id, Some(NOW), NOW).unwrap_err();
        assert!(past.to_string().contains("a time to come"), "{past}");
        requests.snooze_at(&id, None, NOW).unwrap();
        requests.ignore(&id).unwrap();
        assert_eq!(requests.get(&id).unwrap().snoozed, None);
        let ignored = requests.snooze_at(&id, None, NOW).unwrap_err();
        assert!(ignored.to_string().contains("is ignored"), "{ignored}");
    }

    /// Stop ignoring puts a request back where it stood (#2669): one whose triage of its
    /// revision said it needs action waits, one triaged as information is triaged, one a
    /// handler handed over waits, and one with no current triage is triaged again. It fails
    /// for a request that isn't ignored, or isn't there.
    #[test]
    fn stop_ignoring_puts_a_request_back_where_its_triage_put_it() {
        let mut requests = Requests::default();
        let add = |requests: &mut Requests, id: &str, text: &str| {
            requests
                .add(item(Source::Mail, id, "inbox", text, NOW))
                .id()
                .to_owned()
        };
        let act = add(&mut requests, "m1", WIDGETS_PR);
        requests
            .record_triage(&act, triage(Verdict::Act, 0))
            .unwrap();
        let fyi = add(&mut requests, "m2", "AB#4521");
        requests
            .record_triage(&fyi, triage(Verdict::Fyi, 0))
            .unwrap();
        let held = add(&mut requests, "m3", "AB#4522");
        requests
            .record_triage(&held, triage(Verdict::Fyi, 0))
            .unwrap();
        requests.hold(&held, "review", NOW, "too big").unwrap();
        let stale = add(&mut requests, "m4", "AB#4523");
        requests
            .record_triage(&stale, triage(Verdict::Act, 0))
            .unwrap();

        assert!(requests.unignore(&act).is_err());
        for id in [&act, &fyi, &held, &stale] {
            requests.ignore(id).unwrap();
        }
        requests.add(item(Source::Teams, "t1", "chat-7", "AB#4523", NOW + 1));
        for (id, state) in [
            (&act, State::Waiting),
            (&fyi, State::Triaged),
            (&held, State::Waiting),
            (&stale, State::New),
        ] {
            requests.unignore(id).unwrap();
            let request = requests.get(id).unwrap();
            assert_eq!(request.state, state, "{id}");
            assert_eq!(request.back, None);
        }
        assert!(requests.get(&stale).unwrap().needs_triage());
        let error = requests.unignore(&act).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("request {act} isn't ignored or done elsewhere")
        );
        assert!(requests.unignore("nope").is_err());
    }

    /// A new review request that brings a request back from done elsewhere (#2892) asks the
    /// owner again: once it is gone, the first read after moves the request again, even when
    /// no read saw it in between. A mention bringing it back doesn't: what the read finds gone
    /// is the review request from before.
    #[test]
    fn a_review_request_that_brings_a_request_back_moves_it_again_once_it_is_gone() {
        let fact = |dropped: Option<Reason>| Fact {
            what: "github.com/contoso-labs/widgets#12".into(),
            ended: None,
            dropped,
            asked: false,
        };
        for (source, ask, moves) in [
            (Source::Github, Ask::ReviewRequest, true),
            (Source::Teams, Ask::Mention, false),
        ] {
            let mut requests = Requests::default();
            let mut first = item(Source::Github, "n1@1", "widgets", WIDGETS_PR, NOW);
            first.ask = Some(Ask::ReviewRequest);
            let id = requests.add(first).id().to_owned();
            let gone = fact(Some(Reason::ReviewNotRequested));
            assert!(requests.done_elsewhere(&id, &gone, NOW + 3600));

            let mut again = item(source, "n1@2", "widgets", WIDGETS_PR, NOW + 4000);
            again.ask = Some(ask);
            requests.add(again);
            assert_eq!(requests.get(&id).unwrap().state, State::Waiting);
            let moved = requests.done_elsewhere(&id, &gone, NOW + 8000);
            assert_eq!(moved, moves, "{ask:?}");
            let state = requests.get(&id).unwrap().state;
            let expected = if moves {
                State::DoneElsewhere
            } else {
                State::Waiting
            };
            assert_eq!(state, expected, "{ask:?}");
        }
    }

    /// Retention removes the items kept longer ago than the retention period and the grades
    /// given longer ago. A request that keeps other items loses its triage and is triaged
    /// again; one with none left goes. With no requests, it makes none.
    #[test]
    fn retention_removes_old_items_and_the_requests_they_leave_empty() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        assert_eq!(prune(&profile, NOW, 30 * DAY).unwrap(), 0);
        assert!(!profile.dir.exists());

        let (old, both) = Requests::update(&profile, |requests| {
            let old = requests.add(item(Source::Mail, "m1", "inbox", "AB#1", NOW - 40 * DAY));
            let both = requests.add(item(Source::Mail, "m2", "inbox", "AB#2", NOW - 31 * DAY));
            requests.add(item(Source::Teams, "t1", "chat-7", "AB#2", NOW - 2 * DAY));
            requests.record_triage(both.id(), triage(Verdict::Act, 1))?;
            requests.grade(both.id(), NOW - 31 * DAY, true, true)?;
            Ok((old, both))
        })
        .unwrap();
        let fresh = Requests::update(&profile, |requests| {
            let fresh = requests.add(item(Source::Mail, "m3", "inbox", "AB#3", NOW));
            requests.record_triage(fresh.id(), triage(Verdict::Fyi, 0))?;
            requests.grade(fresh.id(), NOW, false, true)?;
            Ok(fresh)
        })
        .unwrap();

        assert_eq!(prune(&profile, NOW, 30 * DAY).unwrap(), 2);
        let requests = Requests::load(&profile).unwrap();
        assert!(requests.get(old.id()).is_none());
        let kept = requests.get(both.id()).unwrap();
        assert_eq!(kept.items.len(), 1);
        assert_eq!(kept.items[0].id, "t1");
        assert!(kept.grades.is_empty() && kept.triage.is_none());
        assert_eq!(kept.state, State::New);
        let fresh = requests.get(fresh.id()).unwrap();
        assert_eq!((fresh.state, fresh.grades.len()), (State::Triaged, 1));
        assert_eq!(prune(&profile, NOW, 30 * DAY).unwrap(), 0);

        assert_eq!(prune(&profile, NOW + 3 * DAY, 2 * DAY).unwrap(), 2);
        assert!(Requests::load(&profile).unwrap().requests.is_empty());
    }

    /// The agent prunes the Inbox with the stand-in log's retention period when it starts,
    /// then once a day while it runs.
    #[tokio::test(start_paused = true)]
    async fn the_agent_prunes_the_inbox_with_the_stand_in_log_s_retention() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        crate::standin::StandIn::update(&profile.standin_path(), |s| s.set_retention(7)).unwrap();
        let now = crate::runs::unix_now();
        Requests::update(&profile, |requests| {
            requests.add(item(Source::Mail, "m1", "inbox", "AB#1", now - DAY));
            requests.add(item(Source::Mail, "m2", "inbox", "AB#2", now - 8 * DAY));
            Ok(())
        })
        .unwrap();
        let ids = || -> Vec<String> {
            let requests = Requests::load(&profile).unwrap();
            let items = requests.requests.iter().flat_map(|r| &r.items);
            items.map(|item| item.id.clone()).collect()
        };

        let agent = tokio::spawn(crate::inbox::keep_pruned(profile.clone()));
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(ids(), ["m1"]);
        Requests::update(&profile, |requests| {
            requests.add(item(Source::Mail, "m3", "inbox", "AB#3", now - 8 * DAY));
            Ok(())
        })
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(DAY - 2)).await;
        assert_eq!(ids(), ["m1", "m3"]);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        assert_eq!(ids(), ["m1"]);
        agent.abort();
    }

    /// Each operation's answer for each ID: done, or refused with why.
    fn errors(done: &Each) -> Vec<(&str, Option<String>)> {
        done.iter()
            .map(|(id, result)| (id.as_str(), result.as_ref().err().map(|e| e.to_string())))
            .collect()
    }

    fn new_request(requests: &mut Requests, id: &str, text: &str) -> String {
        let added = requests.add(item(Source::Mail, id, "inbox", text, NOW));
        added.id().to_owned()
    }

    #[test]
    fn marking_requests_done_leaves_the_counts_and_undo_restores_each_prior_state() {
        use crate::inbox::{digest::Digest, view};

        let mut requests = Requests::default();
        let waiting = new_request(&mut requests, "m1", "AB#1");
        requests
            .record_triage(&waiting, triage(Verdict::Act, 0))
            .unwrap();
        let triaged = new_request(&mut requests, "m2", "AB#2");
        requests
            .record_triage(&triaged, triage(Verdict::Fyi, 0))
            .unwrap();
        let new = new_request(&mut requests, "m3", "AB#3");
        let ignored = new_request(&mut requests, "m4", "AB#4");
        requests.ignore(&ignored).unwrap();
        let elsewhere = new_request(&mut requests, "m5", WIDGETS_PR);
        let gone = Fact {
            what: WIDGETS_PR.into(),
            ended: None,
            dropped: Some(Reason::ReviewNotRequested),
            asked: false,
        };
        assert!(requests.done_elsewhere(&elsewhere, &gone, NOW + 1));
        let before = requests.clone();
        let ids = [
            waiting.clone(),
            triaged,
            new,
            ignored,
            elsewhere,
            waiting.clone(),
        ];
        let now = NOW + 60;
        let results = requests.done(&ids, now, "alice");
        assert_eq!(results.len(), 5);
        assert!(results.iter().all(|(_, result)| result.is_ok()));
        assert!(requests.done_at(&waiting, now + 1, "alice").is_err());
        for request in &requests.requests {
            assert_eq!(request.state, State::Done);
            assert_eq!(request.done_at, Some(now));
            assert_eq!(request.done_by.as_deref(), Some("alice"));
            assert_eq!(
                request.prior_state,
                Some(before.get(&request.id).unwrap().state)
            );
            assert!(request.put_away() && !request.needs_triage());
        }
        let counts = view::counts(&requests.requests, now);
        assert!(counts.values().all(|count| *count == 0), "{counts:?}");
        assert_eq!(view::views(&requests.requests, now)["done"], 5);
        let digest = |requests| Digest::build(requests, NOW - 1, false, now);
        assert_eq!(digest(&requests), digest(&Requests::default()));

        let results = requests.undone(&ids);
        assert!(results.iter().all(|(_, result)| result.is_ok()));
        assert_eq!(requests, before);
        assert!(requests.undone_one(&waiting).is_err());
    }

    #[test]
    fn undo_done_restores_the_asker_and_only_snoozes_that_still_hold() {
        let mut requests = Requests::default();
        let id = new_request(&mut requests, "m1", "AB#1");
        requests.ignore(&id).unwrap();
        let mut asked = item(Source::Mail, "m2", "inbox", "AB#1", NOW + 1);
        asked.ask = Some(Ask::DirectMessage);
        requests.add(asked);
        requests.snooze_at(&id, Some(NOW + 60), NOW + 2).unwrap();
        let before = requests.clone();
        requests.done_at(&id, NOW + 3, "alice").unwrap();
        assert!(requests.get(&id).unwrap().snoozed_at(NOW + 4).is_none());
        requests.undone_one(&id).unwrap();
        assert_eq!(requests, before);

        requests.snooze_at(&id, None, NOW + 5).unwrap();
        requests.done_at(&id, NOW + 6, "alice").unwrap();
        requests.add(item(Source::Teams, "t1", "chat", "AB#1", NOW + 7));
        requests.undone_one(&id).unwrap();
        let restored = requests.get(&id).unwrap();
        assert_eq!(restored.state, State::Waiting);
        assert!(restored.snoozed_at(NOW + 8).is_none());
        assert_eq!(restored.back.as_ref().unwrap().by, "Ada");
    }

    #[test]
    fn done_requests_stay_listed_newest_completion_first_until_retention_ends() {
        use crate::inbox::view;

        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let (first, second) = Requests::update(&profile, |requests| {
            let first = new_request(requests, "m1", "AB#1");
            let second = new_request(requests, "m2", "AB#2");
            requests.snooze_at(&first, None, NOW)?;
            requests.done_at(&first, NOW + 1, &profile.name)?;
            requests.done_at(&second, NOW + 2, &profile.name)?;
            requests.add(item(Source::Teams, "t1", "chat", "AB#1", NOW + 3));
            Ok((first, second))
        })
        .unwrap();

        let mut requests = Requests::load(&profile).unwrap();
        let listed = view::sorted(&requests.requests);
        assert_eq!((&listed[0].id, &listed[1].id), (&second, &first));
        assert!(listed[1].snoozed.is_none());
        let shown = view::request_json(listed[1], false, None);
        assert_eq!(shown["state"], "done");
        assert_eq!(shown["done_by"], "alice");
        assert_eq!(shown["prior_state"], "new");
        assert_eq!(shown["text"], "AB#1");
        assert!(requests.snooze_at(&first, None, NOW + 4).is_err());
        assert_eq!(requests.prune(NOW + DAY + 1, DAY), 2);
        assert!(requests.get(&second).is_none());
        let kept = requests.get(&first).unwrap();
        assert_eq!((kept.state, kept.done_at), (State::Done, Some(NOW + 1)));
        assert_eq!(requests.prune(NOW + DAY + 4, DAY), 1);
        assert!(requests.get(&first).is_none());
    }

    #[test]
    fn only_a_new_direct_ask_brings_a_done_request_back_and_says_who_asked() {
        let mut requests = Requests::default();
        let id = new_request(&mut requests, "m1", WIDGETS_PR);
        requests.done_at(&id, NOW + 1, "alice").unwrap();
        let mut chatter = item(Source::Github, "n1", "widgets", WIDGETS_PR, NOW + 2);
        chatter.standing_ask = Some(Ask::ReviewRequest);
        assert_eq!(requests.add(chatter), Added::Joined(id.clone()));
        let kept = requests.get(&id).unwrap();
        assert_eq!(kept.state, State::Done);
        assert!(!kept.needs_triage());
        assert_eq!(kept.done_at, Some(NOW + 1));

        let mut asked = item(Source::Teams, "t1", "chat", WIDGETS_PR, NOW + 3);
        asked.sender.name = "Bob".into();
        asked.ask = Some(Ask::Mention);
        assert_eq!(requests.add(asked.clone()), Added::Joined(id.clone()));
        let request = requests.get(&id).unwrap();
        assert_eq!(request.state, State::Waiting);
        assert!(request.needs_triage());
        assert_eq!(
            request.back,
            Some(Back {
                by: "Bob".into(),
                kind: Ask::Mention,
                at: NOW + 3,
            })
        );
        assert_eq!(request.done_at, None);
        assert_eq!(request.done_by, None);
        assert_eq!(request.prior_state, None);
        assert!(requests.undone_one(&id).is_err());

        // A source can still report the end of the old review after the new mention.
        let old = Fact {
            what: WIDGETS_PR.into(),
            ended: None,
            dropped: Some(Reason::ReviewNotRequested),
            asked: false,
        };
        assert!(!requests.done_elsewhere(&id, &old, NOW + 4));
        requests.done_at(&id, NOW + 4, "alice").unwrap();
        assert_eq!(requests.add(asked), Added::Seen(id.clone()));
        assert_eq!(requests.get(&id).unwrap().state, State::Done);
    }

    #[test]
    fn a_direct_ask_joining_an_open_and_a_done_request_still_brings_it_back() {
        let mut requests = Requests::default();
        let open = new_request(&mut requests, "m1", "AB#1");
        let done = new_request(&mut requests, "m2", "AB#2");
        requests.done_at(&done, NOW + 1, "alice").unwrap();
        let chatter = item(Source::Mail, "m0", "inbox", "AB#1 and AB#2", NOW + 1);
        assert_eq!(requests.add(chatter), Added::Joined(open.clone()));
        assert_eq!(requests.get(&done).unwrap().state, State::Done);
        assert_eq!(requests.get(&open).unwrap().state, State::New);
        let mut asked = item(Source::Mail, "m3", "inbox", "AB#1 and AB#2", NOW + 2);
        asked.ask = Some(Ask::DirectMessage);
        assert_eq!(requests.add(asked), Added::Joined(open.clone()));
        let request = requests.get(&open).unwrap();
        assert_eq!(request.state, State::Waiting);
        assert_eq!(request.back.as_ref().unwrap().by, "Ada");
        assert!(requests.get(&done).is_none());
    }

    /// Archiving takes requests out of every count, keeping what they have (#3523): triage
    /// leaves them archived and a snooze is refused. Unarchiving returns each to the state it
    /// had, exactly. Each of many IDs is done once, in the order given, or refused with why.
    #[test]
    fn archived_requests_leave_every_count_until_unarchived_to_the_state_they_had() {
        let mut requests = Requests::default();
        let waiting = new_request(&mut requests, "m1", "AB#1");
        requests
            .record_triage(&waiting, triage(Verdict::Act, 0))
            .unwrap();
        let triaged = new_request(&mut requests, "m2", "AB#2");
        requests
            .record_triage(&triaged, triage(Verdict::Fyi, 0))
            .unwrap();
        let ignored = new_request(&mut requests, "m3", "AB#3");
        requests.ignore(&ignored).unwrap();
        let before = requests.clone();

        let spaced = format!(" {triaged} ");
        let ids = [waiting.as_str(), &spaced, &ignored, &waiting, "nope"];
        let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        let done = requests.archive(&ids, NOW + 60);
        let nope = "there is no request \"nope\" in the Inbox".to_owned();
        let expected = [
            (waiting.as_str(), None),
            (triaged.as_str(), None),
            (ignored.as_str(), None),
            ("nope", Some(nope)),
        ];
        assert_eq!(errors(&done), expected);
        for request in &requests.requests {
            assert_eq!(request.state, State::Archived);
            assert!(request.put_away() && !request.needs_triage());
        }
        let counts = crate::inbox::view::counts(&requests.requests, NOW + 60);
        assert!(counts.values().all(|count| *count == 0), "{counts:?}");
        requests
            .record_triage(&waiting, triage(Verdict::Act, 0))
            .unwrap();
        assert_eq!(requests.get(&waiting).unwrap().state, State::Archived);
        let snooze = requests.snooze_at(&waiting, None, NOW + 61).unwrap_err();
        assert_eq!(snooze.to_string(), format!("request {waiting} is archived"));
        let again = requests.archive_at(&waiting, NOW + 61).unwrap_err();
        assert_eq!(
            again.to_string(),
            format!("request {waiting} is archived already")
        );

        let ids = [waiting.clone(), triaged.clone(), ignored.clone()];
        let done = requests.unarchive(&ids);
        assert!(done.iter().all(|(_, result)| result.is_ok()));
        assert_eq!(requests, before);
        let not = requests.unarchive_one(&waiting).unwrap_err();
        assert_eq!(not.to_string(), format!("request {waiting} isn't archived"));
    }

    /// A new direct ask brings an archived request back to wait for the owner, as it does an
    /// ignored one; chatter joins it and leaves it archived (#3523).
    #[test]
    fn a_new_direct_ask_brings_an_archived_request_back_and_chatter_leaves_it_archived() {
        let mut requests = Requests::default();
        let id = new_request(&mut requests, "m1", WIDGETS_PR);
        requests.archive_at(&id, NOW + 1).unwrap();
        let chatter = item(Source::Github, "n1", "widgets", WIDGETS_PR, NOW + 2);
        assert_eq!(requests.add(chatter), Added::Joined(id.clone()));
        let request = requests.get(&id).unwrap();
        assert_eq!((request.state, request.items.len()), (State::Archived, 2));

        let mut asked = item(Source::Teams, "t1", "chat-7", WIDGETS_PR, NOW + 3);
        asked.ask = Some(Ask::Mention);
        assert_eq!(requests.add(asked), Added::Joined(id.clone()));
        let request = requests.get(&id).unwrap();
        assert_eq!((request.state, request.archived), (State::Waiting, None));
        assert!(request.back.is_some() && request.needs_triage());
    }

    /// Deleting requests takes them out of every list and count at once, each once and in
    /// order, or refuses with why; undoing it within its window brings each back exactly as it
    /// was, and once the window ended it is refused (#3523).
    #[test]
    fn deleted_requests_leave_every_list_and_come_back_exactly_on_undo_within_the_window() {
        let mut requests = Requests::default();
        let a = new_request(&mut requests, "m1", "AB#1");
        requests.record_triage(&a, triage(Verdict::Act, 0)).unwrap();
        let b = new_request(&mut requests, "m2", "AB#2");
        requests.ignore(&b).unwrap();
        let c = new_request(&mut requests, "m3", "AB#3");
        let kept = requests.clone();
        let at_work = AtWork::from([(c.clone(), "a follow follows it".to_owned())]);

        let ids = [a.clone(), b.clone(), a.clone(), c.clone()];
        let done = requests.delete(&ids, NOW, &at_work);
        let busy = format!("request {c} isn't deleted: a follow follows it");
        let expected = [
            (a.as_str(), None),
            (b.as_str(), None),
            (c.as_str(), Some(busy)),
        ];
        assert_eq!(errors(&done), expected);
        let left: Vec<&str> = requests.requests.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(left, [c.as_str()]);
        let counts = crate::inbox::view::counts(&requests.requests, NOW);
        let counted = [counts["waiting"].clone(), counts["ignored"].clone()];
        assert_eq!(counted, [0, 0]);
        let twice = requests.delete_one(&a, NOW, &AtWork::new()).unwrap_err();
        assert_eq!(twice.to_string(), format!("request {a} is deleted already"));
        assert!(requests.archive_at(&a, NOW).is_err());

        let ids = [b.clone(), a.clone(), c.clone()];
        let done = requests.undo_delete(&ids, NOW + UNDO_SECS - 1);
        let not = format!("request {c} isn't deleted");
        let expected = [
            (b.as_str(), None),
            (a.as_str(), None),
            (c.as_str(), Some(not)),
        ];
        assert_eq!(errors(&done), expected);
        assert!(requests.deleted.is_empty());
        for id in [&a, &b, &c] {
            assert_eq!(requests.get(id), kept.get(id));
        }

        requests.delete(std::slice::from_ref(&a), NOW + 10, &AtWork::new());
        let late = requests.undo_delete_one(&a, NOW + 10 + UNDO_SECS);
        let ended = format!("the time to undo deleting request {a} has ended");
        assert_eq!(late.unwrap_err().to_string(), ended);
        let unknown = requests.undo_delete_one("nope", NOW).unwrap_err();
        let unknown_why = "there is no deleted request \"nope\" to bring back";
        assert_eq!(unknown.to_string(), unknown_why);
    }

    /// A delete survives a restart: read again from its file, it can still be undone within
    /// its window (#3523). A delete whose window ended while the agent was down is purged when
    /// it starts: the request goes from requests.json for good, and none of its text, IDs or
    /// places is kept, only hashes; its handlers' runs, follows and answers go with it.
    #[tokio::test(start_paused = true)]
    async fn a_delete_survives_a_restart_then_goes_for_good_leaving_only_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let now = crate::runs::unix_now();
        let id = Requests::update(&profile, |requests| {
            let text = format!("Ada's secret plan for {WIDGETS_PR}");
            let secret = item(
                Source::Teams,
                "msg-secret-1",
                "chat-secret",
                &text,
                now - 3600,
            );
            Ok(requests.add(secret).id().to_owned())
        })
        .unwrap();
        let ids = vec![id.clone()];
        let done = delete(&profile, &ids, now).unwrap();
        assert!(done[0].1.is_ok());
        assert!(Requests::load(&profile).unwrap().get(&id).is_none());

        // An agent that starts again reads the delete from the file, and can undo it.
        let done = Requests::update(&profile, |requests| {
            Ok(requests.undo_delete(&ids, now + UNDO_SECS - 1))
        })
        .unwrap();
        assert!(done[0].1.is_ok());
        assert!(Requests::load(&profile).unwrap().get(&id).is_some());

        // What the handlers kept of it goes with it; what they kept of another request stays.
        let run = |run: &str, request: &str| {
            serde_json::from_value::<crate::inbox::actions::Run>(serde_json::json!({
                "id": run, "handler": "reply", "request": request, "revision": 0,
                "triaged": now, "at": now, "outcome": "proposed", "why": "Ada's secret ask",
                "proposals": [{
                    "action": "reply", "target": "the Teams thread of item 1",
                    "policy": "practice", "text": "Ada, the secret plan is fine",
                    "acted": { "status": "practice", "policy": "practice", "at": now },
                }],
            }))
            .unwrap()
        };
        crate::inbox::actions::Runs::update(&profile, |runs| {
            runs.runs.extend([run("r1", &id), run("r2", "other")]);
            Ok(())
        })
        .unwrap();
        let follow = serde_json::from_value(serde_json::json!({
            "id": "f1", "handler": "reply", "request": id,
            "thing": { "kind": "pull-request", "repo": "github.com/contoso-labs/widgets",
                "number": 12 },
            "until": "pull-request-merged", "every_mins": 30, "max_runs": 5, "started": now,
            "deadline": now + DAY, "status": "done", "ended": now,
            "evidence": "Ada said the secret plan merged",
        }))
        .unwrap();
        crate::inbox::actions::Follows::update(&profile, |follows| {
            follows.follows.push(follow);
            Ok(())
        })
        .unwrap();
        let question = serde_json::from_value(serde_json::json!({
            "request": id, "revision": 0, "repo": "github.com/contoso-labs/widgets",
            "started": now, "on": "#devboxes:widgets", "plan": 1, "run": "run-1", "key": "k1",
            "state": "failed", "why": "Ada's secret question failed", "ended": now,
        }))
        .unwrap();
        crate::inbox::actions::repo_question::answer::Questions::update(&profile, |questions| {
            questions.questions.push(question);
            Ok(())
        })
        .unwrap();
        let done = delete(&profile, &ids, now - UNDO_SECS).unwrap();
        assert!(done[0].1.is_ok());
        let agent = tokio::spawn(crate::inbox::keep_deletes_purged(profile.clone()));
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        agent.abort();
        let runs = crate::inbox::actions::Runs::load(&profile).unwrap();
        let left: Vec<&str> = runs.runs.iter().map(|run| run.request.as_str()).collect();
        assert_eq!(left, ["other"]);
        let inbox = profile.inbox_dir();
        for file in ["follows.json", "questions.json"] {
            let text = std::fs::read_to_string(inbox.join(file)).unwrap();
            assert!(
                !text.contains("secret") && !text.contains(&id),
                "{file}: {text}"
            );
        }
        let text = std::fs::read_to_string(Requests::path(&profile)).unwrap();
        let secrets = [
            &id,
            "msg-secret-1",
            "chat-secret",
            "secret",
            "widgets",
            "Ada",
        ];
        for secret in secrets {
            assert!(!text.contains(secret), "{secret} is kept: {text}");
        }
        let requests = Requests::load(&profile).unwrap();
        assert!(requests.requests.is_empty() && requests.deleted.is_empty());
        assert_eq!(requests.gone.len(), 1);
        assert_eq!(requests.gone[0].seen, now - 3600);
        let hashes = &requests.gone[0].keys;
        assert!(!hashes.is_empty());
        for key in hashes {
            assert!(key.len() == 32 && key.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    /// Chatter about a deleted request stays out (#3523): while the delete can be undone, it
    /// joins the request to come back with it. Once the request is gone, an item about the
    /// same thing (on GitHub an issue shares its pull request's numbers, and a work item named
    /// with its organization is the one named without) or one of its items read again is left
    /// out, unless it asks the owner directly: that comes in as a new request, and what was
    /// kept goes. What is kept goes too once the retention period passed since it was seen.
    #[test]
    fn chatter_about_a_deleted_request_stays_out_and_a_new_direct_ask_comes_in_new() {
        let mut requests = Requests::default();
        let none = AtWork::new();
        let id = new_request(&mut requests, "m1", WIDGETS_PR);
        requests.ignore(&id).unwrap();
        requests.delete(std::slice::from_ref(&id), NOW, &none);
        let chatter = item(Source::Teams, "t1", "chat-7", WIDGETS_PR, NOW + 1);
        assert_eq!(requests.add(chatter), Added::Deleted);
        let reread = item(Source::Mail, "m1", "inbox", "read again", NOW + 2);
        assert_eq!(requests.add(reread), Added::Deleted);
        requests.undo_delete_one(&id, NOW + 2).unwrap();
        let request = requests.get(&id).unwrap();
        assert_eq!((request.state, request.items.len()), (State::Ignored, 2));

        requests.delete(std::slice::from_ref(&id), NOW + 3, &none);
        assert_eq!(requests.purge_deleted(NOW + 2 + UNDO_SECS), 0);
        assert_eq!(requests.purge_deleted(NOW + 3 + UNDO_SECS), 1);
        let issue = "https://github.com/contoso-labs/widgets/issues/12";
        for chatter in [
            item(Source::Github, "n1", "widgets", issue, NOW + DAY),
            item(Source::Mail, "m1", "inbox", "read again", NOW + DAY),
        ] {
            assert_eq!(requests.add(chatter), Added::Deleted);
        }
        assert!(requests.requests.is_empty());
        assert_eq!(requests.gone[0].seen, NOW + DAY);

        let mut asked = item(Source::Teams, "t3", "chat-7", WIDGETS_PR, NOW + DAY + 1);
        asked.ask = Some(Ask::Mention);
        let Added::New(new) = requests.add(asked) else {
            panic!("a new request")
        };
        assert_ne!(new, id);
        assert!(requests.gone.is_empty());
        let after = item(Source::Teams, "t4", "chat-7", WIDGETS_PR, NOW + DAY + 2);
        assert_eq!(requests.add(after), Added::Joined(new));

        let item_5 = new_request(&mut requests, "m5", "AB#5");
        requests.delete(std::slice::from_ref(&item_5), NOW, &none);
        requests.purge_deleted(NOW + UNDO_SECS);
        let mut named = item(Source::AzureBoards, "w5", "contoso", "", NOW + 2 * DAY);
        named.refs = vec![Ref::WorkItem {
            organization: Some("Contoso".into()),
            id: 5,
        }];
        assert_eq!(requests.add(named), Added::Deleted);
        requests.prune(NOW + 2 * DAY + 30 * DAY, 30 * DAY);
        assert_eq!(requests.gone.len(), 1);
        requests.prune(NOW + 2 * DAY + 31 * DAY, 30 * DAY);
        assert!(requests.gone.is_empty());
    }

    /// Chatter left out as a deleted request's keeps what else it names (#3523): later chatter
    /// about only that stays out too.
    #[test]
    fn chatter_left_out_as_a_deleted_requests_keeps_what_else_it_names_out() {
        let mut requests = Requests::default();
        let none = AtWork::new();
        let id = new_request(&mut requests, "m1", WIDGETS_PR);
        requests.delete(std::slice::from_ref(&id), NOW, &none);
        assert_eq!(requests.purge_deleted(NOW + UNDO_SECS), 1);
        let both = format!("{WIDGETS_PR} and AB#9");
        let chatter = item(Source::Teams, "t1", "chat-7", &both, NOW + DAY);
        assert_eq!(requests.add(chatter), Added::Deleted);
        let later = item(Source::Teams, "t2", "chat-8", "about AB#9", NOW + DAY + 1);
        assert_eq!(requests.add(later), Added::Deleted);
        assert!(requests.requests.is_empty());
        assert_eq!(requests.gone[0].seen, NOW + DAY + 1);
    }

    /// Deleting a whole state deletes only its requests, and only ignored, done-elsewhere or
    /// archived ones are deleted so (#3523).
    #[test]
    fn deleting_a_whole_state_deletes_only_ignored_done_elsewhere_or_archived_requests() {
        let mut requests = Requests::default();
        let a = new_request(&mut requests, "m1", "AB#1");
        let b = new_request(&mut requests, "m2", "AB#2");
        let c = new_request(&mut requests, "m3", "AB#3");
        let d = new_request(&mut requests, "m4", "AB#4");
        requests.ignore(&a).unwrap();
        requests.ignore(&b).unwrap();
        requests.archive_at(&d, NOW).unwrap();
        let none = AtWork::new();
        for state in [State::New, State::Waiting, State::Triaged] {
            let refused = requests.delete_in(state, NOW, &none).unwrap_err();
            let why = "only ignored, done-elsewhere or archived requests are deleted all at once";
            assert_eq!(refused.to_string(), why);
        }
        assert_eq!(requests.requests.len(), 4);

        let done = requests.delete_in(State::Ignored, NOW, &none).unwrap();
        assert_eq!(errors(&done), [(a.as_str(), None), (b.as_str(), None)]);
        let done = requests.delete_in(State::Archived, NOW, &none).unwrap();
        assert_eq!(errors(&done), [(d.as_str(), None)]);
        let left: Vec<&str> = requests.requests.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(left, [c.as_str()]);
        let done = requests
            .delete_in(State::DoneElsewhere, NOW, &none)
            .unwrap();
        assert!(done.is_empty());
    }

    /// A request a handler still works on isn't deleted, and says why (#3523): one a follow
    /// follows still, or one with a proposal waiting for the owner's sign-off. The others in
    /// the same delete go, and once the follow stops, its request goes too.
    #[test]
    fn a_request_a_handler_still_works_on_is_not_deleted_and_says_why() {
        use crate::inbox::actions::{Follows, Runs};
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let (followed, asking, free) = Requests::update(&profile, |requests| {
            let followed = new_request(requests, "m1", "AB#1");
            let asking = new_request(requests, "m2", "AB#2");
            let free = new_request(requests, "m3", "AB#3");
            Ok((followed, asking, free))
        })
        .unwrap();
        let follow = serde_json::from_value(serde_json::json!({
            "id": "f1",
            "handler": "pr-review",
            "request": followed,
            "thing": { "kind": "pull-request", "repo": "github.com/contoso-labs/widgets",
                "number": 12 },
            "until": "pull-request-merged",
            "every_mins": 30,
            "max_runs": 5,
            "started": NOW,
            "deadline": NOW + DAY,
            "status": "following",
        }))
        .unwrap();
        Follows::update(&profile, |follows| {
            follows.follows.push(follow);
            Ok(())
        })
        .unwrap();
        let run = serde_json::from_value(serde_json::json!({
            "id": "r1",
            "handler": "pr-review",
            "request": asking,
            "revision": 0,
            "triaged": NOW,
            "at": NOW,
            "outcome": "proposed",
            "why": "a review",
            "proposals": [{
                "action": "review",
                "target": "pull request github.com/contoso-labs/widgets#12",
                "policy": "ask",
                "text": "Looks good",
                "acted": { "status": "asking", "policy": "ask", "at": NOW },
            }],
        }))
        .unwrap();
        Runs::update(&profile, |runs| {
            runs.runs.push(run);
            Ok(())
        })
        .unwrap();

        let ids = [followed.clone(), asking.clone(), free.clone()];
        let done = delete(&profile, &ids, NOW).unwrap();
        let refused = errors(&done);
        let follows = refused[0].1.as_deref().unwrap();
        assert!(
            follows.starts_with(&format!("request {followed} isn't deleted: the pr-review"))
                && follows.contains("follow still follows pull request")
                && follows.ends_with("stop the follow first"),
            "{follows}"
        );
        let signs = refused[1].1.as_deref().unwrap();
        assert!(
            signs.contains("proposal to pull request github.com/contoso-labs/widgets#12")
                && signs.ends_with("waits for your sign-off: decline it first"),
            "{signs}"
        );
        assert_eq!(refused[2], (free.as_str(), None));
        let left = Requests::load(&profile).unwrap();
        let left: Vec<String> = left.requests.into_iter().map(|r| r.id).collect();
        assert_eq!(left, [followed.clone(), asking]);

        crate::inbox::actions::follows::stop(&profile, "f1", NOW + 1).unwrap();
        let done = delete(&profile, std::slice::from_ref(&followed), NOW + 1).unwrap();
        assert!(done[0].1.is_ok());
    }

    /// A request a repository question's answer still runs for isn't deleted (#3523), though
    /// its triage was cleared since, or it moved on to a later revision, while the answer runs.
    #[test]
    fn a_request_an_answer_still_runs_for_is_not_deleted_whatever_its_triage_or_revision() {
        use crate::inbox::actions::repo_question::answer::{self, Question};
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let asked =
            Requests::update(&profile, |requests| Ok(new_request(requests, "m1", "AB#1"))).unwrap();
        let question = Question {
            request: asked.clone(),
            revision: 7,
            repo: "github.com/contoso-labs/widgets".to_owned(),
            started: NOW,
            on: "#devboxes:widgets".to_owned(),
            conversation: None,
            context: Default::default(),
            plan: 1,
            run: "run-1".to_owned(),
            key: "q1".to_owned(),
            state: answer::State::Running,
        };
        answer::keep(&profile, question).unwrap();
        let request = Requests::load(&profile).unwrap();
        let request = request.get(&asked).unwrap();
        assert!(request.triage.is_none() && request.revision != 7);

        let done = delete(&profile, std::slice::from_ref(&asked), NOW + 1).unwrap();
        let why = done[0].1.as_ref().unwrap_err().to_string();
        assert!(
            why.contains("the answer to the question about github.com/contoso-labs/widgets runs"),
            "{why}"
        );
        assert_eq!(Requests::load(&profile).unwrap().requests.len(), 1);
    }

    /// A request a handler's run is under way on, before it kept anything, isn't deleted
    /// (#3523); once the run ends, it is, and no run starts on it while it is deleted.
    #[test]
    fn a_request_a_handler_runs_on_now_is_not_deleted_and_none_starts_on_a_deleted_one() {
        use crate::inbox::actions::working;
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "alice").unwrap();
        let asked =
            Requests::update(&profile, |requests| Ok(new_request(requests, "m1", "AB#1"))).unwrap();
        let ids = std::slice::from_ref(&asked);

        let mark = working::start(&profile, "pr-review", &asked, NOW).unwrap();
        assert!(mark.is_some());
        let done = delete(&profile, ids, NOW + 1).unwrap();
        let why = done[0].1.as_ref().unwrap_err().to_string();
        assert!(
            why.ends_with("the pr-review handler runs on it now: try again once its run ends"),
            "{why}"
        );
        // A mark the agent couldn't take back lasts only so long.
        let later = NOW + working::MAX_WORK_SECS + 1;
        assert!(working::of(&profile, &asked, later).is_none());

        drop(mark);
        assert!(working::of(&profile, &asked, NOW + 1).is_none());
        let done = delete(&profile, ids, NOW + 1).unwrap();
        assert!(done[0].1.is_ok());
        assert!(
            working::start(&profile, "pr-review", &asked, NOW + 2)
                .unwrap()
                .is_none()
        );
        assert!(working::of(&profile, &asked, NOW + 2).is_none());
    }
}
