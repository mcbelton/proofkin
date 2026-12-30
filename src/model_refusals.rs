//! A provider refusing the model at session start (#1963): "Model "claude-opus-5.5" is not
//! available" when Copilot creates the session, or "400 The requested model is not supported"
//! before the model did any work. The worker returns it as its own outcome ([`ModelRefused`]),
//! not as the model's failure: the step uses up no attempt. The boss keeps it on the peer
//! ([`Refusal`]) for its Peers pane until the peer runs that model again, and for a while
//! (`proofkin plans model-refusal`, [`DEFAULT_WAIT`]) its placement doesn't send the peer
//! steps that need that model.
//!
//! A provider's own sign-in failing on the peer (#4476) is kept beside them: whatever the
//! model, placement skips the peer for that provider until a task of the provider's succeeds
//! there. The boss reads it from the failed task's error ([`sign_in_failed`]), so that a peer
//! of any release is covered.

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

/// How a worker starts why a task stopped when its model's run failed, before the provider's
/// error: a task stopped for another reason says so in other words.
const RUN_STOPPED: &str = "the model's run stopped: ";

/// What Proofkin's runners put before a provider's error, outermost first.
const RUNNER_CONTEXT: &[&str] = &[
    "replacing the model process that stopped answering: ",
    "creating Copilot session: ",
    "Copilot task failed: ",
];

/// How Codex starts its error when its model service refused its sign-in, or it couldn't renew
/// one that expired. What the service answered, and the request's address, may follow.
const CODEX_REFUSED: &[&str] = &[
    "unexpected status 401 Unauthorized",
    "exceeded retry limit, last status: 401 Unauthorized",
    "Your access token could not be refreshed",
];

/// Whether `error` is `provider`'s own sign-in failing (#4476). It reads the text from its
/// start, never a part of it: an error that only quotes such words (a tool's output, a check's
/// log, what GitHub, git or an MCP server said) is another failure.
fn sign_in_failure(provider: Provider, error: &str) -> bool {
    let mut error = error.trim();
    for context in RUNNER_CONTEXT {
        error = error.strip_prefix(context).unwrap_or(error);
    }
    if provider == Provider::Codex && CODEX_REFUSED.iter().any(|said| error.starts_with(said)) {
        return true;
    }
    if error.contains(['\n', '\r']) {
        return false;
    }
    let error = without_request_id(error);
    if not_signed_in(provider, error) {
        return true;
    }
    match provider {
        Provider::Copilot => {
            error == "Authorization error. Your credentials may be expired or invalid."
                || error.starts_with("Copilot rejected this profile's token: ")
        }
        // The bridge puts how the run ended before it: "Claude error_during_execution: ".
        Provider::Claude => {
            let said = error
                .strip_prefix("Claude ")
                .and_then(|rest| rest.split_once(": "))
                .filter(|(ended, _)| !ended.contains(char::is_whitespace))
                .map_or(error, |(_, said)| said);
            matches!(
                said.strip_suffix(" · Please run /login"),
                Some("Not logged in" | "Invalid API key" | "OAuth token revoked")
            ) || said.starts_with("Failed to authenticate. API Error: 401 ")
        }
        Provider::Codex => error == "401 Unauthorized",
    }
}

/// `error` without the ` (Request ID: …)` a provider may end it with.
fn without_request_id(error: &str) -> &str {
    error
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" (Request ID: "))
        .filter(|(_, id)| !id.contains(['(', ')']))
        .map_or(error, |(said, _)| said)
}

/// Whether `error` is what a worker's profile says when it isn't signed in to `provider` (see
/// [`crate::profile::Profile::not_signed_in`]).
fn not_signed_in(provider: Provider, error: &str) -> bool {
    error
        .strip_prefix(&format!("{provider} is not signed in for profile '"))
        .and_then(|rest| rest.split_once("'; run: "))
        .is_some_and(|(profile, run)| {
            run == format!("proofkin auth login {provider} --profile {profile}")
        })
}

/// Whether a task on `provider` failed because the provider's sign-in did (#4476), by its
/// failed result: its `output`, why it `stopped`, if it says, and whether it has `evidence`. A
/// task with evidence ran: its output is the model's answer or a check's log, so only why its
/// model's run stopped is read. One without it never ran, and its output is the error.
pub fn sign_in_failed(
    provider: Provider,
    output: &str,
    stopped: Option<&str>,
    evidence: bool,
) -> bool {
    match stopped {
        Some(why) => why
            .strip_prefix(RUN_STOPPED)
            .is_some_and(|error| sign_in_failure(provider, error)),
        None => !evidence && sign_in_failure(provider, output),
    }
}

/// The providers whose sign-in failed as a worker ran a task (#4476), whichever of its routes
/// they were on, as it tells the task's requester.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedSignIns {
    /// Those that haven't answered since.
    pub providers: Vec<Provider>,
    /// The task stopped on them alone: every route of its last attempt failed on its sign-in,
    /// so that attempt isn't counted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only: bool,
}

impl FailedSignIns {
    pub(crate) fn failed(&mut self, provider: Provider) {
        if !self.providers.contains(&provider) {
            self.providers.push(provider);
        }
    }

    pub(crate) fn answered(&mut self, provider: Provider) {
        self.providers.retain(|failed| *failed != provider);
    }
}

/// The command that signs a peer's profile in to `provider`, run on the peer's machine, with
/// what its owner fills in.
pub fn sign_in_command(provider: Provider) -> &'static str {
    match provider {
        Provider::Copilot => {
            "proofkin auth login copilot --gh-user <login> --host <host> --profile <its profile>"
        }
        Provider::Claude => "proofkin auth login claude --profile <its profile>",
        Provider::Codex => "proofkin auth login codex --profile <its profile>",
    }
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
    /// The provider's sign-in failed there, not one model (#4476): it names no model and has no
    /// end, since only a sign-in ends it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sign_in: bool,
    /// The peer's deployment did the work on another model its release passed (#4476), so it is
    /// warned about but still gets the provider's work.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub falls_back: bool,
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
            sign_in: false,
            falls_back: false,
        }
    }

    /// `provider`'s sign-in failed at `at` (#4476). The provider's error isn't kept.
    pub fn signed_out(provider: Provider, at: u64) -> Self {
        Self {
            provider,
            model: String::new(),
            default: false,
            said: String::new(),
            at,
            until: at,
            sign_in: true,
            falls_back: false,
        }
    }

    /// Whether it is a failed sign-in that keeps `provider`'s work from its peer.
    pub fn stops(&self, provider: Provider) -> bool {
        self.sign_in && !self.falls_back && self.provider == provider
    }

    /// Whether placement still skips its peer for the model at `now`: for a failed sign-in, for
    /// as long as it is kept.
    pub fn recent(&self, now: u64) -> bool {
        self.sign_in || now < self.until
    }

    /// Whether it is a refusal of what a step on `provider` needs: `model` (none: the peer's
    /// default, which the boss doesn't know). A failed sign-in covers all of the provider's.
    pub fn covers(&self, provider: Provider, model: Option<&str>) -> bool {
        self.provider == provider
            && (self.sign_in
                || match model {
                    Some(model) => self.model.eq_ignore_ascii_case(model),
                    None => self.default || self.model.is_empty(),
                })
    }

    /// Whether running `model` (a result's, several comma-separated) is running the model it
    /// refused: one of them, or any for a refusal that named none. A model's name doesn't say
    /// whose sign-in it ran on, so it never ends a failed one.
    pub fn ran(&self, model: &str) -> bool {
        if self.sign_in {
            return false;
        }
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

    /// "Copilot refused claude-opus-5.5 at 09:05", or "Copilot sign-in failed at 09:05".
    pub fn summary(&self) -> String {
        if self.sign_in {
            let provider = provider_name(self.provider);
            return format!("{provider} sign-in failed at {}", clock(self.at));
        }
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
    /// when is [`Self::at`], which the page shows as its times. For a failed sign-in: that,
    /// since when and the command that signs in again, without the provider's error.
    pub fn warning(&self, peer: &str) -> String {
        let provider = provider_name(self.provider);
        if self.sign_in {
            return format!(
                "{provider} sign-in failed on {peer} at {}: sign in again there (`{}`)",
                clock(self.at),
                sign_in_command(self.provider),
            );
        }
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

    const EXPIRED: &str = "Authorization error. Your credentials may be expired or invalid.";
    const LOGGED_OUT: &str = "Not logged in · Please run /login";

    /// Whether a task that never ran, its error `error`, failed on its sign-in; the same must
    /// hold when the worker says its model's run stopped with it.
    fn failed(provider: Provider, error: &str) -> bool {
        let unrun = sign_in_failed(provider, error, None, false);
        let stopped = format!("{RUN_STOPPED}{error}");
        let ran = sign_in_failed(provider, "half an answer", Some(&stopped), true);
        assert_eq!(unrun, ran, "{provider}: {error}");
        unrun
    }

    /// #4476: each provider's own sign-in errors, as runners and workers wrap them, whichever
    /// profile and request they name.
    #[test]
    fn each_providers_own_sign_in_errors_are_failed_sign_ins() {
        use Provider::{Claude, Codex, Copilot};
        for (provider, error) in [
            (Copilot, EXPIRED.to_owned()),
            (Copilot, format!("Copilot task failed: {EXPIRED}")),
            (Copilot, format!("{EXPIRED} (Request ID: C0DE:1F2A:77-ab)")),
            (
                Copilot,
                format!("Copilot task failed: {EXPIRED} (Request ID: C0DE:1F2A:77-ab)"),
            ),
            (
                Copilot,
                "Copilot rejected this profile's token: not authenticated".to_owned(),
            ),
            (Claude, LOGGED_OUT.to_owned()),
            (Claude, format!("Claude success: {LOGGED_OUT}")),
            (
                Claude,
                "Claude success: Invalid API key · Please run /login".to_owned(),
            ),
            (
                Claude,
                "Claude success: Failed to authenticate. API Error: 401 {\"type\":\"error\"}"
                    .to_owned(),
            ),
            (Codex, "401 Unauthorized".to_owned()),
            (
                Codex,
                "unexpected status 401 Unauthorized: {\n  \"error\": {}\n}".to_owned(),
            ),
            (
                Codex,
                "exceeded retry limit, last status: 401 Unauthorized".to_owned(),
            ),
            (
                Codex,
                "Your access token could not be refreshed because your refresh token has \
                 expired. Please log out and sign in again."
                    .to_owned(),
            ),
        ] {
            assert!(failed(provider, &error), "{provider}: {error}");
        }
        let home = tempfile::tempdir().unwrap();
        let profile = crate::profile::Profile::open_in(home.path(), "worker1").unwrap();
        for provider in [Copilot, Claude, Codex] {
            let error = profile.not_signed_in(provider).to_string();
            assert!(failed(provider, &error), "{error}");
        }
    }

    /// #4476: another service's sign-in, another provider's, an outage or a time-out stays the
    /// failure it was, and so do the same words inside a longer text.
    #[test]
    fn near_misses_are_no_failed_sign_ins() {
        use Provider::{Claude, Codex, Copilot};
        for (provider, error) in [
            (Copilot, "Copilot task failed: not signed in".to_owned()),
            (Copilot, "Copilot task failed: timed out after 3600s".into()),
            (
                Copilot,
                "Copilot task failed: read tcp 10.0.0.2:52914: connection reset by peer".into(),
            ),
            (Copilot, "the provider's service is unavailable".into()),
            (Copilot, "401 Unauthorized".into()),
            (Copilot, LOGGED_OUT.into()),
            (Claude, "401 Unauthorized".into()),
            (Claude, EXPIRED.into()),
            (Claude, format!("Claude said this: {LOGGED_OUT}")),
            (Codex, EXPIRED.into()),
            (Codex, "GitHub answered 401 Unauthorized".into()),
            (Codex, "MCP server docs: 401 Unauthorized".into()),
            (Codex, "git fetch: 401 Unauthorized".into()),
            (
                Codex,
                "MCP server docs: unexpected status 401 Unauthorized".into(),
            ),
            (Codex, "unexpected status 429 Too Many Requests".into()),
            (
                Claude,
                "Claude success: API Error: 529 Overloaded · Please run /login".into(),
            ),
            (
                Copilot,
                "claude is not signed in for profile 'w'; run: proofkin auth login claude \
                 --profile w"
                    .into(),
            ),
            (
                Copilot,
                "Work IQ is not signed in for profile 'w'; run: proofkin auth login workiq \
                 --profile w"
                    .into(),
            ),
            (
                Copilot,
                "profile 'w' isn't signed in to GitHub; run: proofkin github login --gh-user \
                 <login> --profile w"
                    .into(),
            ),
            (Copilot, format!("the tool said: {EXPIRED}")),
            (Copilot, format!("{EXPIRED} That is what the log says.")),
            (Copilot, format!("{EXPIRED}\n\nchecks failed")),
        ] {
            assert!(!failed(provider, &error), "{provider}: {error}");
        }
    }

    /// #4476: a task that ran has the model's answer or a check's log as its output, and its
    /// machine may have stopped it: neither is read for a failed sign-in.
    #[test]
    fn a_models_answer_and_a_checks_log_are_never_read_for_a_failed_sign_in() {
        let read = |output: &str, stopped: Option<&str>, evidence| {
            sign_in_failed(Provider::Copilot, output, stopped, evidence)
        };
        assert!(!read(EXPIRED, None, true), "the whole answer");
        let checked = format!("{EXPIRED}\n\ncheck test failed");
        assert!(!read(&checked, None, true));
        assert!(!read(EXPIRED, Some("the worker's disk is full"), true));
        assert!(!read(EXPIRED, Some("its peer stopped"), false));
        assert!(!read("no", Some(EXPIRED), true), "not the model's run");
        assert!(read(EXPIRED, None, false), "it never ran: its error");
    }

    /// #4476: the warning names the provider, the peer, when, and the command that signs in
    /// there; nothing of the provider's error is kept to show.
    #[test]
    fn a_failed_sign_ins_warning_says_where_when_and_the_command_to_sign_in_again() {
        let at = 1_760_000_000;
        let when = clock(at);
        for (provider, warning) in [
            (
                Provider::Copilot,
                format!(
                    "Copilot sign-in failed on w1 at {when}: sign in again there (`proofkin auth \
                     login copilot --gh-user <login> --host <host> --profile <its profile>`)"
                ),
            ),
            (
                Provider::Claude,
                format!(
                    "Claude sign-in failed on w1 at {when}: sign in again there (`proofkin auth \
                     login claude --profile <its profile>`)"
                ),
            ),
            (
                Provider::Codex,
                format!(
                    "Codex sign-in failed on w1 at {when}: sign in again there (`proofkin auth \
                     login codex --profile <its profile>`)"
                ),
            ),
        ] {
            let failure = Refusal::signed_out(provider, at);
            assert_eq!(failure.warning("w1"), warning);
            assert_eq!(failure.said, "");
            assert!(failure.recent(u64::MAX), "until a sign-in ends it");
            assert!(failure.covers(provider, Some("any")) && failure.covers(provider, None));
            assert!(!failure.ran("any"), "a model's name says no provider");
        }
        let failure = Refusal::signed_out(Provider::Copilot, at);
        assert_eq!(
            failure.summary(),
            format!("Copilot sign-in failed at {when}")
        );
        assert!(!failure.covers(Provider::Claude, None));
    }
}
