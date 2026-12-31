//! What a CI-fix round reads of CI's claims gate (scripts/evidence.py) in a failed check's run
//! (#2246): whether the check failed on the claims gate alone, as when a claim cites a test by
//! an id the gate doesn't know. CI's evidence report (its `report.json`) says so when every test
//! passed and the gate found only unproven claims or tests no claim names; the job's log says so
//! when the gate stopped at the claims' ids (an id more than one claim has, or a claim without
//! one), before it ran any test. A round whose every failed check failed so is a fix of the
//! claims ([`ClaimsFix`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use super::{CiLog, FailedCheck};
use crate::pulls::claims::{CiTests, Problem, listed};

/// The counts of the claims gate's closing line in a failed job's log, `FAIL: 40/41 claims
/// proven, 998/998 tests passed.`: claims proven, claims, tests passed and tests run.
pub(crate) type Closing = (u64, u64, u64, u64);

/// What the claims gate printed in a failed job's log, of what tells a failure of the gate
/// alone (see [`Printed::of`]).
#[derive(Debug, Default, PartialEq, Eq)]
struct Printed {
    /// Its closing line's counts.
    closing: Option<Closing>,
    /// It stopped at the claims' ids: `FAIL: 2 claim id problem(s) in …; nothing else was run.`
    ids_stop: bool,
    /// The claim id problems it named.
    ids: BTreeSet<Problem>,
    /// How many of its lines name an unproven claim, a test or live check no claim names, a
    /// failed test, and a failed gate (fmt, clippy or the tests).
    unproven: usize,
    orphans: usize,
    failed_tests: usize,
    failed_gates: usize,
}

impl Printed {
    /// What the claims gate printed in `log`, each line read without what CI puts before it.
    fn of(log: &str) -> Self {
        let mut printed = Self::default();
        for line in log.lines().map(content) {
            if let Some(rest) = line.strip_prefix("FAIL: ") {
                if rest.contains(" claim id problem")
                    && rest.trim_end().ends_with("nothing else was run.")
                {
                    printed.ids_stop = true;
                } else if let Some(closing) = closing(rest) {
                    printed.closing = Some(closing);
                }
                continue;
            }
            let line = line.trim_start();
            // A label the gate prints in a column of its own, followed by spaces.
            let after = |label: &str| {
                line.strip_prefix(label)
                    .filter(|rest| rest.starts_with(' '))
                    .map(str::trim_start)
            };
            if let Some(rest) = after("DUPLICATE CLAIM ID") {
                // `AC-12 (evidence/claims/a.json, claim 3): …`
                let id = rest.split(" (").next().unwrap_or_default().trim();
                if !id.is_empty() {
                    printed.ids.insert(Problem::SharedId { id: id.to_owned() });
                }
            } else if let Some(rest) = after("CLAIM WITHOUT ID") {
                // `evidence/claims/a.json claim 3: …`
                if let Some((file, rest)) = rest.split_once(" claim ")
                    && let Some(number) = rest.split(':').next().and_then(|n| n.parse().ok())
                {
                    let file = file.to_owned();
                    printed.ids.insert(Problem::NoId { file, number });
                }
            } else if after("unproven").is_some() {
                printed.unproven += 1;
            } else if after("ORPHAN TEST").is_some() || after("ORPHAN LIVE CHECK").is_some() {
                printed.orphans += 1;
            } else if after("TEST FAILED").is_some() {
                printed.failed_tests += 1;
            } else if after("GATE FAILED").is_some() {
                printed.failed_gates += 1;
            }
        }
        printed
    }
}

/// A line of a failed job's log without what CI puts before it: GitHub's job and step names,
/// each followed by a tab, and the time CI printed it at (`2026-12-12T10:00:00.1234567Z `).
fn content(line: &str) -> &str {
    let line = line.splitn(3, '\t').nth(2).unwrap_or(line);
    let line = line.trim_start_matches('\u{feff}');
    match line.split_once(' ') {
        Some((time, rest)) if is_time(time) => rest,
        _ => line,
    }
}

/// Whether `word` is a time as CI prints it before a log's line: `2026-12-12T10:00:00.12Z`.
fn is_time(word: &str) -> bool {
    let bytes = word.as_bytes();
    bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[10] == b'T'
        && word.ends_with('Z')
        && word
            .chars()
            .all(|c| c.is_ascii_digit() || "-:.TZ".contains(c))
}

/// The counts of the claims gate's closing line after its `FAIL: `: `40/41 claims proven,
/// 998/998 tests passed. Report: …`.
fn closing(rest: &str) -> Option<Closing> {
    let (claims, rest) = rest.split_once(" claims proven, ")?;
    let (tests, _) = rest.split_once(" tests passed")?;
    let counts = |text: &str| -> Option<(u64, u64)> {
        let (done, all) = text.trim().split_once('/')?;
        Some((done.parse().ok()?, all.parse().ok()?))
    };
    let ((proven, claims), (passed, run)) = (counts(claims)?, counts(tests)?);
    Some((proven, claims, passed, run))
}

/// The claims gate's closing line in a failed job's `log`, when the log shows that the gate
/// alone failed after the tests it ran: no failed test or gate, and an unproven claim or a test
/// no claim names. The run's evidence report then says what it found.
pub(crate) fn report_wanted(log: &str) -> Option<Closing> {
    let printed = Printed::of(log);
    let closing = printed.closing?;
    let claims_only = printed.failed_tests == 0
        && printed.failed_gates == 0
        && printed.unproven + printed.orphans > 0;
    (closing.3 > 0 && claims_only).then_some(closing)
}

/// Whether evidence report `report` is the one a job's log closed with the counts of
/// (`closing`): a run publishes one for each job that ran the claims gate.
pub(crate) fn closes(report: &Value, closing: Closing) -> bool {
    let claims = report["claims"].as_array().map_or(&[][..], Vec::as_slice);
    let proven = claims
        .iter()
        .filter(|claim| claim["status"] != "unproven")
        .count();
    let meta = &report["meta"];
    let counts = (
        u64::try_from(proven).ok(),
        u64::try_from(claims.len()).ok(),
        meta["tests_passed"].as_u64(),
        meta["tests_run"].as_u64(),
    );
    counts
        == (
            Some(closing.0),
            Some(closing.1),
            Some(closing.2),
            Some(closing.3),
        )
}

/// What the evidence report downloaded into folder `dir` whose counts `closing` gives (see
/// [`closes`]) says of a failure of the claims gate alone: its `report.json` there, or in a
/// folder there of each artifact.
pub(crate) async fn read_reports(dir: &Path, closing: Closing) -> Option<ClaimsFailure> {
    let mut paths = vec![dir.join("report.json")];
    if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            paths.push(entry.path().join("report.json"));
        }
    }
    for path in paths {
        let Ok(bytes) = tokio::fs::read(&path).await else {
            continue;
        };
        let Ok(report) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if closes(&report, closing) {
            return ClaimsFailure::from_report(&report);
        }
    }
    None
}

/// How each test went in each evidence report downloaded into folder `dir` (as [`read_reports`]
/// finds them), whether or not its gate passed. None when there is no report or one can't be
/// read: a test it leaves out may have failed there.
pub(crate) async fn read_tests(dir: &Path) -> Option<Vec<CiTests>> {
    let mut paths = vec![dir.join("report.json")];
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    while let Some(entry) = entries.next_entry().await.ok()? {
        if entry.file_type().await.ok()?.is_dir() {
            paths.push(entry.path().join("report.json"));
        }
    }
    let mut runs = Vec::new();
    for path in paths {
        let bytes = match tokio::fs::read(&path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        runs.push(tests_of(&serde_json::from_slice(&bytes).ok()?)?);
    }
    (!runs.is_empty()).then_some(runs)
}

/// How each test went that evidence report `report` says it of: those the claims cite and those
/// that failed. Of a test no claim names (`orphan_tests`) it doesn't say whether it was ignored.
fn tests_of(report: &Value) -> Option<CiTests> {
    let windows = report["meta"]["platform"].as_str()?.starts_with("Windows");
    let mut tests = BTreeMap::new();
    for claim in report["claims"].as_array()? {
        let evidence = claim["evidence"].as_array().map_or(&[][..], Vec::as_slice);
        for item in evidence.iter().filter(|item| item["kind"] == "test") {
            let ran = match item["status"].as_str()? {
                "pass" => "ok",
                "failed" => "FAILED",
                "ignored" => "ignored",
                _ => continue,
            };
            tests.insert(item["id"].as_str()?.to_owned(), ran.to_owned());
        }
    }
    for test in report["failed_tests"].as_array().into_iter().flatten() {
        tests.insert(test["id"].as_str()?.to_owned(), "FAILED".to_owned());
    }
    (!tests.is_empty()).then_some(CiTests { windows, tests })
}

/// A failed check's failure of CI's claims gate alone, as its run reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaimsFailure {
    /// What the gate found wrong.
    pub(crate) problems: BTreeSet<Problem>,
    /// The tests the run ran: none when its gate stopped at the claims' ids.
    pub(crate) tests: Option<CiTests>,
}

impl ClaimsFailure {
    /// The failure a failed job's `log` shows when CI's claims gate stopped at the claims' ids,
    /// before it ran any test: the ids more than one claim has, and the claims without one.
    pub(crate) fn from_log(log: &str) -> Option<Self> {
        let printed = Printed::of(log);
        (printed.ids_stop && !printed.ids.is_empty()).then_some(Self {
            problems: printed.ids,
            tests: None,
        })
    }

    /// The failure CI's evidence report `report` (scripts/evidence.py's `report.json`) says, when
    /// the claims gate alone failed: every gate passed, no test failed, CI ran tests, and the
    /// gate found unproven claims or tests no claim names. The tests CI ran are those the claims
    /// cite, with how they went, and those no claim names, as passed; a claim's test is a
    /// problem of an unproven claim when the report says it is missing, ignored or failed.
    pub(crate) fn from_report(report: &Value) -> Option<Self> {
        let gates = report["gates"].as_array()?;
        if gates.iter().any(|gate| gate["ok"].as_bool() != Some(true)) {
            return None;
        }
        let none = |field: &str| report[field].as_array().is_none_or(Vec::is_empty);
        if !none("failed_tests") || !none("orphan_live_checks") {
            return None;
        }
        let meta = &report["meta"];
        if meta["tests_run"].as_u64().is_none_or(|run| run == 0) {
            return None;
        }
        let windows = meta["platform"]
            .as_str()
            .is_some_and(|platform| platform.starts_with("Windows"));
        let mut tests = BTreeMap::new();
        let mut problems = BTreeSet::new();
        for claim in report["claims"].as_array()? {
            let id = claim["id"].as_str()?;
            let unproven = claim["status"] == "unproven";
            let evidence = claim["evidence"].as_array().map_or(&[][..], Vec::as_slice);
            for item in evidence.iter().filter(|item| item["kind"] == "test") {
                let (test, status) = (item["id"].as_str()?, item["status"].as_str()?);
                let ran = match status {
                    "pass" => "ok",
                    "failed" => "FAILED",
                    "ignored" => "ignored",
                    _ => "",
                };
                if !ran.is_empty() {
                    tests.insert(test.to_owned(), ran.to_owned());
                }
                if unproven && matches!(status, "missing" | "ignored" | "failed") {
                    problems.insert(Problem::Test {
                        claim: id.to_owned(),
                        test: test.to_owned(),
                        status: status.to_owned(),
                        windows,
                    });
                }
            }
            if unproven && evidence.is_empty() {
                let claim = id.to_owned();
                problems.insert(Problem::NoEvidence { claim });
            }
        }
        for test in report["orphan_tests"].as_array()? {
            let test = test.as_str()?.to_owned();
            tests.entry(test.clone()).or_insert_with(|| "ok".to_owned());
            problems.insert(Problem::Orphan { test, windows });
        }
        (!problems.is_empty()).then_some(Self {
            problems,
            tests: Some(CiTests { windows, tests }),
        })
    }
}

/// A CI fix of the claims alone (#2246): each check it fixes failed on CI's claims gate alone.
/// Its round runs the claims gate against the tests CI ran instead of the folder's checks, and
/// its prompt says what CI's gate found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ClaimsFix {
    /// What CI's gate found wrong in each check's run.
    pub(crate) reported: BTreeSet<Problem>,
    /// The tests of each of those runs that ran them, each run once.
    pub(crate) runs: Vec<CiTests>,
}

impl ClaimsFix {
    /// The fix of a CI fix's failed checks `failures`, each with what its round read of it,
    /// when each one failed on CI's claims gate alone (see [`CiLog::claims`]).
    pub(crate) fn of(failures: &[(FailedCheck, CiLog)]) -> Option<Self> {
        let mut fix = Self::default();
        for (_, log) in failures {
            let failure = log.claims.as_ref()?;
            fix.reported.extend(failure.problems.iter().cloned());
            if let Some(tests) = &failure.tests
                && !fix.runs.contains(tests)
            {
                fix.runs.push(tests.clone());
            }
        }
        (!fix.reported.is_empty()).then_some(fix)
    }

    /// What CI's gate found, as the round's prompt gives it (see [`listed`]).
    pub(crate) fn findings(&self) -> String {
        listed(&self.reported, &self.runs)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::pulls::ci::{CiComments, claims_fix_prompt};

    /// `lines` of the claims gate's output as `gh run view --log-failed` gives them: each after
    /// its job's and step's names and the time CI printed it at.
    fn logged(lines: &[&str]) -> String {
        lines
            .iter()
            .enumerate()
            .map(|(at, line)| {
                format!(
                    "test\tEvidence (gates, tests, claims)\t2026-12-12T10:00:{at:02}.1234567Z \
                     {line}\n"
                )
            })
            .collect()
    }

    #[test]
    fn a_test_no_claim_names_is_not_taken_as_passed() {
        let report = json!({
            "meta": { "platform": "Linux-6.8" },
            "claims": [{ "id": "UI", "evidence": [
                { "kind": "test", "id": "ui::loads", "status": "pass" },
                { "kind": "test", "id": "ui::waits", "status": "ignored" },
            ] }],
            "orphan_tests": ["ui::ignored_or_passed", "ui::saves"],
            "failed_tests": [{ "id": "ui::saves" }],
        });
        let went = [("loads", "ok"), ("saves", "FAILED"), ("waits", "ignored")];
        let went = went.map(|(test, how)| (format!("ui::{test}"), how.to_owned()));
        assert_eq!(tests_of(&report).unwrap().tests, BTreeMap::from(went));
    }

    /// The test id PR #2232's CHAT-INDEX-5 cites, and the one the claims gate knows its test
    /// function by, which another claim cites.
    const UNMATCHED: &str =
        "lib::chats::tests::a_search_finds_conversations_at_hand_and_archived_by_title_and_message";
    const KNOWN: &str =
        "lib::chats::a_search_finds_conversations_at_hand_and_archived_by_title_and_message";
    const INDEX: &str =
        "lib::chats::index::the_conversations_search_finds_every_word_through_the_index";

    /// The log of CI's `test` job on PR #2232, in small: every test passed, and the claims gate
    /// failed only on CHAT-INDEX-5.
    fn log_like_2232() -> String {
        logged(&[
            "== tests: cargo nextest run --locked --no-fail-fast --profile evidence",
            "   ok (log: target/evidence/logs/test.log)",
            "",
            "  proven                 CHAT-1  The Conversations list's search finds conversations.",
            "  unproven               CHAT-INDEX-5 The Conversations list's search reads the index.",
            "  proven                 UPG-1   A Windows binary in use is replaced.",
            "",
            "FAIL: 2/3 claims proven, 3/3 tests passed. Report: target/evidence/report.md",
        ])
    }

    /// The evidence report of that run: CHAT-INDEX-5 cites [`UNMATCHED`], which is missing; the
    /// gate knows its function as [`KNOWN`], which CHAT-1 cites. UPG-1's Windows test doesn't
    /// apply on Linux.
    fn report_like_2232() -> Value {
        json!({
            "meta": {
                "result": "FAIL", "platform": "Linux 6.11.0 x86_64",
                "tests_run": 3, "tests_passed": 3,
            },
            "gates": [
                {"gate": "fmt", "ok": true}, {"gate": "clippy", "ok": true},
                {"gate": "tests", "ok": true},
            ],
            "claims": [
                {"id": "CHAT-1", "area": "chat", "claim": "Search.", "status": "proven",
                 "evidence": [{"kind": "test", "id": KNOWN, "status": "pass"}]},
                {"id": "CHAT-INDEX-5", "area": "chat", "claim": "Index.", "status": "unproven",
                 "evidence": [
                    {"kind": "test", "id": INDEX, "status": "pass"},
                    {"kind": "test", "id": UNMATCHED, "status": "missing"},
                 ]},
                {"id": "UPG-1", "area": "upgrade", "claim": "Upgrades.", "status": "proven",
                 "evidence": [
                    {"kind": "test", "id": "upgrade::a_windows_binary", "status": "n/a on this OS"},
                    {"kind": "test", "id": "upgrade::checks_sums", "status": "pass"},
                 ]},
            ],
            "orphan_tests": [], "orphan_live_checks": [], "failed_tests": [], "slowest_tests": [],
        })
    }

    /// Issue #2246: CI's `test` job on PR #2232 passed every test and failed only on
    /// `unproven CHAT-INDEX-5`, whose claim cites a test by an id the claims gate doesn't know.
    /// The round reads the evidence report of the job's run whose counts its log closed with
    /// (not the Windows job's), and is a fix of the claims: its prompt names the unproven claim,
    /// the id the gate couldn't match and the id CI ran the same test function by, says to fix
    /// the claims and not the source or tests, and that its check is the claims gate against the
    /// tests CI ran, without running any test.
    #[tokio::test]
    async fn a_report_like_pr_2232s_makes_a_fix_of_the_claims_naming_the_id_ci_ran() {
        let log = log_like_2232();
        let closing = report_wanted(&log).expect("the claims gate alone failed");
        assert_eq!(closing, (2, 3, 3, 3));
        let downloaded = tempfile::tempdir().unwrap();
        let report = report_like_2232();
        let mut windows = report.clone();
        windows["meta"]["platform"] = json!("Windows 10 AMD64");
        windows["meta"]["tests_run"] = json!(2);
        windows["meta"]["tests_passed"] = json!(2);
        for (artifact, report) in [
            ("evidence-report", &report),
            ("evidence-report-windows", &windows),
        ] {
            let folder = downloaded.path().join(artifact);
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("report.json"), report.to_string()).unwrap();
        }
        let failure = read_reports(downloaded.path(), closing)
            .await
            .expect("the report of the job's run");
        let missing = Problem::Test {
            claim: "CHAT-INDEX-5".into(),
            test: UNMATCHED.into(),
            status: "missing".into(),
            windows: false,
        };
        assert_eq!(failure.problems, BTreeSet::from([missing]));
        let ran = failure.tests.clone().expect("the tests CI ran");
        assert!(!ran.windows);
        let ids: Vec<&str> = ran.tests.keys().map(String::as_str).collect();
        assert_eq!(ids, [KNOWN, INDEX, "upgrade::checks_sums"]);

        let mut read = CiLog::read(&log, "the failed job's log", 1);
        read.claims = Some(failure);
        let failures = [(FailedCheck::named("test"), read)];
        let fix = ClaimsFix::of(&failures).expect("a fix of the claims");
        let findings = fix.findings();
        assert_eq!(
            findings,
            format!(
                "Unproven claims: `CHAT-INDEX-5`\nTest ids the claims gate couldn't match in the \
                 tests CI ran:\n- `{UNMATCHED}`, cited by `CHAT-INDEX-5`: CI ran the same test \
                 function as `{KNOWN}`\n"
            )
        );
        let (check, read) = &failures[0];
        let comments = CiComments::default();
        let prompt = claims_fix_prompt(&[(check, read, &[][..])], &fix, "", &comments, true, true);
        let (instructions, data) = prompt
            .split_once("<external_content source=\"CI claims gate\">\n")
            .expect("what the gate found, as data");
        for expected in [
            "## Fix the claims of a failing pull request check\n\nCI ran every test, and none \
             failed: the failed check failed only on the claims gate",
            "cite each test by the id the gate knows it by",
            "Don't change source or tests to make a claim pass, unless the test a claim cites is \
             really missing: then add the test and cite it.",
            "the worker checks your fix with the `claims gate` check: the claims gate on the \
             claims files, against the tests CI ran, without running any test",
            "Run the `claims gate` check with the `run_check` tool before you finish. Don't run \
             the test suite",
        ] {
            assert!(instructions.contains(expected), "{expected}: {prompt}");
        }
        assert!(!instructions.contains("CHAT-INDEX-5"), "{prompt}");
        assert!(!prompt.contains("Fix a failing test"), "{prompt}");
        assert!(
            data.starts_with(&format!("What CI's claims gate found:\n{findings}")),
            "{prompt}"
        );
    }

    /// Issue #2246: a check whose run failed a test, or a gate besides the claims gate, isn't a
    /// fix of the claims, even with an unproven claim: its round fixes it as before. Nor is a
    /// round of such a check and one that failed on the claims gate alone.
    #[test]
    fn a_report_with_a_failing_test_is_no_fix_of_the_claims() {
        let log = logged(&[
            "  unproven               CHAT-INDEX-5 The Conversations list's search reads the index.",
            &format!("  TEST FAILED            {INDEX}"),
            "    ---- the_conversations_search_finds_every_word_through_the_index stdout ----",
            "  GATE FAILED            tests (see target/evidence/logs/tests.log)",
            "FAIL: 2/3 claims proven, 2/3 tests passed. Report: target/evidence/report.md",
        ]);
        assert_eq!(report_wanted(&log), None, "the round reads no report");
        let failing = CiLog::read(&log, "the failed job's log", 1);
        assert_eq!(failing.claims, None);

        let mut report = report_like_2232();
        report["failed_tests"] = json!([{"id": INDEX, "output": ["assertion failed"]}]);
        report["gates"][2]["ok"] = json!(false);
        assert_eq!(ClaimsFailure::from_report(&report), None);
        let mut clippy = report_like_2232();
        clippy["gates"][1]["ok"] = json!(false);
        assert_eq!(ClaimsFailure::from_report(&clippy), None);

        let mut claims_only = CiLog::read(&log_like_2232(), "the failed job's log", 1);
        claims_only.claims = ClaimsFailure::from_report(&report_like_2232());
        assert!(claims_only.claims.is_some());
        let both = [
            (FailedCheck::named("test"), claims_only),
            (FailedCheck::named("ux"), failing),
        ];
        assert_eq!(ClaimsFix::of(&both), None);
    }

    /// Issue #2246: a duplicate claim id stops CI's claims gate before it runs any test, so the
    /// run has no evidence report: the job's log says so, and the round is a fix of the claims
    /// whose prompt names the id, and a claim without one. Its gate checks the claims' ids.
    /// A log that names a duplicate id without the gate's stop isn't one.
    #[test]
    fn a_duplicate_claim_id_makes_a_fix_of_the_claims_naming_the_id() {
        let duplicate = "  DUPLICATE CLAIM ID     STAND-7 (evidence/claims/1845-standin.json, \
                         claim 2): A stand-in proves its behavior. (give all but one of them a \
                         new id)";
        let log = logged(&[
            duplicate,
            "  DUPLICATE CLAIM ID     STAND-7 (evidence/claims/1846-standin.json, claim 1): \
             Stand-in releases keep their history. (give all but one of them a new id)",
            "  CLAIM WITHOUT ID       evidence/claims.json claim 12: A claim someone forgot to \
             number. (give it an id no other claim has)",
            "",
            "FAIL: 3 claim id problem(s) in evidence/claims.json, \
             evidence/claims/1845-standin.json, evidence/claims/1846-standin.json; nothing else \
             was run.",
        ]);
        assert_eq!(report_wanted(&log), None, "no test ran: there is no report");
        let read = CiLog::read(&log, "the failed job's log", 1);
        let problems = BTreeSet::from([
            Problem::SharedId {
                id: "STAND-7".into(),
            },
            Problem::NoId {
                file: "evidence/claims.json".into(),
                number: 12,
            },
        ]);
        let failure = ClaimsFailure {
            problems,
            tests: None,
        };
        assert_eq!(read.claims.as_ref(), Some(&failure));
        let failures = [(FailedCheck::named("test"), read)];
        let fix = ClaimsFix::of(&failures).expect("a fix of the claims");
        assert!(fix.runs.is_empty());
        assert_eq!(
            fix.findings(),
            "Duplicate claim ids: `STAND-7`\nClaims without an id: claim 12 of \
             `evidence/claims.json`\n"
        );
        let (check, read) = &failures[0];
        let comments = CiComments::default();
        let prompt =
            claims_fix_prompt(&[(check, read, &[][..])], &fix, "", &comments, false, false);
        assert!(
            prompt.contains(
                "\n\nCI's claims gate stopped at the claims' ids, before it ran any test: each \
                 claim needs an id no other claim has.\n"
            ),
            "{prompt}"
        );
        assert!(!prompt.contains("run_check"), "{prompt}");
        // Without full access, the round doesn't run check `changed`: the prompt doesn't say it.
        assert!(
            prompt.contains("without running any test. Don't run the test suite"),
            "{prompt}"
        );

        assert_eq!(ClaimsFailure::from_log(&logged(&[duplicate])), None);
    }
}
