//! The claims gate, scripts/evidence.py, refuses claims without an id of their own.

use std::path::Path;
use std::process::{Command, Output};

/// The Python the gate runs on: `python3` as CI runs it, else `python`.
fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|name| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

/// Runs a copy of the gate with `args` in a temporary repository whose claims file is `claims`,
/// so it never runs cargo on this repository. None (and a note) when there is no Python.
fn gate(claims: &str, args: &[&str]) -> Option<Output> {
    gate_with(&[("evidence/claims.json", claims)], args)
}

/// [`gate`], in a temporary repository holding `files` (path, content).
fn gate_with(files: &[(&str, &str)], args: &[&str]) -> Option<Output> {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return None;
    };
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(repo.path().join("scripts")).unwrap();
    std::fs::create_dir_all(repo.path().join("evidence")).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/evidence.py");
    std::fs::copy(script, repo.path().join("scripts/evidence.py")).unwrap();
    for (path, content) in files {
        let path = repo.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let out = Command::new(python)
        .arg("scripts/evidence.py")
        .args(args)
        .current_dir(repo.path())
        .output()
        .unwrap();
    Some(out)
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn duplicate_claim_ids_fail_the_gate_naming_the_id_and_each_claim() {
    let claims = r#"{"claims": [
        {"id": "STAND-6", "area": "a", "claim": "Stand-ins answer from knowledge."},
        {"id": "STAND-7", "area": "a", "claim": "A stand-in proves its behavior with evals."},
        {"id": "STAND-7", "area": "a", "claim": "Stand-in releases keep their history."}
    ]}"#;
    let Some(out) = gate(claims, &[]) else { return };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("DUPLICATE CLAIM ID"))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines.iter().all(|l| l.contains("STAND-7")), "{text}");
    assert!(
        lines[0].contains("A stand-in proves its behavior"),
        "{text}"
    );
    assert!(lines[1].contains("Stand-in releases keep"), "{text}");
    assert!(!text.contains("STAND-6"), "{text}");
    assert!(text.contains("nothing else was run"), "{text}");
    assert!(!text.contains("== "), "the gate ran a step: {text}");
}

#[test]
fn claims_without_an_id_fail_the_gate_naming_the_claim() {
    let claims = r#"{"claims": [
        {"id": "UPG-1", "area": "a", "claim": "Upgrades verify checksums."},
        {"area": "a", "claim": "A claim someone forgot to number."},
        {"id": " ", "area": "a", "claim": "A claim with a blank id."}
    ]}"#;
    let Some(out) = gate(claims, &[]) else { return };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("CLAIM WITHOUT ID"))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].contains("claim 2: A claim someone forgot"),
        "{text}"
    );
    assert!(
        lines[1].contains("claim 3: A claim with a blank id"),
        "{text}"
    );
    assert!(!text.contains("== "), "the gate ran a step: {text}");
}

#[test]
fn claims_with_ids_of_their_own_pass_the_id_check() {
    let claims = r#"{"claims": [
        {"id": "STAND-7", "area": "a", "claim": "One."},
        {"id": "STAND-8", "area": "a", "claim": "Two."}
    ]}"#;
    let Some(out) = gate(claims, &["--ids-only"]) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("PASS: 2 claims"), "{text}");
    assert!(!text.contains("CLAIM"), "{text}");
}

#[test]
fn the_gate_reads_claims_from_claims_json_and_every_file_in_evidence_claims() {
    let files = [
        (
            "evidence/claims.json",
            r#"{"claims": [{"id": "OLD-1", "area": "a", "claim": "One."}]}"#,
        ),
        (
            "evidence/claims/1051-files.json",
            r#"{"claims": [{"id": "NEW-1", "area": "a", "claim": "Two."},
                           {"id": "NEW-2", "area": "a", "claim": "Three."}]}"#,
        ),
        (
            "evidence/claims/1052-other.json",
            r#"{"claims": [{"id": "NEW-3", "area": "a", "claim": "Four."}]}"#,
        ),
        ("evidence/claims/notes.txt", "not a claims file"),
    ];
    let Some(out) = gate_with(&files, &["--ids-only"]) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("PASS: 4 claims in evidence/claims.json, "),
        "{text}"
    );
    assert!(text.contains("evidence/claims/1051-files.json"), "{text}");
    assert!(text.contains("evidence/claims/1052-other.json"), "{text}");
    assert!(!text.contains("notes.txt"), "{text}");
}

#[test]
fn a_claim_id_used_in_two_claims_files_fails_the_gate_naming_both_files() {
    let files = [
        (
            "evidence/claims.json",
            r#"{"claims": [{"id": "OLD-1", "area": "a", "claim": "Kept in the old file."}]}"#,
        ),
        (
            "evidence/claims/1051-a.json",
            r#"{"claims": [{"id": "NEW-1", "area": "a", "claim": "From one pull request."}]}"#,
        ),
        (
            "evidence/claims/1052-b.json",
            r#"{"claims": [{"id": "NEW-2", "area": "a", "claim": "Fine."},
                           {"id": "NEW-1", "area": "a", "claim": "From another pull request."}]}"#,
        ),
    ];
    let Some(out) = gate_with(&files, &[]) else {
        return;
    };
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("DUPLICATE CLAIM ID"))
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].contains("NEW-1 (evidence/claims/1051-a.json, claim 1): From one pull request"),
        "{text}"
    );
    assert!(
        lines[1].contains("NEW-1 (evidence/claims/1052-b.json, claim 2): From another pull"),
        "{text}"
    );
    assert!(text.contains("nothing else was run"), "{text}");
    assert!(!text.contains("== "), "the gate ran a step: {text}");
}

#[test]
fn a_new_test_named_only_in_a_claims_file_of_its_own_passes_the_gate() {
    let output = "     Running tests/evidence.rs (target/debug/deps/evidence-0123)\n\n\
                  running 2 tests\n\
                  test old_test ... ok\n\
                  test new_test ... ok\n\n\
                  test result: ok. 2 passed; 0 failed\n";
    let old = r#"{"claims": [{"id": "OLD-1", "area": "a", "claim": "Old.",
                               "tests": ["evidence::old_test"]}]}"#;
    let new = r#"{"claims": [{"id": "NEW-1", "area": "a", "claim": "New.",
                               "tests": ["evidence::new_test"]}]}"#;
    let args = ["--no-gates", "--test-output", "cargo-test.log"];

    let with_file = [
        ("cargo-test.log", output),
        ("evidence/claims.json", old),
        ("evidence/claims/1051-new.json", new),
    ];
    let Some(out) = gate_with(&with_file, &args) else {
        return;
    };
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("PASS: 2/2 claims proven, 2/2 tests passed"),
        "{text}"
    );
    assert!(!text.contains("ORPHAN"), "{text}");

    let without = [("cargo-test.log", output), ("evidence/claims.json", old)];
    let out = gate_with(&without, &args).unwrap();
    let text = stdout(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("ORPHAN TEST            evidence::new_test"),
        "{text}"
    );
}

#[test]
fn the_repositorys_claims_each_have_an_id_of_their_own() {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return;
    };
    let out = Command::new(python)
        .args(["scripts/evidence.py", "--ids-only"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stdout(&out));
}
