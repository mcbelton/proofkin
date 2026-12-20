//! The `.proofkin/` change of a ready pull request whose merge the boss leaves to its owner
//! (#3040): what its card shows for Merge as owner, and the hash the owner's approval holds.

use crate::protocol::OwnerMerge;
use crate::pulls::ChangedFile;

/// The most of the change a card shows, in bytes; the hash covers all of it.
const DIFF_LIMIT: usize = 12_000;

/// Whether `path`, a file a pull request changes as its repository's host names it, is the
/// repository's `.proofkin/` or in it, where Proofkin reads its skills, plan conventions and
/// settings, in any case.
pub(super) fn in_proofkin(path: &str) -> bool {
    path.split('/')
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(".proofkin"))
}

/// What the ready head `head` changes in `.proofkin/`, of the files `changed` its host lists:
/// none when it changes nothing there. A file moved into or out of `.proofkin/` counts. The
/// hash covers each file's path, old path, status and patch, so the same change at another head
/// or on a later base keeps it. When the host gives no patch for such a file, the hash covers
/// `head` too, so that any new head asks its owner again.
pub(super) fn protected_change(head: &str, changed: &[ChangedFile]) -> Option<OwnerMerge> {
    let mut protected: Vec<&ChangedFile> = changed
        .iter()
        .filter(|file| {
            in_proofkin(&file.filename)
                || file.previous_filename.as_deref().is_some_and(in_proofkin)
        })
        .collect();
    if protected.is_empty() {
        return None;
    }
    protected.sort_by(|a, b| {
        (&a.filename, &a.previous_filename).cmp(&(&b.filename, &b.previous_filename))
    });
    let mut files: Vec<String> = protected
        .iter()
        .flat_map(|file| std::iter::once(&file.filename).chain(&file.previous_filename))
        .filter(|path| in_proofkin(path))
        .cloned()
        .collect();
    files.sort();
    files.dedup();
    // Without a patch, the boss can't tell that file's change from another.
    let unseen = protected.iter().any(|file| file.patch.is_none());
    let hashed = serde_json::json!({
        "files": protected
            .iter()
            .map(|file| serde_json::json!([
                file.filename,
                file.previous_filename,
                file.status,
                file.patch,
            ]))
            .collect::<Vec<_>>(),
        "head": unseen.then_some(head),
    });
    let diff_hash = crate::evidence::sha256_hex(hashed.to_string().as_bytes());
    Some(OwnerMerge {
        head: head.to_owned(),
        files,
        diff: diff_text(&protected),
        diff_hash,
        approved: false,
        by: None,
    })
}

/// The change in `protected` as a card shows it: each file's name and how it changed, then its
/// patch, cut at [`DIFF_LIMIT`].
fn diff_text(protected: &[&ChangedFile]) -> String {
    let mut text = String::new();
    for file in protected {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&file.filename);
        match (&file.previous_filename, file.status.as_deref()) {
            (Some(previous), _) => text.push_str(&format!(" (renamed from {previous})")),
            (None, Some(status)) => text.push_str(&format!(" ({status})")),
            (None, None) => {}
        }
        text.push('\n');
        match &file.patch {
            Some(patch) => {
                text.push_str(patch);
                if !patch.ends_with('\n') {
                    text.push('\n');
                }
            }
            None => text.push_str("(no patch shown: see the pull request on its host)\n"),
        }
    }
    if text.len() <= DIFF_LIMIT {
        return text;
    }
    let mut cut = DIFF_LIMIT;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let left = text.len() - cut;
    text.truncate(cut);
    text.push_str(&format!(
        "\n… cut here: {left} more bytes; see the whole change on the pull request\n"
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, patch: Option<&str>) -> ChangedFile {
        ChangedFile {
            filename: name.to_owned(),
            status: Some("modified".to_owned()),
            patch: patch.map(str::to_owned),
            ..ChangedFile::default()
        }
    }

    /// The hash of a `.proofkin/` change stays the same for another head with the same change
    /// in `.proofkin/` and other files changed besides, changes with that change, and covers
    /// the head when the host shows nothing of what changed there.
    #[test]
    fn a_proofkin_change_hashes_what_changed_there_alone() {
        let conventions = file(".proofkin/plan-conventions.md", Some("@@ -1 +1 @@\n-a\n+b"));
        let readme = file("README.md", Some("@@ -1 +1 @@\n-x\n+y"));
        let first = protected_change("h1", &[readme.clone(), conventions.clone()]).unwrap();
        assert_eq!(first.files, [".proofkin/plan-conventions.md"]);
        assert!(first.diff.contains("+b"), "{}", first.diff);
        assert!(!first.diff.contains("README"), "{}", first.diff);
        let later = protected_change("h2", std::slice::from_ref(&conventions)).unwrap();
        assert_eq!(later.diff_hash, first.diff_hash);
        let other = file(".proofkin/plan-conventions.md", Some("@@ -1 +1 @@\n-a\n+c"));
        assert_ne!(
            protected_change("h1", &[other]).unwrap().diff_hash,
            first.diff_hash
        );
        assert!(protected_change("h1", &[readme]).is_none());
        let unseen = file(".PROOFKIN/skills/x.md", None);
        assert_ne!(
            protected_change("h1", std::slice::from_ref(&unseen))
                .unwrap()
                .diff_hash,
            protected_change("h2", &[unseen]).unwrap().diff_hash
        );
        let moved = ChangedFile {
            filename: "docs/plan-conventions.md".to_owned(),
            previous_filename: Some(".proofkin/plan-conventions.md".to_owned()),
            ..ChangedFile::default()
        };
        let moved = protected_change("h1", &[moved]).unwrap();
        assert_eq!(moved.files, [".proofkin/plan-conventions.md"]);
        let long = file(".proofkin/big.md", Some(&"+é".repeat(DIFF_LIMIT)));
        let cut = protected_change("h1", &[long]).unwrap();
        assert!(cut.diff.len() < DIFF_LIMIT + 200);
        assert!(cut.diff.contains("cut here"), "{} bytes", cut.diff.len());
    }
}
