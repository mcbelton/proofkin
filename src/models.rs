//! Which models an agent's providers run (see `proofkin models`): per provider, the
//! profile's default model, used when a task names none, the models tasks may ask for,
//! the reasoning effort tasks work at unless they ask for another, and the efforts they
//! may ask for, and likewise the context window tasks run on and the windows they may ask
//! for. Peers learn them from the agent's hello (and whenever they change), with the
//! models its account offers that they may ask for ([`for_peers`]), so they can offer
//! exactly those. Which of them a plan step should run on, by the kind of work it does, is the
//! model policy's ([`policy`]).

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::llm::Provider;

pub mod policy;

/// Reasoning efforts, least to most: what Copilot, the Claude Agent SDK and Codex call
/// them. A model takes the ones it supports (see [`fit_effort`]).
pub const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

/// Context windows a task may run on, largest first: `max`, the largest window the model
/// it runs on offers on its provider (what tasks run on unless their worker's owner says
/// otherwise), and `default`, the provider's normal window. What they are for a model is
/// learned from its provider when the task runs (see [`Window`] and [`pick_tier`]), never
/// assumed: windows vary by model and by provider.
pub const CONTEXTS: &[&str] = &["max", "default"];

/// A provider's models, as the profile's owner set them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    /// The model tasks that name none run on (none: the provider's own default, or
    /// the first allowed model when only some are allowed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// The models tasks may ask for; empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
    /// The reasoning effort tasks that ask for none work at (one of [`EFFORTS`]; none:
    /// the model's own, or the least allowed effort when only some are allowed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The reasoning efforts tasks may ask for, least to most; empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// The context window tasks that ask for none run on (one of [`CONTEXTS`]; none: the
    /// largest allowed, `max` unless only `default` is).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// The context windows tasks may ask for, largest first; empty: any. The provider's
    /// normal window (`default`) is always allowed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contexts: Vec<String>,
}

/// Every provider's models, as kept in `profile.json` and sent to peers.
pub type Models = BTreeMap<Provider, ModelChoice>;

impl ModelChoice {
    pub fn is_empty(&self) -> bool {
        self.default.is_none()
            && self.allowed.is_empty()
            && self.effort.is_none()
            && self.efforts.is_empty()
            && self.context.is_none()
            && self.contexts.is_empty()
    }

    /// Whether a task may ask for `model` (names compare without case).
    pub fn allows(&self, model: &str) -> bool {
        let model = model.trim();
        self.allowed.is_empty() || self.allowed.iter().any(|m| m.eq_ignore_ascii_case(model))
    }

    /// Whether a task may ask for reasoning effort `effort` (any case).
    pub fn allows_effort(&self, effort: &str) -> bool {
        let effort = effort.trim();
        self.efforts.is_empty() || self.efforts.iter().any(|e| e.eq_ignore_ascii_case(effort))
    }

    /// Whether a task asking for `model` and `effort` (none: the defaults) would be
    /// taken, not refused.
    pub fn admits(&self, model: Option<&str>, effort: Option<&str>) -> bool {
        model.is_none_or(|m| self.allows(m)) && effort.is_none_or(|e| self.allows_effort(e))
    }

    /// The model a task that asked for `asked` runs on: the one it asked for, if it is
    /// allowed, else the default; `None` leaves it to the provider.
    pub fn pick(&self, asked: Option<&str>) -> Result<Option<String>> {
        match asked.map(str::trim).filter(|m| !m.is_empty()) {
            Some(model) if self.allows(model) => Ok(Some(model.to_owned())),
            Some(model) => bail!(
                "{model} isn't a model allowed here: {}",
                self.allowed.join(", ")
            ),
            // With only some models allowed, the provider's own default may not be one.
            None => Ok(self
                .default
                .clone()
                .or_else(|| self.allowed.first().cloned())),
        }
    }

    /// The reasoning effort a task that asked for `asked` works at: the one it asked
    /// for, if it is allowed, else the default; `None` leaves it to the model.
    pub fn pick_effort(&self, asked: Option<&str>) -> Result<Option<String>> {
        match asked.map(str::trim).filter(|e| !e.is_empty()) {
            Some(effort) => {
                check_effort(effort)?;
                if !self.allows_effort(effort) {
                    bail!(
                        "{effort} isn't a reasoning effort allowed here: {}",
                        self.efforts.join(", ")
                    );
                }
                Ok(Some(effort.to_ascii_lowercase()))
            }
            // With only some efforts allowed, the model's own may not be one.
            None => Ok(self
                .effort
                .clone()
                .or_else(|| self.efforts.first().cloned())),
        }
    }

    /// Whether a task may run on context window `context` (any case). The provider's
    /// normal window always may.
    pub fn allows_context(&self, context: &str) -> bool {
        let context = context.trim();
        let listed = |c: &String| c.eq_ignore_ascii_case(context);
        context.eq_ignore_ascii_case("default")
            || self.contexts.is_empty()
            || self.contexts.iter().any(listed)
    }

    /// The largest context window a task may run on here.
    pub fn largest_context(&self) -> &'static str {
        CONTEXTS
            .iter()
            .copied()
            .find(|c| self.allows_context(c))
            .unwrap_or("default")
    }

    /// The context window a task that asked for `asked` runs on, with the one it asked for
    /// when that isn't allowed here: it then runs on the largest allowed, and says so.
    /// Asking for none: the default, else the largest allowed. Only a name that isn't a
    /// context window is an error.
    pub fn pick_context(&self, asked: Option<&str>) -> Result<(String, Option<String>)> {
        match asked.map(str::trim).filter(|c| !c.is_empty()) {
            Some(context) => {
                check_context(context)?;
                let context = context.to_ascii_lowercase();
                if self.allows_context(&context) {
                    Ok((context, None))
                } else {
                    Ok((self.largest_context().to_owned(), Some(context)))
                }
            }
            None => {
                let default = self.context.as_deref().filter(|c| self.allows_context(c));
                let context = default.unwrap_or_else(|| self.largest_context());
                Ok((context.to_ascii_lowercase(), None))
            }
        }
    }
}

/// Whether `word` names a context window (one of [`CONTEXTS`], any case): what tells
/// `context=max` and `context=default` on a plan step from knowledge topics.
pub fn is_context(word: &str) -> bool {
    context_rank(word.trim()).is_some()
}

/// Checks a context window's name: one of [`CONTEXTS`] (in any case).
pub fn check_context(context: &str) -> Result<()> {
    if !is_context(context) {
        bail!(
            "{context:?} isn't a context window: use one of {}",
            CONTEXTS.join(", ")
        );
    }
    Ok(())
}

/// Where `name` stands among [`CONTEXTS`], largest first.
fn context_rank(name: &str) -> Option<usize> {
    CONTEXTS.iter().position(|c| c.eq_ignore_ascii_case(name))
}

/// Checks a reasoning effort's name: one of [`EFFORTS`] (in any case).
pub fn check_effort(effort: &str) -> Result<()> {
    if !EFFORTS
        .iter()
        .any(|e| e.eq_ignore_ascii_case(effort.trim()))
    {
        bail!(
            "{effort:?} isn't a reasoning effort: use one of {}",
            EFFORTS.join(", ")
        );
    }
    Ok(())
}

/// Where `effort` stands among [`EFFORTS`] (none for a name that isn't one).
fn effort_rank(effort: &str) -> Option<usize> {
    EFFORTS.iter().position(|e| e.eq_ignore_ascii_case(effort))
}

/// `effort` as a model that supports only `supported` takes it: itself if supported,
/// else the most it supports below it, else the least it supports; `None` when it
/// supports none (it doesn't reason, or doesn't let it be set).
pub fn fit_effort(effort: &str, supported: &[String]) -> Option<String> {
    if supported.iter().any(|s| s.eq_ignore_ascii_case(effort)) {
        return Some(effort.to_ascii_lowercase());
    }
    let want = effort_rank(effort)?;
    let mut known: Vec<(usize, &String)> = supported
        .iter()
        .filter_map(|s| effort_rank(s).map(|rank| (rank, s)))
        .collect();
    known.sort();
    known
        .iter()
        .rev()
        .find(|(rank, _)| *rank <= want)
        .or(known.first())
        .map(|(_, s)| s.to_ascii_lowercase())
}

/// What a result names as the model that did the work: the model and the reasoning
/// effort it worked at, e.g. `claude-opus-5.5 (max reasoning)`. Only characters model
/// names use, so every version of Proofkin shows it as it is.
pub fn with_effort(model: Option<String>, effort: Option<&str>) -> Option<String> {
    shown_model(model, effort, None)
}

/// What a result names as the model that did the work: the model, the reasoning effort
/// it worked at and the context window it ran on, as far as they are known, e.g.
/// `claude-opus-5.5 (max reasoning, 1M context)` (see [`ContextUsed::describe`]).
pub fn shown_model(
    model: Option<String>,
    effort: Option<&str>,
    context: Option<&ContextUsed>,
) -> Option<String> {
    let effort = effort
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|e| format!("{e} reasoning"));
    let parts: Vec<String> = effort
        .into_iter()
        .chain(context.and_then(ContextUsed::describe))
        .collect();
    if parts.is_empty() {
        return model;
    }
    let parts = parts.join(", ");
    Some(match model {
        Some(model) => format!("{model} ({parts})"),
        None => parts,
    })
}

/// A context window a provider offers for a model, as it says: the tier's name (Copilot
/// lists e.g. `default` and `long_context`) and its size in tokens, when it gives that.
/// A model's windows are listed with its normal one first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
}

/// The most tiers kept for a model, and the largest window believed.
const MAX_TIERS: usize = 10;
const MAX_WINDOW_TOKENS: u64 = 100_000_000;

/// A window's size, if it is one to believe.
fn believed(tokens: Option<u64>) -> Option<u64> {
    tokens.filter(|n| (1..=MAX_WINDOW_TOKENS).contains(n))
}

/// Whether a tier's name is one to keep and show: letters, digits and `-_.`.
fn is_tier_name(tier: &str) -> bool {
    !tier.is_empty()
        && tier.len() <= 40
        && tier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// The tier a task that runs on context window `context` asks for among `windows`, as
/// its provider listed them, the normal window first: for `max` the largest (the first
/// listed of equal ones), for `default` the normal one. None for a model with one window
/// or none (it has no tier to choose), or whose tiers' sizes the provider didn't all give
/// (none can be told the largest): the provider then picks the window.
pub fn pick_tier<'a>(windows: &'a [Window], context: &str) -> Option<&'a Window> {
    if windows.len() < 2 || windows.iter().any(|w| w.tokens.is_none()) {
        return None;
    }
    if context.trim().eq_ignore_ascii_case("default") {
        windows.first()
    } else {
        windows.iter().rev().max_by_key(|w| w.tokens)
    }
}

/// The context window a task ran on, as far as its provider says: the tier it asked for
/// (Copilot's), the window's size in tokens, and the window the task asked for when its
/// worker doesn't allow that one (it ran on the largest allowed instead).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsed {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl ContextUsed {
    /// The window and tier, if either is known (none otherwise).
    pub fn of(tier: Option<String>, tokens: Option<u64>) -> Option<Self> {
        let tier = tier.filter(|t| is_tier_name(t));
        let tokens = believed(tokens);
        if tier.is_none() && tokens.is_none() {
            return None;
        }
        Some(Self {
            tier,
            tokens,
            refused: None,
        })
    }

    /// `used`, saying the task asked for `refused`, a window its worker doesn't allow
    /// (none: it asked for one allowed).
    pub fn with_refused(used: Option<Self>, refused: Option<String>) -> Option<Self> {
        match refused {
            Some(refused) => Some(Self {
                refused: Some(refused),
                ..used.unwrap_or_default()
            }),
            None => used,
        }
    }

    /// In words, for the model a result names: `1M context`, `long_context context tier`
    /// when its size isn't known, and with the window the task asked for when its worker
    /// refused it: `200K context, max context not allowed here`. None if it says nothing.
    pub fn describe(&self) -> Option<String> {
        let window = match (self.tokens, &self.tier) {
            (Some(tokens), _) => Some(format!("{} context", short_tokens(tokens))),
            (None, Some(tier)) => Some(format!("{tier} context tier")),
            (None, None) => None,
        };
        let refused = self
            .refused
            .as_deref()
            .filter(|c| is_context(c))
            .map(|c| format!("{} context not allowed here", c.to_ascii_lowercase()));
        match (window, refused) {
            (Some(window), Some(refused)) => Some(format!("{window}, {refused}")),
            (None, Some(refused)) => Some(format!("normal context, {refused}")),
            (window, None) => window,
        }
    }
}

/// A token count as people say it: `1M`, `1.5M`, `200K`; the exact count, its thousands
/// separated, below a thousand or when it isn't a whole number of tenths.
pub fn short_tokens(tokens: u64) -> String {
    let (size, unit) = if tokens >= 1_000_000 {
        (1_000_000, "M")
    } else {
        (1_000, "K")
    };
    let tenth = size / 10;
    if tokens < size || !tokens.is_multiple_of(tenth) {
        return crate::llm::thousands(tokens);
    }
    let tenths = tokens / tenth;
    if tenths.is_multiple_of(10) {
        format!("{}{unit}", tenths / 10)
    } else {
        format!("{}.{}{unit}", tenths / 10, tenths % 10)
    }
}

/// A model's context windows as its provider listed them, for `proofkin models list`,
/// marking the one `max` runs on when there are several: `context: default 200,000
/// tokens, long_context 1,000,000 tokens (max)`, or `context: 400,000 tokens` for a model
/// with one. None when it listed none.
pub fn describe_windows(windows: &[Window]) -> Option<String> {
    if let [only] = windows {
        let size = only
            .tokens
            .map(|n| format!("{} tokens", crate::llm::thousands(n)));
        return Some(format!(
            "context: {}",
            size.unwrap_or_else(|| only.tier.clone())
        ));
    }
    if windows.is_empty() {
        return None;
    }
    let max = pick_tier(windows, "max");
    let listed: Vec<String> = windows
        .iter()
        .map(|w| {
            let size = w
                .tokens
                .map(|n| format!(" {} tokens", crate::llm::thousands(n)))
                .unwrap_or_default();
            let mark = if max.is_some_and(|m| m.tier == w.tier) {
                " (max)"
            } else {
                ""
            };
            format!("{}{size}{mark}", w.tier)
        })
        .collect();
    Some(format!("context: {}", listed.join(", ")))
}

/// What `proofkin models list` says of a model its provider offers, as the provider gives
/// it: its name, vendor, cost, policy, reasoning efforts and context windows, e.g.
/// `Claude Opus 5.5 · Anthropic · 3x · context: default 200,000 tokens, long_context
/// 1,000,000 tokens (max)`.
pub fn describe_offered(m: &Offered) -> String {
    let mut about = vec![m.name.clone()];
    about.extend(m.vendor.clone());
    about.extend(m.multiplier.as_ref().map(|x| format!("{x}x")));
    about.extend(m.policy.as_ref().map(|p| format!("policy: {p}")));
    if !m.efforts.is_empty() {
        about.push(format!(
            "reasoning {}{}",
            m.efforts.join("/"),
            m.default_effort
                .as_ref()
                .map(|e| format!(" (its own: {e})"))
                .unwrap_or_default()
        ));
    }
    about.extend(describe_windows(&m.windows));
    about.join(" · ")
}

/// Where `proofkin models list` says a provider gives its models' context windows when it
/// has no list of them to show (none: Copilot's list gives each model's).
pub fn unlisted_windows(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::Copilot => None,
        Provider::Claude => Some(
            "context windows: its SDK says each model's as a task runs; max runs on a larger \
             one where the SDK lists one for the model, else on the model's normal window",
        ),
        Provider::Codex => {
            Some("context windows: each model runs on its own; its SDK lets no task choose another")
        }
    }
}

/// `provider`'s models in `models` (nothing set: any model, the provider's default).
pub fn choice(models: &Models, provider: Provider) -> ModelChoice {
    models.get(&provider).cloned().unwrap_or_default()
}

/// What a provider's models are set to, in words (`proofkin models`, the web UI's feed).
pub fn describe(choice: &ModelChoice) -> String {
    let default = match (&choice.default, choice.allowed.first()) {
        (Some(model), _) => format!("tasks that name no model run on {model}"),
        (None, Some(first)) => {
            format!("tasks that name no model run on {first} (the first allowed)")
        }
        (None, None) => "tasks that name no model run on the provider's own default".to_owned(),
    };
    let allowed = if choice.allowed.is_empty() {
        "any model may be asked for".to_owned()
    } else {
        format!("only {} may be asked for", choice.allowed.join(", "))
    };
    let effort = match (&choice.effort, choice.efforts.first()) {
        (Some(effort), _) => format!("tasks that ask for no effort work at {effort} reasoning"),
        (None, Some(least)) => {
            format!("tasks that ask for no effort work at {least} reasoning (the least allowed)")
        }
        (None, None) => "tasks that ask for no effort work at the model's own".to_owned(),
    };
    let efforts = if choice.efforts.is_empty() {
        "any effort may be asked for".to_owned()
    } else {
        format!(
            "only {} reasoning may be asked for",
            choice.efforts.join(", ")
        )
    };
    let context = match choice.pick_context(None) {
        Ok((context, _)) if context == "default" => {
            "tasks that ask for no context window run on the provider's normal one (default)"
        }
        _ => "tasks that ask for no context window run on the largest the model offers (max)",
    };
    let contexts = if choice.allows_context("max") {
        "any context window may be asked for"
    } else {
        "only the default context window may be asked for"
    };
    format!("{default}; {allowed}; {effort}; {efforts}; {context}; {contexts}")
}

/// Checks a model's name: letters, digits and `-._:/@+`, at most 100 characters.
pub fn check_name(model: &str) -> Result<()> {
    let ok = !model.is_empty()
        && model.len() <= 100
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:/@+".contains(c));
    if !ok {
        bail!("{model:?} isn't a model name (letters, digits and -._:/@+, e.g. claude-sonnet-5.5)");
    }
    Ok(())
}

/// Sets `provider`'s default model (`None`: the provider's own). It must be allowed.
pub fn set_default(models: &mut Models, provider: Provider, model: Option<&str>) -> Result<()> {
    let mut choice = choice(models, provider);
    match model.map(str::trim) {
        Some(model) => {
            check_name(model)?;
            if !choice.allows(model) {
                bail!(
                    "{model} isn't one of {provider}'s allowed models ({}): allow it first",
                    choice.allowed.join(", ")
                );
            }
            choice.default = Some(model.to_owned());
        }
        None => choice.default = None,
    }
    store(models, provider, choice);
    Ok(())
}

/// Sets the models tasks may ask `provider` for (empty: any). The default, if set,
/// must be one of them.
pub fn set_allowed(models: &mut Models, provider: Provider, allowed: &[String]) -> Result<()> {
    let mut choice = choice(models, provider);
    let mut list: Vec<String> = Vec::new();
    for model in allowed.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
        check_name(model)?;
        if !list.iter().any(|m| m.eq_ignore_ascii_case(model)) {
            list.push(model.to_owned());
        }
    }
    choice.allowed = list;
    if let Some(default) = &choice.default
        && !choice.allows(default)
    {
        bail!(
            "{provider}'s default model {default} isn't in that list: add it, or change the default first"
        );
    }
    store(models, provider, choice);
    Ok(())
}

/// Sets the reasoning effort `provider`'s tasks work at unless they ask for another
/// (`None`: the model's own). It must be allowed.
pub fn set_effort(models: &mut Models, provider: Provider, effort: Option<&str>) -> Result<()> {
    let mut choice = choice(models, provider);
    choice.effort = match effort.map(str::trim) {
        Some(effort) => {
            check_effort(effort)?;
            if !choice.allows_effort(effort) {
                bail!(
                    "{effort} isn't one of {provider}'s allowed reasoning efforts ({}): allow it first",
                    choice.efforts.join(", ")
                );
            }
            Some(effort.to_ascii_lowercase())
        }
        None => None,
    };
    store(models, provider, choice);
    Ok(())
}

/// Sets the reasoning efforts tasks may ask `provider` for (empty, or all of them:
/// any), kept least to most. The default effort, if set, must be one of them.
pub fn set_efforts(models: &mut Models, provider: Provider, efforts: &[String]) -> Result<()> {
    let mut choice = choice(models, provider);
    let mut list: Vec<String> = Vec::new();
    for effort in efforts.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        check_effort(effort)?;
        let effort = effort.to_ascii_lowercase();
        if !list.contains(&effort) {
            list.push(effort);
        }
    }
    list.sort_by_key(|e| effort_rank(e));
    if list.len() == EFFORTS.len() {
        list.clear();
    }
    choice.efforts = list;
    if let Some(effort) = &choice.effort
        && !choice.allows_effort(effort)
    {
        bail!(
            "{provider}'s default reasoning effort {effort} isn't in that list: add it, or change the default first"
        );
    }
    store(models, provider, choice);
    Ok(())
}

/// Sets the context window `provider`'s tasks run on unless they ask for another
/// (`None`: the largest allowed). It must be allowed.
pub fn set_context(models: &mut Models, provider: Provider, context: Option<&str>) -> Result<()> {
    let mut choice = choice(models, provider);
    choice.context = match context.map(str::trim) {
        Some(context) => {
            check_context(context)?;
            if !choice.allows_context(context) {
                bail!(
                    "{context} isn't one of {provider}'s allowed context windows ({}): allow it first",
                    choice.contexts.join(", ")
                );
            }
            Some(context.to_ascii_lowercase())
        }
        None => None,
    };
    store(models, provider, choice);
    Ok(())
}

/// Sets the context windows tasks may ask `provider` for (empty, or all of them: any),
/// kept largest first. The provider's normal window (`default`) is always one of them,
/// and the default context window, if set, must be.
pub fn set_contexts(models: &mut Models, provider: Provider, names: &[String]) -> Result<()> {
    let mut choice = choice(models, provider);
    let mut list: Vec<String> = Vec::new();
    for context in names.iter().map(|c| c.trim()).filter(|c| !c.is_empty()) {
        check_context(context)?;
        let context = context.to_ascii_lowercase();
        if !list.contains(&context) {
            list.push(context);
        }
    }
    if !list.is_empty() && !list.iter().any(|c| c == "default") {
        list.push("default".to_owned());
    }
    list.sort_by_key(|c| context_rank(c));
    if list.len() == CONTEXTS.len() {
        list.clear();
    }
    choice.contexts = list;
    if let Some(context) = &choice.context
        && !choice.allows_context(context)
    {
        bail!(
            "{provider}'s default context window {context} isn't in that list: add it, or change the default first"
        );
    }
    store(models, provider, choice);
    Ok(())
}

/// Sets all of `provider`'s models at once (as the web UI's Models dialog does): the
/// names, efforts and context windows must be well-formed, and the defaults allowed.
pub fn set_choice(models: &mut Models, provider: Provider, choice: &ModelChoice) -> Result<()> {
    fn given(value: &Option<String>) -> Option<&str> {
        value.as_deref().map(str::trim).filter(|v| !v.is_empty())
    }
    let mut set = Models::new();
    set_allowed(&mut set, provider, &choice.allowed)?;
    set_efforts(&mut set, provider, &choice.efforts)?;
    set_contexts(&mut set, provider, &choice.contexts)?;
    set_default(&mut set, provider, given(&choice.default))?;
    set_effort(&mut set, provider, given(&choice.effort))?;
    set_context(&mut set, provider, given(&choice.context))?;
    match set.remove(&provider) {
        Some(choice) => models.insert(provider, choice),
        None => models.remove(&provider),
    };
    Ok(())
}

fn store(models: &mut Models, provider: Provider, choice: ModelChoice) {
    if choice.is_empty() {
        models.remove(&provider);
    } else {
        models.insert(provider, choice);
    }
}

/// A model a provider offers an agent's account (Copilot lists them; see
/// [`crate::llm::CopilotBackend::list_models`]). Peers learn the ones they may ask for
/// ([`for_peers`]), as they say in their hello and `models` messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offered {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Its cost relative to the base rate, if the provider says (e.g. `1`, `0.33`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multiplier: Option<String>,
    /// Its policy state when it isn't simply enabled (e.g. `disabled`, `unconfigured`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    /// The reasoning efforts it supports (none: it doesn't let them be set), and its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    /// The context windows it offers, as the provider lists them (none: it doesn't say,
    /// and the model runs on its normal window).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<Window>,
    /// Whether it takes images, as the provider lists it (none: the list doesn't say, as
    /// older peers' don't). See [`crate::llm::images::takes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
}

/// The models each provider offers an agent's account.
pub type Offers = BTreeMap<Provider, Vec<Offered>>;

/// A chat request can leave choices at their defaults, but an explicit effort must
/// be taken as asked, not fitted to the model's capabilities.
pub(crate) fn check_chat_selection(
    settings: &Models,
    offers: &Offers,
    provider: Provider,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<()> {
    let choice = choice(settings, provider);
    let effective = choice.pick(model)?;
    choice.pick_effort(effort)?;
    let offer = effective.as_deref().and_then(|id| {
        offers
            .get(&provider)?
            .iter()
            .find(|m| m.id.eq_ignore_ascii_case(id))
    });
    if let Some(model) = model
        && offers.get(&provider).is_some_and(|list| !list.is_empty())
        && offer.is_none_or(|m| m.policy.is_some())
    {
        bail!("{model} isn't offered by this responder");
    }
    if let Some(effort) = effort {
        check_exact_effort(
            provider,
            effective.as_deref(),
            offer.map(|m| m.efforts.as_slice()),
            effort,
        )?;
    }
    Ok(())
}

pub(crate) fn check_exact_effort(
    provider: Provider,
    model: Option<&str>,
    supported: Option<&[String]>,
    effort: &str,
) -> Result<()> {
    if provider == Provider::Claude && effort.eq_ignore_ascii_case("minimal") {
        bail!("{effort} isn't supported by Claude");
    }
    if supported.is_some_and(|levels| !levels.iter().any(|e| e.eq_ignore_ascii_case(effort))) {
        bail!(
            "{effort} isn't supported by {}",
            model.unwrap_or("the default model")
        );
    }
    Ok(())
}

/// The most models an agent tells peers about per provider.
pub const MAX_OFFERED: usize = 200;

impl Offered {
    /// Reads what the Copilot SDK says about a model, as JSON (its types are
    /// experimental, so only the fields used here are read).
    pub fn from_json(model: &serde_json::Value) -> Option<Self> {
        let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
        let id = model.get("id").and_then(text)?;
        Some(Self {
            name: model
                .get("name")
                .and_then(text)
                .unwrap_or_else(|| id.clone()),
            vendor: model.get("vendor").and_then(text),
            multiplier: model
                .get("billing")
                .and_then(|b| b.get("multiplier"))
                .and_then(serde_json::Value::as_f64)
                .map(|x| x.to_string()),
            policy: model
                .get("policy")
                .and_then(|p| p.get("state"))
                .and_then(text)
                .filter(|s| s != "enabled"),
            efforts: model
                .get("supportedReasoningEfforts")
                .and_then(serde_json::Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(text)
                        .filter(|e| e.len() <= 20 && e.chars().all(|c| c.is_ascii_alphanumeric()))
                        .take(20)
                        .collect()
                })
                .unwrap_or_default(),
            default_effort: model
                .get("defaultReasoningEffort")
                .and_then(text)
                .filter(|e| e.len() <= 20 && e.chars().all(|c| c.is_ascii_alphanumeric())),
            windows: windows_of(model),
            vision: field(model, "capabilities")
                .and_then(|c| field(c, "supports"))
                .and_then(|s| field(s, "vision"))
                .and_then(serde_json::Value::as_bool),
            id,
        })
    }

    /// As peers see it: its name and vendor short, single-line text, its multiplier a
    /// number, and only the reasoning efforts of [`EFFORTS`], least to most. `None` for
    /// one that isn't usable (not enabled) or not well-named.
    fn cleaned(mut self) -> Option<Self> {
        if self.policy.is_some() || check_name(&self.id).is_err() {
            return None;
        }
        self.name = crate::llm::clean_model(&self.name);
        if self.name.is_empty() {
            self.name = self.id.clone();
        }
        self.vendor = self
            .vendor
            .map(|v| {
                crate::llm::clean_model(&v)
                    .chars()
                    .take(50)
                    .collect::<String>()
            })
            .filter(|v| !v.is_empty());
        self.multiplier = self
            .multiplier
            .filter(|x| x.len() <= 12 && x.parse::<f64>().is_ok_and(|x| x.is_finite() && x >= 0.0));
        let mut efforts: Vec<String> = Vec::new();
        for effort in self.efforts.iter().map(|e| e.to_ascii_lowercase()) {
            if effort_rank(&effort).is_some() && !efforts.contains(&effort) {
                efforts.push(effort);
            }
        }
        efforts.sort_by_key(|e| effort_rank(e));
        self.default_effort = self
            .default_effort
            .map(|e| e.to_ascii_lowercase())
            .filter(|e| efforts.contains(e));
        self.efforts = efforts;
        let mut windows: Vec<Window> = Vec::new();
        for mut window in self.windows {
            window.tokens = believed(window.tokens);
            let seen = windows
                .iter()
                .any(|w| w.tier.eq_ignore_ascii_case(&window.tier));
            if is_tier_name(&window.tier) && !seen {
                windows.push(window);
            }
        }
        windows.truncate(MAX_TIERS);
        self.windows = windows;
        Some(self)
    }
}

/// Squashes a name for comparing its spellings: `long_context`, `longContext` and
/// `long-context` are all `longcontext`.
fn squash(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// `value`'s field `name`, however the SDK spells it (camelCase or snake_case).
fn field<'a>(value: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
    let name = squash(name);
    value
        .as_object()?
        .iter()
        .find(|(key, _)| squash(key) == name)
        .map(|(_, v)| v)
}

/// A context tier's name as sessions take it, from its key among a model's token prices:
/// `longContext` is `long_context`.
fn tier_name(key: &str) -> String {
    let mut name = String::new();
    for c in key.chars() {
        if c.is_ascii_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// The context windows the Copilot SDK lists for a model, the normal one first. Copilot
/// models carry their context tiers in their token prices: the prices' own prompt budget
/// is the `default` tier's (the model's normal window), and each tier priced apart in them
/// has its own (`longContext`: the `long_context` tier). A provider without prices names
/// its tiers in `supportedContextTiers` instead, without their sizes. A tier's window is
/// its prompt budget plus the model's most output tokens, as the SDK defines it. A model
/// without tiers has its one window, when the list gives its size. Nothing here assumes a
/// tier's size, nor a name the list doesn't give.
fn windows_of(model: &serde_json::Value) -> Vec<Window> {
    let prices = field(model, "billing").and_then(|b| field(b, "tokenPrices"));
    let limits = field(model, "capabilities").and_then(|c| field(c, "limits"));
    let count = |value: Option<&serde_json::Value>, name: &str| {
        value.and_then(|v| field(v, name))?.as_u64()
    };
    let output = count(limits, "maxOutputTokens").unwrap_or(0);
    let window = |budget: Option<u64>| believed(budget?.checked_add(output));
    let mut windows = Vec::new();
    let budget = count(prices, "maxPromptTokens").or_else(|| count(limits, "maxPromptTokens"));
    let normal = window(budget).or_else(|| believed(count(limits, "maxContextWindowTokens")));
    if normal.is_some() {
        windows.push(Window {
            tier: "default".to_owned(),
            tokens: normal,
        });
    }
    let priced = prices
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten();
    for (key, tier) in priced.filter(|(_, tier)| field(tier, "maxPromptTokens").is_some()) {
        windows.push(Window {
            tier: tier_name(key),
            tokens: window(count(Some(tier), "maxPromptTokens")),
        });
    }
    let named = field(model, "supportedContextTiers").and_then(serde_json::Value::as_array);
    for tier in named
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        if !windows.iter().any(|w| squash(&w.tier) == squash(tier)) {
            windows.push(Window {
                tier: tier.to_owned(),
                tokens: None,
            });
        }
    }
    windows.retain(|w| is_tier_name(&w.tier));
    windows.truncate(MAX_TIERS);
    windows
}

/// What peers learn of the models `offered` to an agent's account for a provider whose
/// settings are `choice`: the usable ones its tasks may ask for (all of them when it
/// allows any), with the reasoning efforts each supports.
pub fn for_peers(offered: &[Offered], choice: &ModelChoice) -> Vec<Offered> {
    let mut seen = std::collections::HashSet::new();
    offered
        .iter()
        .filter(|m| choice.allows(&m.id))
        .filter_map(|m| m.clone().cleaned())
        .filter(|m| seen.insert(m.id.to_ascii_lowercase()))
        .take(MAX_OFFERED)
        .collect()
}

/// A peer's offers as it says, kept only as far as they make sense (see
/// [`for_peers`]), for the providers it serves. An empty list of a provider that lists its
/// models ([`lists_models`]) stays: the peer's account offers it none it may run (#1963).
pub fn clean_offers(offers: Offers, serves: &[Provider]) -> Offers {
    offers
        .into_iter()
        .filter(|(provider, _)| serves.contains(provider))
        .map(|(provider, list)| (provider, for_peers(&list, &ModelChoice::default())))
        .filter(|(provider, list)| !list.is_empty() || lists_models(*provider))
        .collect()
}

/// Whether `provider` lists the models an account offers (Copilot does; Claude's and Codex's
/// SDKs take any model name they know). Its empty list says the account offers none.
pub fn lists_models(provider: Provider) -> bool {
    provider == Provider::Copilot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_must_be_allowed_and_allowing_keeps_the_default() {
        let mut models = Models::new();
        set_allowed(
            &mut models,
            Provider::Copilot,
            &[
                "claude-sonnet-5.5".into(),
                "gpt-5.5".into(),
                "GPT-5.5".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            models[&Provider::Copilot].allowed,
            ["claude-sonnet-5.5", "gpt-5.5"]
        );
        let err = set_default(&mut models, Provider::Copilot, Some("o9")).unwrap_err();
        assert!(err.to_string().contains("allow it first"), "{err}");
        set_default(&mut models, Provider::Copilot, Some("gpt-5.5")).unwrap();
        let err = set_allowed(
            &mut models,
            Provider::Copilot,
            &["claude-sonnet-5.5".into()],
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("change the default first"),
            "{err}"
        );
        // Any model again: the default stays.
        set_allowed(&mut models, Provider::Copilot, &[]).unwrap();
        assert_eq!(
            models[&Provider::Copilot],
            ModelChoice {
                default: Some("gpt-5.5".into()),
                ..Default::default()
            }
        );
        // Unset, the provider leaves profile.json.
        set_default(&mut models, Provider::Copilot, None).unwrap();
        assert!(models.is_empty());
        assert!(set_default(&mut models, Provider::Claude, Some("bad name")).is_err());
        assert!(set_allowed(&mut models, Provider::Claude, &["`x`".into()]).is_err());
    }

    #[test]
    fn a_task_works_at_the_effort_it_asks_for_else_the_default_fitted_to_its_model() {
        let mut models = Models::new();
        set_effort(&mut models, Provider::Copilot, Some("MAX")).unwrap();
        let choice = choice(&models, Provider::Copilot);
        assert_eq!(choice.effort.as_deref(), Some("max"));
        assert_eq!(choice.pick_effort(None).unwrap().as_deref(), Some("max"));
        assert_eq!(
            choice.pick_effort(Some(" Low ")).unwrap().as_deref(),
            Some("low")
        );
        let err = choice.pick_effort(Some("turbo")).unwrap_err().to_string();
        assert_eq!(
            err,
            "\"turbo\" isn't a reasoning effort: use one of minimal, low, medium, high, xhigh, max"
        );
        assert!(set_effort(&mut models, Provider::Copilot, Some("turbo")).is_err());
        assert_eq!(ModelChoice::default().pick_effort(None).unwrap(), None);
        // A model takes what it supports: the asked effort, else the most below it, else
        // its least; none if it supports none.
        let three = ["low".to_owned(), "medium".into(), "high".into()];
        assert_eq!(fit_effort("medium", &three).as_deref(), Some("medium"));
        assert_eq!(fit_effort("max", &three).as_deref(), Some("high"));
        assert_eq!(fit_effort("minimal", &three).as_deref(), Some("low"));
        assert_eq!(
            fit_effort("max", &["xhigh".to_owned(), "odd".into()]).as_deref(),
            Some("xhigh")
        );
        assert_eq!(fit_effort("high", &[]), None);
        // A result names the effort with the model, in characters every version shows.
        assert_eq!(
            with_effort(Some("claude-opus-5.5".into()), Some("max")).as_deref(),
            Some("claude-opus-5.5 (max reasoning)")
        );
        let shown = with_effort(Some("claude-opus-5.5".into()), Some("max")).unwrap();
        assert_eq!(crate::llm::clean_model(&shown), shown);
        assert_eq!(
            with_effort(None, Some("low")).as_deref(),
            Some("low reasoning")
        );
        assert_eq!(with_effort(Some("m".into()), None).as_deref(), Some("m"));
        // Unset, the provider leaves profile.json.
        set_effort(&mut models, Provider::Copilot, None).unwrap();
        assert!(models.is_empty());
    }

    #[test]
    fn a_task_runs_on_the_model_it_asks_for_if_allowed_else_the_default() {
        let any = ModelChoice::default();
        assert_eq!(any.pick(None).unwrap(), None, "the provider's own default");
        assert_eq!(any.pick(Some(" o9 ")).unwrap().as_deref(), Some("o9"));
        let some = ModelChoice {
            allowed: vec!["claude-sonnet-5.5".into(), "gpt-5.5".into()],
            ..Default::default()
        };
        // The provider's own default may not be allowed: the first allowed one is used.
        assert_eq!(
            some.pick(None).unwrap().as_deref(),
            Some("claude-sonnet-5.5")
        );
        assert_eq!(
            some.pick(Some("GPT-5.5")).unwrap().as_deref(),
            Some("GPT-5.5")
        );
        let err = some.pick(Some("o9")).unwrap_err().to_string();
        assert_eq!(
            err,
            "o9 isn't a model allowed here: claude-sonnet-5.5, gpt-5.5"
        );
        let with_default = ModelChoice {
            default: Some("gpt-5.5".into()),
            ..some
        };
        assert_eq!(
            with_default.pick(Some("")).unwrap().as_deref(),
            Some("gpt-5.5")
        );
    }

    #[test]
    fn settings_round_trip_in_profile_json_and_are_left_out_when_unset() {
        let mut config = crate::profile::ProfileConfig::default();
        assert!(!serde_json::to_string(&config).unwrap().contains("models"));
        set_default(
            &mut config.models,
            Provider::Claude,
            Some("claude-opus-5.5"),
        )
        .unwrap();
        set_allowed(&mut config.models, Provider::Codex, &["gpt-5.5".into()]).unwrap();
        let json = serde_json::to_string(&config).unwrap();
        assert!(
            json.contains(
                r#""models":{"claude":{"default":"claude-opus-5.5"},"codex":{"allowed":["gpt-5.5"]}}"#
            ),
            "{json}"
        );
        let back: crate::profile::ProfileConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.models, config.models);
    }

    #[test]
    fn what_copilot_says_about_a_model_is_read_leniently() {
        let model = serde_json::json!({
            "id": "claude-sonnet-5.5", "name": "Claude Sonnet 5.5", "vendor": "Anthropic",
            "billing": { "multiplier": 1.0 }, "policy": { "state": "enabled" },
            "capabilities": {},
            "supportedReasoningEfforts": ["low", "medium", "high", "not valid!"],
            "defaultReasoningEffort": "medium"
        });
        let offered = Offered::from_json(&model).unwrap();
        assert_eq!(offered.id, "claude-sonnet-5.5");
        assert_eq!(offered.multiplier.as_deref(), Some("1"));
        assert_eq!(offered.policy, None);
        assert_eq!(offered.efforts, ["low", "medium", "high"]);
        assert_eq!(offered.default_effort.as_deref(), Some("medium"));
        let bare = Offered::from_json(
            &serde_json::json!({ "id": "o9", "policy": { "state": "disabled" } }),
        )
        .unwrap();
        assert_eq!(
            (bare.name.as_str(), bare.policy.as_deref()),
            ("o9", Some("disabled"))
        );
        assert!(Offered::from_json(&serde_json::json!({ "name": "no id" })).is_none());
    }

    #[test]
    fn a_task_may_ask_only_for_the_reasoning_efforts_its_agent_allows() {
        let mut models = Models::new();
        set_efforts(
            &mut models,
            Provider::Copilot,
            &["MEDIUM".into(), "low".into(), "low".into()],
        )
        .unwrap();
        let only = choice(&models, Provider::Copilot);
        assert_eq!(only.efforts, ["low", "medium"], "least to most, once each");
        assert_eq!(
            only.pick_effort(Some("Medium")).unwrap().as_deref(),
            Some("medium")
        );
        assert_eq!(
            only.pick_effort(Some("max")).unwrap_err().to_string(),
            "max isn't a reasoning effort allowed here: low, medium"
        );
        // Asking for none: the default, else the least allowed (the model's own may not be).
        assert_eq!(only.pick_effort(None).unwrap().as_deref(), Some("low"));
        assert!(only.admits(Some("any-model"), Some("low")) && only.admits(None, None));
        assert!(!only.admits(None, Some("high")));
        // The default must be allowed, and the list keep it.
        let err = set_effort(&mut models, Provider::Copilot, Some("high")).unwrap_err();
        assert!(err.to_string().contains("allow it first"), "{err}");
        set_effort(&mut models, Provider::Copilot, Some("medium")).unwrap();
        let err = set_efforts(&mut models, Provider::Copilot, &["low".into()]).unwrap_err();
        assert!(
            err.to_string().contains("change the default first"),
            "{err}"
        );
        assert!(set_efforts(&mut models, Provider::Copilot, &["turbo".into()]).is_err());
        // All of them is any.
        let all: Vec<String> = EFFORTS.iter().map(|e| e.to_string()).collect();
        set_efforts(&mut models, Provider::Copilot, &all).unwrap();
        assert!(choice(&models, Provider::Copilot).efforts.is_empty());
        // The Models dialog sets everything at once, checked as a whole.
        let wanted = ModelChoice {
            default: Some(" gpt-5.5 ".into()),
            allowed: vec!["gpt-5.5".into(), "claude-opus-5.5".into()],
            effort: Some("high".into()),
            efforts: vec!["max".into(), "high".into()],
            ..Default::default()
        };
        set_choice(&mut models, Provider::Copilot, &wanted).unwrap();
        assert_eq!(
            models[&Provider::Copilot],
            ModelChoice {
                default: Some("gpt-5.5".into()),
                allowed: vec!["gpt-5.5".into(), "claude-opus-5.5".into()],
                effort: Some("high".into()),
                efforts: vec!["high".into(), "max".into()],
                ..Default::default()
            }
        );
        let refused = ModelChoice {
            effort: Some("low".into()),
            ..wanted.clone()
        };
        assert!(set_choice(&mut models, Provider::Copilot, &refused).is_err());
        let not_allowed = ModelChoice {
            default: Some("o9".into()),
            ..wanted
        };
        assert!(set_choice(&mut models, Provider::Copilot, &not_allowed).is_err());
        assert_eq!(
            models[&Provider::Copilot].effort.as_deref(),
            Some("high"),
            "unchanged"
        );
        set_choice(&mut models, Provider::Copilot, &ModelChoice::default()).unwrap();
        assert!(models.is_empty());
    }

    #[test]
    fn peers_learn_the_usable_models_they_may_ask_for() {
        let model = |id: &str, efforts: &[&str]| Offered {
            id: id.into(),
            name: format!("{id}\u{1b}[31m name"),
            vendor: Some("Anthropic".into()),
            multiplier: Some("3".into()),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            default_effort: efforts.first().map(|e| e.to_string()),
            ..Default::default()
        };
        let offered = vec![
            model("claude-opus-5.5", &["max", "none", "HIGH", "low"]),
            model("gpt-5.5", &["none"]),
            Offered {
                policy: Some("disabled".into()),
                ..model("o9", &[])
            },
            model("bad name", &[]),
            model("CLAUDE-OPUS-5.5", &[]),
        ];
        let any = for_peers(&offered, &ModelChoice::default());
        let ids: Vec<&str> = any.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["claude-opus-5.5", "gpt-5.5"],
            "usable and well-named, once"
        );
        assert_eq!(
            any[0].efforts,
            ["low", "high", "max"],
            "known efforts, least to most"
        );
        assert_eq!(any[0].default_effort.as_deref(), Some("max"));
        assert_eq!(
            (any[1].efforts.len(), any[1].default_effort.as_deref()),
            (0, None)
        );
        assert_eq!(any[0].name, "claude-opus-5.531m name", "shown as text");
        // A worker that limits its models tells peers only those.
        let only = ModelChoice {
            allowed: vec!["gpt-5.5".into()],
            ..Default::default()
        };
        assert_eq!(for_peers(&offered, &only).len(), 1);
        // A peer's offers are cleaned the same way, for the providers it serves only.
        let said = Offers::from([
            (Provider::Copilot, offered.clone()),
            (Provider::Claude, offered.clone()),
        ]);
        let kept = clean_offers(said, &[Provider::Copilot]);
        assert_eq!(kept.keys().collect::<Vec<_>>(), [&Provider::Copilot]);
        assert_eq!(kept[&Provider::Copilot], any);
        let many: Vec<Offered> = (0..MAX_OFFERED + 5)
            .map(|i| model(&format!("m{i}"), &[]))
            .collect();
        let many = clean_offers(
            Offers::from([(Provider::Copilot, many)]),
            &[Provider::Copilot],
        );
        assert_eq!(many[&Provider::Copilot].len(), MAX_OFFERED);
        let odd = Offered {
            multiplier: Some("NaN".into()),
            vendor: Some(" ".into()),
            ..model("m", &[])
        };
        let odd = for_peers(&[odd], &ModelChoice::default()).remove(0);
        assert_eq!((odd.multiplier, odd.vendor), (None, None));
    }

    #[test]
    fn a_task_runs_on_the_largest_context_window_allowed_unless_it_asks_for_another() {
        let any = ModelChoice::default();
        let picked =
            |choice: &ModelChoice, asked: Option<&str>| choice.pick_context(asked).unwrap();
        let ran_on =
            |context: &str, refused: Option<&str>| (context.to_owned(), refused.map(str::to_owned));
        assert_eq!(picked(&any, None), ran_on("max", None), "max by default");
        assert_eq!(picked(&any, Some(" Default ")), ran_on("default", None));
        assert_eq!(
            any.pick_context(Some("huge")).unwrap_err().to_string(),
            "\"huge\" isn't a context window: use one of max, default"
        );
        assert!(is_context("MAX") && is_context("default") && !is_context("api"));
        // A worker that allows only the normal window runs a task that asks for max on it,
        // and says it refused max.
        let mut models = Models::new();
        set_contexts(&mut models, Provider::Copilot, &["DEFAULT".into()]).unwrap();
        let only = choice(&models, Provider::Copilot);
        assert_eq!(only.contexts, ["default"]);
        assert_eq!(picked(&only, Some("max")), ran_on("default", Some("max")));
        assert_eq!(picked(&only, None), ran_on("default", None));
        assert!(describe(&only).contains("only the default context window may be asked for"));
        assert!(describe(&any).contains("run on the largest the model offers (max)"));
        // The default must be allowed, and the list keep it.
        let err = set_context(&mut models, Provider::Copilot, Some("max")).unwrap_err();
        assert!(err.to_string().contains("allow it first"), "{err}");
        assert!(set_contexts(&mut models, Provider::Copilot, &["turbo".into()]).is_err());
        // Allowing max allows every window: any.
        set_contexts(&mut models, Provider::Copilot, &["max".into()]).unwrap();
        assert!(choice(&models, Provider::Copilot).contexts.is_empty());
        set_context(&mut models, Provider::Copilot, Some("Max")).unwrap();
        let err = set_contexts(&mut models, Provider::Copilot, &["default".into()]).unwrap_err();
        assert!(
            err.to_string().contains("change the default first"),
            "{err}"
        );
        // A profile's default applies to tasks that ask for none.
        set_context(&mut models, Provider::Copilot, Some("default")).unwrap();
        let normal = choice(&models, Provider::Copilot);
        assert_eq!(picked(&normal, None), ran_on("default", None));
        assert_eq!(picked(&normal, Some("max")), ran_on("max", None));
        let json = serde_json::to_string(&models).unwrap();
        assert_eq!(json, r#"{"copilot":{"context":"default"}}"#);
        // The Models dialog's settings carry them, checked as a whole.
        let wanted = ModelChoice {
            contexts: vec!["default".into()],
            context: Some("default".into()),
            ..Default::default()
        };
        set_choice(&mut models, Provider::Claude, &wanted).unwrap();
        assert_eq!(models[&Provider::Claude], wanted);
        let refused = ModelChoice {
            context: Some("max".into()),
            ..wanted
        };
        assert!(set_choice(&mut models, Provider::Claude, &refused).is_err());
        set_context(&mut models, Provider::Copilot, None).unwrap();
        assert!(!models.contains_key(&Provider::Copilot), "unset, it leaves");
    }

    #[test]
    fn copilot_context_windows_come_from_its_models_list_not_from_constants() {
        // As Copilot lists a model with tiers: the default tier's prompt budget in its token
        // prices, a long-context tier's in its own, and the model's most output tokens. A
        // window is a tier's budget and the output, and the largest the one with the most
        // tokens.
        let listed = serde_json::json!({
            "id": "claude-opus-5.5",
            "capabilities": { "limits": {
                "max_context_window_tokens": 200000,
                "max_prompt_tokens": 168000,
                "max_output_tokens": 32000
            } },
            "billing": { "multiplier": 3, "tokenPrices": {
                "batchSize": 1000, "inputPrice": 5, "maxPromptTokens": 168000,
                "longContext": { "inputPrice": 10, "maxPromptTokens": 968000 }
            } }
        });
        let opus = Offered::from_json(&listed).unwrap();
        let window = |tier: &str, tokens: u64| Window {
            tier: tier.into(),
            tokens: Some(tokens),
        };
        assert_eq!(
            opus.windows,
            [
                window("default", 200_000),
                window("long_context", 1_000_000)
            ]
        );
        assert_eq!(pick_tier(&opus.windows, "max"), Some(&opus.windows[1]));
        assert_eq!(pick_tier(&opus.windows, "default"), Some(&opus.windows[0]));
        assert_eq!(
            describe_windows(&opus.windows).as_deref(),
            Some("context: default 200,000 tokens, long_context 1,000,000 tokens (max)")
        );
        // Names and sizes are the list's, whatever they are.
        let odd = serde_json::json!({
            "id": "o9",
            "capabilities": { "limits": { "maxPromptTokens": 64000 } },
            "billing": { "token_prices": {
                "hugeWindow": { "max_prompt_tokens": 777777 },
                "promo": { "inputPrice": 1 }
            } }
        });
        let odd = Offered::from_json(&odd).unwrap();
        assert_eq!(
            odd.windows,
            [window("default", 64_000), window("huge_window", 777_777)]
        );
        assert_eq!(pick_tier(&odd.windows, "max").unwrap().tier, "huge_window");
        assert_eq!(pick_tier(&odd.windows, "default").unwrap().tier, "default");
        // A model without tiers has its one window, and a task on it asks for none.
        let plain = serde_json::json!({
            "id": "gpt-5.5",
            "capabilities": { "limits": { "max_context_window_tokens": 400000 } }
        });
        let plain = Offered::from_json(&plain).unwrap();
        assert_eq!(plain.windows, [window("default", 400_000)]);
        assert_eq!(pick_tier(&plain.windows, "max"), None);
        assert_eq!(
            describe_windows(&plain.windows).as_deref(),
            Some("context: 400,000 tokens")
        );
        // A model the list doesn't describe lists none: it keeps its normal window.
        let bare = Offered::from_json(&serde_json::json!({ "id": "m" })).unwrap();
        assert!(bare.windows.is_empty());
        assert_eq!(describe_windows(&bare.windows), None);
        // Tiers named without sizes are listed, but none is assumed the largest.
        let unsized_tiers = Offered::from_json(&serde_json::json!({
            "id": "m", "supportedContextTiers": ["a", "b"]
        }))
        .unwrap();
        assert_eq!(unsized_tiers.windows.len(), 2);
        assert_eq!(pick_tier(&unsized_tiers.windows, "max"), None);
        assert_eq!(
            describe_windows(&unsized_tiers.windows).as_deref(),
            Some("context: a, b")
        );
        // Peers learn them cleaned: once each, sizes that make sense.
        let said = Offered {
            windows: vec![
                window("default", 200_000),
                window("DEFAULT", 1),
                window("bad tier", 5),
                window("long_context", u64::MAX),
            ],
            ..opus
        };
        let kept = for_peers(&[said], &ModelChoice::default()).remove(0);
        assert_eq!(
            kept.windows,
            [
                window("default", 200_000),
                Window {
                    tier: "long_context".into(),
                    tokens: None
                }
            ]
        );
    }

    #[test]
    fn models_list_shows_each_models_context_windows_per_provider() {
        let opus = Offered::from_json(&serde_json::json!({
            "id": "claude-opus-5.5",
            "name": "Claude Opus 5.5",
            "vendor": "Anthropic",
            "supportedReasoningEfforts": ["low", "high"],
            "defaultReasoningEffort": "high",
            "capabilities": { "limits": { "max_output_tokens": 32000 } },
            "billing": { "multiplier": 3, "tokenPrices": {
                "maxPromptTokens": 168000,
                "longContext": { "maxPromptTokens": 968000 }
            } }
        }))
        .unwrap();
        assert_eq!(
            describe_offered(&opus),
            "Claude Opus 5.5 · Anthropic · 3x · reasoning low/high (its own: high) · \
             context: default 200,000 tokens, long_context 1,000,000 tokens (max)"
        );
        let plain = Offered::from_json(&serde_json::json!({
            "id": "gpt-5.5",
            "capabilities": { "limits": { "max_context_window_tokens": 400000 } }
        }))
        .unwrap();
        assert_eq!(
            describe_offered(&plain),
            "gpt-5.5 · context: 400,000 tokens"
        );
        let bare = Offered::from_json(&serde_json::json!({ "id": "m" })).unwrap();
        assert_eq!(describe_offered(&bare), "m", "no window it doesn't list");
        // Claude's and Codex's SDKs have no list of windows: the list says where they
        // come from instead.
        assert_eq!(unlisted_windows(Provider::Copilot), None);
        for provider in [Provider::Claude, Provider::Codex] {
            let note = unlisted_windows(provider).unwrap();
            assert!(note.starts_with("context windows: "), "{note}");
        }
    }

    #[test]
    fn a_result_names_the_context_window_its_model_ran_on() {
        assert_eq!(short_tokens(1_000_000), "1M");
        assert_eq!(short_tokens(1_500_000), "1.5M");
        assert_eq!(short_tokens(200_000), "200K");
        assert_eq!(short_tokens(168_000), "168K");
        assert_eq!(short_tokens(127_805), "127,805");
        assert_eq!(short_tokens(999), "999");
        let long = ContextUsed::of(Some("long_context".into()), Some(1_000_000)).unwrap();
        let shown = shown_model(Some("claude-opus-5.5".into()), Some("max"), Some(&long));
        assert_eq!(
            shown.as_deref(),
            Some("claude-opus-5.5 (max reasoning, 1M context)")
        );
        assert_eq!(
            crate::llm::clean_model(shown.as_deref().unwrap()),
            shown.unwrap()
        );
        let tier_only = ContextUsed::of(Some("long_context".into()), None).unwrap();
        assert_eq!(
            shown_model(Some("m".into()), None, Some(&tier_only)).as_deref(),
            Some("m (long_context context tier)")
        );
        // A window the worker refused is named with the one the task ran on.
        let refused = ContextUsed {
            refused: Some("max".into()),
            ..ContextUsed::of(None, Some(200_000)).unwrap()
        };
        assert_eq!(
            shown_model(Some("m".into()), Some("high"), Some(&refused)).as_deref(),
            Some("m (high reasoning, 200K context, max context not allowed here)")
        );
        let unknown = ContextUsed {
            refused: Some("max".into()),
            ..Default::default()
        };
        assert_eq!(
            unknown.describe().as_deref(),
            Some("normal context, max context not allowed here")
        );
        // Saying nothing, it changes nothing.
        assert_eq!(ContextUsed::of(Some("bad tier".into()), Some(0)), None);
        let nothing = ContextUsed::default();
        assert_eq!(
            shown_model(Some("m".into()), Some("low"), Some(&nothing)).as_deref(),
            Some("m (low reasoning)")
        );
        assert_eq!(
            shown_model(Some("m".into()), None, None).as_deref(),
            Some("m")
        );
    }
}
