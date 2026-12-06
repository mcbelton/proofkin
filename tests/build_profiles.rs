//! Debug builds and tests link fast and keep readable backtraces: the profiles in Cargo.toml,
//! and the guide to setting up a Windows worker for faster builds.

use std::collections::HashMap;
use std::path::Path;

fn repo_file(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Cargo.toml's `key = value` lines by (section, key), each value as written.
fn manifest_values() -> HashMap<(String, String), String> {
    let mut values = HashMap::new();
    let mut section = String::new();
    for line in repo_file("Cargo.toml").lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
        } else if let Some((key, value)) = line.split_once('=') {
            values.insert(
                (section.clone(), key.trim().to_string()),
                value.trim().to_string(),
            );
        }
    }
    values
}

#[test]
fn dev_and_test_profiles_keep_line_tables_for_proofkin_and_no_debug_info_for_dependencies() {
    let values = manifest_values();
    let debug = |section: String| values.get(&(section, "debug".to_string())).cloned();
    for profile in ["dev", "test"] {
        assert_eq!(
            debug(format!("profile.{profile}")).as_deref(),
            Some("\"line-tables-only\""),
            "[profile.{profile}] debug",
        );
        assert_eq!(
            debug(format!("profile.{profile}.package.\"*\"")).as_deref(),
            Some("false"),
            "[profile.{profile}.package.\"*\"] debug",
        );
    }
}

/// What the line tables are kept for: a backtrace in a test names this file and a line.
#[test]
fn a_backtrace_in_a_test_names_its_file_and_line() {
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let named = trace.lines().any(|line| {
        line.split_once("build_profiles.rs:")
            .is_some_and(|(_, after)| after.starts_with(|c: char| c.is_ascii_digit()))
    });
    assert!(
        named,
        "no build_profiles.rs:<line> in the backtrace:\n{trace}"
    );
}

#[test]
fn the_troubleshooting_guide_sets_up_a_faster_windows_worker_and_says_how_to_measure() {
    let guide = repo_file("docs/troubleshooting.md").replace("\r\n", "\n");
    assert!(
        guide.contains("- [Faster builds on a Windows worker](#faster-builds-on-a-windows-worker)"),
        "the guide's contents list the section",
    );
    let start = guide
        .find("\n## Faster builds on a Windows worker\n")
        .expect("a section on faster builds on a Windows worker")
        + 1;
    let section = &guide[start..];
    let section = &section[..section.find("\n## ").unwrap_or(section.len())];
    for needle in [
        // A Defender exclusion for the worktrees and caches.
        "Add-MpPreference -ExclusionPath",
        "\\.proofkin-worktrees",
        "\\.proofkin-repos",
        "\\.cargo",
        "\\.rustup",
        "\\Mozilla\\sccache",
        // sccache, shared by the machine's worktrees.
        "[Environment]::SetEnvironmentVariable(\"RUSTC_WRAPPER\", \"sccache\", \"User\")",
        "sccache --show-stats",
        // rust-lld, set as the linker so the repository's rustflags stay.
        "\"CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER\", \"rust-lld.exe\"",
        "`RUSTFLAGS` replaces",
        // Measuring the claims check, cold and warm.
        "python scripts/evidence.py --no-gates",
        "Measure-Command",
        "# cold:",
        "# warm:",
    ] {
        assert!(section.contains(needle), "the section lacks {needle:?}");
    }
    assert!(
        repo_file("README.md")
            .contains("docs/troubleshooting.md#faster-builds-on-a-windows-worker"),
        "the README links the section",
    );
}
