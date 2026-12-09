//! The owner's decisions on the Knowledge page (see [`crate::knowledge::decisions`]): each line
//! with its id, and the owner's own edit or delete of one, each audited without the decision's
//! words. Otherwise a line changes only by a Develop lead's proposal the owner approved (see
//! `develop/remember.rs`): nothing else writes the topic, so the page's Delete of a whole topic
//! refuses it.

use std::time::SystemTime;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::audit::{AuditEntry, AuditLog};
use crate::knowledge::decisions::{self, Decision};
use crate::llm::{Access, LlmTask, Provider};

/// Where a decision the owner wrote on the Knowledge page was said.
const SAID: &str = "on the Knowledge page";

/// The decisions in the topic's text `text`, as the page lists them: each with its id, its
/// words, its date and where it was said.
pub(super) fn listed(text: &str) -> Value {
    json!(
        decisions::decisions(text)
            .iter()
            .map(|decision| {
                json!({
                    "id": decision.id(),
                    "text": decision.text,
                    "date": decision.date,
                    "said": decision.said,
                })
            })
            .collect::<Vec<_>>()
    )
}

/// The decisions as they are now, after a change.
fn decisions_now(s: &Shared) -> Value {
    let text = s
        .info
        .profile
        .knowledge()
        .read_if_exists(decisions::TOPIC)
        .ok()
        .flatten()
        .unwrap_or_default();
    s.send(json!({ "type": "ops" }));
    json!({ "decisions": listed(&text) })
}

fn gone() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "That decision is no longer in owner-decisions." })),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DecisionEdit {
    text: String,
}

/// `PUT /api/kb/owner-decisions/{id}`: the owner's own wording of decision `id`, in its place,
/// said now on the Knowledge page (secrets redacted); answers the decisions as they are now,
/// and its new id (`changed`). Audited.
pub(super) async fn edit_decision(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<DecisionEdit>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let text = decisions::checked(&body.text).map_err(bad_request)?;
    let new = Decision::new(&text, SAID, crate::runs::unix_now());
    let kb = s.info.profile.knowledge();
    let old = decisions::change(&kb, |decision| decision.id() == id, Some(&new))
        .map_err(internal)?
        .ok_or_else(gone)?;
    audit(&s, &format!("{}\n{}", old.line(), new.line()), "changed");
    let mut answer = decisions_now(&s);
    answer["changed"] = json!(new.id());
    Ok(Json(answer))
}

/// `DELETE /api/kb/owner-decisions/{id}`: deletes decision `id`, as the owner asked on the
/// Knowledge page; answers the decisions as they are now. Audited.
pub(super) async fn delete_decision(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let kb = s.info.profile.knowledge();
    let old = decisions::change(&kb, |decision| decision.id() == id, None)
        .map_err(internal)?
        .ok_or_else(gone)?;
    audit(&s, &old.line(), "deleted");
    let mut answer = decisions_now(&s);
    answer["removed"] = json!(id);
    Ok(Json(answer))
}

/// Records the owner's edit or delete (`did`) of one of their decisions on the Knowledge page
/// in the audit, naming its lines (`lines`) by their size and hash, never their words.
fn audit(s: &Shared, lines: &str, did: &str) {
    let owner = factory::owner(s);
    let profile = s.profile_now();
    let provider = crate::plan_draft::provider_for(&profile, None).unwrap_or(Provider::Copilot);
    let mut task = LlmTask::new(provider, lines);
    task.share = Some(decisions::TOPIC.to_owned());
    let mut entry = AuditEntry::from_result(
        &owner,
        &s.agent.id(),
        0,
        &task,
        Some(Access::Full),
        Ok(()),
        SystemTime::now(),
    );
    entry.origin = Some(format!(
        "Knowledge: {owner} {did} one of their decisions ({}) on the Knowledge page",
        decisions::TOPIC
    ));
    AuditLog::new(s.info.profile.audit_path()).record(&entry);
}
