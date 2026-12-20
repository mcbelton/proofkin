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

use std::path::PathBuf;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::{Ask, Item, Ref, Source, cut, redacted};
use crate::profile::Profile;

/// The requests' file in the Inbox's folder.
pub const FILE: &str = "requests.json";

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
    /// Done elsewhere (#2892): what it is about ended, or no longer asks the owner, as
    /// [`Request::done_elsewhere`] says.
    DoneElsewhere,
    /// The owner ignored it.
    Ignored,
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

/// What brought an ignored request back (#2669): a new direct ask (see [`Requests::add`]).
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
    /// What brought it back after the owner ignored it, until they ignore it again (see
    /// [`Back`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<Back>,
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

    /// Whether it is put away: ignored, or done elsewhere. Triage, a handler's hand-over and
    /// retention leave it so.
    pub fn put_away(&self) -> bool {
        matches!(self.state, State::Ignored | State::DoneElsewhere)
    }

    /// Whether triage should run on it: it isn't ignored nor done elsewhere, and it has no
    /// triage of its revision.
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
}

impl Added {
    /// The request's ID.
    pub fn id(&self) -> &str {
        match self {
            Self::New(id) | Self::Joined(id) | Self::Seen(id) => id,
        }
    }
}

/// The Inbox's requests, as its file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requests {
    #[serde(default)]
    pub requests: Vec<Request>,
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
    /// about one thing. The merged request is ignored only if all of them were; else it is
    /// triaged again. An item that asks the owner directly (see [`super::Ask`]) brings an
    /// ignored request back: it waits for them, to be triaged again, and says who asked (see
    /// [`Back`]). So does one asked after the read that moved a request done elsewhere, which
    /// then moves again only on what happens after it came back (see [`Watch::back`]). Other
    /// items leave it ignored, or done elsewhere. An item that joins a request ends its snooze
    /// until something new comes, and one that asks directly ends any snooze (see [`Snooze`]).
    pub fn add(&mut self, item: Item) -> Added {
        if let Some(request) = self
            .requests
            .iter()
            .find(|request| request.items.iter().any(|kept| kept.same(&item)))
        {
            return Added::Seen(request.id.clone());
        }
        let matched: Vec<usize> = (0..self.requests.len())
            .filter(|&at| self.requests[at].joins(&item))
            .collect();
        let Some((&first, rest)) = matched.split_first() else {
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
                done_elsewhere: None,
                elsewhere: Watch::default(),
                context: Default::default(),
                snoozed: None,
            });
            return Added::New(id);
        };
        let back = Back::of(&item);
        // Something new ends a snooze until there is; a direct ask ends any snooze.
        let wakes = back.is_some();
        let mut merged = Vec::new();
        for &at in rest.iter().rev() {
            merged.push(self.requests.remove(at));
        }
        let request = &mut self.requests[first];
        if !merged.is_empty() {
            let all_ignored = request.state == State::Ignored
                && merged.iter().all(|other| other.state == State::Ignored);
            for other in merged.into_iter().rev() {
                request.items.extend(other.items);
                request.grades.extend(other.grades);
                request.revision = request.revision.max(other.revision);
                request.back = request.back.take().or(other.back);
            }
            request.grades.sort_by_key(|grade| grade.at);
            request.triage = None;
            request.state = if all_ignored {
                State::Ignored
            } else {
                State::New
            };
            request.done_elsewhere = None;
        }
        // A done-elsewhere request comes back only on an ask made after the read that moved
        // it: the notification of the merge that moved it may ask too.
        let after_move = request.elsewhere.read.is_none_or(|read| item.at > read);
        let returns = match request.state {
            State::Ignored => true,
            State::DoneElsewhere => after_move,
            _ => false,
        };
        if returns && let Some(back) = back {
            if request.state == State::DoneElsewhere {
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
        }
        if wakes || request.snoozed.as_ref().is_some_and(|s| s.until.is_none()) {
            request.snoozed = None;
        }
        request.items.push(item);
        request.changed();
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
    /// it needs action makes it wait for the owner. An ignored request stays ignored, and one
    /// done elsewhere stays so.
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
        request.done_elsewhere = None;
        request.snoozed = None;
        Ok(())
    }

    /// The owner snoozes request `id` at `now` (#2621), until `until` (seconds since the Unix
    /// epoch), or with none until something new comes to it (see [`Snooze`]): it leaves the
    /// Inbox's list until then. Snoozing it again sets its time again. Fails for a request
    /// ignored or done elsewhere, or a time not to come.
    pub fn snooze_at(&mut self, id: &str, until: Option<u64>, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        match request.state {
            State::Ignored => bail!("request {id} is ignored"),
            State::DoneElsewhere => bail!("request {id} is done elsewhere"),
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

    /// The owner has request `id` triaged again at `now`, ignored, done elsewhere or not: one a
    /// handler handed over to them goes back to the handlers (see [`Held`]), and one done
    /// elsewhere comes back as [`Requests::unignore_at`] brings it back.
    pub fn retriage_at(&mut self, id: &str, now: u64) -> Result<()> {
        let request = self.get_mut(id)?;
        if request.state == State::DoneElsewhere {
            request.done_elsewhere = None;
            request.elsewhere.came_back(now);
        }
        request.triage = None;
        request.state = State::New;
        request.held = None;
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
    /// it waits for them (unless they ignored it, or it is done elsewhere), and no handler runs
    /// on it again until they have it triaged again.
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
    /// that loses its last item goes. Returns how many items it removed.
    pub fn prune(&mut self, now: u64, retention_secs: u64) -> usize {
        let kept = |at: u64| now.saturating_sub(at) <= retention_secs;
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

    /// A new request ID: 8 hexadecimal digits that no request has.
    fn new_id(&self) -> String {
        loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
            if self.get(&id).is_none() {
                return id;
            }
        }
    }
}

/// Removes from `profile`'s Inbox at `now` what is older than the retention period of
/// `retention_secs` (see [`Requests::prune`]). Returns how many items it removed; with no
/// requests, it makes none.
pub fn prune(profile: &Profile, now: u64, retention_secs: u64) -> Result<usize> {
    if !Requests::path(profile).exists() {
        return Ok(0);
    }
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
}
