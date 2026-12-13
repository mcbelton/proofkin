//! The built-in handlers' extension points (#2188): what a built-in handler adds to the engine
//! for the handler the owner makes from it (see [`super::Handler::of_builtin`]). The assigned
//! work of #2193, an issue or a work item assigned to the owner to plan, plugs in here (see
//! [`super::assigned_work`]); #2189's pull request reviews will too (see [`all`]).
//!
//! A built-in handler names the kind of request it handles, which triage's catalog then lists
//! with what it covers (see [`crate::inbox::triage::actions`]); gives the actions a handler
//! made from it takes, with their policies, and its follow, until the owner changes them; adds
//! instructions of its own before the owner's; and reads what its model needs about a request,
//! with the request's accounts (see [`BuiltIn::gather`]): a pull request's diff and threads, a
//! work item's fields. What it reads reaches the model only as data, each piece in an envelope
//! of its own (see [`crate::boundary`]), never as instructions, as the request's items do. It
//! may act on less of the request than Proofkin's rules allowed (see [`Scope`]): its model is
//! offered actions only on what it acts on, and when that is nothing, the run is refused,
//! saying why, and no model is asked.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::act::Action;
use super::assigned_work::AssignedWork;
use super::handlers::{ActionKind, ActionPolicy, Follow, Handler};
use crate::inbox::{Item, Ref, Request};
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore};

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

    /// The follow a handler made from it has, until the owner changes it: none by default.
    fn follow(&self) -> Option<Follow> {
        None
    }

    /// Fails, saying why, unless a handler made from it can follow as `follow` says: any follow
    /// by default.
    fn check_follow(&self, _follow: &Follow) -> anyhow::Result<()> {
        Ok(())
    }

    /// Its own instructions to the model, which come before the owner's.
    fn instructions(&self) -> &'static str;

    /// What it reads about the request `about` gives for the model, with the request's
    /// accounts, and what of the request it acts on when that is less than Proofkin's rules
    /// allowed; or why it couldn't read, in words, which stops the run. Each piece it read
    /// reaches the model in an envelope of its own, as data, cut to [`MAX_MATERIAL_CHARS`].
    async fn gather(&self, about: &About<'_>) -> Result<Gathered, String>;
}

/// What a built-in handler reads about a request with.
pub struct About<'a> {
    pub profile: &'a Profile,
    pub request: &'a Request,
    /// The handler made from it, as the owner configured it: its policies in each repository.
    pub handler: &'a Handler,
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
}

/// Something a built-in handler read about a request, for the model: what it is, like "pull
/// request github.com/contoso-labs/widgets#12: its diff", and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Material {
    pub label: String,
    pub text: String,
}

/// What a built-in handler made of a request (see [`BuiltIn::gather`]): what it read, for its
/// model, and what of the request it acts on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gathered {
    pub material: Vec<Material>,
    /// What it acts on, when that is less than Proofkin's rules allowed: none for all of it.
    pub scope: Option<Scope>,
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

/// The built-in handlers Proofkin has: #2193's assigned work (see [`AssignedWork`]). #2189's
/// pull request reviews will join it.
pub fn all() -> Vec<Arc<dyn BuiltIn>> {
    vec![Arc::new(AssignedWork)]
}

/// The built-in handler called `name`, in any case, among `builtins`.
pub fn named<'a>(builtins: &'a [Arc<dyn BuiltIn>], name: &str) -> Option<&'a dyn BuiltIn> {
    builtins
        .iter()
        .find(|builtin| builtin.name().eq_ignore_ascii_case(name.trim()))
        .map(|builtin| builtin.as_ref())
}
