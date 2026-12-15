//! What a delivery `gh webhook forward` prints becomes: a [`GithubEvent`], which holds only what
//! routes it. The payload itself is read here and let go.

use serde_json::Value;

use super::{GithubEvent, key};

/// The event a payload is, by the keys it has, for a delivery without its headers: the first
/// whose keys it has, so a review's payload, which has its pull request too, is a review.
const INFERRED: &[(&[&str], &str)] = &[
    (&["check_run"], "check_run"),
    (&["workflow_run"], "workflow_run"),
    (&["check_suite"], "check_suite"),
    (&["merge_group"], "merge_group"),
    (&["review", "pull_request"], "pull_request_review"),
    (&["thread", "pull_request"], "pull_request_review_thread"),
    (&["comment", "pull_request"], "pull_request_review_comment"),
    (&["comment", "issue"], "issue_comment"),
    (&["pull_request"], "pull_request"),
    (&["repository_ruleset"], "repository_ruleset"),
    (&["rule"], "branch_protection_rule"),
    (&["issue"], "issues"),
    (&["ref", "before"], "push"),
];

/// The objects whose `pull_requests` name the pull requests a run or a suite is about.
const RUNS: &[&str] = &[
    "/check_suite",
    "/check_run",
    "/check_run/check_suite",
    "/workflow_run",
];

impl GithubEvent {
    /// The event of repository `repo` that `value` is, as `gh webhook forward` printed it: the
    /// payload alone, or wrapped with its headers (`{"header": …, "body": …}`, the body as text
    /// or JSON); none for what isn't an event.
    pub fn of(repo: &str, value: &Value) -> Option<Self> {
        let parsed: Value;
        let payload = match value.get("body").or_else(|| value.get("Body")) {
            Some(Value::String(text)) => {
                parsed = serde_json::from_str(text).ok()?;
                &parsed
            }
            Some(body @ Value::Object(_)) => body,
            _ => value,
        };
        if !payload.is_object() {
            return None;
        }
        let event = header(value).or_else(|| {
            INFERRED
                .iter()
                .find(|(keys, _)| keys.iter().all(|k| payload.get(k).is_some()))
                .map(|(_, name)| (*name).to_owned())
        })?;
        let text = |pointer: &str| {
            payload
                .pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let number = |pointer: &str| payload.pointer(pointer).and_then(Value::as_u64);
        let mut pulls: Vec<u64> = number("/pull_request/number").into_iter().collect();
        for run in RUNS {
            let listed = payload.pointer(&format!("{run}/pull_requests"));
            for pull in listed.and_then(Value::as_array).into_iter().flatten() {
                pulls.extend(pull.get("number").and_then(Value::as_u64));
            }
        }
        let issue = number("/issue/number");
        if payload.pointer("/issue/pull_request").is_some() {
            pulls.extend(issue);
        }
        pulls.sort_unstable();
        pulls.dedup();
        let reference = [
            "/ref",
            "/workflow_run/head_branch",
            "/check_suite/head_branch",
        ]
        .into_iter()
        .chain([
            "/check_run/check_suite/head_branch",
            "/merge_group/head_ref",
        ])
        .find_map(text);
        let head = [
            "/check_suite/head_sha",
            "/check_run/head_sha",
            "/workflow_run/head_sha",
        ]
        .into_iter()
        .chain(["/pull_request/head/sha", "/merge_group/head_sha"])
        .find_map(text);
        let default_branch = text("/repository/default_branch").is_some_and(|branch| {
            reference.as_deref().is_some_and(|reference| {
                reference == branch || reference == format!("refs/heads/{branch}")
            })
        });
        Some(Self {
            repo: key(repo),
            event,
            action: text("/action"),
            pulls,
            issue,
            reference,
            head,
            default_branch,
            label: text("/label/name"),
        })
    }
}

/// The event's name in the headers of a delivery wrapped with them (`X-GitHub-Event`, in any
/// case, as text or a list of it).
fn header(value: &Value) -> Option<String> {
    let headers = ["header", "Header", "headers", "Headers"]
        .into_iter()
        .find_map(|name| value.get(name)?.as_object())?;
    let (_, named) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-github-event"))?;
    let name = match named {
        Value::String(name) => name.as_str(),
        Value::Array(names) => names.first()?.as_str()?,
        _ => return None,
    };
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}
