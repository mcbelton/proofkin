//! The committed changes an owner or delegate can review before answering a sign-off.

use serde::Serialize;

use crate::evidence::{GitCommit, sha256_hex};
use crate::github::{FileChange, MAX_DIFF_BYTES};
use crate::plan::StepState;

const NOT_SIGNED: &str = "the patch isn't the one its peer signed";
const TOO_LARGE: &str = "too large to send: see the branch";

#[derive(Serialize)]
pub(crate) struct Changes {
    pub(crate) steps: Vec<StepChanges>,
}

#[derive(Serialize)]
pub(crate) struct StepChanges {
    step: String,
    peer: String,
    files: Vec<FileChange>,
    verified: bool,
    pub(crate) patch: Option<String>,
    pub(crate) reason: Option<&'static str>,
}

struct CommittedWork<'a> {
    peer: &'a str,
    git: &'a GitCommit,
    patch: Result<&'a str, &'static str>,
}

/// A patch that matches the step's signed evidence, without the card's display limit.
/// No committed work is distinct from a commit whose patch is missing or unverified.
pub(crate) fn signed_patch(state: &StepState) -> Option<Result<&str, &'static str>> {
    committed_work(state).map(|work| work.patch)
}

fn committed_work(state: &StepState) -> Option<CommittedWork<'_>> {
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
    git.commit.as_ref()?;
    // A resumed plan reads its results from disk: check the signature as well as the
    // patch's hash. The runner's verification also binds the signer to the assigned peer.
    let hash = git
        .patch_sha256
        .as_deref()
        .filter(|_| *verified && evidence.verify_self(output).is_ok());
    let signed = patch
        .as_deref()
        .filter(|p| hash.is_some_and(|h| sha256_hex(p.as_bytes()) == h));
    // The worker sets the hash even when its size limit prevents sending the patch.
    let patch = signed.ok_or(if hash.is_some() && patch.is_none() {
        TOO_LARGE
    } else {
        NOT_SIGNED
    });
    Some(CommittedWork { peer, git, patch })
}

pub(crate) fn step_changes(id: &str, state: &StepState) -> Option<StepChanges> {
    let CommittedWork { peer, git, patch } = committed_work(state)?;
    let (shown, reason) = match patch {
        Ok(patch) if patch.len() <= MAX_DIFF_BYTES => (Some(patch.to_owned()), None),
        Ok(_) => (None, Some(TOO_LARGE)),
        Err(reason) => (None, Some(reason)),
    };
    let counts = patch
        .ok()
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
        peer: peer.to_owned(),
        files,
        verified: patch.is_ok(),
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
