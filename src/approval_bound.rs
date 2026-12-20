//! What an owner's approval is bound to (#2623, docs/ux-guidelines.md 8.5): the digest its card
//! showed. A sign-off or a merge is bound to the head SHA its card showed; a send to the exact
//! text, destination and audience. A card's data says what it is bound to (`bound`), the page
//! sends back the digest it showed, and the server refuses an approval whose digest is missing
//! or no longer the one of what it would approve now. The refusal carries [`REASON`], so the
//! page can say [`CHANGED_SINCE`] rather than a failure.

use serde_json::{Value, json};

/// What the page says of an approval refused as changed since its card showed it.
pub const CHANGED_SINCE: &str = "Changed since you looked — review again";

/// The `reason` of such a refusal in the API's error answer.
pub const REASON: &str = "changed";

/// The binding of a sign-off or a merge: the head SHA its card showed, and the digest the page
/// sends back to approve it.
pub fn head(head: &str, digest: &str) -> Value {
    json!({ "kind": "head", "head": head, "digest": digest })
}

/// The binding of a send: the exact text, where it goes (`destination`) and who gets it
/// (`audience`) its card showed, and the digest of them all the page sends back.
pub fn send(text: &str, destination: &str, audience: &[String], digest: &str) -> Value {
    json!({
        "kind": "send",
        "text": text,
        "destination": destination,
        "audience": audience,
        "digest": digest,
    })
}

/// Why an approval isn't of what it would approve now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stale {
    /// It names no digest.
    Missing,
    /// Its digest isn't the one of what it would approve now.
    Changed,
}

/// Whether `shown`, the digest the page sent back, is `current`'s, the digest of what the
/// approval would approve now. Hex digests and SHAs compare without case.
pub fn check(current: &str, shown: Option<&str>) -> Result<(), Stale> {
    match shown.map(str::trim).filter(|shown| !shown.is_empty()) {
        None => Err(Stale::Missing),
        Some(shown) if shown.eq_ignore_ascii_case(current.trim()) => Ok(()),
        Some(_) => Err(Stale::Changed),
    }
}

/// The API's error answer of an approval refused as stale: `error`, with [`REASON`].
pub fn refusal(error: &str) -> Value {
    json!({ "error": error, "reason": REASON })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_digest_the_card_showed_approves() {
        let head = "c".repeat(40);
        assert_eq!(check(&head, Some(&head)), Ok(()));
        assert_eq!(check(&head, Some(&head.to_uppercase())), Ok(()));
        let moved = "d".repeat(40);
        assert_eq!(check(&moved, Some(&head)), Err(Stale::Changed));
        assert_eq!(check(&head, None), Err(Stale::Missing));
        assert_eq!(check(&head, Some("  ")), Err(Stale::Missing));
        assert_eq!(refusal("moved")["reason"], REASON);
    }
}
