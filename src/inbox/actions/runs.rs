//! The handlers' runs (#2188): `inbox/runs.json` in the owner's profile, owner-only. Each run
//! of a handler on a request is kept: the request and the triage it ran on, how it ended, what
//! the model proposed (each action with what it acts on, its repository and the policy that
//! applied there, its title and its text, secrets redacted and cut, and the texts it would post
//! on a pull request's lines, secrets redacted), what the engine dropped of the model's answer
//! and what Proofkin's rules left out of the request, each with why, the model and the calls it
//! used. A handler runs once on each triage of a request (see [`Runs::ran`]). The file also
//! keeps each handler's calls today, against its daily budget (see [`Used`]).
//!
//! Each proposal also keeps what Proofkin did with it by its policy (see [`Acted`] and
//! [`super::policies`]): nothing, for one whose action was off; the exact change its action
//! drafted, as a practice draft with the owner's grade, as a sign-off waiting for the owner,
//! or as a change made, signed off or on its own, with how that ended and what it made (IDs
//! only), and how undoing it ended, when the owner undid it (see [`super::undo`]).
//!
//! A run is kept no longer than the stand-in log's retention period, as the Inbox's items are
//! (see [`Runs::prune`]). A follow's runs say which follow made them (see [`Run::follow`]).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::act::Change;
use super::handlers::{ActionKind, Policy};
use crate::inbox::sources::Calls;
use crate::inbox::{Ref, Source, cut, redacted};
use crate::profile::Profile;
use crate::standin::practice::Grade;

/// The runs' file in the Inbox's folder.
pub const FILE: &str = "runs.json";
/// The most of a proposal's text kept, in characters.
pub const MAX_TEXT_CHARS: usize = 4000;
/// The most of a drafted plan kept, in characters: a plan is longer than a post.
pub const MAX_PLAN_CHARS: usize = 64_000;
/// The most of a proposal's title kept, in characters.
pub const MAX_TITLE_CHARS: usize = 300;
/// The most proposals a run keeps.
pub const MAX_PROPOSALS: usize = 10;
/// The most of a run's summary and why kept, in characters each.
const MAX_LINE_CHARS: usize = 1000;
/// The most notes a run keeps of what was dropped or left out, each cut to
/// [`MAX_NOTE_CHARS`].
const MAX_NOTES: usize = 20;
const MAX_NOTE_CHARS: usize = 300;

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// The model proposed actions the handler may take: each goes by its policy (see
    /// [`super::policies`]).
    Proposed,
    /// The model proposed nothing the handler may take.
    Nothing,
    /// Proofkin's rules left nothing to act for, or its built-in handler's own declined it (see
    /// [`super::Declined`]): no model was asked. A built-in's decline may propose its polite
    /// reply.
    Refused,
    /// The model's answer wasn't the JSON asked for.
    Failed,
}

impl Outcome {
    /// Its name, as the API and the audit log name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Nothing => "nothing",
            Self::Refused => "refused",
            Self::Failed => "failed",
        }
    }
}

/// What a proposal acts on, as the engine named it to the model (see
/// [`super::engine::Target`]): the item of its request it answers, a pull request, an issue
/// or a work item the request names, or the repository triage named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "kebab-case")]
pub enum On {
    /// The Teams thread or the mail an item of the request was asked in: the item, by its
    /// source and its ID there.
    Item { source: Source, id: String },
    /// A pull request, an issue or a work item the request names.
    Named { named: Ref },
    /// The repository triage named (`host/slug`).
    Repository { repo: String },
}

/// An action the model proposed, as the run keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub action: ActionKind,
    /// What it acts on, in words: "the Teams thread of item 1", "pull request
    /// github.com/contoso-labs/widgets#12".
    pub target: String,
    /// What it acts on, as the engine named it (see [`On`]): none in a run kept before
    /// Proofkin named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<On>,
    /// The repository it acts in, whose policy applied, if any (`host/slug`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// The policy that applied when it was proposed.
    pub policy: Policy,
    /// Its title, for a work item or an issue to file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What it would post or do, in plain text.
    pub text: String,
    /// Where exactly its built-in handler's own rules said it acts, for its action's draft (see
    /// [`super::Ruling`]): the threads a review posts on the head it reviewed, or the head an
    /// approval approves (#2189). Null for the model's proposals.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub at: Value,
    /// What Proofkin did with it by its policy: none until it acts on it, and for an action it
    /// can't take yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acted: Option<Acted>,
    /// For a reply's draft: what Proofkin read around the message it answers, and the owner's
    /// Context choice it was drafted with (see [`crate::draft_context`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<crate::draft_context::Used>,
}

/// How far Proofkin got with a proposal, by its policy (see [`super::policies`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Its action was off by the time Proofkin acted on it: nothing happened.
    Off,
    /// A practice draft of what it would do, for the owner to grade: never made.
    Practice,
    /// It waits for the owner's sign-off on its exact change.
    Asking,
    /// The owner declined it: nothing was made.
    Declined,
    /// Being made, signed off or on its own: never made again.
    Making,
    /// Made.
    Done,
    /// Not drafted, or not made, as it says.
    Failed,
    /// Whether it was made isn't known, as it says: check before making it again.
    Uncertain,
    /// Made, and being undone at the owner's ask (see [`super::undo`]).
    Undoing,
    /// Made, then undone at the owner's ask: never made again.
    Undone,
}

impl Status {
    /// Its name, as `runs.json`, the API and the audit log name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Practice => "practice",
            Self::Asking => "asking",
            Self::Declined => "declined",
            Self::Making => "making",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Uncertain => "uncertain",
            Self::Undoing => "undoing",
            Self::Undone => "undone",
        }
    }
}

/// What Proofkin did with a proposal, by its policy (see [`super::policies`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acted {
    pub status: Status,
    /// The policy it went by: the one that applied to it then, or `ask` where `auto` asked
    /// instead, saying why.
    pub policy: Policy,
    /// Why it went by another policy than its own, why nothing happened, or why it failed
    /// before it was made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// When Proofkin acted on it, in seconds since the Unix epoch.
    pub at: u64,
    /// The exact change its action drafted: what a practice draft shows, a sign-off signs and
    /// is made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    /// The owner's grade, on a practice draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graded: Option<Graded>,
    /// The owner's sign-off, on one they signed off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_off: Option<SignedOff>,
    /// How it ended: made, not made, of unknown outcome, or declined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
    /// How undoing it ended, the last time the owner asked: undone, or not, saying why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone: Option<Ended>,
}

impl Acted {
    /// `status`, by `policy`, at `at`, saying `why`, with nothing else yet.
    pub fn new(status: Status, policy: Policy, why: &str, at: u64) -> Self {
        Self {
            status,
            policy,
            why: cut(&redacted(why), MAX_LINE_CHARS),
            at,
            change: None,
            graded: None,
            signed_off: None,
            ended: None,
            undone: None,
        }
    }
}

/// The owner's grade on a practice draft, as on an answer the stand-in would have given where
/// it practices (#1845): good, small edits with the text as they edited it, or wrong with
/// their note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Graded {
    pub grade: Grade,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// For small edits, the text as the owner edited it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// For a wrong one, the owner's note, if they wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The owner's sign-off: the SHA-256 of exactly the change they signed off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedOff {
    pub digest: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// The standing approval that signed it off for them, by its ID (see
    /// [`super::standing`]): none when they signed it off themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<String>,
}

/// How a proposal ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ended {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// In words, on one line, secrets redacted.
    pub text: String,
    /// A link to what it made, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// What it made, as its action names it, to undo it (see [`super::act::Action::undo`]):
    /// the IDs of the message, the comment, the review or the work item; null when there is
    /// nothing to undo.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub made: Value,
}

impl Ended {
    /// At `at`, as `text` says, with no link.
    pub fn new(at: u64, text: &str) -> Self {
        Self {
            at,
            text: cut(&redacted(text), MAX_NOTE_CHARS * 2),
            link: None,
            made: Value::Null,
        }
    }
}

/// A run of a handler on a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// Its ID: 8 hexadecimal digits.
    pub id: String,
    /// The handler, by the kind it handles.
    pub handler: String,
    /// The request's ID in the Inbox.
    pub request: String,
    /// The request's revision it ran on.
    pub revision: u32,
    /// When the triage it ran on was made, in seconds since the Unix epoch.
    pub triaged: u64,
    /// When it ran, in seconds since the Unix epoch: its retention counts from then.
    pub at: u64,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<Proposal>,
    /// What the engine dropped of the model's answer, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
    /// What Proofkin's rules left out of the request, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    /// The model's summary of what it proposed, in a sentence.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// Why, in a sentence: the model's, or Proofkin's when it asked none.
    pub why: String,
    /// The provider and the model it asked, if it asked one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub model_calls: u32,
    #[serde(default)]
    pub workiq_calls: u32,
    /// The follow it ran for, by its ID (see [`super::follows`]): on a change to what the
    /// follow follows, or to hand its request over to the owner. None for a run on a triage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<String>,
    /// When a change it proposed found that what it acts on had moved since (see
    /// [`super::act::Made::Again`]), such as a pull request whose head moved since its review,
    /// in seconds since the Unix epoch: it no longer counts as its handler's run on the
    /// request's triage, so its handler runs on the request again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<u64>,
}

/// A handler's calls on a day, against its daily budget.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Used {
    pub model: Calls,
    pub workiq: Calls,
    /// Its follows' looks.
    pub looks: Calls,
}

impl Used {
    /// Its model calls on `today` (`YYYY-MM-DD`).
    pub fn model_on(&self, today: &str) -> u32 {
        count_on(&self.model, today)
    }

    /// Its Work IQ calls on `today` (`YYYY-MM-DD`).
    pub fn workiq_on(&self, today: &str) -> u32 {
        count_on(&self.workiq, today)
    }

    /// Its follows' looks on `today` (`YYYY-MM-DD`).
    pub fn looks_on(&self, today: &str) -> u32 {
        count_on(&self.looks, today)
    }

    /// Notes a model call on `today`.
    pub fn model_call(&mut self, today: &str) {
        add_on(&mut self.model, today);
    }

    /// Notes a look of one of its follows on `today`.
    pub fn look(&mut self, today: &str) {
        add_on(&mut self.looks, today);
    }

    /// Adds the calls `after` counts on `today` beyond those `before` counts: what a piece of
    /// work counted since it read a handler's calls as `before`. Kept on the calls as they are
    /// now, those other work counted meanwhile, such as a sign-off's, stay counted.
    pub fn add_counted(&mut self, before: &Used, after: &Used, today: &str) {
        for (kept, was, now) in [
            (&mut self.model, &before.model, &after.model),
            (&mut self.workiq, &before.workiq, &after.workiq),
            (&mut self.looks, &before.looks, &after.looks),
        ] {
            let added = count_on(now, today).saturating_sub(count_on(was, today));
            for _ in 0..added {
                add_on(kept, today);
            }
        }
    }
}

fn count_on(calls: &Calls, today: &str) -> u32 {
    if calls.day == today { calls.count } else { 0 }
}

/// Counts one more of `calls` on `today`.
fn add_on(calls: &mut Calls, today: &str) {
    if calls.day != today {
        *calls = Calls {
            day: today.to_owned(),
            count: 0,
        };
    }
    calls.count += 1;
}

/// The runs, and each handler's calls, as their file keeps them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runs {
    /// The runs, oldest first.
    #[serde(default)]
    pub runs: Vec<Run>,
    /// Each handler's calls on its last day, by the kind it handles.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub used: BTreeMap<String, Used>,
    /// The requests a handler's built-in couldn't read on their triage, which wait before they
    /// are due again (see [`Unread`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<Unread>,
}

/// A request a handler's built-in couldn't read (see [`super::builtin::BuiltIn::gather`]) on a
/// triage, as it failed the last time: the handler goes on with its other requests, and this
/// one waits before it is due again, longer each time in a row (see
/// [`super::engine::due`]). A run on the request ends its wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unread {
    /// The handler, by the kind it handles.
    pub handler: String,
    pub request: String,
    /// The revision of the request, and when it was triaged, that it couldn't be read on.
    pub revision: u32,
    pub triaged: u64,
    /// When it last couldn't, in seconds since the Unix epoch.
    pub at: u64,
    /// How many times in a row it couldn't.
    pub times: u32,
}

impl Runs {
    /// Where `profile` keeps them.
    pub fn path(profile: &Profile) -> PathBuf {
        profile.inbox_dir().join(FILE)
    }

    /// `profile`'s runs: none when it has none yet.
    pub fn load(profile: &Profile) -> Result<Self> {
        crate::inbox::read(&Self::path(profile))
    }

    /// Changes `profile`'s runs with `change` under their lock, and writes them, owner-only,
    /// when it succeeds and changed them.
    pub fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let path = Self::path(profile);
        let _lock = crate::inbox::lock(&path)?;
        let mut runs: Self = crate::inbox::read(&path)?;
        let before = runs.clone();
        let result = change(&mut runs)?;
        if runs != before {
            crate::inbox::write(&path, &runs)?;
        }
        Ok(result)
    }

    /// Whether the handler of the kind `handler` ran on the revision `revision` of request
    /// `request`, triaged at `triaged`: a follow's runs don't count, nor one whose handler runs
    /// again (see [`Run::again`]).
    pub fn ran(&self, handler: &str, request: &str, revision: u32, triaged: u64) -> bool {
        self.runs.iter().any(|run| {
            run.handler.eq_ignore_ascii_case(handler)
                && run.follow.is_none()
                && run.again.is_none()
                && run.request == request
                && run.revision == revision
                && run.triaged == triaged
        })
    }

    /// How the built-in of the handler of the kind `handler` last couldn't read the revision
    /// `revision` of request `request`, triaged at `triaged`, if it couldn't since a run on it
    /// (see [`Unread`]).
    pub fn unread_of(
        &self,
        handler: &str,
        request: &str,
        revision: u32,
        triaged: u64,
    ) -> Option<&Unread> {
        self.unread.iter().find(|unread| {
            unread.handler.eq_ignore_ascii_case(handler)
                && unread.request == request
                && unread.revision == revision
                && unread.triaged == triaged
        })
    }

    /// Notes at `at` that the built-in of the handler of the kind `handler` couldn't read the
    /// revision `revision` of request `request`, triaged at `triaged`: once more in a row, on
    /// the same triage, or for the first time.
    pub fn note_unread(
        &mut self,
        handler: &str,
        request: &str,
        revision: u32,
        triaged: u64,
        at: u64,
    ) {
        let times = self
            .unread_of(handler, request, revision, triaged)
            .map_or(0, |unread| unread.times);
        self.unread.retain(|unread| {
            !(unread.handler.eq_ignore_ascii_case(handler) && unread.request == request)
        });
        self.unread.push(Unread {
            handler: handler.to_owned(),
            request: request.to_owned(),
            revision,
            triaged,
            at,
            times: times.saturating_add(1),
        });
    }

    /// The runs on request `id`, newest first.
    pub fn of_request(&self, id: &str) -> Vec<&Run> {
        let mut runs: Vec<&Run> = self.runs.iter().filter(|run| run.request == id).collect();
        runs.reverse();
        runs
    }

    /// The run `id`.
    pub fn get(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|run| run.id == id)
    }

    /// The handler of the kind `handler`'s calls, by its budget's day.
    pub fn used(&self, handler: &str) -> Used {
        self.used
            .iter()
            .find(|(kind, _)| kind.eq_ignore_ascii_case(handler))
            .map(|(_, used)| used.clone())
            .unwrap_or_default()
    }

    /// Keeps `used`, the calls of the handler of the kind `handler`, in place of those kept of
    /// that kind, in any case.
    pub fn set_used(&mut self, handler: &str, used: Used) {
        self.used
            .retain(|kind, _| !kind.eq_ignore_ascii_case(handler));
        self.used.insert(handler.to_owned(), used);
    }

    /// Counts on the handler of the kind `handler` the calls `after` counts on `today` beyond
    /// those `before` counts, its calls as a piece of its work read them when it began (see
    /// [`Used::add_counted`]).
    pub fn add_used(&mut self, handler: &str, before: &Used, after: &Used, today: &str) {
        let mut used = self.used(handler);
        used.add_counted(before, after, today);
        self.set_used(handler, used);
    }

    /// Keeps `run`, with a new ID, its texts' secrets redacted, those it would post on a pull
    /// request's lines too (see [`redacted_at`]), and each cut; returns its ID. A run on a
    /// triage ends its request's wait for its handler (see [`Unread`]).
    pub fn record(&mut self, run: Run) -> String {
        let id = self.new_id();
        if run.follow.is_none() {
            self.unread.retain(|unread| {
                !(unread.handler.eq_ignore_ascii_case(&run.handler)
                    && unread.request == run.request)
            });
        }
        let notes = |notes: Vec<String>| -> Vec<String> {
            notes
                .iter()
                .take(MAX_NOTES)
                .map(|note| cut(&redacted(note), MAX_NOTE_CHARS))
                .collect()
        };
        let proposals = run
            .proposals
            .into_iter()
            .take(MAX_PROPOSALS)
            .map(|proposal| Proposal {
                title: proposal
                    .title
                    .map(|title| cut(&redacted(&title), MAX_TITLE_CHARS)),
                text: cut(&redacted(&proposal.text), MAX_TEXT_CHARS),
                target: cut(&redacted(&proposal.target), MAX_NOTE_CHARS),
                at: redacted_at(proposal.at),
                context: proposal.context.map(|mut used| {
                    used.line = cut(&redacted(&used.line), MAX_LINE_CHARS);
                    used
                }),
                ..proposal
            })
            .collect();
        self.runs.push(Run {
            id: id.clone(),
            proposals,
            dropped: notes(run.dropped),
            left_out: notes(run.left_out),
            summary: cut(&redacted(&run.summary), MAX_LINE_CHARS),
            why: cut(&redacted(&run.why), MAX_LINE_CHARS),
            ..run
        });
        id
    }

    /// Removes at `now` each run made longer ago than the retention period of
    /// `retention_secs`, and each request's wait noted longer ago. Returns how many runs it
    /// removed.
    pub fn prune(&mut self, now: u64, retention_secs: u64) -> usize {
        let before = self.runs.len();
        self.runs
            .retain(|run| now.saturating_sub(run.at) <= retention_secs);
        self.unread
            .retain(|unread| now.saturating_sub(unread.at) <= retention_secs);
        before - self.runs.len()
    }

    /// A new run ID: 8 hexadecimal digits that no run has.
    fn new_id(&self) -> String {
        loop {
            let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_owned();
            if !self.runs.iter().any(|run| run.id == id) {
                return id;
            }
        }
    }
}

/// Removes from `profile`'s runs at `now` those older than the retention period of
/// `retention_secs` (see [`Runs::prune`]). Returns how many it removed; with no runs, it makes
/// none.
pub fn prune(profile: &Profile, now: u64, retention_secs: u64) -> Result<usize> {
    if !Runs::path(profile).exists() {
        return Ok(0);
    }
    Runs::update(profile, |runs| Ok(runs.prune(now, retention_secs)))
}

/// `at`, where a proposal or its change acts (see [`Proposal::at`]), with the secrets of the
/// texts it posts on a pull request redacted: those of a review's threads, and of its answers
/// to its earlier threads and its resolutions of them (#2189).
pub(super) fn redacted_at(mut at: Value) -> Value {
    if !at.is_object() {
        return at;
    }
    for key in ["threads", "answer", "resolve"] {
        let listed = at.get_mut(key).and_then(Value::as_array_mut);
        for thread in listed.into_iter().flatten() {
            let text = thread.get("text").and_then(Value::as_str).map(redacted);
            if let Some(text) = text {
                thread["text"] = Value::String(text);
            }
        }
    }
    at
}
