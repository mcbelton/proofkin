//! What a tool reported: a tool result that says the call failed, and what the tool said,
//! for an error message.

use super::*;

/// A tool result that says the call failed (`isError`, or `stoppedReason: "error"` in the
/// payload) is an error. For a change with a status, keep that status and reason; otherwise
/// classify the error from its text and payload fields and keep what the tool said (`tool_text`).
pub(super) fn check_tool_result(tool: &str, result: &Value, ids: &RequestIds) -> Result<()> {
    let structured = result.get("structuredContent");
    let payload = Payload::of(structured);
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !is_error && !payload.stopped_with_error {
        return Ok(());
    }
    let content = result
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if is_error && changes::TOOLS.contains(&tool) {
        // The Work IQ CLI reports the Graph status and reason in structuredContent, without text.
        let text_answers = text_parts(content)
            .filter_map(|text| serde_json::from_str::<Value>(text).ok())
            .map(Cow::Owned);
        for answer in structured
            .into_iter()
            .map(Cow::Borrowed)
            .chain(text_answers)
        {
            let status =
                number(answer.get("statusCode")).and_then(|status| u16::try_from(status).ok());
            if let Some(status @ 400..) = status {
                return Err(WorkIqError::entity(tool, status, &answer, ids.clone()).into());
            }
        }
    }
    let source = content_text(content);
    let text = redacted_line(&source);
    let detail = first_reported_sentence(&text);
    let mut message = format!("the {tool} tool reported an error");
    if !detail.is_empty() {
        message.push_str(&format!(": {detail}"));
    }
    if let Some(code) = &payload.error_code {
        message.push_str(&format!(" (error code {})", redacted_line(code)));
    }
    if let Some(action) = &payload.recovery_action {
        message.push_str(&format!(" (recovery action: {})", redacted_line(action)));
    }
    // Classified by all the tool said, before it is redacted and cut.
    let class = classify(without_eula_footer(&one_line(&source)), &payload);
    let mut failure =
        WorkIqError::with_source(WorkIqErrorKind::Tool, class, message, &source, ids.clone());
    failure.tool_text = Some(error_snippet(&text));
    Err(failure.into())
}

/// What a tool said in the text of its `content` when it reported a failure, for an error
/// message: on one line, without control characters, its secrets redacted, at most
/// [`ERROR_BODY_CHARS`] characters.
pub(crate) fn reported_text(content: &[Value]) -> String {
    error_snippet(&redacted_line(&content_text(content)))
}

pub(super) fn redacted_line(text: &str) -> String {
    let (text, _) = crate::redact::redact(text);
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    one_line(&text)
}

pub(super) fn first_reported_sentence(text: &str) -> String {
    let text = without_eula_footer(text);
    let end = [". ", "! ", "? "]
        .into_iter()
        .filter_map(|boundary| text.find(boundary))
        .min()
        .map_or(text.len(), |index| index + 1);
    error_snippet(text.split_at(end).0)
}

pub(super) fn error_snippet(text: &str) -> String {
    let text: String = text.chars().take(ERROR_BODY_CHARS).collect();
    text.trim_end().to_owned()
}

/// The text parts of a tool's `content`, joined with spaces.
fn content_text(content: &[Value]) -> String {
    text_parts(content).collect::<Vec<_>>().join(" ")
}

pub(super) fn text_parts(content: &[Value]) -> impl Iterator<Item = &str> {
    content.iter().filter_map(|item| item.get("text")?.as_str())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Canned, run};
    use super::*;

    #[test]
    fn a_change_tool_error_prefers_its_structured_status_and_reason_over_text() {
        let text = json!({
            "statusCode": 503,
            "error": { "error": { "code": "TextError", "message": "Text reason." } },
        });
        let result = json!({
            "content": [{ "type": "text", "text": text.to_string() }],
            "structuredContent": {
                "statusCode": 412,
                "error": { "error": { "code": "StructuredError", "message": "Structured reason." } },
            },
            "isError": true,
        });
        let error = check_tool_result("update_entity", &result, &RequestIds::default())
            .unwrap_err()
            .downcast::<WorkIqError>()
            .unwrap();
        assert_eq!(error.kind, WorkIqErrorKind::ToolStatus(412));
        assert_eq!(
            error.message,
            "the update_entity tool answered 412 (StructuredError): Structured reason."
        );
    }

    #[tokio::test]
    async fn a_tool_that_reports_an_error_is_a_tool_error_sent_once() {
        let run = run(
            "retrieve",
            vec![Canned::failed("The search\nbroke"), Canned::ok()],
        )
        .await;

        assert_eq!(run.sent(), 1);
        let error = run.error();
        assert_eq!(error.class, Class::Tool);
        assert_eq!(error.kind, WorkIqErrorKind::Tool);
        assert!(
            error.message.contains("The search broke"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_tool_error_sentence_is_redacted_before_it_is_cut_to_300_characters() {
        let token = format!("ghp_{}", "z".repeat(36));
        let long = char::from(0xe9u8).to_string().repeat(310);
        for (recovery, prefix) in [
            ("Try again.", "the retrieve tool reported an error: "),
            (
                "Run `workiq accept-eula`.",
                "the Work IQ CLI says its EULA is not accepted: ",
            ),
        ] {
            let said = format!("Token {token} was refused {long}. {recovery}");
            let run = run("retrieve", vec![Canned::failed(&said)]).await;
            let message = &run.error().message;
            let detail = message.strip_prefix(prefix).unwrap();
            assert!(detail.starts_with("Token [REDACTED:github-token] was refused "));
            assert_eq!(detail.chars().count(), 300);
            assert!(!message.contains(&token));
        }
    }

    #[tokio::test]
    async fn stopped_reason_error_with_a_policy_code_is_a_denial_sent_once() {
        let blocked = json!({ "content": [], "isError": false, "structuredContent": {
            "application/vnd.ms-workiq.retrieval": { "stoppedReason": "error",
                "errorCode": "PolicyBlocked",
                "recoveryAction": "Ask your tenant admin to allow this action" } } });
        let run = run("retrieve", vec![Canned::result(blocked), Canned::ok()]).await;

        assert_eq!(run.sent(), 1);
        let error = run.error();
        assert_eq!(error.class, Class::DeniedByPolicy);
        assert_eq!(error.fix.who, Who::Admin);
        assert!(error.message.contains("PolicyBlocked"), "{}", error.message);
        assert!(
            error.message.contains("Ask your tenant admin"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn a_stopped_reason_that_is_not_error_is_not_a_failure() {
        let fine = json!({ "content": [], "isError": false,
            "structuredContent": { "stoppedReason": "completed" } });
        let run = run("retrieve", vec![Canned::result(fine)]).await;

        assert!(run.outcome.is_ok());
    }
}
