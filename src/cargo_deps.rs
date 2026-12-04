//! The parts of Cargo's manifests and lockfile used to report dependency changes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use regex::Regex;

use crate::profile::INHERITED_CREDENTIAL_VARS;

pub(crate) const LOCK: &str = "Cargo.lock";
pub(crate) const MISSING_UPDATE: &str = "Cargo.lock wasn't updated: add `deps` to `verify=`";

/// A digest of the Cargo manifests in `dir`: of the path and contents of each `Cargo.toml`
/// that git tracks there or would (an untracked one that isn't ignored), so it changes when
/// one is changed, added or removed. A manifest that isn't a file counts by what it is.
pub(crate) async fn manifests_digest(dir: &Path) -> Result<String> {
    let mut git = tokio::process::Command::new("git");
    git.arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ":(glob)**/Cargo.toml",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for var in INHERITED_CREDENTIAL_VARS {
        git.env_remove(var);
    }
    let out = git
        .output()
        .await
        .context("running git (is it installed and on PATH?)")?;
    if !out.status.success() {
        bail!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let listed = String::from_utf8_lossy(&out.stdout);
    let paths: BTreeSet<&str> = listed.split('\0').filter(|p| !p.is_empty()).collect();
    let mut manifests = String::new();
    for path in paths {
        let path_in = dir.join(path);
        let contents = match tokio::fs::metadata(&path_in).await {
            // Only a file is read: never a pipe or a device a link leads to.
            Ok(found) if found.is_file() => match tokio::fs::read(&path_in).await {
                Ok(bytes) => crate::evidence::sha256_hex(&bytes),
                Err(error) => format!("can't be read: {:?}", error.kind()),
            },
            Ok(_) => "not a file".to_owned(),
            Err(error) => format!("can't be read: {:?}", error.kind()),
        };
        manifests += &format!("{path}\0{contents}\n");
    }
    Ok(crate::evidence::sha256_hex(manifests.as_bytes()))
}

/// Cargo writes names and versions as plain quoted strings in each package table.
fn packages(lock: &str) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut packages = BTreeMap::<_, BTreeSet<_>>::new();
    let (mut package, mut name) = (false, None);
    for line in lock.lines().map(str::trim) {
        if line.starts_with('[') {
            package = line == "[[package]]";
            name = None;
        } else if package && let Some((key, value)) = line.split_once('=') {
            let value = value
                .trim()
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'));
            match key.trim() {
                "name" => name = value,
                "version" => {
                    if let (Some(name), Some(version)) = (name, value) {
                        packages.entry(name).or_default().insert(version);
                    }
                }
                _ => {}
            }
        }
    }
    packages
}

pub(crate) fn lock_changes(before: &str, after: &str) -> String {
    let (before, after) = (packages(before), packages(after));
    let names: BTreeSet<_> = before.keys().chain(after.keys()).copied().collect();
    let empty = BTreeSet::new();
    let mut changes = Vec::new();
    for name in names {
        let old = before.get(name).unwrap_or(&empty);
        let new = after.get(name).unwrap_or(&empty);
        let removed = old.difference(new).copied().collect::<Vec<_>>().join(", ");
        let added = new.difference(old).copied().collect::<Vec<_>>().join(", ");
        match (removed.is_empty(), added.is_empty()) {
            (true, true) => {}
            (true, false) => changes.push(format!("added {name} {added}")),
            (false, true) => changes.push(format!("removed {name} {removed}")),
            (false, false) => changes.push(format!("changed {name} from {removed} to {added}")),
        }
    }
    if changes.is_empty() {
        "Cargo.lock: no package versions changed".to_owned()
    } else {
        format!("Cargo.lock: {}", changes.join("; "))
    }
}

/// Compare dependency assignments, including dotted keys and multiline values. This scans
/// key paths and value tokens, not the whole TOML data model: Cargo validates the manifest.
pub(crate) fn dependencies_changed(before: &str, after: &str) -> bool {
    dependency_entries(before) != dependency_entries(after)
}

fn dependency_entries(manifest: &str) -> BTreeMap<Vec<&str>, Vec<&str>> {
    // Strings are single tokens so brackets, dots, and comments inside them aren't syntax.
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?s)"""(?:\\.|[^\\])*?"{3,5}|'''.*?'{3,5}"#,
            r#"|"(?:\\.|[^"\\])*"|'[^']*'|#[^\r\n]*|[A-Za-z0-9_-]+|[^\x20\t\r]"#,
        ))
        .expect("manifest token pattern")
    });
    let mut entries = BTreeMap::new();
    let mut table = Vec::new();
    let mut line = Vec::new();
    let mut depth = 0usize;
    for token in TOKENS.find_iter(manifest).map(|t| t.as_str()).chain(["\n"]) {
        match token {
            "\n" if depth == 0 => {
                if line.first() == Some(&"[") && line.last() == Some(&"]") {
                    table = keys(&line[1..line.len() - 1]).collect();
                } else if let Some(eq) = line.iter().position(|&t| t == "=") {
                    let key: Vec<_> = table.iter().copied().chain(keys(&line[..eq])).collect();
                    if is_dependency(&key) {
                        entries.insert(key, line[eq + 1..].to_vec());
                    }
                }
                line.clear();
            }
            "\n" => {}
            "[" | "{" => {
                depth += 1;
                line.push(token);
            }
            "]" | "}" => {
                depth = depth.saturating_sub(1);
                line.push(token);
            }
            _ if !token.starts_with('#') => line.push(token),
            _ => {}
        }
    }
    entries
}

fn keys<'a>(tokens: &[&'a str]) -> impl Iterator<Item = &'a str> {
    tokens
        .iter()
        .copied()
        .filter(|t| !matches!(*t, "." | "[" | "]"))
        .map(|t| {
            t.strip_prefix('"')
                .and_then(|t| t.strip_suffix('"'))
                .or_else(|| t.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')))
                .unwrap_or(t)
        })
}

fn is_dependency(key: &[&str]) -> bool {
    let section = |name| {
        matches!(
            name,
            "dependencies"
                | "dev-dependencies"
                | "build-dependencies"
                | "dev_dependencies"
                | "build_dependencies"
        )
    };
    match key {
        ["workspace", "dependencies", ..] | ["patch" | "replace", ..] => true,
        ["target", _, name, ..] | [name, ..] => section(*name),
        [] => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_changes_name_added_removed_and_replaced_versions() {
        let lock = |entries: &[(&str, &str)]| -> String {
            entries
                .iter()
                .map(|(name, version)| {
                    format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n")
                })
                .collect()
        };
        let before = lock(&[("gone", "0.1.0"), ("same", "1.0.0"), ("updated", "1.0.0")]);
        let after = lock(&[("new", "0.2.0"), ("same", "1.0.0"), ("updated", "2.0.0")]);
        assert_eq!(
            lock_changes(&before, &after),
            "Cargo.lock: removed gone 0.1.0; added new 0.2.0; changed updated from 1.0.0 to 2.0.0"
        );
        assert_eq!(
            lock_changes(&after, &after),
            "Cargo.lock: no package versions changed"
        );
    }

    #[test]
    fn manifest_dependency_changes_include_dotted_and_multiline_entries_not_metadata() {
        let before = r#"
[package]
description = "old"
[workspace]
dependencies.shared = "1"
[target.'cfg(unix)'.dev-dependencies]
tool = { version = "2", features = [
    "first",
] }
[build-dependencies.builder]
version = "3"
"#;
        for (old, new) in [
            ("\"1\"", "\"2\""),
            ("\"first\"", "\"second\""),
            ("\"3\"", "\"4\""),
        ] {
            assert!(dependencies_changed(before, &before.replace(old, new)));
        }
        let after = before
            .replace(
                "description = \"old\"",
                "description = '''new\n[dependencies]\nfake = 1\n'''",
            )
            .replace("version = \"3\"", "version=\"3\" # still version 3");
        assert!(!dependencies_changed(before, &after));
    }
}
