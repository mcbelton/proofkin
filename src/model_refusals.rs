//! A provider refusing the model at session start (#1963): "Model "claude-opus-5.5" is not
//! available" when Copilot creates the session, or "400 The requested model is not supported"
//! before the model did any work. The worker returns it as its own outcome ([`ModelRefused`]),
//! not as the model's failure: the step uses up no attempt. The boss keeps it on the peer
//! ([`Refusal`]) for its Peers pane until the peer runs that model again, and for a while
//! (`proofkin plans model-refusal`, [`DEFAULT_WAIT`]) its placement doesn't send the peer
//! steps that need that model.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::llm::Provider;

/// How long the boss's placement skips a peer for a model its provider refused, unless its
/// profile says (`plan_model_refusal_minutes`).
pub const DEFAULT_WAIT: Duration = Duration::from_secs(30 * 60);

/// The most characters of the provider's words kept.
const MAX_SAID: usize = 300;

/// What providers say when they refuse the model a session asks for, in lower case. The
/// quoted form, `Model "X" is not available`, is read by [`named_model`].
const REFUSALS: &[&str] = &[
    "the requested model is not supported",
    "model is not supported",
    "model not supported",
    "model_not_supported",
    "unsupported model",
    "model is not available",
    "model not available",
    "model_not_available",
];

/// A provider refused the model at session start, before the model did any work: the error
/// a runner returns (see [`at_session_start`]), and what a worker tells its requester in the
/// task's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRefused {
    pub provider: Provider,
    /// The model refused, as the provider names it, else as the task asked for it: empty when
    /// neither says.
    #[serde(default)]
    pub model: String,
    /// The task named no model: it asked for its worker's default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default: bool,
    /// The provider's own words, on one line.
    pub said: String,
}

impl std::fmt::Display for ModelRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} refused {}: {}",
            provider_name(self.provider),
            model_name(&self.model),
            self.said
        )
    }
}

impl std::error::Error for ModelRefused {}

impl ModelRefused {
    /// The refusal as a peer tells it, kept within what a result may carry: a model name's
    /// characters and the provider's words on one line.
    pub fn cleaned(self) -> Self {
        Self {
            model: crate::llm::clean_model(&self.model),
            said: said(&self.said),
            ..self
        }
    }
}

/// How the boss names a provider: "Copilot".
pub fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Copilot => "Copilot",
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
    }
}

fn model_name(model: &str) -> &str {
    if model.is_empty() {
        "its default model"
    } else {
        model
    }
}

/// Whether a provider's error `text` says it refused the model (see [`REFUSALS`]).
pub fn says_refused(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    REFUSALS.iter().any(|words| lower.contains(words)) || named_model(text).is_some()
}

/// The model `Model "claude-opus-5.5" is not available` names.
fn named_model(text: &str) -> Option<String> {
    // ASCII lower case keeps every byte where it was.
    let lower = text.to_ascii_lowercase();
    lower.match_indices("model \"").find_map(|(at, open)| {
        let rest = &text[at + open.len()..];
        let end = rest.find('"')?;
        let after = rest[end + 1..].trim_start().to_ascii_lowercase();
        let refused =
            after.starts_with("is not available") || after.starts_with("is not supported");
        let model = crate::llm::clean_model(&rest[..end]);
        (refused && !model.is_empty()).then_some(model)
    })
}

/// The provider's words in `text`, safe to keep and show: secrets redacted, on one line, at
/// most [`MAX_SAID`] characters.
fn said(text: &str) -> String {
    let line = crate::runs::one_line(&crate::redact::redact(text).0);
    match line.char_indices().nth(MAX_SAID) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// The refusal `error` is, if `provider` refused the model of a session at its start: before
/// the model did any work (`started` false: no model call answered in it). `model` is the
/// one the task asked for. A failure once the model worked is the model's, not a refusal.
pub fn at_session_start(
    provider: Provider,
    model: Option<&str>,
    error: &anyhow::Error,
    started: bool,
) -> Option<ModelRefused> {
    if started {
        return None;
    }
    if let Some(refused) = error.downcast_ref::<ModelRefused>() {
        return Some(refused.clone());
    }
    let text = format!("{error:#}");
    if !says_refused(&text) {
        return None;
    }
    let model = named_model(&text)
        .or_else(|| model.map(crate::llm::clean_model))
        .unwrap_or_default();
    Some(ModelRefused {
        provider,
        model,
        default: false,
        said: said(&text),
    })
}

/// What the boss keeps of a peer's refusal: the refusal, when it came and until when its
/// placement skips the peer for the model (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub provider: Provider,
    pub model: String,
    pub default: bool,
    pub said: String,
    pub at: u64,
    pub until: u64,
}

impl Refusal {
    /// `refused`, as it came at `at`, skipped for `wait`.
    pub fn new(refused: ModelRefused, at: u64, wait: Duration) -> Self {
        let refused = refused.cleaned();
        Self {
            provider: refused.provider,
            model: refused.model,
            default: refused.default,
            said: refused.said,
            at,
            until: at.saturating_add(wait.as_secs()),
        }
    }

    /// Whether placement still skips its peer for the model at `now`.
    pub fn recent(&self, now: u64) -> bool {
        now < self.until
    }

    /// Whether it is a refusal of what a step on `provider` needs: `model` (none: the peer's
    /// default, which the boss doesn't know).
    pub fn covers(&self, provider: Provider, model: Option<&str>) -> bool {
        self.provider == provider
            && match model {
                Some(model) => self.model.eq_ignore_ascii_case(model),
                None => self.default || self.model.is_empty(),
            }
    }

    /// Whether running `model` (a result's, several comma-separated) is running the model it
    /// refused: one of them, or any for a refusal that named none.
    pub fn ran(&self, model: &str) -> bool {
        let mut ran = model
            .split(',')
            .filter_map(|m| m.split_whitespace().next())
            .peekable();
        if self.model.is_empty() {
            return ran.peek().is_some();
        }
        ran.any(|m| m.eq_ignore_ascii_case(&self.model))
    }

    /// The model, as cards say it.
    pub fn model(&self) -> &str {
        model_name(&self.model)
    }

    /// "Copilot refused claude-opus-5.5 at 09:05".
    pub fn summary(&self) -> String {
        format!(
            "{} refused {} at {}",
            provider_name(self.provider),
            self.model(),
            clock(self.at)
        )
    }

    /// The time placement sends its peer steps that need the model again: "09:35".
    pub fn again(&self) -> String {
        clock(self.until)
    }

    /// The Peers pane's warning about `peer`: the provider's words, and what to check. Since
    /// when is [`Self::at`], which the page shows as its times.
    pub fn warning(&self, peer: &str) -> String {
        let provider = provider_name(self.provider);
        format!(
            "{provider} refused {} on {peer}: \"{}\". Check {peer}'s {provider} sign-in and its \
             {provider} plan; steps that need {} go to other members meanwhile.",
            self.model(),
            self.said,
            self.model(),
        )
    }
}

/// `at` (Unix seconds) as the local time of day: "09:05".
pub(crate) fn clock(at: u64) -> String {
    use chrono::TimeZone;
    i64::try_from(at)
        .ok()
        .and_then(|at| chrono::Local.timestamp_opt(at, 0).single())
        .map_or_else(
            || "an unknown time".to_owned(),
            |t| t.format("%H:%M").to_string(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copilots_unavailable_and_unsupported_models_are_refusals_at_session_start() {
        let unavailable = anyhow::anyhow!(
            "RPC error -32603: Request session.create failed with message: session construction \
             failed: Model \"claude-opus-5.5\" is not available."
        )
        .context("creating Copilot session");
        let refused = at_session_start(Provider::Copilot, Some("other"), &unavailable, false)
            .expect("a refusal");
        assert_eq!(refused.model, "claude-opus-5.5", "the model it names");
        assert!(
            refused
                .said
                .starts_with("creating Copilot session: RPC error -32603")
        );
        assert!(refused.said.ends_with("is not available."));

        let unsupported =
            anyhow::anyhow!("Execution failed: 400 The requested model is not supported.")
                .context("Copilot task failed");
        let refused = at_session_start(
            Provider::Copilot,
            Some("claude-opus-5.5"),
            &unsupported,
            false,
        )
        .expect("a refusal");
        assert_eq!(
            refused.model, "claude-opus-5.5",
            "the model the task asked for"
        );
        assert_eq!(
            refused.said,
            "Copilot task failed: Execution failed: 400 The requested model is not supported."
        );
        assert_eq!(
            refused.to_string(),
            "Copilot refused claude-opus-5.5: Copilot task failed: Execution failed: 400 The \
             requested model is not supported."
        );
    }

    #[test]
    fn a_failure_after_session_start_or_of_another_kind_is_no_refusal() {
        let unsupported =
            anyhow::anyhow!("Execution failed: 400 The requested model is not supported.");
        assert_eq!(
            at_session_start(Provider::Copilot, Some("m"), &unsupported, true),
            None,
            "the model already worked in the session"
        );
        for other in [
            "Copilot task failed: timed out after 3600s",
            "Copilot task failed: read tcp 10.0.0.2:52914: connection reset by peer",
            "creating Copilot session: the network is not available",
        ] {
            let error = anyhow::anyhow!("{other}");
            assert_eq!(
                at_session_start(Provider::Copilot, None, &error, false),
                None,
                "{other}"
            );
        }
    }

    #[test]
    fn a_refusal_covers_its_model_until_its_wait_ends_and_clears_when_it_runs() {
        let refused = ModelRefused {
            provider: Provider::Copilot,
            model: "claude-opus-5.5".into(),
            default: false,
            said: "Model \"claude-opus-5.5\" is not available.".into(),
        };
        let refusal = Refusal::new(refused, 1000, Duration::from_secs(1800));
        assert!(refusal.recent(2799) && !refusal.recent(2800));
        assert!(refusal.covers(Provider::Copilot, Some("Claude-Opus-5.5")));
        assert!(!refusal.covers(Provider::Copilot, Some("gpt-5.5")));
        assert!(!refusal.covers(Provider::Claude, Some("claude-opus-5.5")));
        assert!(
            !refusal.covers(Provider::Copilot, None),
            "it named its model"
        );
        assert!(refusal.ran("gpt-5.5, claude-opus-5.5 (high reasoning)"));
        assert!(!refusal.ran("gpt-5.5"));
        assert!(
            refusal
                .summary()
                .starts_with("Copilot refused claude-opus-5.5 at ")
        );
    }
}
