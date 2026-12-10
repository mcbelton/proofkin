//! Debug builds and tests link fast and keep readable backtraces: the profiles in Cargo.toml,
//! and the guide to setting up a Windows worker for faster builds. CI's builds are cached and
//! its tests run in parallel processes, and a push to a pull request makes one run (#1120).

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

/// A workflow under .github/workflows, with LF line endings whatever the checkout's.
fn workflow(name: &str) -> String {
    repo_file(&format!(".github/workflows/{name}")).replace("\r\n", "\n")
}

/// The part of a workflow before its jobs: its name, triggers and settings.
fn workflow_header(workflow: &str) -> &str {
    &workflow[..workflow.find("\njobs:\n").expect("a jobs section")]
}

/// The lines of the job `name` in `workflow`, up to the next job or its comments.
fn job<'a>(workflow: &'a str, name: &str) -> &'a str {
    let jobs = &workflow[workflow_header(workflow).len()..];
    let start = jobs
        .find(&format!("\n  {name}:\n"))
        .unwrap_or_else(|| panic!("a job {name}"))
        + 1;
    let rest = &jobs[start..];
    let mut offset = rest.find('\n').map_or(rest.len(), |i| i + 1);
    while offset < rest.len() {
        let line_end = rest[offset..]
            .find('\n')
            .map_or(rest.len(), |i| offset + i + 1);
        let line = &rest[offset..line_end];
        if !line.trim().is_empty() && !line.starts_with("    ") {
            return &rest[..offset];
        }
        offset = line_end;
    }
    rest
}

/// The trimmed lines under a job's `key:`, as its folded `if: >-` or its `permissions:`.
fn job_block<'a>(job: &'a str, key: &str) -> Vec<&'a str> {
    let (_, rest) = job
        .split_once(&format!("\n    {key}:"))
        .unwrap_or_else(|| panic!("{key}: in {job}"));
    rest.lines()
        .skip(1)
        .take_while(|line| line.starts_with("      "))
        .map(str::trim)
        .collect()
}

#[test]
fn every_rust_ci_job_restores_the_dependency_cache_saved_from_main_and_tests_with_nextest() {
    for (file, name) in [("ci.yml", "test"), ("windows.yml", "test-windows")] {
        let text = workflow(file);
        // Every job that installs Rust caches what it compiles.
        assert_eq!(
            text.matches("uses: dtolnay/rust-toolchain@").count(),
            text.matches("uses: Swatinem/rust-cache@v2").count(),
            "{file}"
        );
        let steps = job(&text, name);
        let toolchain = steps.find("uses: dtolnay/rust-toolchain@").unwrap();
        let cache = steps
            .find("uses: Swatinem/rust-cache@v2")
            .unwrap_or_else(|| panic!("{file} {name} caches the build"));
        let nextest = steps
            .find("tool: cargo-nextest")
            .unwrap_or_else(|| panic!("{file} {name} installs cargo-nextest"));
        let evidence = steps.find("scripts/evidence.py").unwrap();
        assert!(
            toolchain < cache && cache < evidence && nextest < evidence,
            "{steps}"
        );
        // Saved from main only, restored everywhere.
        assert!(
            steps[cache..].contains("save-if: ${{ github.ref == 'refs/heads/main' }}"),
            "{steps}"
        );
    }
    // The profile evidence.py runs writes the JUnit file it reads.
    let nextest = repo_file(".config/nextest.toml").replace("\r\n", "\n");
    assert!(
        nextest.contains("[profile.evidence]\nfail-fast = false\n"),
        "{nextest}"
    );
    assert!(
        nextest.contains("[profile.evidence.junit]\npath = \"junit.xml\"\n"),
        "{nextest}"
    );
}

#[test]
fn a_push_to_a_pull_request_makes_one_run_with_the_windows_job_called_from_ci() {
    let ci = workflow("ci.yml");
    let windows = workflow("windows.yml");

    // ci runs for pushes to a pull request (not for labels), and calls the Windows tests only
    // for pull requests labeled `windows`, and not as one opens: one opened with the label
    // gets windows.yml's own run for it, and two runs in one concurrency group would leave a
    // cancelled check on its head.
    let ci_triggers = workflow_header(&ci);
    assert!(ci_triggers.contains("\n  pull_request:\n"), "{ci_triggers}");
    assert!(!ci_triggers.contains("labeled"), "{ci_triggers}");
    let call = job(&ci, "windows");
    assert!(
        call.contains("    uses: ./.github/workflows/windows.yml\n"),
        "{call}"
    );
    assert!(
        call.contains(
            "    if: >-\n      github.event_name == 'pull_request' \
             && github.event.action != 'opened'\n      \
             && contains(github.event.pull_request.labels.*.name, 'windows')\n"
        ),
        "{call}"
    );
    // The caller grants every permission the called jobs ask for.
    for name in ["test-windows", "report-failure", "close-failure-issue"] {
        let Some((_, permissions)) = job(&windows, name).split_once("    permissions:\n") else {
            continue;
        };
        for permission in permissions
            .lines()
            .take_while(|line| line.starts_with("      "))
        {
            assert!(
                call.contains(&format!("{permission}\n")),
                "ci's windows job lacks {permission:?}: {call}"
            );
        }
    }
    assert!(call.contains("      issues: write\n"), "{call}");

    // windows.yml runs on its own on main, nightly, by hand and when a label is added, never
    // for a push to a pull request; its runs are named apart from ci's.
    let header = workflow_header(&windows);
    for trigger in [
        "\n  push:\n    branches: [main]\n",
        "\n  schedule:\n    - cron: ",
        "\n  workflow_dispatch:\n",
        "\n  pull_request:\n    types: [labeled]\n",
        "\n  workflow_call:\n",
    ] {
        assert!(header.contains(trigger), "{trigger:?} in {header}");
    }
    assert!(!header.contains("synchronize"), "{header}");
    assert!(
        header.contains("\nrun-name: >-\n  Windows tests: ${{"),
        "{header}"
    );
    // A workflow-wide group would let a run for another label cancel the tests in progress.
    assert!(!header.contains("\nconcurrency:"), "{header}");

    let tests = job(&windows, "test-windows");
    for condition in [
        "github.event_name != 'pull_request'",
        "(github.event.action == 'labeled' && github.event.label.name == 'windows')",
        "(github.event.action != 'labeled'\n      && contains(github.event.pull_request.labels.*.name, 'windows'))",
    ] {
        assert!(tests.contains(condition), "{condition:?} in {tests}");
    }
    // A run for another label gets a group of its own (its run id), so it cancels nothing.
    assert!(
        tests.contains("github.event.label.name != 'windows'\n        && github.run_id ||"),
        "{tests}"
    );
    assert!(
        tests.contains("cancel-in-progress: ${{ github.event_name == 'pull_request' }}"),
        "{tests}"
    );
}

/// The issue lookup in a job's script: the open issue titled exactly `$title`.
fn issue_lookup(job: &str) -> &str {
    let start = job
        .find("issue=$(gh issue list")
        .unwrap_or_else(|| panic!("an issue lookup in {job}"));
    let end = job[start..]
        .find(" | .number')\n")
        .unwrap_or_else(|| panic!("the lookup's end in {job}"));
    &job[start..start + end + " | .number')".len()]
}

/// A workflow's close-failure-issue job: once the job `needs` passes on main (a push, the
/// nightly run or one by hand), as its condition's start `passed` says, it comments on the
/// issue `title` that report-failure opened, linking the passing run and its commit, and
/// closes it as completed. Runs for a pull request and runs on other branches never close it.
fn assert_a_pass_on_main_closes_the_failure_issue(
    workflow: &str,
    needs: &str,
    passed: &str,
    group: &str,
    title: &str,
) {
    let report = job(workflow, "report-failure");
    let close = job(workflow, "close-failure-issue");

    // Only after the job passed on main: a pull request's runs have its event and its merge
    // ref (refs/pull/<n>/merge).
    assert!(
        close.contains(&format!("\n    needs: {needs}\n")),
        "{close}"
    );
    assert_eq!(
        job_block(close, "if").join(" "),
        format!(
            "{passed} && github.ref == 'refs/heads/main' && (github.event_name == 'push' \
             || github.event_name == 'schedule' || github.event_name == 'workflow_dispatch')"
        ),
    );

    // Only issues: write and no checkout. report-failure's concurrency group: the two jobs
    // never change the issue at once.
    assert_eq!(
        job_block(close, "permissions"),
        ["issues: write"],
        "{close}"
    );
    assert!(!close.contains("actions/checkout"), "{close}");
    for job in [report, close] {
        assert!(
            job.contains(&format!("\n    concurrency: {group}\n")),
            "{job}"
        );
    }

    // It finds the issue as report-failure does: open, and titled exactly so.
    let lookup = issue_lookup(close);
    assert_eq!(lookup, issue_lookup(report));
    for part in ["--state open", "select(.title == $title)"] {
        assert!(lookup.contains(part), "{part:?} in {close}");
    }
    for job in [report, close] {
        assert!(
            job.contains(&format!("\n          title='{title}'\n")),
            "{job}"
        );
    }

    // With none open it says so and stops, right after the lookup: it changes nothing.
    let after = &close[close.find(lookup).unwrap() + lookup.len()..];
    let (none_open, rest) = after
        .strip_prefix("\n          if [[ -z \"$issue\" ]]; then\n")
        .and_then(|block| block.split_once("\n          fi\n"))
        .unwrap_or_else(|| panic!("a stop right after the lookup in {close}"));
    let none_open: Vec<&str> = none_open.lines().map(str::trim).collect();
    let said = none_open
        .strip_suffix(&["exit 0"])
        .unwrap_or_else(|| panic!("exit 0 last in {none_open:?}"));
    assert!(
        said.iter().all(|line| line.starts_with("echo ")),
        "{said:?}"
    );

    // Otherwise it makes two changes: a comment linking this run and its commit, then closing
    // the issue as completed.
    let rest: Vec<&str> = rest.lines().map(str::trim).collect();
    for url in [
        "run_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID\"",
        "commit_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$GITHUB_SHA\"",
    ] {
        assert!(rest.contains(&url), "{url:?} in {close}");
    }
    let body: String = rest
        .iter()
        .filter_map(|line| line.strip_prefix("body"))
        .collect();
    for link in ["]($run_url)", "]($commit_url)"] {
        assert!(body.contains(link), "the comment links {link:?}: {body}");
    }
    let changes: Vec<&str> = rest
        .iter()
        .copied()
        .filter(|line| line.starts_with("gh "))
        .collect();
    assert_eq!(
        changes,
        [
            "gh issue comment \"$issue\" --repo \"$GITHUB_REPOSITORY\" --body \"$body\"",
            "gh issue close \"$issue\" --repo \"$GITHUB_REPOSITORY\" --reason completed",
        ],
        "{close}"
    );
}

/// Issue #1696: once the Windows tests pass on main again, close-failure-issue closes the
/// issue report-failure opened. Runs for a pull request, which ci.yml calls or the `windows`
/// label starts, and runs on other branches never close it.
#[test]
fn a_windows_pass_on_main_closes_the_failure_issue_and_other_runs_never_do() {
    // Its only permission, issues: write, is one ci.yml's windows job grants (the test above
    // checks it grants what each job asks for).
    assert_a_pass_on_main_closes_the_failure_issue(
        &workflow("windows.yml"),
        "test-windows",
        "success()",
        "windows-failure-issue",
        "Windows CI is failing on main",
    );
}

/// Issue #1753: the UX check runs on every commit on main, whatever it changes (a release
/// waits for it on its commit), nightly and by hand, as well as for pull requests that change
/// the UI or the check.
#[test]
fn the_ux_check_runs_on_every_push_to_main_nightly_by_hand_and_for_ui_pull_requests() {
    let ux = workflow("ux.yml");
    let header = workflow_header(&ux);
    let on = &header[header.find("\non:\n").expect("triggers") + 1..];
    let on = &on[..on.find("\n\n").unwrap_or(on.len())];

    // A push to main with no paths filter, and a daily schedule, as windows.yml has.
    let (_, push) = on
        .split_once("\n  push:\n")
        .unwrap_or_else(|| panic!("a push trigger in {on}"));
    let push: Vec<&str> = push
        .lines()
        .take_while(|line| line.starts_with("    "))
        .collect();
    assert_eq!(push, ["    branches: [main]"], "{on}");
    assert!(
        on.contains("\n  schedule:\n    - cron: '0 4 * * *'\n"),
        "{on}"
    );
    assert!(on.contains("\n  workflow_dispatch:"), "{on}");

    // Pull requests keep their paths: the UI, its server, the test peers and the check.
    let (_, pull) = on
        .split_once("\n  pull_request:\n    paths:\n")
        .unwrap_or_else(|| panic!("pull_request paths in {on}"));
    let paths: Vec<&str> = pull
        .lines()
        .map_while(|line| line.strip_prefix("      - "))
        .collect();
    assert_eq!(
        paths,
        [
            "'ui/**'",
            "'src/ui*'",
            "'src/ui*/**'",
            "'src/test_peers.rs'",
            "'e2e/**'",
            ".github/workflows/ux.yml",
        ],
        "{on}"
    );

    // Only a pull request's push cancels its run in progress: every commit on main finishes.
    assert!(
        header.contains("cancel-in-progress: ${{ github.event_name == 'pull_request' }}"),
        "{header}"
    );
}

/// Issue #1753: a UX check failure on main (never on a pull request) opens the issue "UX
/// check is failing on main" with a link to the failed run, or comments on it if it is open,
/// as windows.yml's report-failure does; the next pass on main closes it.
#[test]
fn a_ux_failure_on_main_opens_the_failure_issue_and_a_pass_on_main_closes_it() {
    let ux = workflow("ux.yml");
    let windows = workflow("windows.yml");
    let report = job(&ux, "report-failure");
    let windows_report = job(&windows, "report-failure");

    // After the UX check failed, on main or the nightly run: a pull request's run has its
    // merge ref (refs/pull/<n>/merge), so it never opens the issue. windows.yml's condition.
    assert!(report.contains("\n    needs: ux\n"), "{report}");
    let condition = "\n    if: failure() && (github.ref == 'refs/heads/main' \
                     || github.event_name == 'schedule')\n";
    assert!(report.contains(condition), "{report}");
    assert!(windows_report.contains(condition), "{windows_report}");
    assert_eq!(
        job_block(report, "permissions"),
        ["issues: write"],
        "{report}"
    );
    assert!(!report.contains("actions/checkout"), "{report}");

    // The issue's body links the failed run and its commit.
    for url in [
        "run_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID\"",
        "commit_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$GITHUB_SHA\"",
    ] {
        assert!(report.contains(url), "{url:?} in {report}");
    }
    let body: String = report
        .lines()
        .filter_map(|line| line.trim().strip_prefix("body"))
        .collect();
    for link in ["]($run_url)", "]($commit_url)"] {
        assert!(body.contains(link), "the issue links {link:?}: {body}");
    }

    // It finds the open issue as windows.yml does, comments on it, or opens one if none is,
    // labeled P0 (#1877).
    let lookup = issue_lookup(report);
    assert_eq!(lookup, issue_lookup(windows_report));
    let after = &report[report.find(lookup).unwrap() + lookup.len()..];
    let changes: Vec<&str> = after
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        changes,
        [
            "if [[ -n \"$issue\" ]]; then",
            "gh issue comment \"$issue\" --repo \"$GITHUB_REPOSITORY\" --body \"$body\"",
            "else",
            P0_LABEL,
            "gh issue create --repo \"$GITHUB_REPOSITORY\" --title \"$title\" --label P0 --body \"$body\"",
            "fi",
        ],
        "{report}"
    );

    assert_a_pass_on_main_closes_the_failure_issue(
        &ux,
        "ux",
        "success()",
        "ux-failure-issue",
        "UX check is failing on main",
    );
}

/// What a report-failure job runs right before it opens its issue (#1877): the `P0` label,
/// made if the repository lacks it.
const P0_LABEL: &str = "gh label create P0 --repo \"$GITHUB_REPOSITORY\" --color B60205 \
                        --description 'Priority 0: fix it first: main failing, a release or the \
                        boss blocked' 2>/dev/null || true";

/// Issue #1877: a failure of ci's tests or image on main (never on a pull request) opens the
/// issue "CI is failing on main", labeled P0. The issue links the failed run and its commit,
/// says how each job ended, and lists the failing tests from the evidence report; while it is
/// open, a failure comments on it. The next pass on main closes it, as with windows.yml and
/// ux.yml.
#[test]
fn a_ci_failure_on_main_opens_the_p0_issue_with_its_failing_tests_and_a_pass_closes_it() {
    let ci = workflow("ci.yml");
    let windows = workflow("windows.yml");
    let report = job(&ci, "report-failure");
    let windows_report = job(&windows, "report-failure");

    // After the tests or the image failed on main, with windows.yml's condition: a pull
    // request's run has its merge ref (refs/pull/<n>/merge), so it never opens the issue.
    assert!(report.contains("\n    needs: [test, image]\n"), "{report}");
    let condition = "\n    if: failure() && (github.ref == 'refs/heads/main' \
                     || github.event_name == 'schedule')\n";
    assert!(report.contains(condition), "{report}");
    assert!(windows_report.contains(condition), "{windows_report}");
    assert_eq!(
        job_block(report, "permissions"),
        ["issues: write"],
        "{report}"
    );
    assert!(!report.contains("actions/checkout"), "{report}");

    // The failing tests come from the test job's evidence report when there is one; the step
    // that writes the issue runs without it too.
    assert!(
        job(&ci, "test").contains("          name: evidence-report\n"),
        "the test job uploads its report"
    );
    assert!(
        report.contains(
            "          pattern: evidence-report\n          merge-multiple: true\n          \
             path: ci-evidence\n"
        ),
        "{report}"
    );
    assert!(
        report.contains("        if: ${{ !cancelled() }}\n"),
        "{report}"
    );
    assert!(
        report.contains(".failed_tests[]? | \"- `\\(.id)`\"' ci-evidence/report.json"),
        "{report}"
    );

    // The body links the failed run and its commit, and says how each job ended.
    for line in [
        "run_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID\"",
        "commit_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$GITHUB_SHA\"",
        "TEST_RESULT: ${{ needs.test.result }}",
        "IMAGE_RESULT: ${{ needs.image.result }}",
    ] {
        assert!(report.contains(line), "{line:?} in {report}");
    }
    let body: String = report
        .lines()
        .filter_map(|line| line.trim().strip_prefix("body"))
        .collect();
    for part in [
        "]($run_url)",
        "]($commit_url)",
        "$TEST_RESULT",
        "$IMAGE_RESULT",
        "Failing tests:",
    ] {
        assert!(body.contains(part), "the issue has {part:?}: {body}");
    }

    // It finds the open issue as windows.yml does, comments on it, or opens it labeled P0.
    let lookup = issue_lookup(report);
    assert_eq!(lookup, issue_lookup(windows_report));
    let after = &report[report.find(lookup).unwrap() + lookup.len()..];
    let changes: Vec<&str> = after
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        changes,
        [
            "if [[ -n \"$issue\" ]]; then",
            "gh issue comment \"$issue\" --repo \"$GITHUB_REPOSITORY\" --body \"$body\"",
            "else",
            P0_LABEL,
            "gh issue create --repo \"$GITHUB_REPOSITORY\" --title \"$title\" --label P0 --body \"$body\"",
            "fi",
        ],
        "{report}"
    );

    // Issue #1896: image needs changes, which runs only for pull requests, so on main changes
    // is skipped. A job-level success() counts every job before it, that one too, and would
    // never close the issue on main: the close job checks its needs' results instead.
    assert!(
        job(&ci, "changes").contains("\n    if: github.event_name == 'pull_request'\n"),
        "changes runs only for pull requests"
    );
    assert!(job(&ci, "image").contains("\n    needs: changes\n"));
    let close = job(&ci, "close-failure-issue");
    assert!(!close.contains("success()"), "{close}");
    assert_a_pass_on_main_closes_the_failure_issue(
        &ci,
        "[test, image]",
        "!cancelled() && needs.test.result == 'success' && needs.image.result == 'success'",
        "ci-failure-issue",
        "CI is failing on main",
    );
}

/// Issue #1877: each workflow opens its issue about main failing labeled P0 (made if the
/// repository lacks it), so a person or Proofkin takes it before other work. A failure while
/// it is open only comments, and changes no label.
#[test]
fn every_issue_about_main_failing_is_opened_labeled_p0() {
    for (file, title) in [
        ("ci.yml", "CI is failing on main"),
        ("windows.yml", "Windows CI is failing on main"),
        ("ux.yml", "UX check is failing on main"),
    ] {
        let text = workflow(file);
        let report = job(&text, "report-failure");
        assert!(
            report.contains(&format!("\n          title='{title}'\n")),
            "{file}: {report}"
        );
        let lines: Vec<&str> = report.lines().map(str::trim).collect();
        let create = lines
            .iter()
            .position(|line| line.starts_with("gh issue create "))
            .unwrap_or_else(|| panic!("{file} opens the issue: {report}"));
        assert!(
            lines[create].contains(" --title \"$title\" --label P0 "),
            "{file}: {}",
            lines[create]
        );
        assert_eq!(lines[create - 1], P0_LABEL, "{file}");
        assert_eq!(report.matches("--label").count(), 1, "{file}: {report}");
        assert!(!report.contains("--add-label"), "{file}: {report}");
    }
}

#[test]
fn the_troubleshooting_guide_gives_cis_times_before_and_after_and_what_made_them_faster() {
    let guide = repo_file("docs/troubleshooting.md").replace("\r\n", "\n");
    assert!(
        guide.contains("- [How long CI takes](#how-long-ci-takes)"),
        "the guide's contents list the section",
    );
    let start = guide
        .find("\n## How long CI takes\n")
        .expect("a section on CI's times")
        + 1;
    let section = &guide[start..];
    let section = &section[..section.find("\n## ").unwrap_or(section.len())];
    for needle in [
        // Before: run 47608108023 for #1108.
        "47608108023",
        "| Linux `test` job | 11 min",
        "| `image` job | 442 s",
        // The targets with a warm cache.
        "under 6 min",
        "under 15 min",
        // What changed.
        "Swatinem/rust-cache",
        "cargo-nextest",
        "--cargo-test",
        "Slowest tests",
        "`windows` label",
        "PROOFKIN_TEST_PUSH_RETRY_MS_PER_S",
    ] {
        assert!(section.contains(needle), "the section lacks {needle:?}");
    }
    assert!(
        repo_file("README.md").contains("docs/troubleshooting.md#how-long-ci-takes"),
        "the README links the section",
    );
}
