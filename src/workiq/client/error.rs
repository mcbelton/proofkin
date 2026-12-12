//! Failed Work IQ calls: the ids to give to support, what kind of failure each is, and
//! what to do about it.

use std::sync::LazyLock;

use regex::Regex;

use super::*;

/// The ids Work IQ puts on a response, for audit and support.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestIds {
    pub request_id: Option<String>,
    pub ms_request_id: Option<String>,
    /// The response's `client-request-id`, else the one that was sent.
    pub client_request_id: Option<String>,
    pub correlation_id: Option<String>,
}

impl RequestIds {
    pub(super) fn from_headers(
        headers: &reqwest::header::HeaderMap,
        sent_client_request_id: &str,
    ) -> Self {
        let get = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        RequestIds {
            request_id: get("request-id"),
            ms_request_id: get("x-ms-request-id"),
            client_request_id: get("client-request-id")
                .or_else(|| Some(sent_client_request_id.to_string())),
            correlation_id: get("x-ms-correlation-id"),
        }
    }
}

impl fmt::Display for RequestIds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts = [
            ("request-id", &self.request_id),
            ("x-ms-request-id", &self.ms_request_id),
            ("client-request-id", &self.client_request_id),
            ("x-ms-correlation-id", &self.correlation_id),
        ];
        let mut first = true;
        for (name, value) in parts {
            if let Some(value) = value {
                if !first {
                    f.write_str(", ")?;
                }
                first = false;
                write!(f, "{name} {value}")?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkIqErrorKind {
    /// The server answered with this HTTP status.
    Http(u16),
    /// The server answered with a JSON-RPC error of this code.
    Rpc(i64),
    /// The request could not be sent or the reply not read.
    Transport,
    /// The reply was not the MCP message that was expected.
    Protocol,
    /// The tool ran and reported a failure.
    Tool,
    /// The tool answered with this status, distinct from the MCP transport's HTTP status.
    ToolStatus(u16),
    /// The call was refused before it was sent, because a budget is used up.
    Budget,
}

/// What kind of failure this is, which decides what Proofkin does about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Class {
    /// The token was rejected, or a claims challenge needs a new sign-in.
    SignInAgain,
    /// An admin has to consent to the app.
    Consent,
    /// A policy (Conditional Access, assignment, the Work IQ MCP policy) denies the call.
    DeniedByPolicy,
    /// Usage-based billing or the spending policy stops the call.
    Billing,
    /// Too many requests; the server's delay, when it gave one.
    Throttled(Option<Duration>),
    /// A failure that may pass: 5xx, timeouts, lost connections.
    Transient,
    /// A change whose outcome is unknown: a server error, timeout or lost connection.
    UncertainChange,
    /// Any other error from the tool or the protocol.
    Tool,
    /// A call budget is used up; the call was not sent.
    OverBudget,
}

/// Who can do what is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    User,
    Admin,
    Support,
}

impl fmt::Display for Who {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Who::User => "you",
            Who::Admin => "admin",
            Who::Support => "support",
        })
    }
}

/// What to do about an error, and who can do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub who: Who,
    pub action: String,
}

/// A failed call, with the ids to give to support.
#[derive(Debug, Clone)]
pub struct WorkIqError {
    pub kind: WorkIqErrorKind,
    pub class: Class,
    /// What happened, on one line.
    pub message: String,
    pub fix: Fix,
    pub ids: RequestIds,
    /// What the tool said for a free-text failure (`isError`, `stoppedReason:
    /// "error"`): on one line, redacted, at most 300 characters; empty when it said nothing.
    /// `None` for any other failure.
    pub tool_text: Option<String>,
}

impl WorkIqError {
    pub(crate) fn new(
        kind: WorkIqErrorKind,
        class: Class,
        message: impl AsRef<str>,
        ids: RequestIds,
    ) -> Self {
        let message = message.as_ref();
        Self::with_source(kind, class, message, message, ids)
    }

    /// `source` is the original text, before it is labeled, redacted, or shortened for display.
    pub(super) fn with_source(
        kind: WorkIqErrorKind,
        class: Class,
        message: impl AsRef<str>,
        source: &str,
        ids: RequestIds,
    ) -> Self {
        let reason = without_eula_footer(source);
        let (class, message, fix) = if class != Class::UncertainChange && requires_eula(&reason) {
            let message = if matches!(kind, WorkIqErrorKind::ToolStatus(_)) {
                one_line(message.as_ref())
            } else {
                let detail = first_reported_sentence(&redacted_line(source));
                format!("{EULA_MESSAGE}: {detail}")
            };
            let fix = Fix {
                who: Who::User,
                action: ACCEPT_EULA.to_string(),
            };
            (Class::Tool, message, fix)
        } else {
            let line = one_line(message.as_ref());
            let message = if without_eula_footer(&line) != line {
                first_reported_sentence(&redacted_line(message.as_ref()))
            } else {
                line
            };
            let fix = fix_for(&class, &format!("{message} {reason}"));
            (class, message, fix)
        };
        WorkIqError {
            kind,
            class,
            message,
            fix,
            ids,
            tool_text: None,
        }
    }

    /// Whether the Work IQ CLI says its EULA is not accepted, which only its owner can fix
    /// ([`ACCEPT_EULA`]).
    pub fn eula_not_accepted(&self) -> bool {
        self.fix.action == ACCEPT_EULA
    }

    /// A failure to send the request or read the reply.
    pub(crate) fn transport(message: impl AsRef<str>, ids: RequestIds) -> Self {
        Self::new(WorkIqErrorKind::Transport, Class::Transient, message, ids)
    }

    /// A reply that is not the MCP message that was expected.
    pub(crate) fn protocol(message: impl AsRef<str>, ids: RequestIds) -> Self {
        Self::new(WorkIqErrorKind::Protocol, Class::Tool, message, ids)
    }

    /// A non-success HTTP answer, classified from the status, the `WWW-Authenticate` and
    /// `Retry-After` headers and the body.
    pub(super) fn http(
        status: reqwest::StatusCode,
        www_authenticate: Option<&str>,
        retry_after: Option<&str>,
        body: &str,
        ids: RequestIds,
    ) -> Self {
        let snippet: String = body.chars().take(ERROR_BODY_CHARS).collect();
        let payload = serde_json::from_str::<Value>(body)
            .map(|json| Payload::of(Some(&json)))
            .unwrap_or_default();
        let challenged = www_authenticate.is_some_and(|header| {
            let header = normalized(header);
            header.contains("invalidtoken") || header.contains("insufficientclaims")
        });
        let class = if challenged {
            Class::SignInAgain
        } else {
            let retry_after = retry_after.and_then(parse_retry_after);
            class_of_status(status.as_u16(), &snippet, &payload, retry_after)
        };
        let detail = first_reported_sentence(&redacted_line(body));
        let mut message = format!("the server answered {status}: {detail}");
        if let Some(header) = www_authenticate.filter(|_| challenged) {
            message.push_str(&format!(" (WWW-Authenticate: {header})"));
        }
        Self::with_source(
            WorkIqErrorKind::Http(status.as_u16()),
            class,
            message,
            body,
            ids,
        )
    }

    /// A failed status inside a tool's answer (`fetch` gives one per entity). A server error
    /// for a change leaves it unknown whether the change was made.
    pub(crate) fn entity(tool: &str, status: u16, answer: &Value, ids: RequestIds) -> Self {
        let (code, detail) = if let Some(error) = answer.pointer("/error/error") {
            let code = error.get("code").and_then(Value::as_str);
            let detail = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            (code, Cow::Borrowed(detail))
        } else {
            (None, Cow::Owned(failure(answer)))
        };
        let source = format!("{} {detail}", code.unwrap_or_default());
        let class = if status >= 500 && changes::TOOLS.contains(&tool) {
            Class::UncertainChange
        } else {
            class_of_status(status, &one_line(&source), &Payload::default(), None)
        };
        let mut message = format!("the {tool} tool answered {status}");
        if let Some(code) = code.map(redacted_line).filter(|code| !code.is_empty()) {
            message.push_str(&format!(" ({})", error_snippet(&code)));
        }
        let sentence = first_reported_sentence(&redacted_line(&detail));
        if !sentence.is_empty() {
            message.push_str(&format!(": {sentence}"));
        }
        Self::with_source(
            WorkIqErrorKind::ToolStatus(status),
            class,
            message,
            &source,
            ids,
        )
    }
}

impl fmt::Display for WorkIqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = self.message.trim_end_matches('.');
        let end = if message.ends_with(['!', '?']) {
            ""
        } else {
            "."
        };
        write!(
            f,
            "Work IQ: {message}{end} Fix ({}): {}",
            self.fix.who, self.fix.action
        )?;
        if self.ids != RequestIds::default() {
            write!(f, " ({})", self.ids)?;
        }
        Ok(())
    }
}

impl std::error::Error for WorkIqError {}

pub(super) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lowercase without separators, so `consent_required` and `ConsentRequired` compare equal.
fn normalized(text: &str) -> String {
    text.to_ascii_lowercase().replace(['_', '-', ' '], "")
}

fn parse_retry_after(value: &str) -> Option<Duration> {
    let seconds: f64 = value.trim().parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

/// Signals in error text that decide the class whatever the status was.
fn class_from_text(text: &str) -> Option<Class> {
    let text = normalized(text);
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["aadsts65001", "consentrequired"]) {
        Some(Class::Consent)
    } else if has(&["aadsts50105", "aadsts53003"]) {
        Some(Class::DeniedByPolicy)
    } else if has(&["spending", "billing"]) {
        Some(Class::Billing)
    } else if has(&["invalidgrant", "invalidtoken", "insufficientclaims"]) {
        Some(Class::SignInAgain)
    } else {
        None
    }
}

/// The fields Work IQ adds to a failed call.
#[derive(Default)]
pub(super) struct Payload {
    pub(super) stopped_with_error: bool,
    pub(super) error_code: Option<String>,
    pub(super) recovery_action: Option<String>,
    retry_after: Option<Duration>,
}

impl Payload {
    /// Reads the fields from `value` under `application/vnd.ms-workiq.retrieval` and at its
    /// top level.
    pub(super) fn of(value: Option<&Value>) -> Self {
        let Some(value) = value else {
            return Payload::default();
        };
        let field = |name: &str| {
            value
                .get(RETRIEVAL_TYPE)
                .and_then(|inner| inner.get(name))
                .filter(|v| !v.is_null())
                .or_else(|| value.get(name).filter(|v| !v.is_null()))
        };
        let text = |name: &str| field(name).and_then(Value::as_str).map(str::to_string);
        Payload {
            stopped_with_error: text("stoppedReason").as_deref() == Some("error"),
            error_code: text("errorCode"),
            recovery_action: text("recoveryAction"),
            retry_after: field("retryAfterSeconds")
                .and_then(Value::as_f64)
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok()),
        }
    }
}

const RETRIEVAL_TYPE: &str = "application/vnd.ms-workiq.retrieval";

/// The class of a failure with HTTP status `status`: signals in `text` decide first, then the
/// status, then the words and payload fields.
fn class_of_status(
    status: u16,
    text: &str,
    payload: &Payload,
    retry_after: Option<Duration>,
) -> Class {
    if let Some(class) = class_from_text(text) {
        return class;
    }
    match status {
        401 => Class::SignInAgain,
        402 => Class::Billing,
        403 => Class::DeniedByPolicy,
        429 => Class::Throttled(retry_after.or(payload.retry_after)),
        500..=599 => Class::Transient,
        _ => classify(text, payload),
    }
}

/// The class of a failure Work IQ reported in words and payload fields.
pub(super) fn classify(text: &str, payload: &Payload) -> Class {
    let codes = format!(
        "{} {}",
        payload.error_code.as_deref().unwrap_or(""),
        payload.recovery_action.as_deref().unwrap_or("")
    );
    if let Some(class) = class_from_text(&format!("{text} {codes}")) {
        return class;
    }
    let codes = normalized(&codes);
    let has = |words: &[&str]| words.iter().any(|word| codes.contains(word));
    if payload.retry_after.is_some() || has(&["throttl", "ratelimit", "toomanyrequests"]) {
        Class::Throttled(payload.retry_after)
    } else if has(&["policy", "denied", "forbidden", "blocked", "notallowed"])
        || normalized(text).contains("forbiddenbytenantpolicy")
    {
        Class::DeniedByPolicy
    } else if has(&["signin", "unauthorized", "reauth"]) {
        Class::SignInAgain
    } else if has(&["retry", "unavailable", "timeout", "transient"]) {
        Class::Transient
    } else {
        Class::Tool
    }
}

pub(crate) const EULA_MESSAGE: &str = "the Work IQ CLI says its EULA is not accepted";
/// The fix for [`EULA_MESSAGE`]. Proofkin never accepts the EULA for its owner: neither with
/// the CLI's `accept_eula` tool nor with `workiq accept-eula`.
pub(crate) const ACCEPT_EULA: &str =
    "run `workiq accept-eula` yourself; Proofkin never accepts it for you";

/// The EULA footer the CLI can add to any answer, even to an error that has nothing to do
/// with the EULA, before or after what it says: a `---` rule and `**Important:**`, then
/// "Continued usage of this tool constitutes acceptance of the End User License Agreement
/// (EULA) found at" and the EULA's address. Its sentence ends after that address, at a `.`,
/// `!` or `?` before a space, or at the end of its line, whichever comes first.
static FOOTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:(?:^|\s)(?:-{3,}|\*{3,}|_{3,}))?\s*(?:\**important\**:\**\s*)?",
        r"continued\s+usage\s+of\s+this\s+tool\s+constitutes\s+acceptance",
        r"[^\r\n]*?(?:https?://\S+|[.!?](?:\s|$)|\r?\n|$)",
    ))
    .expect("valid regex")
});

/// `text` on one line without the CLI's EULA footer ([`FOOTER`]): what comes before and
/// after it stays.
pub(super) fn without_eula_footer(text: &str) -> String {
    one_line(&FOOTER.replace_all(text, " "))
}

fn requires_eula(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let is_word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
    ["must accept the eula", "accept_eula", "workiq accept-eula"]
        .into_iter()
        .any(|phrase| {
            text.match_indices(phrase).any(|(start, found)| {
                let end = start + found.len();
                !text.split_at(start).0.ends_with(is_word)
                    && !text.split_at(end).1.starts_with(is_word)
            })
        })
}

fn fix_for(class: &Class, text: &str) -> Fix {
    let text = normalized(text);
    let (who, action) = match class {
        Class::SignInAgain => (
            Who::User,
            "run `proofkin auth login workiq` to sign in again",
        ),
        Class::Consent => (
            Who::Admin,
            "grant admin consent to the Work IQ app in Microsoft Entra, then sign in again",
        ),
        Class::DeniedByPolicy if text.contains("aadsts50105") => (
            Who::Admin,
            "assign the user to the Work IQ app in Microsoft Entra (Enterprise applications, \
             Users and groups)",
        ),
        Class::DeniedByPolicy if text.contains("aadsts53003") => (
            Who::Admin,
            "review the Conditional Access policy that blocked the sign-in in Microsoft Entra",
        ),
        Class::DeniedByPolicy => (
            Who::Admin,
            concat!(
                "change the Work IQ MCP policy in the Microsoft 365 admin center ",
                "(Agents, Tools, Work IQ MCP); it takes up to 24 hours to apply; ",
                "Proofkin does not retry",
            ),
        ),
        Class::Billing => (
            Who::Admin,
            "set up usage-based billing and a spending policy that covers this user and the \
             Work IQ API",
        ),
        Class::Throttled(Some(delay)) => {
            return Fix {
                who: Who::User,
                action: format!("wait {} seconds and try again", delay.as_secs_f64().ceil()),
            };
        }
        Class::Throttled(None) => (Who::User, "wait a little and try again"),
        Class::Transient => (
            Who::User,
            "try again in a moment; if it keeps failing, give the ids to support",
        ),
        Class::UncertainChange => (
            Who::User,
            "check in Microsoft 365 whether the change was made before asking for it again; \
             Proofkin does not send it again",
        ),
        Class::Tool => (
            Who::Support,
            "check the request; if it looks right, give the ids to support",
        ),
        Class::OverBudget => (
            Who::User,
            "raise the budget with `proofkin workiq budget`, or wait for it to reset",
        ),
    };
    Fix {
        who,
        action: action.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Canned, client, run, start};
    use super::*;

    #[tokio::test]
    async fn request_and_correlation_ids_are_kept_with_results_and_errors() {
        let (fake, url) = start().await;
        let client = client(&url);
        let result = client.call_tool("retrieve", json!({})).await.unwrap();

        let n = fake.counter.load(Ordering::SeqCst);
        let sent = fake.header(n as usize - 1, "client-request-id");
        assert_eq!(result.ids.request_id, Some(format!("req-{n}")));
        assert_eq!(result.ids.ms_request_id, Some(format!("ms-req-{n}")));
        assert_eq!(result.ids.correlation_id, Some(format!("corr-{n}")));
        assert_eq!(result.ids.client_request_id, sent);

        let error = client.call_tool("boom", json!({})).await.unwrap_err();
        let n = fake.counter.load(Ordering::SeqCst);
        let typed = error.downcast_ref::<WorkIqError>().unwrap();
        assert_eq!(typed.kind, WorkIqErrorKind::Rpc(-32000));
        assert_eq!(typed.ids.request_id, Some(format!("req-{n}")));
        assert_eq!(typed.ids.correlation_id, Some(format!("corr-{n}")));
        assert!(error.to_string().contains(&format!("corr-{n}")), "{error}");
        assert!(error.to_string().contains("boom"), "{error}");
    }

    #[tokio::test]
    async fn a_claims_challenge_is_sign_in_again_and_sent_once() {
        let challenge = r#"Bearer error="insufficient_claims", claims="eyJhY2Nlc3NfdG9rZW4i""#;
        let canned = Canned::http(403, "").header("www-authenticate", challenge);
        let run = run("retrieve", vec![canned, Canned::ok()]).await;

        assert_eq!(run.error().class, Class::SignInAgain);
        assert_eq!((run.refreshes(), run.sent()), (0, 1));
        assert!(run.slept().is_empty());
    }

    #[tokio::test]
    async fn a_policy_denial_is_sent_exactly_once_and_names_the_admin() {
        let canned = vec![Canned::http(403, r#"{"error":"forbidden"}"#), Canned::ok()];
        let run = run("retrieve", canned).await;

        assert_eq!(run.sent(), 1);
        assert!(run.slept().is_empty());
        let error = run.error();
        assert_eq!(error.class, Class::DeniedByPolicy);
        assert_eq!(error.fix.who, Who::Admin);
        assert_eq!(error.kind, WorkIqErrorKind::Http(403));
    }

    #[tokio::test]
    async fn aadsts_and_consent_codes_in_error_text_are_classified_and_never_retried() {
        let cases = [
            (
                400,
                "AADSTS65001: the user has not consented",
                Class::Consent,
                "consent",
            ),
            (
                401,
                "AADSTS65001: the user has not consented",
                Class::Consent,
                "consent",
            ),
            (400, "error: consent_required", Class::Consent, "consent"),
            (
                400,
                "AADSTS50105: user is not assigned",
                Class::DeniedByPolicy,
                "assign the user",
            ),
            (
                400,
                "The sign-in was blocked. AADSTS53003: blocked",
                Class::DeniedByPolicy,
                "Conditional Access",
            ),
        ];
        for (status, text, class, fix) in cases {
            let run = run("retrieve", vec![Canned::http(status, text), Canned::ok()]).await;
            assert_eq!(run.sent(), 1, "{text}");
            assert_eq!(run.refreshes(), 0, "{text}");
            assert!(run.slept().is_empty(), "{text}");
            let error = run.error();
            assert_eq!(error.class, class, "{text}");
            assert_eq!(error.fix.who, Who::Admin, "{text}");
            assert!(
                error.fix.action.contains(fix),
                "{text}: {}",
                error.fix.action
            );
        }
    }

    #[tokio::test]
    async fn spending_policy_and_billing_errors_are_billing_and_never_retried() {
        let cases = [
            Canned::failed("The spending policy for this user has no budget left"),
            Canned::http(402, "payment required"),
            Canned::http(400, "Billing is not set up for this tenant"),
        ];
        for canned in cases {
            let run = run("retrieve", vec![canned, Canned::ok()]).await;
            assert_eq!(run.sent(), 1);
            assert!(run.slept().is_empty());
            let error = run.error();
            assert_eq!(error.class, Class::Billing);
            assert_eq!(error.fix.who, Who::Admin);
            assert!(error.fix.action.contains("spending policy"));
        }
    }

    const EULA_FOOTER: &str = concat!(
        "Continued usage of this tool constitutes acceptance of the ",
        "End User License Agreement (EULA).",
    );

    #[tokio::test]
    async fn an_eula_footer_does_not_hide_a_tool_policy_denial() {
        let said = format!("Forbidden by tenant policy {EULA_FOOTER}");
        let direct = WorkIqError::new(
            WorkIqErrorKind::Tool,
            Class::DeniedByPolicy,
            &said,
            RequestIds::default(),
        );
        assert_eq!(direct.class, Class::DeniedByPolicy);
        assert_eq!(direct.message, "Forbidden by tenant policy");

        let run = run("retrieve", vec![Canned::failed(&said), Canned::ok()]).await;
        let error = run.error();
        assert_eq!(run.sent(), 1);
        assert_eq!(error.class, Class::DeniedByPolicy);
        assert_eq!(error.fix.who, Who::Admin);
        assert_eq!(
            error.message,
            "the retrieve tool reported an error: Forbidden by tenant policy"
        );
    }

    /// The CLI's [`EULA_REPLY`] split at the blank line before its last sentence: the footer
    /// (its `---` rule, `**Important:**` and the "Continued usage …" sentence with the EULA's
    /// address), and the sentence that says the EULA must be accepted.
    fn eula_footer_and_sentence() -> (&'static str, &'static str) {
        EULA_REPLY.rsplit_once("\n\n").unwrap()
    }

    #[tokio::test]
    async fn the_clis_eula_reply_after_its_footer_is_the_eula_error_with_its_fix() {
        let run = run("retrieve", vec![Canned::failed(EULA_REPLY), Canned::ok()]).await;
        let error = run.error();
        assert_eq!(run.sent(), 1);
        assert_eq!(error.class, Class::Tool);
        assert!(error.eula_not_accepted());
        assert_eq!(
            error.message,
            "the Work IQ CLI says its EULA is not accepted: You must accept the EULA before \
             using this tool."
        );
        assert_eq!(error.fix.who, Who::User);
        assert_eq!(
            error.fix.action,
            "run `workiq accept-eula` yourself; Proofkin never accepts it for you"
        );
        // Chat answers and the Work IQ gateway's tool errors show the error as it displays.
        let shown = error.to_string();
        assert!(
            shown.starts_with(
                "Work IQ: the Work IQ CLI says its EULA is not accepted: You must accept the \
                 EULA before using this tool. Fix (you): run `workiq accept-eula` yourself; \
                 Proofkin never accepts it for you ("
            ),
            "{shown}"
        );
        assert!(!shown.contains("give the ids to support"), "{shown}");
    }

    #[tokio::test]
    async fn the_eula_sentence_before_the_footer_is_the_eula_error_too() {
        let (footer, sentence) = eula_footer_and_sentence();
        let said = format!("{sentence}\n\n{footer}");
        let run = run("retrieve", vec![Canned::failed(&said), Canned::ok()]).await;
        let error = run.error();
        assert_eq!(run.sent(), 1);
        assert!(error.eula_not_accepted());
        assert_eq!(
            error.message,
            format!("{EULA_MESSAGE}: You must accept the EULA before using this tool.")
        );
        assert_eq!(error.fix.who, Who::User);
        assert_eq!(error.fix.action, ACCEPT_EULA);
    }

    #[tokio::test]
    async fn an_error_after_the_eula_footer_keeps_its_class_and_text() {
        let (footer, _) = eula_footer_and_sentence();
        let said = format!("{footer}\n\nForbidden by tenant policy");
        let run = run("retrieve", vec![Canned::failed(&said), Canned::ok()]).await;
        let error = run.error();
        assert_eq!(run.sent(), 1);
        assert!(!error.eula_not_accepted());
        assert_eq!(error.class, Class::DeniedByPolicy);
        assert_eq!(error.fix.who, Who::Admin);
        assert_eq!(
            error.message,
            "the retrieve tool reported an error: Forbidden by tenant policy"
        );
    }

    /// The CLI's whole footer after an error, its `---` rule and `**Important:**` included, is
    /// left out of what the error says.
    #[tokio::test]
    async fn an_error_before_the_clis_eula_footer_keeps_its_class_and_text() {
        let (footer, _) = eula_footer_and_sentence();
        let said = format!("Forbidden by tenant policy\n\n{footer}");
        let run = run("retrieve", vec![Canned::failed(&said), Canned::ok()]).await;
        let error = run.error();
        assert_eq!(run.sent(), 1);
        assert!(!error.eula_not_accepted());
        assert_eq!(error.class, Class::DeniedByPolicy);
        assert_eq!(error.fix.who, Who::Admin);
        assert_eq!(
            error.message,
            "the retrieve tool reported an error: Forbidden by tenant policy"
        );
    }

    #[tokio::test]
    async fn an_explicit_eula_requirement_keeps_the_tools_first_sentence() {
        for (first, rest) in [
            (
                "You must accept the EULA before using this tool.",
                "The tool cannot continue.",
            ),
            (
                "The tool cannot continue.",
                "Please use the `accept_eula` tool.",
            ),
            ("The tool cannot continue.", "Run `WorkIQ accept-eula`."),
        ] {
            let said = format!("{first} {rest} {EULA_FOOTER}");
            let run = run("retrieve", vec![Canned::failed(&said)]).await;
            let error = run.error();
            assert_eq!(error.class, Class::Tool);
            assert_eq!(error.fix.who, Who::User);
            assert!(
                error
                    .fix
                    .action
                    .contains("run `workiq accept-eula` yourself")
            );
            assert_eq!(error.message, format!("{EULA_MESSAGE}: {first}"));
        }
    }

    #[tokio::test]
    async fn json_rpc_errors_are_classified_from_their_text_and_sent_once() {
        let consent = Canned::rpc_error(-32001, "AADSTS65001: consent is needed");
        let run_consent = run("retrieve", vec![consent, Canned::ok()]).await;
        assert_eq!(run_consent.error().class, Class::Consent);
        assert_eq!(run_consent.error().kind, WorkIqErrorKind::Rpc(-32001));

        let other = run(
            "retrieve",
            vec![Canned::rpc_error(-32603, "boom"), Canned::ok()],
        )
        .await;
        assert_eq!(other.error().class, Class::Tool);

        assert_eq!((run_consent.sent(), other.sent()), (1, 1));
    }

    #[tokio::test]
    async fn an_error_is_one_line_with_what_happened_the_fix_and_the_ids() {
        let run = run("retrieve", vec![Canned::http(403, "no\r\naccess\n")]).await;

        let text = run.error().to_string();
        assert!(!text.contains('\n') && !text.contains('\r'), "{text:?}");
        assert!(text.starts_with("Work IQ: the server answered 403 Forbidden: no access."));
        assert!(text.contains("Fix (admin): "), "{text}");
        assert!(text.contains("request-id req-"), "{text}");
        assert!(text.contains("x-ms-correlation-id corr-"), "{text}");
        assert!(text.contains("client-request-id "), "{text}");
        let ids = &run.error().ids;
        assert!(ids.request_id.is_some() && ids.correlation_id.is_some());
    }
}
