//! The committed changes an owner can review before answering a plan sign-off.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Serialize;
use serde_json::json;

use super::{ApiError, AppState};
use crate::evidence::sha256_hex;
use crate::github::{FileChange, MAX_DIFF_BYTES};
use crate::plan::StepState;

const NOT_SIGNED: &str = "the patch isn't the one its peer signed";
const TOO_LARGE: &str = "too large to send: see the branch";

#[derive(Serialize)]
pub(super) struct Changes {
    steps: Vec<StepChanges>,
}

#[derive(Serialize)]
struct StepChanges {
    step: String,
    peer: String,
    files: Vec<FileChange>,
    verified: bool,
    patch: Option<String>,
    reason: Option<&'static str>,
}

pub(super) async fn changes(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Json<Changes>, ApiError> {
    let steps = s.agent.approval_steps(id).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no open plan sign-off {id} of your own") })),
        )
    })?;
    Ok(Json(Changes {
        steps: steps
            .iter()
            .filter_map(|(id, state)| step_changes(id, state))
            .collect(),
    }))
}

fn step_changes(id: &str, state: &StepState) -> Option<StepChanges> {
    let StepState::Done {
        peer,
        output,
        evidence: Some(evidence),
        verified,
        patch,
        ..
    } = state
    else {
        return None;
    };
    let git = evidence.git.as_ref()?;
    // A resumed plan reads its results from disk: check the signature as well as the
    // patch's hash. The runner's verification also binds the signer to the assigned peer.
    let hash = git
        .patch_sha256
        .as_deref()
        .filter(|_| *verified && evidence.verify_self(output).is_ok());
    let signed = patch
        .as_deref()
        .filter(|p| hash.is_some_and(|h| sha256_hex(p.as_bytes()) == h));
    let (shown, reason) = match signed {
        Some(patch) if patch.len() <= MAX_DIFF_BYTES => (Some(patch.to_owned()), None),
        Some(_) => (None, Some(TOO_LARGE)),
        // The worker sets the hash even when its size limit prevents sending the patch.
        None if hash.is_some() && patch.is_none() => (None, Some(TOO_LARGE)),
        None => (None, Some(NOT_SIGNED)),
    };
    let counts = signed
        .map(patch_counts)
        .filter(|c| c.len() == git.files.len());
    let files = git
        .files
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let lines = counts.as_ref().and_then(|c| c[i]);
            FileChange {
                path: path.clone(),
                added: lines.map(|(a, _)| a),
                removed: lines.map(|(_, r)| r),
            }
        })
        .collect();
    Some(StepChanges {
        step: id.to_owned(),
        peer: peer.clone(),
        files,
        verified: signed.is_some(),
        patch: shown,
        reason,
    })
}

/// The runtime takes `--name-only` and `--binary` from the same commit range, in the
/// same file order. Use the signed names, and count only lines in unified diff hunks.
fn patch_counts(patch: &str) -> Vec<Option<(u64, u64)>> {
    let mut files = Vec::new();
    let mut in_hunk = false;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            files.push(Some((0, 0)));
            in_hunk = false;
        } else if let Some(counts) = files.last_mut() {
            if line.starts_with("@@ ") {
                in_hunk = true;
            } else if in_hunk && let Some((added, removed)) = counts {
                *added += u64::from(line.starts_with('+'));
                *removed += u64::from(line.starts_with('-'));
            } else if line == "GIT binary patch" || line.starts_with("Binary files ") {
                *counts = None;
            }
        }
    }
    files
}
