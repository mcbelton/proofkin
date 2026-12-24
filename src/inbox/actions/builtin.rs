//! The built-in handlers' extension points (#2188): what a built-in handler adds to the engine
//! for the handler the owner makes from it (see [`super::Handler::of_builtin`]). The pull
//! request reviews of #2189 (see [`super::pr_review`]) and the assigned work of #2193, an issue
//! or a work item assigned to the owner to plan (see [`super::assigned_work`]), plug in here
//! (see [`all`]).
//!
//! A built-in handler names the kind of request it handles, which triage's catalog then lists
//! with what it covers (see [`crate::inbox::triage::actions`]); gives the actions a handler
//! made from it takes, with their policies, whether it starts in practice (see
//! [`BuiltIn::mode`]) and its follow, until the owner changes them; checks the settings of its
//! own a handler made from it keeps (see [`BuiltIn::settings`]); adds instructions of its own
//! before the owner's; and reads what its model needs about a request, with the request's
//! accounts (see [`BuiltIn::gather`]): a pull request's diff and threads, a work item's fields.
//! What it reads reaches the model only as data, each piece in an envelope of its own (see
//! [`crate::boundary`]), never as instructions, as the request's items do. It may act on less
//! of the request than Proofkin's rules allowed (see [`Scope`]): its model is offered actions
//! only on what it acts on, and when that is nothing, the run is refused, saying why, and no
//! model is asked.
//!
//! What it reads can also tell it, by its own rules, not to act on the request (see
//! [`Declined`]): a pull request too big for #2189's reviews, or the owner's own. Its run is
//! then refused, saying why, before any model is asked, and a polite reply tells whoever asked
//! that the owner takes it.
//!
//! Or its own rules decide some proposals from what it read (see [`Ruled`]), as #2189's reviews
//! decide a pull request's threads and its approval from their review: those go first, by their
//! policies, and the model, which isn't offered their actions, proposes the rest, such as the
//! reply. And while what it started for a request runs, such as a review on the owner's
//! workers, the request waits (see [`Gathered::Waiting`] and [`BuiltIn::waiting`]): no run is
//! kept, and no call is made, until it is done.
//!
//! A built-in may give the handler made from it a follow of its own (see [`BuiltIn::follow`]),
//! as #2189's reviews follow a pull request until it is approved, and say what each change to
//! what it follows is to it (see [`Round`]): one of the follow's runs, a run apart from them,
//! or nothing to run on. On a follow's run, it may find nothing in what changed to do (see
//! [`Gathered::Nothing`]), and its own rules may ask the owner's model a question of their own,
//! on the handler's daily budget (see [`About::asking`]).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::ensure;
use serde_json::{Map, Value};

use super::act::{Action, Change};
use super::assigned_work::AssignedWork;
use super::handlers::{ActionKind, ActionPolicy, Follow, Handler, Mode};
use crate::draft_context;
use crate::inbox::{Item, Ref, Request, Triage};
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore};
use crate::standin::Asking;

/// The most of a piece of material the model gets, in characters.
pub const MAX_MATERIAL_CHARS: usize = 20_000;
/// The most pieces of material one run gives the model.
pub const MAX_MATERIALS: usize = 10;

/// A built-in handler: what it adds to the engine (see the module's documentation).
#[async_trait::async_trait]
pub trait BuiltIn: Send + Sync {
    /// Its name, as a handler made from it names it (`builtin` in `handlers.json`).
    fn name(&self) -> &'static str;

    /// The kind of request it handles, as triage names it.
    fn kind(&self) -> &'static str;

    /// What its kind covers, in a line, for triage's catalog.
    fn about(&self) -> &'static str;

    /// The actions a handler made from it takes, each with its policies, until the owner
    /// changes them.
    fn actions(&self) -> BTreeMap<ActionKind, ActionPolicy>;

    /// Whether a handler made from it starts in practice or live (see [`Mode`]): live, unless
    /// it says otherwise.
    fn mode(&self) -> Mode {
        Mode::Live
    }

    /// Checks `settings`, the settings of its own a handler made from it keeps (see
    /// [`Handler::settings`]), those left out at its defaults: each in words, by its name, as
    /// the handler's description shows them; or why they aren't valid. One with no settings of
    /// its own takes none.
    fn settings(
        &self,
        settings: &Map<String, Value>,
    ) -> anyhow::Result<Vec<(&'static str, String)>> {
        ensure!(
            settings.is_empty(),
            "the built-in handler '{}' has no settings of its own",
            self.name()
        );
        Ok(Vec::new())
    }

    /// Its own settings at their defaults, as a handler made from it has them until the owner
    /// changes them, for the web UI's form: none for one with no settings of its own.
    fn defaults(&self) -> Map<String, Value> {
        Map::new()
    }

    /// Its own instructions to the model, which come before the owner's.
    fn instructions(&self) -> &'static str;

    /// What it reads about the request `about` gives for the model, with the request's
    /// accounts: what the model gets, each piece in an envelope of its own, as data, cut to
    /// [`MAX_MATERIAL_CHARS`], and what of the request it acts on when that is less than
    /// Proofkin's rules allowed (see [`Scope`]); with what its own rules decided (see
    /// [`Ruled`]); or why its own rules decline the request (see [`Declined`]); or what it
    /// waits for (see [`Gathered::Waiting`]). Or why it couldn't read, in words, which stops
    /// the run: the request is due again later (see [`super::engine::due`]).
    async fn gather(&self, about: &About<'_>) -> Result<Gathered, String>;

    /// Why its handler's run on `request` waits at `now`, in seconds since the Unix epoch, for
    /// something it started itself, such as a review on the owner's workers (#2189), if it
    /// does: the engine leaves such a request, with no call made, until this says nothing. It
    /// reads only files of `profile`'s. One that starts nothing never waits.
    fn waiting(&self, _profile: &Profile, _request: &Request, _now: u64) -> Option<String> {
        None
    }

    /// The follow a handler made from it has until the owner changes it (see
    /// [`super::Follow`]): none, for one that doesn't follow what its requests name.
    fn follow(&self) -> Option<Follow> {
        None
    }

    /// Fails, saying why, unless a handler made from it can follow as `follow` says: any follow
    /// by default.
    fn check_follow(&self, _follow: &Follow) -> anyhow::Result<()> {
        Ok(())
    }

    /// What a change to what its handler's follow follows is to it, by the names of the facts
    /// that changed (see [`super::follows::Seen`]); on the follow's `first` look, every fact it
    /// read. By default, the first look is only the follow's baseline, and each later change is
    /// one of its runs.
    fn round(&self, _changed: &[&str], first: bool) -> Round {
        if first { Round::Nothing } else { Round::Counts }
    }

    /// The only actions a handler made from it may take, when it allows only some (see
    /// [`super::limits`]): a handler that takes another is refused, and so is any proposal of
    /// another. Any action, by default.
    fn allowed_actions(&self) -> Option<&'static [ActionKind]> {
        None
    }

    /// Whether a handler made from it acts on its own only while the owner is away, even when
    /// the owner set it to act always (see [`super::AutoWhen`]). Not by default.
    fn auto_only_when_away(&self) -> bool {
        false
    }

    /// Fails, saying why, unless its own rules keep `triage`, which names its kind, for a
    /// request whose items Proofkin's rules let triage read are `items`, and whose repositories
    /// catalog names `repos` (`host/slug`): such as a question about a repository triage named.
    /// Triage then names no kind for the request, and says why. Any triage, by default.
    fn check_triage(
        &self,
        _triage: &Triage,
        _items: &[&Item],
        _repos: &[String],
    ) -> Result<(), String> {
        Ok(())
    }

    /// Why Proofkin refuses to make a change of `action` in `repo` whose text is `text` for a
    /// handler made from it, of `profile`'s, if it does, whatever its policy: on its own or on
    /// the owner's sign-off. By default, only for one that allows only some actions (see
    /// [`BuiltIn::allowed_actions`]), by [`super::limits::refuses`].
    fn refuses(
        &self,
        profile: &Profile,
        action: ActionKind,
        repo: Option<&str>,
        text: &str,
    ) -> Option<String> {
        let allowed = self.allowed_actions()?;
        super::limits::refuses(allowed, profile, action, repo, text)
    }

    /// The part of the text of `change`, drafted for a handler made from it, that
    /// [`BuiltIn::refuses`] checks: all of it, by default. A built-in that puts data of its own
    /// in a change's text, such as CI's logs under a plan's step, may leave that data out,
    /// exactly as it put it there.
    fn checked_text<'a>(&self, change: &'a Change) -> Cow<'a, str> {
        Cow::Borrowed(&change.text)
    }
}

/// What a change to what a follow follows is to its handler's built-in (see
/// [`BuiltIn::round`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    /// Its handler runs on it as one of the follow's runs, such as the review of a new head:
    /// once they are all made, the follow hands its request over to the owner instead.
    Counts,
    /// Its handler runs on it apart from the follow's runs, such as to answer a reply.
    Free,
    /// Nothing in it needs its handler: what the follow's look read becomes its baseline.
    Nothing,
}

/// What a built-in handler read about a request (see [`BuiltIn::gather`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gathered {
    /// What its model gets about the request, and what of the request it acts on, when that is
    /// less than Proofkin's rules allowed (see [`Scope`]): none for all of it.
    Read {
        material: Vec<Material>,
        scope: Option<Scope>,
    },
    /// What its model gets about the request, with the proposals its own rules made.
    Ruled(Ruled),
    /// Its own rules decline the request: no model is asked.
    Declined(Declined),
    /// It waits for what it started, as it says, such as a review on the owner's workers, or
    /// required checks still running: no run is kept, and the request is due again at a later
    /// look, once [`BuiltIn::waiting`] says nothing; a follow's run waits until `until`, in
    /// seconds since the Unix epoch, when it says, such as the next day for a pull request
    /// reviewed as often as its handler reviews one a day.
    Waiting { why: String, until: Option<u64> },
    /// On a follow's run (see [`About::follow`]), nothing in what changed needs it: no run is
    /// kept, no model is asked, and what the follow read becomes its baseline.
    Nothing,
}

/// What a built-in handler's own rules decided about a request from what it read, as #2189's
/// reviews decide a pull request's threads and its approval from their review. Their proposals
/// come first, each by the policy of its action where it acts, as any proposal goes; the model
/// isn't offered their actions, and any of them it proposes is dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ruled {
    /// What its model gets about the request, each piece in an envelope of its own.
    pub material: Vec<Material>,
    /// Its own instructions for this run, after its fixed ones: Proofkin's words from the
    /// owner's settings, such as the tone their reply takes. Never what a request or a host
    /// says.
    pub instructions: String,
    /// The proposals its own rules made, in order.
    pub proposals: Vec<Ruling>,
    /// The replies its own rules wrote, after its proposals: each in the Teams thread or the
    /// mail of the item it answers, by the policy of replying there, as [`Declined::reply`]
    /// goes (see [`ReplyTo`]). One whose item can't be replied to is dropped, saying why.
    pub replies: Vec<ReplyTo>,
    /// Why its proposals and replies wait for the owner's sign-off, if they must, even where
    /// their policy acts on its own, such as an answer whose task returned a change Proofkin
    /// refused (see [`super::repo_question`]): each one's draft says why, in practice too
    /// (see [`super::policies::ASKS`]).
    pub asks: Option<String>,
    /// The actions only its own rules propose.
    pub own: Vec<ActionKind>,
    /// What it decided, in a sentence: the run's summary when no model says one.
    pub summary: String,
    /// The model calls its own rules made (see [`About::asking`]), which count on its handler's
    /// daily budget, and the model they asked.
    pub model_calls: u32,
    pub model: Option<String>,
    /// What its own rules left undone, each with why, for the run's notes: such as replies
    /// on #2189's threads the owner's model couldn't say how to answer.
    pub dropped: Vec<String>,
}

/// A proposal a built-in handler's own rules made (see [`Ruled`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ruling {
    pub action: ActionKind,
    /// What it acts on: something the request names.
    pub on: Ref,
    /// What it says, in plain text.
    pub text: String,
    /// Where exactly it acts, for its action's draft (see [`super::Proposal::at`]).
    pub at: Value,
}

/// A request a built-in handler's own rules decline, after Proofkin's (see [`super::rules`])
/// and before any model is asked, such as a pull request too big for #2189's reviews. Its run
/// is kept as refused, saying why (see [`super::Outcome::Refused`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declined {
    /// Why, in words, for the owner: the run's why.
    pub why: String,
    /// Its polite reply that the owner takes the request, if it says one (see [`ReplyTo`]).
    pub reply: Option<ReplyTo>,
    /// Whether it hands the request over to the owner, as for a pull request too big to
    /// review: it waits for them, and no handler runs on it again until they have it triaged
    /// again (see [`crate::inbox::Held`]). Otherwise a later triage of the request runs the
    /// handler again, as for one that names no pull request yet.
    pub hand_over: bool,
}

/// A built-in handler's polite reply to someone who asked: in the Teams thread or the mail of
/// the item it answers, by the policy of replying there (`reply` or `reply-mail`), as any
/// proposal goes, with the AI label. Where replying there is off, or the item was asked
/// elsewhere, nothing is said, so a built-in picks an item its handler may reply to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyTo {
    /// The item it answers, by its place among [`About::items`].
    pub to: usize,
    /// What it says, in plain text.
    pub text: String,
}

/// What a built-in handler reads about a request with.
pub struct About<'a> {
    pub profile: &'a Profile,
    /// The handler made from it that runs, as the owner configured it: its policies in each
    /// repository, and its settings (see [`Handler::settings`]).
    pub handler: &'a Handler,
    pub request: &'a Request,
    /// The items Proofkin's rules let the handler act for (see [`super::rules`]).
    pub items: Vec<&'a Item>,
    /// The things the request names that people outside the owner's organization can't read.
    pub refs: &'a [Ref],
    /// The repository it is about, if outsiders can't read it.
    pub repo: Option<&'a str>,
    pub gh: &'a Cli,
    pub az: &'a Cli,
    /// Where repository tokens are kept.
    pub store: &'a dyn CredentialStore,
    /// The actions Proofkin takes (see [`super::act`]), which a built-in handler's proposals
    /// go through, each by its policy: reviewing a pull request in its threads and approving
    /// it (#2189), a plan for a work item (#2193)…
    pub actions: &'a [Arc<dyn Action>],
    /// When it reads, in seconds since the Unix epoch, by the engine's clock.
    pub now: u64,
    /// The follow the run is for, by its ID, on a change to what it follows (see
    /// [`super::follows`]); none on a triage.
    pub follow: Option<&'a str>,
    /// The owner's model, for a question of its own rules, such as how to answer the replies on
    /// a pull request's threads (#2189), as data, in envelopes: each call counts on the
    /// handler's daily budget (see [`Ruled::model_calls`]), of which `model_calls_left` are
    /// left today.
    pub asking: &'a Asking<'a>,
    pub model_calls_left: u32,
    /// Reads what was said around an item, for a built-in whose setting sends it on (see
    /// [`super::repo_question`]).
    pub conversation: &'a dyn Conversation,
}

/// Reads what was said around an item of a request, as a reply's draft reads it (see
/// [`crate::draft_context`]): by the owner's Context choices for the request, each Work IQ call
/// taken from the handler's daily share first.
#[async_trait::async_trait]
pub trait Conversation: Send + Sync {
    /// The Teams chat or thread, or the mail's conversation, around `item`, with what couldn't
    /// be read and why; none for an item with none, or in a channel whose team Proofkin doesn't
    /// know.
    async fn read(&self, item: &Item) -> Option<draft_context::Context>;
}

/// Something a built-in handler read about a request, for the model: what it is, like "pull
/// request github.com/contoso-labs/widgets#12: its diff", and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Material {
    pub label: String,
    pub text: String,
}

/// What of a request a built-in handler acts on, of what Proofkin's rules allowed it: the
/// things the request names that it acts on (of [`About::refs`]), the repository triage named
/// when it acts there too (of [`About::repo`]), and what it left out, each with why, in words
/// that name no one. It narrows only: what the rules left out stays out. Its model is offered
/// actions on what it acts on only (and on the threads the request was asked in); when that is
/// nothing, the run is refused, saying why, and no model is asked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    pub refs: Vec<Ref>,
    pub repo: Option<String>,
    pub left_out: Vec<String>,
    /// The repository (`host/slug`) whose work a thing of `refs` is, when that isn't the one it
    /// is in: an issue of the GitHub repository another keeps its work items in. The policies
    /// of the actions on it are that repository's.
    pub work_of: Vec<(Ref, String)>,
}

/// The built-in handlers Proofkin has: #2189's pull request reviews (see
/// [`super::pr_review`]), whose reviews run as plans the agent's web UI starts, #2193's
/// assigned work (see [`AssignedWork`]), and #2618's questions about a repository or a status
/// and build failures on the owner's own pull requests (see [`super::limits`]), whose
/// repository questions are answered by tasks the agent's web UI starts too.
pub fn all() -> Vec<Arc<dyn BuiltIn>> {
    vec![
        Arc::new(super::pr_review::PrReview::served()),
        Arc::new(AssignedWork),
        Arc::new(super::repo_question::RepoQuestion::served()),
        Arc::new(super::status_question::StatusQuestion),
        Arc::new(super::build_failure::BuildFailure),
    ]
}

/// The built-in handler called `name`, in any case, among `builtins`.
pub fn named<'a>(builtins: &'a [Arc<dyn BuiltIn>], name: &str) -> Option<&'a dyn BuiltIn> {
    builtins
        .iter()
        .find(|builtin| builtin.name().eq_ignore_ascii_case(name.trim()))
        .map(|builtin| builtin.as_ref())
}
