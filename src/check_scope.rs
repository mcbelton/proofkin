//! The files a check looks at (#2884): a check whose files a step's change doesn't touch can
//! find nothing new in it, so the worker signs it as not affected instead of running it. A
//! docs-only step then spends no minutes on clippy or check changed. A check the step or the
//! plan conventions force (`force=`, `force:`) always runs.
//!
//! Only checks listed here have a scope; every other check runs on every change. A folder's
//! check has one only when it is the usual one of its name: `clippy` that runs only
//! `cargo clippy`, `fmt` that runs only `cargo fmt`.

use std::path::Path;

use anyhow::Result;

use crate::evidence::NotAffected;
use crate::pulls::approvals::path_matches;

/// The files a check looks at, as CODEOWNERS-style patterns, and what they are, in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub paths: &'static [&'static str],
    /// "Rust code", for "changes no Rust code".
    pub what: &'static str,
}

/// What builds a Rust crate: its code, manifests and the settings its tools read.
const RUST_BUILD: &[&str] = &[
    "*.rs",
    "Cargo.toml",
    "Cargo.lock",
    ".cargo",
    "clippy.toml",
    ".clippy.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// What rustfmt reads: Rust code and its settings.
const RUST_FORMAT: &[&str] = &["*.rs", "rustfmt.toml", ".rustfmt.toml"];

/// The scope of check `name`, run by `command` (None for a built-in check); None when it has
/// none, and runs on every change.
pub fn scope(name: &str, command: Option<&str>) -> Option<Scope> {
    let runs_only = |tool: &str| {
        command.is_some_and(|command| {
            let words: Vec<&str> = command.split_whitespace().collect();
            words.get(..2) == Some(&["cargo", tool][..])
                && !command.contains(['&', '|', ';', '>', '<', '`', '$', '\n'])
        })
    };
    match name {
        crate::spec::CHANGED if command.is_none() => Some(Scope {
            paths: RUST_BUILD,
            what: "Rust code",
        }),
        "clippy" if runs_only("clippy") => Some(Scope {
            paths: RUST_BUILD,
            what: "Rust code",
        }),
        "fmt" if runs_only("fmt") => Some(Scope {
            paths: RUST_FORMAT,
            what: "Rust code",
        }),
        _ => None,
    }
}

/// Why check `name`, run by `command`, is not affected by a change of `files` (repository
/// paths): none of them is in its scope. None when it has no scope, or a file is in it.
pub fn not_affected(name: &str, command: Option<&str>, files: &[String]) -> Option<String> {
    let scope = scope(name, command)?;
    let touched = |file: &String| scope.paths.iter().any(|p| path_matches(p, file));
    if files.iter().any(touched) {
        return None;
    }
    let markdown = |file: &String| {
        let file = file.to_ascii_lowercase();
        file.ends_with(".md") || file.ends_with(".markdown")
    };
    Some(if files.is_empty() {
        "no change".to_owned()
    } else if files.iter().all(markdown) {
        "Markdown only".to_owned()
    } else {
        format!("changes no {}", scope.what)
    })
}

/// Splits `checks` (name, folder command; none for a built-in check) into those to run and
/// those a change of `files` doesn't affect, which aren't `forced`.
pub fn split<'a>(
    checks: &[(&'a String, Option<&'a String>)],
    files: &[String],
    forced: &[String],
) -> (Vec<(&'a String, Option<&'a String>)>, Vec<NotAffected>) {
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for &(name, command) in checks {
        let why = (!forced.contains(name))
            .then(|| not_affected(name, command.map(String::as_str), files))
            .flatten();
        match why {
            Some(why) => skipped.push(NotAffected {
                name: name.clone(),
                why,
            }),
            None => run.push((name, command)),
        }
    }
    (run, skipped)
}

/// The files of the repository folder `dir` is in that differ from commit `base`: changed,
/// added or deleted, and new files Git doesn't ignore, as paths from the repository's root.
/// Files outside `dir` count too: a workspace's root manifest changes what its members build.
/// A renamed file counts as both its old path and its new one.
pub async fn changed_files(dir: &Path, base: &str) -> Result<Vec<String>> {
    use crate::changed_tests::git;
    let diff = git(
        dir,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            base,
            "--",
            ":/",
        ],
    )
    .await?;
    let untracked = git(
        dir,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
            ":/",
        ],
    )
    .await?;
    let mut files: Vec<String> = (diff.split('\0').chain(untracked.split('\0')))
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|f| f.to_string()).collect()
    }

    /// Issue #2884: a docs-only change leaves clippy, fmt and check changed not affected, with
    /// a reason; a change to Rust code or a manifest at any depth affects them.
    #[test]
    fn a_docs_only_change_leaves_the_rust_checks_not_affected_and_rust_code_runs_them() {
        let clippy = Some("cargo clippy --all-targets --locked -- -D warnings");
        let fmt = Some("cargo fmt --check");
        let docs = files(&["README.md", "docs/plans.md"]);
        for (name, command) in [("clippy", clippy), ("fmt", fmt), ("changed", None)] {
            assert_eq!(
                not_affected(name, command, &docs).as_deref(),
                Some("Markdown only"),
                "{name}"
            );
            for touched in [
                "src/a/b.rs",
                "build.rs",
                "crates/x/Cargo.toml",
                "Cargo.lock",
            ] {
                let change = files(&["docs/plans.md", touched]);
                let rust = touched.ends_with(".rs");
                assert_eq!(
                    not_affected(name, command, &change).is_none(),
                    rust || name != "fmt",
                    "{name} {touched}"
                );
            }
        }
        let other = files(&["ui/app.css"]);
        assert_eq!(
            not_affected("clippy", clippy, &other).as_deref(),
            Some("changes no Rust code")
        );
        assert_eq!(
            not_affected("changed", None, &[]).as_deref(),
            Some("no change")
        );
        assert!(not_affected("clippy", clippy, &files(&[".cargo/config.toml"])).is_none());
    }

    /// Issue #2884: only the usual check of a name has a scope; a folder's check named
    /// `clippy` that runs something else, a check changed the folder defines itself, and any
    /// other check run on every change.
    #[test]
    fn only_checks_whose_command_is_the_usual_one_have_a_scope() {
        let docs = files(&["docs/plans.md"]);
        for (name, command) in [
            ("clippy", Some("cargo clippy && npm run lint")),
            ("clippy", Some("npm run lint")),
            ("fmt", Some("cargo fmt --check; prettier --check .")),
            ("changed", Some("cargo test")),
            ("test", Some("cargo test --locked")),
            ("claims", Some("python scripts/evidence.py")),
            ("deps", None),
        ] {
            assert_eq!(not_affected(name, command, &docs), None, "{name}");
        }
    }

    /// Issue #2884: a Rust file renamed to Markdown is a change of Rust code: the change lists
    /// the old path as well as the new one, so clippy runs.
    #[tokio::test]
    async fn a_rust_file_renamed_to_markdown_still_affects_the_rust_checks() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "start"]);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        git(&["mv", "src/lib.rs", "docs/lib.md"]);
        let changed = changed_files(dir, "HEAD").await.unwrap();
        assert_eq!(changed, files(&["docs/lib.md", "src/lib.rs"]));
        let clippy = Some("cargo clippy");
        assert_eq!(not_affected("clippy", clippy, &changed), None);
    }

    /// Issue #2884: a forced check runs even when the change doesn't affect it, and the split
    /// keeps the order of the checks it runs.
    #[test]
    fn a_forced_check_runs_on_a_change_that_doesnt_affect_it() {
        let (clippy, changed, test) =
            ("clippy".to_owned(), "changed".to_owned(), "test".to_owned());
        let lint = "cargo clippy --all-targets".to_owned();
        let tests = "cargo test".to_owned();
        let checks = [
            (&test, Some(&tests)),
            (&clippy, Some(&lint)),
            (&changed, None),
        ];
        let docs = files(&["docs/plans.md"]);
        let (run, skipped) = split(&checks, &docs, &[]);
        assert_eq!(run, vec![(&test, Some(&tests))]);
        assert_eq!(
            skipped,
            vec![
                NotAffected {
                    name: clippy.clone(),
                    why: "Markdown only".into()
                },
                NotAffected {
                    name: changed.clone(),
                    why: "Markdown only".into()
                },
            ]
        );
        let (run, skipped) = split(&checks, &docs, std::slice::from_ref(&clippy));
        assert_eq!(run, vec![(&test, Some(&tests)), (&clippy, Some(&lint))]);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].name, changed);
    }
}
