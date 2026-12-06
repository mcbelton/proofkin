//! Conflicts in a repository's claims file that a pull request's conflict update resolves
//! without a model. When the pull request and its base branch both only added claims at the
//! end of `evidence/claims.json`, the merge keeps the base's file as it is and moves the
//! claims the pull request added to a claims file of their own in `evidence/claims/`,
//! renumbering any whose id is already in use. The claims gate still checks every id.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::worktree::conflicts_named;

/// The claims file parallel changes conflict in when each adds to its end.
pub(crate) const CLAIMS_FILE: &str = "evidence/claims.json";
/// The folder of claims files of their own, one per change (`<issue>-<name>.json`).
pub(crate) const CLAIMS_DIR: &str = "evidence/claims";

/// The claims a conflict update moved out of [`CLAIMS_FILE`] (see [`move_added`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MovedClaims {
    /// The new claims file, relative to the repository.
    pub(crate) path: String,
    /// Its contents.
    pub(crate) text: String,
    /// The moved claims' ids, as the pull request had them.
    pub(crate) ids: Vec<String>,
    /// The ids already in use, each with the id its claim has now.
    pub(crate) renumbered: Vec<(String, String)>,
}

impl MovedClaims {
    /// What the update did, as Markdown for its comment.
    pub(crate) fn summary(&self, base: &str) -> String {
        let count = self.ids.len().max(1);
        let claims = if count == 1 { "claim" } else { "claims" };
        let mut text = format!(
            "Resolved {} without a model: kept {base}'s file and moved the {count} {claims} \
             this pull request added to {}.",
            conflicts_named(&[CLAIMS_FILE.to_owned()]),
            conflicts_named(std::slice::from_ref(&self.path)),
        );
        if !self.renumbered.is_empty() {
            let renamed: Vec<String> = self
                .renumbered
                .iter()
                .map(|(old, new)| {
                    format!(
                        "{} is now {}",
                        conflicts_named(std::slice::from_ref(old)),
                        conflicts_named(std::slice::from_ref(new))
                    )
                })
                .collect();
            text += &format!(" Ids {base} already used: {}.", renamed.join(", "));
        }
        text
    }
}

/// A claims document's `claims` list and the rest of it.
fn parse(text: &str) -> Option<(Map<String, Value>, Vec<Value>)> {
    let Value::Object(mut doc) = serde_json::from_str(text).ok()? else {
        return None;
    };
    let Value::Array(claims) = doc.remove("claims")? else {
        return None;
    };
    Some((doc, claims))
}

fn id_of(claim: &Value) -> Option<&str> {
    claim.get("id")?.as_str()
}

/// The ids of the claims in claims document `text`.
pub(crate) fn ids(text: &str) -> Vec<String> {
    parse(text).map_or_else(Vec::new, |(_, claims)| {
        claims.iter().filter_map(id_of).map(str::to_owned).collect()
    })
}

/// The first id like `id` that `taken` doesn't have: its trailing number counted up (`AC-12`
/// becomes `AC-13`), or `-2`, `-3`… added when it has none.
fn renumber(id: &str, taken: &HashSet<String>) -> String {
    let stem = id.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &id[stem.len()..];
    match digits.parse::<u64>() {
        Ok(number) if digits.len() < 19 => (number + 1..)
            .map(|n| format!("{stem}{n:0width$}", width = digits.len()))
            .find(|candidate| !taken.contains(candidate)),
        _ => (2..)
            .map(|n| format!("{id}-{n}"))
            .find(|candidate| !taken.contains(candidate)),
    }
    .expect("an unbounded range has a free id")
}

/// The claims pull request `head` added to [`CLAIMS_FILE`], moved to a claims file of their
/// own named `<stem>.json` in [`CLAIMS_DIR`], when both it and `base` only added claims to
/// the `ancestor` they share: the rest of each document is the same, and each side keeps
/// every claim of the ancestor unchanged. A moved claim whose id `base` or another claims
/// file (`taken`) already uses gets the next free one. `files` are the claims files already
/// in [`CLAIMS_DIR`]: the new file's name doesn't take one of theirs. `None` when a side did
/// more than add claims, or the pull request added none `base` lacks.
pub(crate) fn move_added(
    ancestor: &str,
    head: &str,
    base: &str,
    stem: &str,
    taken: &HashSet<String>,
    files: &HashSet<String>,
) -> Option<MovedClaims> {
    let (ancestor_rest, ancestor) = parse(ancestor)?;
    let (head_rest, head) = parse(head)?;
    let (base_rest, base) = parse(base)?;
    if head_rest != ancestor_rest || base_rest != ancestor_rest {
        return None;
    }
    if !ancestor
        .iter()
        .all(|claim| head.contains(claim) && base.contains(claim))
    {
        return None;
    }
    let mut added: Vec<Value> = head
        .into_iter()
        .filter(|claim| !ancestor.contains(claim) && !base.contains(claim))
        .collect();
    if added.is_empty() {
        return None;
    }
    let mut taken = taken.clone();
    taken.extend(base.iter().filter_map(id_of).map(str::to_owned));
    let mut ids = Vec::new();
    let mut renumbered = Vec::new();
    for claim in &mut added {
        let Some(id) = id_of(claim).map(str::to_owned) else {
            continue;
        };
        let new = if taken.contains(&id) {
            let new = renumber(&id, &taken);
            claim["id"] = json!(new);
            renumbered.push((id.clone(), new.clone()));
            new
        } else {
            id.clone()
        };
        taken.insert(new);
        ids.push(id);
    }
    let path = (1..)
        .map(|n| match n {
            1 => format!("{CLAIMS_DIR}/{stem}.json"),
            n => format!("{CLAIMS_DIR}/{stem}-{n}.json"),
        })
        .find(|path| !files.contains(path))
        .expect("an unbounded range has a free name");
    let mut text = serde_json::to_string_pretty(&json!({ "claims": added })).ok()?;
    text.push('\n');
    Some(MovedClaims {
        path,
        text,
        ids,
        renumbered,
    })
}

/// The `<issue>-<name>` a claims file of a change's own is named, from its commit `message`:
/// the issue of its first `Refs: owner/repo#N` trailer, else pull request `number`, and up to
/// four words of its subject.
pub(crate) fn file_stem(message: &str, number: u64) -> String {
    let issue = message
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Refs:"))
        .find_map(|r| r.trim().rsplit_once('#')?.1.parse::<u64>().ok())
        .unwrap_or(number);
    let subject = message.lines().next().unwrap_or_default().to_lowercase();
    let mut name = subject
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("-");
    name.truncate(40);
    let name = name.trim_end_matches('-');
    if name.is_empty() {
        format!("{issue}-claims")
    } else {
        format!("{issue}-{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(claims: &[(&str, &str)]) -> String {
        let claims: Vec<Value> = claims
            .iter()
            .map(|(id, claim)| json!({"id": id, "claim": claim, "tests": []}))
            .collect();
        serde_json::to_string_pretty(&json!({ "claims": claims })).unwrap()
    }

    #[test]
    fn a_claims_conflict_where_a_side_changed_a_claim_is_left_to_the_model() {
        let ancestor = doc(&[("AC-1", "first")]);
        let head = doc(&[("AC-1", "first, extended"), ("AC-2", "pull request")]);
        let base = doc(&[("AC-1", "first"), ("AC-2", "main")]);
        let none = HashSet::new();
        assert_eq!(
            move_added(&ancestor, &head, &base, "7-x", &none, &none),
            None
        );

        let head = doc(&[("AC-1", "first"), ("AC-2", "pull request")]);
        let moved = move_added(&ancestor, &head, &base, "7-x", &none, &none).unwrap();
        assert_eq!(moved.renumbered, [("AC-2".to_owned(), "AC-3".to_owned())]);
        let files = HashSet::from([moved.path.clone()]);
        let taken = HashSet::from(["AC-3".to_owned()]);
        let again = move_added(&ancestor, &head, &base, "7-x", &taken, &files).unwrap();
        assert_eq!(again.path, "evidence/claims/7-x-2.json");
        assert_eq!(again.renumbered, [("AC-2".to_owned(), "AC-4".to_owned())]);
        assert_eq!(
            file_stem("Doctor: check Rust's toolchain\n\nRefs: acme/app#989\n", 7),
            "989-doctor-check-rust-s"
        );
    }
}
