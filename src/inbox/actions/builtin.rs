//! The built-in handlers' extension points (#2188): what a built-in handler adds to the engine
//! for the handler the owner makes from it (see [`super::Handler::of_builtin`]). The pull
//! request reviews of #2189 and the work items to pull requests of #2193 plug in here; until
//! they do, Proofkin has none (see [`all`]).
//!
//! A built-in handler names the kind of request it handles, which triage's catalog then lists
//! with what it covers (see [`crate::inbox::triage::actions`]); gives the actions a handler
//! made from it takes, with their policies, until the owner changes them; adds instructions of
//! its own before the owner's; and reads what its model needs about a request, with the
//! request's accounts (see [`BuiltIn::gather`]): a pull request's diff and threads, a work
//! item's fields. What it reads reaches the model only as data, each piece in an envelope of
//! its own (see [`crate::boundary`]), never as instructions, as the request's items do.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::act::Action;
use super::handlers::{ActionKind, ActionPolicy};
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

    /// Its own instructions to the model, which come before the owner's.
    fn instructions(&self) -> &'static str;

    /// What it reads about the request `about` gives for the model, with the request's
    /// accounts; or why it couldn't, in words, which stops the run. Each piece reaches the
    /// model in an envelope of its own, as data, cut to [`MAX_MATERIAL_CHARS`].
    async fn gather(&self, about: &About<'_>) -> Result<Vec<Material>, String>;
}

/// What a built-in handler reads about a request with.
pub struct About<'a> {
    pub profile: &'a Profile,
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
}

/// Something a built-in handler read about a request, for the model: what it is, like "pull
/// request github.com/contoso-labs/widgets#12: its diff", and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Material {
    pub label: String,
    pub text: String,
}

/// The built-in handlers Proofkin has: none yet (#2189 and #2193 add theirs).
pub fn all() -> Vec<Arc<dyn BuiltIn>> {
    Vec::new()
}

/// The built-in handler called `name`, in any case, among `builtins`.
pub fn named<'a>(builtins: &'a [Arc<dyn BuiltIn>], name: &str) -> Option<&'a dyn BuiltIn> {
    builtins
        .iter()
        .find(|builtin| builtin.name().eq_ignore_ascii_case(name.trim()))
        .map(|builtin| builtin.as_ref())
}
