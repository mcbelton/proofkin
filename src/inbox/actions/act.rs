//! The actions a handler takes (#2188): what an action Proofkin takes for a handler does with
//! a proposal of its kind (see [`super::ActionKind`]), once its policy says to (see
//! [`super::policies`]):
//!
//! - [`Reply`] replies in the Teams thread the request was asked in, quoting its message in a
//!   chat, and [`ReplyMail`] replies to its mail, to its sender alone (see [`replies`]);
//! - [`Comment`] comments on a GitHub issue or an Azure Boards work item; [`Review`] comments
//!   on a pull request in a thread of its own (a review on GitHub, a thread on Azure Repos);
//!   [`Approve`] approves it on the head it drafted (an APPROVE review on GitHub, a vote on
//!   Azure Repos), only by the approvals rule; and [`File`] files an issue on GitHub, or a
//!   work item of the project's backlog type in Azure Boards (see [`repos`]);
//! - [`Plan`] drafts a plan with the owner's model, for the repository, an issue or a work
//!   item, and starts it on their peers, through the agent's web UI, once it works in that
//!   repository alone (see [`plans`]); the assigned-work handler's plans keep to its rules too,
//!   and reply on their issue or work item once they start (see [`super::assigned_work`]).
//!
//! An action drafts the exact change it would make for a proposal (see [`Action::draft`]):
//! where exactly it acts, as it names it (a chat and the message it answers, a pull request and
//! the head commit it approves…), the AI label what it posts carries, and what it says. That
//! change is what a practice draft shows for the owner to grade, what a sign-off signs by its
//! SHA-256 (see [`Change::digest`]), and what is made (see [`Action::make`]), exactly as it
//! is, once.
//!
//! Everything an action posts carries the AI label, the stand-in's (see [`label`] and
//! [`labeled`]), however its text was edited. It goes only to askers in the owner's
//! organization, and to places outsiders can't read, by Proofkin's rules (#1785, see
//! [`super::rules`]), checked again when it is made: who can read the Teams chat or channel,
//! that a mail's sender is in the organization (its reply goes to them alone), that a
//! repository is private, as its account reads it, and that a plan works in that repository
//! alone. Request content stays data: an action makes only what its change says, in the
//! handler model's words or the owner's. Each action's model calls and Work IQ calls count on
//! the handler's daily budget (see [`Action::model_calls`] and [`Action::workiq_calls`]).
//!
//! What a change made is kept (the IDs of the message, the comment, the review, the issue or
//! the work item), so that the owner can undo it where its host allows (see [`Action::undo`]
//! and [`super::undo`]): a Teams reply or a comment is deleted, an approval withdrawn (its
//! vote reset on Azure Repos, its review dismissed on GitHub), a filed work item deleted and a
//! filed issue closed. A mail can't be unsent, GitHub keeps a review once it is posted, and a
//! plan that started stops from its card in the web UI.
//!
//! The actions are public, so that built-in handlers reach them (see [`super::builtin`]):
//! #2189's pull request reviews take [`Review`] and [`Approve`], and #2193's plans started
//! from work items take [`Plan`].

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::handlers::ActionKind;
use super::runs::{On, Proposal, Run};
use crate::inbox::Request;
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore};
use crate::standin::{StandIn, says_ai};
use crate::workiq::client::Client;

mod plans;
mod replies;
mod repos;

pub use plans::{ItemText, Plan, Planner, Started, asked_of, goal_in, serve, works_only_in};
pub(super) use plans::{NO_PLANNER, served};
pub use replies::{Reply, ReplyMail};
pub(super) use replies::{is_channel, mail_id_ok};
pub use repos::{Answer, Approve, Comment, File, KEEPS_APPROVALS, Review, ThreadAt};
pub(super) use repos::{
    Checks, GIT_VERSION, MAX_THREAD_CHARS, MAX_THREADS, Repository, Rest, Thread, thread_path_ok,
};

/// An action Proofkin takes for a handler: it drafts the exact change it would make for a
/// proposal, makes it, and undoes it where its host allows (see the module's documentation).
#[async_trait::async_trait]
pub trait Action: Send + Sync {
    /// The action it takes.
    fn kind(&self) -> ActionKind;

    /// The model calls drafting a change takes, at most: they count on the handler's daily
    /// model budget before it drafts (see [`super::policies`]).
    fn model_calls(&self) -> u32 {
        0
    }

    /// The Work IQ calls making `change` takes, at most: they count on the handler's daily
    /// Work IQ budget before it is made (see [`super::policies`]).
    fn workiq_calls(&self, _change: &Change) -> u32 {
        0
    }

    /// The Work IQ calls undoing `change` takes, at most, which count the same way.
    fn undo_workiq_calls(&self, _change: &Change) -> u32 {
        0
    }

    /// What it would do for `proposal`, exactly (see [`Draft`]); or why it can't, in words.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String>;

    /// Why `change`, which its policy would make on its own, asks the owner instead, as its
    /// host says just before it is made, if it does: the approval of a head a built-in's review
    /// found clean asks where its pull request's base branch keeps an approval once the pull
    /// request moves (see [`Approve`]). Most changes never ask instead.
    async fn asks_instead(&self, _acting: &Acting<'_>, _change: &Change) -> Option<String> {
        None
    }

    /// What making `change` would come to, without making anything, once what its sign-off is
    /// bound to moved since it was drafted (#2623, see [`Change::bound`]): a pull request whose
    /// head isn't the one it names, as its host says now ([`Made::Again`] where its handler
    /// then runs on the request again, else [`Made::Failed`]). None while it is still that one,
    /// or when its host can't say: making it checks again.
    async fn moved(&self, _acting: &Acting<'_>, _change: &Change) -> Option<Made> {
        None
    }

    /// Makes `change`, exactly as it is, once, and says how that ended. `automatic` when no
    /// person signed it off: an approval then says it is automated (#1209).
    async fn make(&self, acting: &Acting<'_>, change: &Change, automatic: bool) -> Made;

    /// Whether `change`, which it made as `made` says (see [`Made::Done`]), can be undone:
    /// `Ok`, or why not, in words (its host doesn't allow it, or nothing says what it made).
    fn undoable(&self, _change: &Change, _made: &Value) -> Result<(), String> {
        Err(format!("its host doesn't let a {} be undone", self.kind()))
    }

    /// Undoes `change`, which it made as `made` says, once (see [`Action::undoable`]), and
    /// says how that ended: [`Made::Done`] once it is undone.
    async fn undo(&self, _acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        match self.undoable(change, made) {
            Ok(()) => Made::Failed("it can't be undone".to_owned()),
            Err(why) => Made::Failed(why),
        }
    }
}

/// What an action drafts, makes and undoes a change with.
pub struct Acting<'a> {
    pub profile: &'a Profile,
    /// The run whose proposal it acts on.
    pub run: &'a Run,
    /// The request the run was on, as the Inbox has it now: none once it is gone.
    pub request: Option<&'a Request>,
    /// Work IQ, with the owner's sign-in, when Proofkin could connect.
    pub client: Option<&'a Client>,
    pub gh: &'a Cli,
    pub az: &'a Cli,
    /// Where repository tokens are kept.
    pub store: &'a dyn CredentialStore,
}

/// What an action would do for a proposal: where exactly it acts, as it names it, with the
/// label what it posts carries, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// Where exactly it acts, as the action names it: `{"chat": …, "message": …, "label":
    /// …}`, `{"repo": …, "pull": …, "head": …, "label": …}`.
    pub at: Value,
    /// Its title, for a work item or an issue to file.
    pub title: Option<String>,
    /// What it posts, in plain text, or the plan it starts.
    pub text: String,
}

/// The exact change an action makes for a proposal: its action, what it acts on and in which
/// repository, as the proposal says, then where exactly and what it says, as the action drafted
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub action: ActionKind,
    /// What it acts on, in words: "pull request github.com/contoso-labs/widgets#12".
    pub target: String,
    /// The repository it acts in, whose policy applies, if any (`host/slug`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Where exactly it acts, as its action names it.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub at: Value,
    /// Its title, for a work item or an issue to file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What it posts, in plain text, or the plan it starts.
    pub text: String,
}

impl Change {
    /// The change `draft` makes for `proposal`: on the proposal's target, in its repository.
    pub fn of(proposal: &Proposal, draft: Draft) -> Self {
        Self {
            action: proposal.action,
            target: proposal.target.clone(),
            repo: proposal.repo.clone(),
            at: draft.at,
            title: draft.title,
            text: draft.text,
        }
    }

    /// The SHA-256 of its canonical JSON, in hex: what a sign-off names.
    pub fn digest(&self) -> String {
        let value = serde_json::to_value(self).unwrap_or(Value::Null);
        crate::workiq::changes::digest_of(&value)
    }

    /// What a sign-off of it is bound to, as its card shows it (#2623, see
    /// [`crate::approval_bound`]): the head SHA of a pull request it approves or reviews, else
    /// its exact text, where it goes (its target, and where exactly: the chat, channel, mail or
    /// repository it names) and who gets it (the mail's sender it alone answers). Either way the
    /// digest sent back is [`Change::digest`], which covers all of them.
    pub fn bound(&self) -> Value {
        let digest = self.digest();
        if let Some(head) = self.at_str("head") {
            return crate::approval_bound::head(head, &digest);
        }
        let place = ["chat", "channel", "thread", "mail", "repo", "file"]
            .iter()
            .filter_map(|key| self.at_str(key).map(|value| format!("{key} {value}")))
            .collect::<Vec<_>>();
        let destination = if place.is_empty() {
            self.target.clone()
        } else {
            format!("{} ({})", self.target, place.join(", "))
        };
        let audience: Vec<String> = self.at_str("to").map(str::to_owned).into_iter().collect();
        crate::approval_bound::send(&self.text, &destination, &audience, &digest)
    }

    /// The text at `key` of where it acts.
    pub(super) fn at_str(&self, key: &str) -> Option<&str> {
        self.at.get(key).and_then(Value::as_str)
    }

    /// The number at `key` of where it acts.
    fn at_u64(&self, key: &str) -> Option<u64> {
        self.at.get(key).and_then(Value::as_u64)
    }
}

/// How making or undoing a change ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Made {
    /// Made, or undone, with a link to what it made when it has one, and what it made, as its
    /// action names it, to undo it (see [`Action::undo`]): null when there is nothing to undo.
    Done { link: Option<String>, made: Value },
    /// Made only in part, as `why` says: a plan the assigned-work handler started whose reply on
    /// its issue or work item wasn't posted (see [`super::assigned_work`]), or a review whose
    /// host refused an answer or a resolution on its threads. With a link to what it made when
    /// it has one, and what it made (see [`Made::Done`]), which is kept, so that what it posted
    /// is known as its own and can be undone.
    Partly {
        link: Option<String>,
        made: Value,
        why: String,
    },
    /// Not made, or not undone, as it says.
    Failed(String),
    /// Not made, as it says, because what it acts on moved since the run that proposed it, such
    /// as a pull request whose head moved since its review (#2189): its handler runs on the
    /// request again (see [`super::runs::Run::again`]).
    Again(String),
    /// Whether it was made, or undone, isn't known, as it says: check before trying again.
    Uncertain(String),
}

impl Made {
    /// Made, with a link to it, and nothing to undo it with.
    pub fn done(link: Option<String>) -> Self {
        Self::Done {
            link,
            made: Value::Null,
        }
    }
}

/// The actions Proofkin takes, each in its module (see the module's documentation): a plan is
/// drafted and started by the agent's web UI, which serves them while it runs (see [`serve`]).
pub fn all() -> Vec<Arc<dyn Action>> {
    vec![
        Arc::new(Reply),
        Arc::new(ReplyMail),
        Arc::new(Comment),
        Arc::new(Review),
        Arc::new(Approve),
        Arc::new(Plan::served()),
        Arc::new(File),
    ]
}

/// The action of the kind `kind` among `actions`.
pub fn of_kind(actions: &[Arc<dyn Action>], kind: ActionKind) -> Option<&dyn Action> {
    actions
        .iter()
        .find(|action| action.kind() == kind)
        .map(|action| action.as_ref())
}

/// The AI label everything an action posts for `profile`'s owner carries: the stand-in's (see
/// [`StandIn::label`]), which always ends with `(AI)`.
pub fn label(profile: &Profile) -> String {
    let standin = StandIn::load(&profile.standin_path()).unwrap_or_default();
    standin.label(profile).text
}

/// The label `change` posts with: the one it was drafted with, when that is one line that says
/// it is an AI, else `profile`'s now (see [`label`]).
fn label_of(profile: &Profile, change: &Change) -> String {
    change
        .at_str("label")
        .map(str::trim)
        .filter(|drafted| says_ai(drafted) && !drafted.chars().any(char::is_control))
        .map_or_else(|| label(profile), str::to_owned)
}

/// `text` as an action posts it, the label first, as the stand-in posts its replies (see
/// [`StandIn::reply`]): "*label*: *text*", or for text of more than one line, the label on a
/// line of its own, then an empty line and the text.
pub fn labeled(label: &str, text: &str) -> String {
    let text = text.trim();
    if text.contains('\n') {
        format!("{label}\n\n{text}")
    } else {
        format!("{label}: {text}")
    }
}

/// What `proposal` acts on, as the engine named it; refused for a run kept before Proofkin
/// named it.
fn on_of(proposal: &Proposal) -> Result<&On, String> {
    proposal.on.as_ref().ok_or_else(|| {
        "Proofkin doesn't know exactly what it acts on (its run is older than its actions): \
         have the request triaged again"
            .to_owned()
    })
}

/// Why `action` can't act on what `proposal` names.
fn not_for(action: ActionKind, proposal: &Proposal) -> String {
    format!("a {action} doesn't act on {}", proposal.target)
}

/// The number at `key` of what a change made, if it is one.
fn made_u64(made: &Value, key: &str) -> Option<u64> {
    made.get(key).and_then(Value::as_u64)
}

/// The text at `key` of what a change made, if it is one.
fn made_str<'a>(made: &'a Value, key: &str) -> Option<&'a str> {
    made.get(key).and_then(Value::as_str)
}
