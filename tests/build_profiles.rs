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
    for (file, name) in [("ci.yml", "test"), ("windows.yml", "test-windows-half")] {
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
    // fmt and clippy's job builds too (#2059): it restores the cache before they run, and saves
    // it from main only.
    let lint = job(&workflow("windows.yml"), "fmt-clippy").to_owned();
    let toolchain = lint.find("uses: dtolnay/rust-toolchain@").unwrap();
    let cache = lint
        .find("uses: Swatinem/rust-cache@v2")
        .unwrap_or_else(|| panic!("fmt-clippy caches the build: {lint}"));
    let fmt = lint.find("run: cargo fmt --check").unwrap();
    assert!(toolchain < cache && cache < fmt, "{lint}");
    assert!(
        lint[cache..fmt].contains("save-if: ${{ github.ref == 'refs/heads/main' }}"),
        "{lint}"
    );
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
    let windows_jobs = [
        "fmt-clippy",
        "test-windows-half",
        "wait-for-test-windows",
        "test-windows",
    ];
    for name in windows_jobs
        .into_iter()
        .chain(["report-failure", "close-failure-issue"])
    {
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
        "\n  push:\n    branches: [main, 'proofkin/queue/**']\n",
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

    // The jobs that start a run, fmt and clippy and the halves of the tests, run for the
    // `windows` label only; test-windows runs after them.
    for name in ["fmt-clippy", "test-windows-half"] {
        let starts = job(&windows, name);
        for condition in [
            "github.event_name != 'pull_request'",
            "(github.event.action == 'labeled' && github.event.label.name == 'windows')",
            "(github.event.action != 'labeled'\n      && contains(github.event.pull_request.labels.*.name, 'windows'))",
        ] {
            assert!(starts.contains(condition), "{condition:?} in {starts}");
        }
    }
    // A run for another label gets groups of its own (its run id), so it cancels nothing. A
    // push to a pull request or to a batch branch cancels its run in progress (#2780).
    for name in windows_jobs {
        let each = job(&windows, name);
        assert!(
            each.contains("github.event.label.name != 'windows'\n        && github.run_id ||"),
            "{each}"
        );
        assert!(
            each.contains(
                "cancel-in-progress: >-\n        ${{ github.event_name == 'pull_request'\n        \
                 || startsWith(github.ref, 'refs/heads/proofkin/queue/') }}\n"
            ),
            "{each}"
        );
    }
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
/// closes it as completed. Runs for a pull request and runs on other branches never close it,
/// nor does a pass on a commit that is no longer main's head, which only comments (#2779).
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

    // Only contents: read, to read main's head, and issues: write, and no checkout.
    // report-failure's concurrency group: the two jobs never change the issue at once.
    assert_eq!(
        job_block(close, "permissions"),
        ["contents: read", "issues: write"],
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

    // Issue #2779: runs on consecutive commits of main finish out of order, so it reads main's
    // head next. If it can't, it warns and stops: the issue stays open.
    let rest: Vec<&str> = rest.lines().map(str::trim).collect();
    let (read, rest) = rest
        .split_first()
        .unwrap_or_else(|| panic!("a read of main's head in {close}"));
    assert_eq!(
        *read,
        "head=$(gh api \"repos/$GITHUB_REPOSITORY/git/ref/heads/main\" --jq .object.sha) \
         || head=''",
        "{close}"
    );
    let unread = block_after(rest, "if [[ -z \"$head\" ]]; then", close);
    assert_eq!(unread.len(), 2, "{unread:?}");
    assert!(unread[0].starts_with("echo \"::warning::"), "{unread:?}");
    assert_eq!(unread[1], "exit 0", "{unread:?}");

    for url in [
        "run_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID\"",
        "commit_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$GITHUB_SHA\"",
    ] {
        assert!(rest.contains(&url), "{url:?} in {close}");
    }

    // A pass on an older commit than main's head only comments, linking this run, its commit
    // and main's head, and stops: the issue stays open.
    let older_if = "if [[ \"$head\" != \"$GITHUB_SHA\" ]]; then";
    let older = block_after(rest, older_if, close);
    let older_body: String = older
        .iter()
        .filter_map(|line| line.strip_prefix("body"))
        .collect();
    for link in ["]($run_url)", "]($commit_url)", "]($head_url)"] {
        assert!(
            older_body.contains(link),
            "the comment links {link:?}: {older_body}"
        );
    }
    assert!(
        older.contains(&"head_url=\"$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/commit/$head\""),
        "{older:?}"
    );
    assert_eq!(
        older.iter().filter(|line| line.starts_with("gh ")).count(),
        1,
        "{older:?}"
    );
    assert_eq!(
        &older[older.len() - 2..],
        [
            "gh issue comment \"$issue\" --repo \"$GITHUB_REPOSITORY\" --body \"$body\"",
            "exit 0",
        ],
        "{older:?}"
    );

    // A pass on main's head makes two changes: a comment linking this run and its commit,
    // then closing the issue as completed.
    let start = rest.iter().position(|line| *line == older_if).unwrap();
    let head_pass = &rest[start + older.len() + 2..];
    let body: String = head_pass
        .iter()
        .filter_map(|line| line.strip_prefix("body"))
        .collect();
    for link in ["]($run_url)", "]($commit_url)"] {
        assert!(body.contains(link), "the comment links {link:?}: {body}");
    }
    let changes: Vec<&str> = head_pass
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

/// The trimmed lines of a script between the line `opening` and the next `fi`.
fn block_after<'a>(lines: &[&'a str], opening: &str, job: &str) -> Vec<&'a str> {
    let start = lines
        .iter()
        .position(|line| *line == opening)
        .unwrap_or_else(|| panic!("{opening:?} in {job}"));
    lines[start + 1..]
        .iter()
        .take_while(|line| **line != "fi")
        .copied()
        .collect()
}

/// Issue #1696: once the Windows tests pass on main again, close-failure-issue closes the
/// issue report-failure opened. Runs for a pull request, which ci.yml calls or the `windows`
/// label starts, and runs on other branches never close it.
#[test]
fn a_windows_pass_on_main_closes_the_failure_issue_and_other_runs_never_do() {
    // Its permissions, contents: read and issues: write, are ones ci.yml's windows job grants
    // (the test above checks it grants what each job asks for).
    assert_a_pass_on_main_closes_the_failure_issue(
        &workflow("windows.yml"),
        "test-windows",
        "success()",
        "windows-failure-issue",
        "Windows CI is failing on main",
    );
}

/// The concurrency group of a workflow job, its folded lines joined as GitHub reads them.
fn concurrency_group(job: &str) -> String {
    let lines = job_block(job, "concurrency");
    let lines: Vec<&str> = lines
        .iter()
        .skip_while(|line| **line != "group: >-")
        .skip(1)
        .take_while(|line| !line.starts_with("cancel-in-progress:"))
        .copied()
        .collect();
    lines.join(" ")
}

/// Issue #2059: the Windows tests run in two halves at once, each a job of its own on Windows,
/// wherever the one test job ran them (the test above checks the events): nextest's
/// `--partition count:1/2` and `count:2/2`, through the claims gate as before, with its nextest
/// profile and as many tests at once (nextest's default). Both halves run to the end though
/// one fails, and each uploads its nextest JUnit file. fmt and clippy run once, in a job of
/// their own, with the gate's commands. Each job asks only to read the repository, and has a
/// concurrency group of its own, so the jobs of one run never cancel each other.
#[test]
fn the_windows_tests_run_in_two_halves_each_uploading_its_junit_and_fmt_and_clippy_run_once() {
    let windows = workflow("windows.yml");
    let lint = job(&windows, "fmt-clippy");
    let halves = job(&windows, "test-windows-half");
    let claims = job(&windows, "test-windows");

    // Two halves at once, by nextest's partitions, through the gate without its gates.
    let strategy = job_block(halves, "strategy");
    for line in ["fail-fast: false", "half: [1, 2]"] {
        assert!(strategy.contains(&line), "{line:?} in {halves}");
    }
    assert!(
        halves.contains(
            "\n        run: python scripts/evidence.py --no-gates --partition \
             count:${{ matrix.half }}/2\n"
        ),
        "{halves}"
    );
    let nextest = repo_file(".config/nextest.toml");
    for threads in ["test-threads", "TEST_THREADS"] {
        assert!(!halves.contains(threads), "{halves}");
        assert!(!nextest.contains(threads), "{nextest}");
    }
    // Its JUnit file, where nextest writes it under CARGO_TARGET_DIR, by the half's name, though
    // its tests failed.
    assert!(
        halves.contains("\n      CARGO_TARGET_DIR: target\n"),
        "{halves}"
    );
    let upload = &halves[halves
        .find("- name: Upload the half's results\n")
        .expect("an upload of the half's results")..];
    assert!(
        upload.contains(
            "        if: always()\n        uses: actions/upload-artifact@v7\n        with:\n          \
             name: windows-tests-${{ matrix.half }}\n          path: |\n            \
             target/nextest/evidence/junit.xml\n"
        ),
        "{upload}"
    );

    // fmt and clippy once, with the gate's commands; clippy though fmt failed, as there.
    let evidence = repo_file("scripts/evidence.py");
    for (command, gate) in [
        ("cargo fmt --check", r#"[cargo(), "fmt", "--check"]"#),
        (
            "cargo clippy --all-targets --locked -- -D warnings",
            r#"[cargo(), "clippy", "--all-targets", "--locked", "--", "-D", "warnings"]"#,
        ),
    ] {
        assert_eq!(windows.matches(command).count(), 1, "{command}: {windows}");
        assert!(
            lint.contains(&format!("        run: {command}\n")),
            "{lint}"
        );
        assert!(evidence.contains(gate), "{gate}");
    }
    assert!(
        lint.contains("        id: clippy\n        if: ${{ !cancelled() }}\n"),
        "{lint}"
    );
    let gate_runs: Vec<&str> = windows
        .lines()
        .filter(|line| line.contains("python scripts/evidence.py"))
        .collect();
    assert_eq!(gate_runs.len(), 2, "{gate_runs:?}");
    assert!(
        gate_runs.iter().all(|line| line.contains(" --no-gates ")),
        "{gate_runs:?}"
    );

    // Only to read the repository, and a group of its own, by the pull request (or the batch
    // branch, or the commit, or for another label the run).
    let run = "windows-${{ github.event.action == 'labeled' && github.event.label.name != \
               'windows' && github.run_id || github.event.pull_request.number || \
               (startsWith(github.ref, 'refs/heads/proofkin/queue/') && github.ref_name) || \
               github.sha }}";
    for (job, end) in [
        (lint, "-fmt-clippy"),
        (halves, "-half-${{ matrix.half }}"),
        (claims, "-claims"),
    ] {
        assert_eq!(job_block(job, "permissions"), ["contents: read"], "{job}");
        assert_eq!(concurrency_group(job), format!("{run}{end}"), "{job}");
    }
}

/// Issue #2059: test-windows, named as the one job that ran all the Windows tests, checks the
/// claims on both halves' JUnit files once they ran, passed or failed: not when one was
/// cancelled, as a later run for the pull request cancels them, nor when they didn't run. It
/// runs on Windows, where the claims' Windows evidence counts, and builds nothing. fmt and
/// clippy's results are its gates, a job it needs that failed fails it, and it keeps the one
/// job's report, step summary and evidence-report-windows artifact, which report-failure reads;
/// report-failure and close-failure-issue follow it.
#[test]
fn test_windows_checks_the_claims_on_both_halves_results_whenever_they_ran() {
    let windows = workflow("windows.yml");
    let claims = job(&windows, "test-windows");
    assert!(
        claims.contains("\n    needs: [fmt-clippy, test-windows-half]\n"),
        "{claims}"
    );
    assert_eq!(
        job_block(claims, "if").join(" "),
        "!cancelled() && (needs.fmt-clippy.result == 'success' \
         || needs.fmt-clippy.result == 'failure') && (needs.test-windows-half.result == 'success' \
         || needs.test-windows-half.result == 'failure')"
    );
    assert!(
        claims.contains("\n    runs-on: windows-latest\n"),
        "{claims}"
    );
    for builds in ["rust-toolchain", "rust-cache", "install-action"] {
        assert!(!claims.contains(builds), "{builds} in {claims}");
    }

    // Both halves' JUnit files, by the names the halves upload them with.
    assert!(
        claims
            .contains("          pattern: windows-tests-*\n          path: target/windows-tests\n"),
        "{claims}"
    );
    assert!(
        claims.contains(
            "python scripts/evidence.py --no-gates --gate \"fmt=$FMT\" --gate \"clippy=$CLIPPY\""
        ),
        "{claims}"
    );
    for half in [1, 2] {
        let junit = format!(
            "--test-output target/windows-tests/windows-tests-{half}/nextest/evidence/junit.xml"
        );
        assert!(claims.contains(&junit), "{junit} in {claims}");
    }
    // fmt and clippy's results, as their job's outputs.
    for line in [
        "FMT: ${{ needs.fmt-clippy.outputs.fmt }}",
        "CLIPPY: ${{ needs.fmt-clippy.outputs.clippy }}",
    ] {
        assert!(claims.contains(line), "{line:?} in {claims}");
    }
    assert_eq!(
        job_block(job(&windows, "fmt-clippy"), "outputs"),
        [
            "fmt: ${{ steps.fmt.outcome }}",
            "clippy: ${{ steps.clippy.outcome }}"
        ]
    );
    // A job it needs that failed fails it, though the results it read passed.
    let needs = &claims[claims
        .find("- name: The jobs it needs\n")
        .expect("a step that checks the jobs it needs")..];
    for line in [
        "if: ${{ !cancelled() }}",
        "FMT_CLIPPY: ${{ needs.fmt-clippy.result }}",
        "HALVES: ${{ needs.test-windows-half.result }}",
        "exit \"$failed\"",
    ] {
        assert!(needs.contains(line), "{line:?} in {needs}");
    }

    // The one job's report, step summary and artifact.
    assert!(
        claims.contains(
            "          name: evidence-report-windows\n          \
             # The report and logs, not the halves' results.\n          path: |\n            \
             target/evidence/report.*\n            target/evidence/logs/\n"
        ),
        "{claims}"
    );
    for line in [
        "summary=target/evidence/summary.md",
        "cat \"$summary\" >> \"$GITHUB_STEP_SUMMARY\"",
        "`evidence-report-windows` artifact",
    ] {
        assert!(claims.contains(line), "{line:?} in {claims}");
    }
    let report = job(&windows, "report-failure");
    assert!(
        report.contains("          pattern: evidence-report-windows\n"),
        "{report}"
    );
    for name in ["report-failure", "close-failure-issue"] {
        assert!(
            job(&windows, name).contains("\n    needs: test-windows\n"),
            "{name}"
        );
    }
}

/// Issue #2059: GitHub adds the check run of a job that needs others only once they finished,
/// as test-windows needs both halves, so between the halves' end and test-windows's start every
/// check on a pull request's head would have finished. On a pull request labeled `windows`, and
/// on a push to a merge-queue batch branch (#2780), wait-for-test-windows keeps a check of the run in progress from the run's start until GitHub
/// lists test-windows on it, by the name its check run has (test-windows, or `<calling job> /
/// test-windows` in ci.yml's call), queued, running or finished: so neither a boss on a release
/// before this one nor a merge that reads only the head's checks finds them all passed in
/// between. It only lists the run's jobs, which ci.yml's call lets it, needs nothing and
/// nothing needs it, and it never fails, ending with a warning before its job's time limit.
#[test]
fn a_pull_requests_windows_checks_keep_running_until_test_windows_is_on_the_run() {
    let windows = workflow("windows.yml");
    let wait = job(&windows, "wait-for-test-windows");

    // For a pull request labeled `windows` and a push to a batch branch only, from the run's
    // start.
    assert_eq!(
        job_block(wait, "if").join(" "),
        "(github.event_name == 'push' && startsWith(github.ref, 'refs/heads/proofkin/queue/')) \
         || (github.event_name == 'pull_request' && ((github.event.action == 'labeled' \
         && github.event.label.name == 'windows') || (github.event.action != 'labeled' \
         && contains(github.event.pull_request.labels.*.name, 'windows'))))"
    );
    assert!(!wait.contains("\n    needs:"), "{wait}");
    // Nothing waits for it: on main, where it doesn't run, the failure issue's jobs still run.
    let needs: Vec<&str> = windows
        .lines()
        .filter(|line| line.trim_start().starts_with("needs:"))
        .collect();
    assert!(
        needs
            .iter()
            .all(|line| !line.contains("wait-for-test-windows")),
        "{needs:?}"
    );
    // test-windows's check run has the name it waits for.
    assert!(
        !job(&windows, "test-windows").contains("\n    name:"),
        "test-windows keeps its job's name"
    );

    // Only to list the run's jobs, on Linux, without the repository, with a group of its own.
    assert_eq!(job_block(wait, "permissions"), ["actions: read"], "{wait}");
    assert!(
        job(&workflow("ci.yml"), "windows").contains("\n      actions: read\n"),
        "ci.yml's call lets it list the run's jobs"
    );
    assert!(wait.contains("\n    runs-on: ubuntu-latest\n"), "{wait}");
    assert!(!wait.contains("actions/checkout"), "{wait}");
    let run = "windows-${{ github.event.action == 'labeled' && github.event.label.name != \
               'windows' && github.run_id || github.event.pull_request.number || \
               (startsWith(github.ref, 'refs/heads/proofkin/queue/') && github.ref_name) || \
               github.sha }}";
    assert_eq!(concurrency_group(wait), format!("{run}-wait"), "{wait}");

    // It lists the run's jobs until test-windows, by its check run's name, is queued, running
    // or finished.
    let script = &wait[wait.find("        run: |\n").expect("a script")..];
    for line in [
        "GH_TOKEN: ${{ github.token }}",
        "jobs=\"repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID/jobs?filter=latest\
         &per_page=100\"",
        "status='.jobs[] | select(.name == \"test-windows\" or (.name | endswith(\" / \
         test-windows\"))) | .status'",
        "if found=$(timeout 60 gh api \"$jobs\" --jq \"$status\"); then",
        "*queued* | *in_progress* | *completed*)",
        "sleep 30",
    ] {
        assert!(wait.contains(line), "{line:?} in {wait}");
    }

    // It never fails: each way out is exit 0, and past its deadline, under its job's time
    // limit, it ends with a warning.
    let exits: Vec<&str> = script
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("exit"))
        .collect();
    assert_eq!(exits, ["exit 0", "exit 0"], "{script}");
    assert!(
        script.contains("deadline=$((SECONDS + 110 * 60))"),
        "{script}"
    );
    assert!(wait.contains("\n    timeout-minutes: 120\n"), "{wait}");
    let last = script.trim_end().lines().last().unwrap_or_default().trim();
    assert!(last.starts_with("echo \"::warning::"), "{script}");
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
    assert_eq!(push, ["    branches: [main, 'proofkin/queue/**']"], "{on}");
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

    // A pull request's push cancels its run in progress, and so does a batch branch's, so a
    // batch is checked once, on its head (#2780): every commit on main finishes.
    assert!(
        header.contains(
            "  cancel-in-progress: >-\n    ${{ github.event_name == 'pull_request'\n    \
             || startsWith(github.ref, 'refs/heads/proofkin/queue/') }}\n"
        ),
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

/// Issue #2324: the chat memory's strict latency gate (a probe's context built in under 150 ms
/// at p95) runs in a job of its own, ci's `latency`, for every pull request and push to main:
/// the gate alone, by the exact name of the eval module's test, in a release build, with
/// PROOFKIN_STRICT_LATENCY set, the flag without which that test measures nothing. The job reads
/// the repository only. Nothing else sets the flag, neither another job of any workflow nor the
/// claims gate, its nextest profile or cargo's config, so the test job's run of the whole suite
/// never checks the strict gate: there the context build's p95 is report-only.
#[test]
fn the_strict_latency_gate_runs_alone_in_a_release_build_in_a_job_of_its_own() {
    const GATE: &str =
        "chats::evals::a_probe_context_is_built_in_under_150_ms_at_p95_without_embeddings";
    let ci = workflow("ci.yml");
    let latency = job(&ci, "latency");
    assert!(!latency.contains("\n    if:"), "{latency}");
    assert_eq!(
        job_block(latency, "permissions"),
        ["contents: read"],
        "{latency}"
    );
    let (_, step) = latency
        .split_once("      - name: Strict latency gate (release build)\n")
        .unwrap_or_else(|| panic!("the gate's step: {latency}"));
    assert!(
        step.starts_with("        env:\n          PROOFKIN_STRICT_LATENCY: \"1\"\n"),
        "{step}"
    );
    let run = format!("\n        run: cargo test --release --locked --lib {GATE} -- --exact");
    assert!(step.contains(&run), "{run:?} in {step}");

    // The test it names is the strict gate, which measures only with the flag.
    let evals = repo_file("src/chats/evals.rs").replace("\r\n", "\n");
    let (_, name) = GATE.rsplit_once("::").unwrap();
    assert!(
        evals.contains(&format!("\n#[test]\nfn {name}() {{\n")),
        "src/chats/evals.rs has no test {name}"
    );
    assert!(evals.contains("\nconst STRICT_LATENCY: &str = \"PROOFKIN_STRICT_LATENCY\";\n"));

    let sets = |text: &str| {
        text.matches("PROOFKIN_STRICT_LATENCY:").count()
            + text.matches("PROOFKIN_STRICT_LATENCY=").count()
    };
    assert_eq!(sets(latency), 1, "{latency}");
    let workflows = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    for entry in std::fs::read_dir(workflows).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let expected = usize::from(file == "ci.yml");
        assert_eq!(sets(&workflow(&file)), expected, "{file} sets the flag");
    }
    for file in [
        "scripts/evidence.py",
        ".config/nextest.toml",
        ".cargo/config.toml",
    ] {
        assert!(
            !repo_file(file).contains("PROOFKIN_STRICT_LATENCY"),
            "{file} sets the flag"
        );
    }
    let test = job(&ci, "test");
    assert!(
        test.contains("\n        run: python3 scripts/evidence.py\n"),
        "{test}"
    );
}
