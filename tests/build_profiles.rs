//! Debug builds and tests link fast and keep readable backtraces: the profiles in Cargo.toml,
//! and the guide to setting up a Windows worker for faster builds. CI's builds are cached and
//! its tests run in parallel processes, and a push to a pull request makes one run (#1120).

use std::collections::HashMap;
use std::path::Path;

fn repo_file(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The source of the test target `target`: tests/<target>.rs, then each file it includes at its
/// top level, as tests/ui.rs does its areas' (#4944).
fn test_target_source(target: &str) -> String {
    let entry = repo_file(&format!("tests/{target}.rs")).replace("\r\n", "\n");
    let included: Vec<String> = entry
        .lines()
        .filter_map(|line| line.strip_prefix("include!(\"")?.strip_suffix("\");"))
        .map(|file| repo_file(&format!("tests/{file}")).replace("\r\n", "\n"))
        .collect();
    format!("{entry}\n{}", included.join("\n"))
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

/// Issue #4914: no build of this repository downloads the Copilot runtime, because
/// .cargo/config.toml tells copilot-sdk's build script to skip it. What that script printed is
/// compiled into the SDK this test links: only a build that fetched the runtime looks for it in
/// `COPILOT_CLI_EXTRACT_DIR`. So a child process of this test puts a runtime there, and the SDK
/// must not find it. That reads no file of the target folder, where older builds leave theirs
/// and which the CI jobs that run the tests from an archive don't have.
#[test]
fn no_build_of_this_repository_downloads_the_copilot_runtime() {
    const CHILD: &str = "PROOFKIN_TEST_SDK_RUNTIME_LOOKUP";
    if std::env::var_os(CHILD).is_some() {
        let process = copilot_sdk::SpawnedProcessOptions::new();
        let options = copilot_sdk::ClientOptions::new(copilot_sdk::ClientMode::CodingAgent)
            .with_runtime(copilot_sdk::RuntimeConnection::SpawnedStdio(process));
        let started = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(copilot_sdk::Client::start(options));
        let Err(error) = started else {
            panic!("the SDK started a runtime that isn't one");
        };
        assert!(
            matches!(error.kind(), copilot_sdk::ErrorKind::BinaryNotFound { .. }),
            "copilot-sdk was built with the runtime its build script downloads: {error}"
        );
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let wrapper = format!("copilot-runtime{}", std::env::consts::EXE_SUFFIX);
    for file in [wrapper.as_str(), "runtime.node"] {
        std::fs::write(dir.path().join(file), "not a runtime").unwrap();
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "no_build_of_this_repository_downloads_the_copilot_runtime",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("COPILOT_CLI_EXTRACT_DIR", dir.path())
        .env_remove("COPILOT_CLI_PATH")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Every build gets the setting from the repository, not from its own environment.
    let config = repo_file(".cargo/config.toml").replace("\r\n", "\n");
    let (_, env) = config
        .split_once("\n[env]\n")
        .expect("an [env] table in .cargo/config.toml");
    assert!(
        env.lines()
            .take_while(|line| !line.starts_with('['))
            .any(|line| line == "COPILOT_SKIP_CLI_DOWNLOAD = \"1\""),
        "{config}"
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
    for (file, name, run) in [
        ("ci.yml", "test-build", "cargo nextest archive --locked"),
        (
            "windows.yml",
            "test-windows-build",
            "cargo nextest archive --locked",
        ),
    ] {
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
        let evidence = steps.find(run).unwrap();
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
    for file in ["ci.yml", "windows.yml"] {
        let text = workflow(file);
        let lint = job(&text, "fmt-clippy");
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

/// The artifacts a workflow's steps upload, by name in their order. Each upload must replace what
/// an earlier attempt of the run left under its name: GitHub refuses it otherwise, so a re-run
/// could never hand on its results (#4950).
fn replacing_uploads(workflow: &str) -> Vec<&str> {
    workflow
        .split("\n      - ")
        .filter(|step| step.contains("uses: actions/upload-artifact@"))
        .map(|step| {
            let name = step
                .lines()
                .find_map(|line| line.strip_prefix("          name: "))
                .unwrap_or_else(|| panic!("an artifact's name in {step}"));
            assert!(
                step.lines().any(|line| line == "          overwrite: true"),
                "the upload of {name} replaces an earlier attempt's: {step}"
            );
            name
        })
        .collect()
}

/// Issue #4950: the job `summary` of a workflow refuses the results of a part that are older than
/// the latest attempt of the job that makes them, `part_job` with the part's number for {part}.
/// `part` records its attempt in the file `recorded`, which it uploads; `summary` names that job
/// and each part's file to scripts/evidence.py, and may list the run's jobs. Then, with the
/// summary's own arguments for the files of `parts` parts, in attempt 2 of a run that ran only
/// part 1 again: its failure from attempt 1 is refused and not reported, its failure from attempt
/// 2 is reported, and once it passed the run passes with the other parts' results from attempt 1,
/// also in an attempt 3 of the summary alone. Results without an attempt, or whose jobs GitHub
/// doesn't list, are refused. A refused part's log leaves the report, where --what-failed would
/// read its failures. GitHub lists the parts an attempt didn't run for that attempt too, and names
/// the jobs after `caller` in a called workflow.
fn summary_refuses_stale_parts(
    summary: &str,
    part: &str,
    part_job: &str,
    recorded: &str,
    parts: u32,
    caller: &str,
) {
    let step = |job: &str, holds: &str| {
        let found: Vec<&str> = job
            .split("\n      - ")
            .filter(|step| step.contains(holds))
            .collect();
        assert_eq!(found.len(), 1, "one step with {holds:?} in {job}");
        found[0].to_owned()
    };
    let job_name = part_job.replace("{part}", "${{ matrix.part }}");
    assert!(
        part.contains(&format!("\n    name: {job_name}\n")),
        "{part}"
    );
    let time = step(part, &format!("| tee {recorded}"));
    for line in [
        "\n        if: always() && env.TESTS_STARTED != ''\n",
        "\"attempt\": %d}\\n'",
        " \"$TIMEOUT_MINUTES\" \"$GITHUB_RUN_ATTEMPT\" \\\n",
    ] {
        assert!(time.contains(line), "{line:?} in {time}");
    }
    assert_eq!(
        job_block(summary, "permissions"),
        ["actions: read", "contents: read"],
        "{summary}"
    );
    let evidence = step(summary, "scripts/evidence.py --no-gates");
    for line in [
        "\n          GH_TOKEN: ${{ github.token }}\n".to_owned(),
        format!("\n          PART_JOB: \"{part_job}\"\n"),
    ] {
        assert!(evidence.contains(&line), "{line:?} in {evidence}");
    }
    let values = |flag: &str| -> Vec<String> {
        regex::Regex::new(&format!(r#"{flag} ("[^"]+"|\S+)"#))
            .unwrap()
            .captures_iter(&evidence)
            .map(|found| found[1].trim_matches('"').to_owned())
            .collect()
    };
    let outputs = values("--test-output");
    let times = values("--part-time");
    assert_eq!(outputs.len(), parts as usize, "{evidence}");
    assert_eq!(times.len(), parts as usize, "{evidence}");

    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/evidence.py");
        return;
    };
    let listed = |attempts: u32| {
        let mut jobs = Vec::new();
        for attempt in 1..=attempts {
            for number in 1..=parts {
                // Only attempt 2 ran a part again: part 1.
                let hour = if number == 1 { attempt.min(2) } else { 1 };
                jobs.push(serde_json::json!({
                    "name": format!("{caller}{}", part_job.replace("{part}", &number.to_string())),
                    "run_attempt": attempt,
                    "started_at": format!("2026-12-18T2{hour}:00:00Z"),
                }));
            }
        }
        serde_json::json!(jobs)
    };
    // Part 1's log, as the summary's step before puts it in the report.
    let log = "target/evidence/logs/test-1.log";
    assert!(summary.contains("\"target/evidence/logs/test-$part.log\""));
    let run = |attempt: Option<u32>, failed: bool, jobs: serde_json::Value| {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for script in ["scripts/evidence.py", "scripts/ci_cancelled.py"] {
            write(script, &repo_file(script));
        }
        let tests: Vec<String> = (1..=parts).map(|n| format!("lib::part_{n}")).collect();
        let claims = serde_json::json!({
            "claims": [{ "id": "PARTS", "area": "a", "claim": "All.", "tests": tests }]
        });
        write("evidence/claims.json", &claims.to_string());
        write(log, "part 1's log");
        for (at, (output, time)) in outputs.iter().zip(&times).enumerate() {
            let (attempt, end) = match (at, failed) {
                (0, true) => (attempt, "<failure>it broke</failure>"),
                (0, false) => (attempt, ""),
                _ => (Some(1), ""),
            };
            write(
                output,
                &format!(
                    "<testsuites><testsuite name=\"proofkin\"><testcase name=\"part_{}\" \
                     classname=\"proofkin\" time=\"1\">{end}</testcase></testsuite></testsuites>",
                    at + 1
                ),
            );
            let recorded = serde_json::json!({
                "seconds": 60, "timeout_minutes": 50, "attempt": attempt
            });
            write(time, &recorded.to_string());
        }
        let mut command = with_fake_gh(python, dir.path(), &serde_json::json!({ "run": jobs }));
        command.args(["scripts/evidence.py", "--no-gates"]);
        command.env("PART_JOB", part_job);
        for (flag, files) in [("--test-output", &outputs), ("--part-time", &times)] {
            for file in files {
                command.args([flag, file]);
            }
        }
        let out = command.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        (out.status.success(), dir.path().join(log).exists(), text)
    };
    let expected = format!(
        "expected attempt 2, the latest of {}",
        part_job.replace("{part}", "1")
    );
    let stale = format!("::error::stale results of part 1: recorded attempt 1, {expected}");
    let unrecorded =
        format!("::error::can't verify the results of part 1: recorded attempt none, {expected}");
    for (attempt, failed, refused) in [
        (Some(1), true, &stale),
        (Some(1), false, &stale),
        (None, true, &unrecorded),
    ] {
        let (ok, logged, text) = run(attempt, failed, listed(2));
        assert!(!ok && !logged && text.contains(refused), "{text}");
        assert_eq!(text.matches("::error::").count(), 1, "{text}");
        assert!(!text.contains("TEST FAILED"), "{text}");
    }
    // GitHub fails: no part's results can be verified.
    let (ok, logged, text) = run(Some(2), true, serde_json::Value::Null);
    assert!(!ok && !logged && !text.contains("TEST FAILED"), "{text}");
    let unread = text.lines().filter(|line| {
        line.starts_with("::error::can't verify the results of part ")
            && line.contains(": can't read this run's jobs: ")
    });
    assert_eq!(unread.count(), parts as usize, "{text}");
    let (ok, logged, text) = run(Some(2), true, listed(2));
    assert!(!ok && logged && !text.contains("::error::"), "{text}");
    assert!(
        text.contains("TEST FAILED            lib::part_1"),
        "{text}"
    );
    for attempts in [2, 3] {
        let (ok, logged, text) = run(Some(2), false, listed(attempts));
        assert!(ok && logged && !text.contains("::error::"), "{text}");
    }
}

#[test]
fn linux_shares_one_test_build_and_requires_every_partition_for_the_claims() {
    let ci = workflow("ci.yml");
    let build = job(&ci, "test-build");
    let parts = job(&ci, "test-part");
    let join = job(&ci, "test");
    assert_eq!(
        replacing_uploads(&ci),
        [
            "linux-test-build",
            "linux-results-build",
            "linux-results-${{ matrix.part }}",
            "evidence-report",
        ]
    );
    let recorded = "target/nextest/evidence/part-time.json";
    summary_refuses_stale_parts(join, parts, "test (part {part})", recorded, 3, "");
    for part in 1..=3 {
        assert!(join.contains(&format!(
            "--part-time target/results/linux-results-{part}/part-time.json"
        )));
    }
    // The timeout it records is its Tests step's.
    assert!(parts.contains("(part ${{ matrix.part }} of 3)\n        timeout-minutes: 50\n"));
    assert!(parts.contains("\n          TIMEOUT_MINUTES: 50\n"));
    assert_eq!(ci.matches("cargo nextest archive ").count(), 1);
    // One Cargo job made the build alone slower than the old build and tests together.
    assert!(!ci.contains("CARGO_BUILD_JOBS"));
    assert!(build.contains("cargo nextest list --locked --profile evidence"));
    assert!(build.contains("name: linux-results-build"));
    assert!(build.contains("target/evidence/tests.json"));
    assert!(build.contains("evidence.split_by_time(tests, times, 3)"));
    assert!(parts.contains("needs: test-build"));
    assert!(parts.contains("fail-fast: false"));
    assert!(parts.contains("part: [1, 2, 3]"));
    for steps in [build, parts] {
        assert!(steps.contains("name: linux-test-build"));
    }
    // report-failure's --what-failed runs no tests and matches no claims (#4336): it needs no cap.
    let running = ci.replace("python3 scripts/evidence.py --what-failed ", "");
    for step in running.split("\n      - ") {
        if [
            "cargo nextest ",
            "cargo test ",
            "cargo clippy ",
            "python3 scripts/evidence.py ",
        ]
        .iter()
        .any(|command| step.contains(command))
        {
            assert!(
                step.contains("shell: bash scripts/ci_capped.sh {0}"),
                "{step}"
            );
        }
    }
    assert!(parts.contains("tool: cargo-nextest"));
    assert!(parts.contains("cargo nextest run --archive-file"));
    assert!(parts.contains("--config-file \"$build/part-${{ matrix.part }}.toml\""));
    assert!(parts.contains("--partition count:${{ matrix.part }}/3"));
    assert!(parts.contains("name: linux-results-${{ matrix.part }}"));
    assert!(parts.contains("path: target/nextest/evidence/"));

    // Even complete, passing JUnit files can't excuse a cancelled or failed job.
    assert!(!join.contains("\n    name:"));
    assert!(join.contains(
        "\n    needs: [changes, skill-tests, fmt-clippy, test-build, test-part]\n    if: always()\n"
    ));
    // The fast path's skill-tests checks only the claims' ids (#4473): the claims are matched on
    // the tests' results once, here.
    let ids_only = "python3 scripts/evidence.py --ids-only\n";
    assert_eq!(running.matches(ids_only).count(), 1);
    assert!(job(&ci, "skill-tests").contains(ids_only));
    let matching = running.replace(ids_only, "");
    assert_eq!(matching.matches("python3 scripts/evidence.py ").count(), 1);
    assert!(join.contains("python3 scripts/evidence.py --no-gates"));
    for (name, var) in [
        ("fmt-clippy", "GATES"),
        ("test-build", "BUILD"),
        ("test-part", "PARTS"),
    ] {
        assert!(join.contains(&format!("{var}: ${{{{ needs.{name}.result }}}}")));
        assert!(join.contains(&format!("--gate \"{name}=${var}\"")));
    }
    assert!(join.contains("pattern: linux-results-*"));
    assert!(join.contains("--test-list target/results/linux-results-build/tests.json"));
    for part in 1..=3 {
        assert!(join.contains(&format!(
            "--test-output target/results/linux-results-{part}/junit.xml"
        )));
    }
    assert!(join.contains("--save-times target/test-times/linux.json"));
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
        "changes",
        "skill-tests",
        "fmt-clippy",
        "test-windows-times",
        "test-windows-build",
        "test-windows-part",
        "wait-for-test-windows",
        "test-windows",
    ];
    for name in
        windows_jobs
            .into_iter()
            .chain(["save-test-times", "report-failure", "close-failure-issue"])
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

    // The jobs that start a run, fmt and clippy, the test times, the build and the parts of the
    // tests, run for the `windows` label only; test-windows runs after them.
    for name in [
        "fmt-clippy",
        "test-windows-times",
        "test-windows-build",
        "test-windows-part",
    ] {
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
    // (the test above checks it grants what each job asks for). Not success(): that counts
    // changes too, which is skipped on main (#4473).
    assert_a_pass_on_main_closes_the_failure_issue(
        &workflow("windows.yml"),
        "test-windows",
        "!cancelled() && needs.test-windows.result == 'success'",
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

/// Issues #2059, #2883 and #4336: the Windows tests run in five parts at once, each a job of its
/// own on Windows, wherever the one test job ran them (the test above checks the events): split by
/// the latest times main recorded (`--split 5 --times`), which test-windows-times hands
/// test-windows-build as one artifact, through the claims gate as before, with its nextest
/// profile and as many tests at once (nextest's default). Every part runs to the end though one
/// fails, and each uploads its nextest JUnit file. fmt and clippy run once, in a job of their
/// own, with the gate's commands. Each job asks only to read the repository, and has a
/// concurrency group of its own, so the jobs of one run never cancel each other.
#[test]
fn the_windows_tests_run_in_five_parts_split_by_mains_latest_times_and_fmt_and_clippy_once() {
    let windows = workflow("windows.yml");
    let lint = job(&windows, "fmt-clippy");
    let build = job(&windows, "test-windows-build");
    let parts = job(&windows, "test-windows-part");
    let claims = job(&windows, "test-windows");
    let times = job(&windows, "test-windows-times");
    assert_eq!(
        replacing_uploads(&windows),
        [
            "windows-test-times-from-main",
            "windows-test-build",
            "windows-tests-${{ matrix.part }}",
            "windows-test-times",
            "evidence-report-windows",
        ]
    );

    // Five parts at once, split by time, through the gate without its gates.
    let strategy = job_block(parts, "strategy");
    for line in ["fail-fast: false", "part: [1, 2, 3, 4, 5]"] {
        assert!(strategy.contains(&line), "{line:?} in {parts}");
    }
    assert!(
        parts.contains(
            "\n        run: python scripts/evidence.py --no-gates --partition \
             time:${{ matrix.part }}/5 --archive \"$RUNNER_TEMP/windows-tests\"\n"
        ),
        "{parts}"
    );
    assert!(
        build.contains(
            "\n        run: python scripts/evidence.py --split 5 --archive \
             \"$RUNNER_TEMP/windows-tests\" --times test-times/windows.json\n"
        ),
        "{build}"
    );
    assert!(
        parts.contains("- name: Tests (part ${{ matrix.part }} of 5)\n"),
        "{parts}"
    );
    let nextest = repo_file(".config/nextest.toml");
    for threads in ["test-threads", "TEST_THREADS"] {
        assert!(!parts.contains(threads), "{parts}");
        assert!(!nextest.contains(threads), "{nextest}");
    }

    // The build splits them once for every part, by main's latest times, restored from the
    // Actions cache by test-windows-times, which never fails the run, and handed on as one
    // artifact.
    assert!(
        build.contains("\n    needs: [changes, test-windows-times]\n"),
        "{build}"
    );
    let restore = &times[times
        .find("uses: actions/cache/restore@v5\n")
        .expect("a restore of main's times")..];
    assert!(
        restore.contains(
            "          path: test-times\n          \
             key: windows-test-times-${{ github.run_id }}-${{ github.run_attempt }}\n          \
             restore-keys: windows-test-times-\n"
        ),
        "{restore}"
    );
    assert_eq!(
        times.matches("continue-on-error: true").count(),
        2,
        "{times}"
    );
    assert!(
        times.contains("\n      found: ${{ steps.hand.outcome == 'success' }}\n"),
        "{times}"
    );
    assert!(
        times.contains(
            "        if: steps.restore.outputs.cache-matched-key != ''\n        \
             continue-on-error: true\n        uses: actions/upload-artifact@v7\n        with:\n          \
             name: windows-test-times-from-main\n          path: test-times/windows.json\n"
        ),
        "{times}"
    );
    assert!(
        build.contains(
            "        if: needs.test-windows-times.outputs.found == 'true'\n        \
             uses: actions/download-artifact@v8\n        with:\n          \
             name: windows-test-times-from-main\n          path: test-times\n"
        ),
        "{build}"
    );
    assert!(
        build.find("name: windows-test-times-from-main") < build.find("scripts/evidence.py"),
        "{build}"
    );

    // Its JUnit file, where nextest writes it under CARGO_TARGET_DIR, by the part's name, though
    // its tests failed.
    assert!(
        parts.contains("\n      CARGO_TARGET_DIR: target\n"),
        "{parts}"
    );
    let upload = &parts[parts
        .find("- name: Upload the part's results\n")
        .expect("an upload of the part's results")..];
    assert!(
        upload.contains(
            "        if: always()\n        uses: actions/upload-artifact@v7\n        with:\n          \
             name: windows-tests-${{ matrix.part }}\n          path: |\n            \
             target/nextest/evidence/junit.xml\n            target/evidence/part-time.json\n"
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
    // The fast path's skill-tests checks only the claims' ids (#4473), and --split only lists
    // the tests: it runs no gates.
    let (ids_only, gate_runs): (Vec<&str>, Vec<&str>) = windows
        .lines()
        .filter(|line| line.contains("python scripts/evidence.py") && !line.contains(" --split "))
        .partition(|line| line.ends_with(" --ids-only"));
    assert_eq!(ids_only.len(), 1, "{ids_only:?}");
    assert!(job(&windows, "skill-tests").contains(ids_only[0]));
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
        (times, "-times"),
        (build, "-build"),
        (parts, "-part-${{ matrix.part }}"),
        (job(&windows, "skill-tests"), "-skill-tests"),
    ] {
        assert_eq!(job_block(job, "permissions"), ["contents: read"], "{job}");
        assert_eq!(concurrency_group(job), format!("{run}{end}"), "{job}");
    }
    // test-windows lists the run's jobs too (#4950): the test of its claims checks that.
    assert_eq!(concurrency_group(claims), format!("{run}-claims"));
    let changes = job(&windows, "changes");
    assert_eq!(
        job_block(changes, "permissions"),
        ["contents: read"],
        "{changes}"
    );
    assert_eq!(concurrency_group(changes), format!("{run}-changes"));
    let save = job(&windows, "save-test-times");
    assert_eq!(job_block(save, "permissions"), ["contents: read"], "{save}");
}

/// Issue #4567: part 3's 50 minutes ran out, twice, before its first test, as every part compiled,
/// linked and listed all the tests within them. test-windows-build does it once, each step under
/// a time limit of its own, and hands the parts its folder as one artifact, though a download
/// needs a second try. The parts start only once it passed, install no Rust, restore no cache
/// and run from that folder, in the target/ the tests were built in.
#[test]
fn the_windows_parts_run_the_tests_one_job_built_and_compile_none_within_their_time() {
    let windows = workflow("windows.yml");
    let build = job(&windows, "test-windows-build");
    let parts = job(&windows, "test-windows-part");
    let step = |job: &str, start: &str| {
        job.split("\n      - ")
            .find(|step| step.starts_with(start))
            .unwrap_or_else(|| panic!("a step {start:?} in {job}"))
            .to_string()
    };
    let minutes = |text: &str| -> u32 {
        text.lines()
            .find_map(|line| line.trim().strip_prefix("timeout-minutes: "))
            .unwrap_or_else(|| panic!("a time limit in {text}"))
            .parse()
            .unwrap()
    };

    // Built, listed and shared once, in that order, each within its own time.
    assert_eq!(windows.matches("cargo nextest archive ").count(), 1);
    assert_eq!(windows.matches(" --split ").count(), 1);
    let steps = [
        (
            "name: Build the Windows tests once\n",
            "cargo nextest archive --locked --archive-file \
             \"$RUNNER_TEMP/windows-tests/tests.tar.zst\"",
        ),
        (
            "name: List the tests and split them by time\n",
            "scripts/evidence.py --split 5 --archive \"$RUNNER_TEMP/windows-tests\"",
        ),
        (
            "name: Share the tests with the parts\n",
            "name: windows-test-build\n          path: ${{ runner.temp }}/windows-tests/\n",
        ),
    ];
    let mut limits = 0;
    let mut after = 0;
    for (name, does) in steps {
        let each = step(build, name);
        assert!(each.contains(does), "{does:?} in {each}");
        limits += minutes(&each);
        let at = build.find(name).unwrap();
        assert!(at > after, "{name:?} in its order in {build}");
        after = at;
    }
    assert!(
        minutes(build) > limits,
        "the job's limit leaves its steps their {limits} minutes: {build}"
    );
    // The library's unit tests take the most memory to compile: nothing compiles beside them.
    let compile = step(build, "name: Build the Windows tests once\n");
    let first = compile.find("cargo test --locked --no-run --lib\n");
    assert!(
        first.is_some() && first < compile.find("cargo nextest archive "),
        "{compile}"
    );

    // The parts wait for it, and have nothing to compile or list with.
    assert!(
        parts.contains("\n    needs: test-windows-build\n"),
        "{parts}"
    );
    for builds in ["rust-toolchain", "rust-cache", "cargo ", "--times"] {
        assert!(!parts.contains(builds), "{builds:?} in {parts}");
    }
    let download = "uses: actions/download-artifact@v8\n        with:\n          \
                    name: windows-test-build\n          path: ${{ runner.temp }}/windows-tests";
    let first = step(parts, "name: Download the tests\n");
    assert!(first.contains(download), "{first}");
    assert!(
        first.contains("        id: archive\n") && first.contains("continue-on-error: true\n"),
        "{first}"
    );
    let again = step(parts, "name: Download the tests again\n");
    assert!(again.contains(download), "{again}");
    assert!(
        again.contains("        if: steps.archive.outcome == 'failure'\n"),
        "{again}"
    );
    let tests = step(parts, "name: Tests (part ");
    assert!(
        tests.contains(" --archive \"$RUNNER_TEMP/windows-tests\""),
        "{tests}"
    );
    assert_eq!(minutes(&tests), 50, "{tests}");
    // Test binaries name files by where they were built.
    for job in [build, parts] {
        assert!(job.contains("\n      CARGO_TARGET_DIR: target\n"), "{job}");
        assert!(job.contains("\n    runs-on: windows-latest\n"), "{job}");
    }
}

/// Issue #4336: each part records how long its Tests step took, from just before it to just
/// after, though it failed or timed out, with that step's own timeout: the two copies of the
/// timeout in windows.yml agree, and the job's leaves room for the steps around it.
#[test]
fn each_windows_part_records_its_time_with_the_timeout_its_tests_step_has() {
    let windows = workflow("windows.yml");
    let parts = job(&windows, "test-windows-part");
    let steps: Vec<&str> = parts.split("\n      - ").collect();
    let at = |name: &str| {
        steps
            .iter()
            .position(|step| step.starts_with(&format!("name: {name}")))
            .unwrap_or_else(|| panic!("a step {name:?} in {parts}"))
    };
    let tests = at("Tests (part ");
    assert_eq!(at("When the tests start\n") + 1, tests);
    assert_eq!(at("The part's time\n"), tests + 1);
    assert!(
        steps[tests - 1].contains("\"TESTS_STARTED=$(date +%s)\" >> \"$GITHUB_ENV\""),
        "{parts}"
    );
    let time = steps[tests + 1];
    assert!(
        time.contains("\n        if: always() && env.TESTS_STARTED != ''\n"),
        "{time}"
    );
    assert!(time.contains("target/evidence/part-time.json"), "{time}");

    let minutes = |text: &str, key: &str| -> u32 {
        let line = text
            .lines()
            .find_map(|line| line.trim().strip_prefix(key))
            .unwrap_or_else(|| panic!("{key} in {text}"));
        line.trim().parse().unwrap()
    };
    let timeout = minutes(steps[tests], "timeout-minutes:");
    assert_eq!(minutes(time, "TIMEOUT_MINUTES:"), timeout, "{parts}");
    assert!(minutes(steps[0], "timeout-minutes:") > timeout, "{parts}");
}

/// Issues #2059 and #2883: test-windows, named as the one job that ran all the Windows tests,
/// checks the claims on every part's JUnit file whatever the parts ended with, on every event
/// they run for. It runs on Windows, where the claims' Windows evidence counts, and builds
/// nothing. fmt and clippy's results are its gates, a job it needs that didn't pass (failed,
/// cancelled or skipped) fails it, also in a cancelled run, and it keeps the one
/// job's report, step summary and evidence-report-windows artifact, which report-failure reads;
/// report-failure and close-failure-issue follow it. It saves every test's time from the parts'
/// JUnit files and uploads them, and on main save-test-times keeps them in the Actions cache.
#[test]
fn test_windows_checks_the_claims_on_every_parts_results_and_records_the_tests_times() {
    let windows = workflow("windows.yml");
    let claims = job(&windows, "test-windows");
    assert!(
        claims.contains(
            "\n    needs: [changes, skill-tests, fmt-clippy, test-windows-build, \
             test-windows-part]\n"
        ),
        "{claims}"
    );
    assert_eq!(
        job_block(claims, "if").join(" "),
        "always() && (github.event_name != 'pull_request' \
         || (github.event.action == 'labeled' && github.event.label.name == 'windows') \
         || (github.event.action != 'labeled' \
         && contains(github.event.pull_request.labels.*.name, 'windows')))"
    );
    assert!(
        claims.contains("\n    runs-on: windows-latest\n"),
        "{claims}"
    );
    for builds in ["rust-toolchain", "rust-cache", "install-action"] {
        assert!(!claims.contains(builds), "{builds} in {claims}");
    }

    // Every part's JUnit file, by the names the parts upload them with.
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
    for part in 1..=5 {
        let folder = format!("target/windows-tests/windows-tests-{part}");
        for file in [
            format!("--test-output {folder}/nextest/evidence/junit.xml"),
            format!("--part-time {folder}/evidence/part-time.json"),
        ] {
            assert!(claims.contains(&file), "{file} in {claims}");
        }
    }
    assert!(
        !claims.contains("windows-tests-6"),
        "as many parts as the matrix has: {claims}"
    );
    assert!(claims.contains("for part in 1 2 3 4 5; do\n"), "{claims}");
    // Named as in ci's call of this workflow.
    summary_refuses_stale_parts(
        claims,
        job(&windows, "test-windows-part"),
        "test-windows (part {part})",
        "target/evidence/part-time.json",
        5,
        "windows / ",
    );
    // The run's ref, by which only main's summary says that a part came close to its timeout.
    assert!(claims.contains(" --ref \"$GITHUB_REF\" \\\n"), "{claims}");

    // Every test's time, uploaded though tests failed, and kept from main only.
    assert!(
        claims.contains(" \\\n            --save-times target/test-times/windows.json\n"),
        "{claims}"
    );
    assert!(
        claims.contains("\n      times: ${{ steps.times.outcome }}\n"),
        "{claims}"
    );
    assert!(
        claims.contains(
            "        id: times\n        \
             if: ${{ !cancelled() && hashFiles('target/test-times/windows.json') != '' }}\n        \
             uses: actions/upload-artifact@v7\n        with:\n          \
             name: windows-test-times\n          path: target/test-times/windows.json\n"
        ),
        "{claims}"
    );
    let save = job(&windows, "save-test-times");
    assert!(save.contains("\n    needs: test-windows\n"), "{save}");
    assert!(
        save.contains(
            "          name: windows-test-times\n          path: test-times\n      \
             - name: Save them for the next runs\n        uses: actions/cache/save@v5\n        \
             with:\n          path: test-times\n          \
             key: windows-test-times-${{ github.run_id }}-${{ github.run_attempt }}\n"
        ),
        "{save}"
    );
    assert!(save.contains("\n    runs-on: ubuntu-latest\n"), "{save}");
    assert!(
        job(&windows, "test-windows-times").contains("\n    runs-on: ubuntu-latest\n"),
        "saved and restored on one OS"
    );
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
    // A job it needs that didn't pass fails it, though the results it read passed.
    let needs = &claims[claims
        .find("- name: The jobs it needs\n")
        .expect("a step that checks the jobs it needs")..];
    for line in [
        "if: always()",
        "FMT_CLIPPY: ${{ needs.fmt-clippy.result }}",
        "BUILD: ${{ needs.test-windows-build.result }}",
        "PARTS: ${{ needs.test-windows-part.result }}",
        "if [ \"$BUILD\" != success ]; then",
        // The job the failure is about: the parts were only skipped.
        "echo \"::error::the build of the tests (test-windows-build) ended: $BUILD\"",
        "if [ \"$PARTS\" != success ]; then",
        "exit \"$failed\"",
    ] {
        assert!(needs.contains(line), "{line:?} in {needs}");
    }

    // The one job's report, step summary and artifact.
    assert!(
        claims.contains(
            "          name: evidence-report-windows\n          \
             # The report and logs, not the parts' results.\n          path: |\n            \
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
    assert!(
        report.contains(
            "\n    needs: [fmt-clippy, test-windows-build, test-windows-part, test-windows]\n"
        ),
        "{report}"
    );
    assert!(
        job(&windows, "close-failure-issue").contains("\n    needs: test-windows\n"),
        "close-failure-issue"
    );
}

/// A value of a GitHub Actions expression.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Bool(bool),
    Text(String),
    List(Vec<Value>),
}

impl Value {
    fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Text(text) => !text.is_empty(),
            Value::List(_) => true,
        }
    }

    fn text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(value) => value.to_string(),
            Value::Text(text) => text.clone(),
            Value::List(_) => "Array".to_string(),
        }
    }

    /// GitHub's ==, for the values the workflows compare: text without regard to case, and
    /// null as ''.
    fn equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::List(_), _) | (_, Value::List(_)) => false,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Bool(_), _) | (_, Value::Bool(_)) => false,
            _ => self.text().eq_ignore_ascii_case(&other.text()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Op(&'static str),
    Text(String),
    Name(String),
}

fn expression_tokens(expression: &str) -> Vec<Token> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let op = match (c, chars.get(i + 1)) {
            ('&', Some('&')) => Some("&&"),
            ('|', Some('|')) => Some("||"),
            ('=', Some('=')) => Some("=="),
            ('!', Some('=')) => Some("!="),
            ('!', _) => Some("!"),
            ('(', _) => Some("("),
            (')', _) => Some(")"),
            (',', _) => Some(","),
            _ => None,
        };
        if let Some(op) = op {
            tokens.push(Token::Op(op));
            i += op.len();
        } else if c == '\'' {
            let mut text = String::new();
            i += 1;
            loop {
                match (chars.get(i), chars.get(i + 1)) {
                    (Some('\''), Some('\'')) => {
                        text.push('\'');
                        i += 2;
                    }
                    (Some('\''), _) => {
                        i += 1;
                        break;
                    }
                    (Some(other), _) => {
                        text.push(*other);
                        i += 1;
                    }
                    (None, _) => panic!("an unclosed string in {expression}"),
                }
            }
            tokens.push(Token::Text(text));
        } else if c.is_ascii_alphanumeric() || c == '_' {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || "_-.*".contains(*c))
            {
                i += 1;
            }
            tokens.push(Token::Name(chars[start..i].iter().collect()));
        } else {
            panic!("{c:?} in {expression}");
        }
    }
    tokens
}

/// Evaluates the GitHub Actions expressions the Windows workflow's job conditions use: !, ==,
/// !=, &&, ||, parentheses, '' strings, context names, always(), cancelled(), failure(),
/// startsWith and contains.
struct Expression<'a> {
    tokens: Vec<Token>,
    at: usize,
    context: &'a HashMap<&'a str, Value>,
    cancelled: bool,
    failed: bool,
}

impl Expression<'_> {
    fn eat(&mut self, op: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some(Token::Op(o)) if *o == op);
        if found {
            self.at += 1;
        }
        found
    }

    fn or(&mut self) -> Value {
        let mut left = self.and();
        while self.eat("||") {
            let right = self.and();
            if !left.truthy() {
                left = right;
            }
        }
        left
    }

    fn and(&mut self) -> Value {
        let mut left = self.compare();
        while self.eat("&&") {
            let right = self.compare();
            if left.truthy() {
                left = right;
            }
        }
        left
    }

    fn compare(&mut self) -> Value {
        let mut left = self.unary();
        loop {
            let equal = if self.eat("==") {
                true
            } else if self.eat("!=") {
                false
            } else {
                return left;
            };
            let right = self.unary();
            left = Value::Bool(left.equals(&right) == equal);
        }
    }

    fn unary(&mut self) -> Value {
        if self.eat("!") {
            return Value::Bool(!self.unary().truthy());
        }
        self.primary()
    }

    fn primary(&mut self) -> Value {
        let token = self.tokens.get(self.at).cloned().expect("a value");
        self.at += 1;
        match token {
            Token::Op("(") => {
                let value = self.or();
                assert!(self.eat(")"), "a ) at {}", self.at);
                value
            }
            Token::Text(text) => Value::Text(text),
            Token::Name(name) if self.eat("(") => {
                let mut args = Vec::new();
                while !self.eat(")") {
                    args.push(self.or());
                    self.eat(",");
                }
                self.call(&name, &args)
            }
            Token::Name(name) => match name.as_str() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                "null" => Value::Null,
                _ => self
                    .context
                    .get(name.as_str())
                    .cloned()
                    .unwrap_or(Value::Null),
            },
            Token::Op(op) => panic!("{op} where a value goes"),
        }
    }

    fn call(&self, name: &str, args: &[Value]) -> Value {
        let lower = |value: &Value| value.text().to_lowercase();
        match (name, args) {
            ("always", []) => Value::Bool(true),
            ("cancelled", []) => Value::Bool(self.cancelled),
            ("failure", []) => Value::Bool(self.failed),
            ("startsWith", [text, start]) => Value::Bool(lower(text).starts_with(&lower(start))),
            ("contains", [Value::List(items), item]) => {
                Value::Bool(items.iter().any(|each| each.equals(item)))
            }
            ("contains", [text, part]) => Value::Bool(lower(text).contains(&lower(part))),
            _ => panic!("{name}({args:?})"),
        }
    }
}

/// Whether the expression `expression` (in `${{ }}` or not) is true in `context`, with
/// cancelled() `cancelled`.
fn holds(expression: &str, context: &HashMap<&str, Value>, cancelled: bool) -> bool {
    holds_after(expression, context, cancelled, false)
}

/// [`holds`], with failure() `failed`.
fn holds_after(
    expression: &str,
    context: &HashMap<&str, Value>,
    cancelled: bool,
    failed: bool,
) -> bool {
    let expression = expression.trim();
    let expression = expression
        .strip_prefix("${{")
        .and_then(|inner| inner.strip_suffix("}}"))
        .unwrap_or(expression);
    let mut parsed = Expression {
        tokens: expression_tokens(expression),
        at: 0,
        context,
        cancelled,
        failed,
    };
    let value = parsed.or();
    assert_eq!(parsed.at, parsed.tokens.len(), "all of {expression}");
    value.truthy()
}

/// An event a windows.yml run can have, and which of its jobs that start a run should run.
struct WindowsEvent {
    what: &'static str,
    name: &'static str,
    git_ref: &'static str,
    action: Option<&'static str>,
    label: Option<&'static str>,
    labels: &'static [&'static str],
    runs: bool,
    waits: bool,
}

/// Issue #2883: with the tests in parts split by main's times, the Windows jobs still run
/// for the events they ran for: test-windows-times, the build, the parts and fmt-clippy run alike
/// on pushes to main and batch branches, nightly, by hand, and on pull requests labeled `windows`
/// (as the label is added or from ci's call), and not for another label or without it. The build
/// runs though test-windows-times failed (then it splits by name), and not once the run is
/// cancelled, nor once a newer run cancelled test-windows-times. The parts run only once the
/// build passed (#4567). test-windows, the one
/// aggregate, runs on the same events whatever fmt-clippy and
/// the parts ended with, also once the run is cancelled, so a failed, cancelled or skipped part
/// fails it rather than skip it, and every job needs exactly the jobs it reads. Its last step
/// fails it unless both passed. save-test-times keeps the times
/// only on main, only once test-windows uploaded them, and not when the run was cancelled.
#[test]
fn the_windows_jobs_run_for_the_same_events_and_times_are_kept_only_from_main() {
    let windows = workflow("windows.yml");
    let condition = |name: &str| job_block(job(&windows, name), "if").join(" ");
    let text = |value: &str| Value::Text(value.to_string());
    // A pull request's jobs that start a run run, and wait-for-test-windows waits, alike.
    let pull_request = |what: &'static str,
                        action: &'static str,
                        label: Option<&'static str>,
                        labels: &'static [&'static str],
                        runs: bool| WindowsEvent {
        what,
        name: "pull_request",
        git_ref: "refs/pull/5/merge",
        action: Some(action),
        label,
        labels,
        runs,
        waits: runs,
    };
    let push =
        |what: &'static str, name: &'static str, git_ref: &'static str, waits: bool| WindowsEvent {
            what,
            name,
            git_ref,
            action: None,
            label: None,
            labels: &[],
            runs: true,
            waits,
        };
    let events = [
        push("a push to main", "push", "refs/heads/main", false),
        push(
            "a push to a batch branch",
            "push",
            "refs/heads/proofkin/queue/7",
            true,
        ),
        push("the nightly run", "schedule", "refs/heads/main", false),
        push(
            "a run by hand",
            "workflow_dispatch",
            "refs/heads/topic",
            false,
        ),
        pull_request(
            "a push to a pull request labeled windows (ci's call)",
            "synchronize",
            None,
            &["windows"],
            true,
        ),
        pull_request(
            "the windows label added",
            "labeled",
            Some("windows"),
            &["windows"],
            true,
        ),
        pull_request(
            "another label added",
            "labeled",
            Some("docs"),
            &["windows", "docs"],
            false,
        ),
        pull_request(
            "a push to a pull request without the label",
            "synchronize",
            None,
            &["docs"],
            false,
        ),
    ];
    let results = ["success", "failure", "cancelled", "skipped"];
    for event in &events {
        let what = event.what;
        let mut context: HashMap<&str, Value> = HashMap::from([
            ("github.event_name", text(event.name)),
            ("github.ref", text(event.git_ref)),
            (
                "github.event.action",
                event.action.map_or(Value::Null, text),
            ),
            (
                "github.event.label.name",
                event.label.map_or(Value::Null, text),
            ),
        ]);
        if event.name == "pull_request" {
            context.insert(
                "github.event.pull_request.labels.*.name",
                Value::List(event.labels.iter().map(|label| text(label)).collect()),
            );
        }
        for name in ["fmt-clippy", "test-windows-times", "test-windows-build"] {
            assert_eq!(
                holds(&condition(name), &context, false),
                event.runs,
                "{name} on {what}"
            );
        }
        // The build splits by name though test-windows-times failed, and doesn't start once a
        // newer run cancelled that job: it would cancel the newer run's build.
        for times in ["success", "failure", "cancelled"] {
            context.insert("needs.test-windows-times.result", text(times));
            assert_eq!(
                holds(&condition("test-windows-build"), &context, false),
                event.runs && times != "cancelled",
                "the build on {what} after test-windows-times {times}"
            );
        }
        for build in results {
            context.insert("needs.test-windows-build.result", text(build));
            assert_eq!(
                holds(&condition("test-windows-part"), &context, false),
                event.runs && build == "success",
                "the parts on {what} after test-windows-build {build}"
            );
        }
        context.insert("needs.test-windows-build.result", text("success"));
        for name in ["test-windows-build", "test-windows-part"] {
            assert!(
                !holds(&condition(name), &context, true),
                "no {name} once {what}'s run is cancelled"
            );
        }
        assert_eq!(
            holds(&condition("wait-for-test-windows"), &context, false),
            event.waits,
            "wait-for-test-windows on {what}"
        );

        for fmt in results {
            for parts in results {
                context.insert("needs.fmt-clippy.result", text(fmt));
                context.insert("needs.test-windows-part.result", text(parts));
                for cancelled in [false, true] {
                    assert_eq!(
                        holds(&condition("test-windows"), &context, cancelled),
                        event.runs,
                        "test-windows on {what} after fmt-clippy {fmt} and the parts {parts}, \
                         cancelled {cancelled}"
                    );
                }
            }
        }
        for times in ["success", "failure", "skipped", ""] {
            context.insert("needs.test-windows.outputs.times", text(times));
            for cancelled in [false, true] {
                assert_eq!(
                    holds(&condition("save-test-times"), &context, cancelled),
                    event.git_ref == "refs/heads/main" && times == "success" && !cancelled,
                    "save-test-times on {what} with the times' upload {times:?}, \
                     cancelled {cancelled}"
                );
            }
        }
    }
    // !cancelled() makes GitHub run the build though test-windows-times failed, and then the
    // parts, which a failure earlier in the chain would skip too.
    for (name, start) in [
        (
            "test-windows-build",
            "!cancelled() && needs.test-windows-times.result != 'cancelled' && (",
        ),
        (
            "test-windows-part",
            "!cancelled() && needs.test-windows-build.result == 'success' && (",
        ),
    ] {
        let condition = condition(name);
        assert!(condition.starts_with(start), "{condition}");
    }

    // Each job needs every job whose results or outputs it reads.
    let jobs = &windows[workflow_header(&windows).len()..];
    let names: Vec<&str> = jobs
        .lines()
        .filter_map(|line| line.strip_prefix("  ")?.strip_suffix(':'))
        .filter(|name| !name.starts_with([' ', '#']))
        .collect();
    assert!(names.contains(&"save-test-times"), "{names:?}");
    for name in &names {
        let each = job(&windows, name);
        let needs = each
            .lines()
            .find_map(|line| line.strip_prefix("    needs: "))
            .unwrap_or_default();
        let needs: Vec<&str> = needs
            .trim_matches(['[', ']'])
            .split(',')
            .map(str::trim)
            .filter(|need| !need.is_empty())
            .collect();
        for need in &needs {
            assert!(
                names.contains(need),
                "{name} needs {need}, a job of the workflow"
            );
        }
        for (at, _) in each.match_indices("needs.") {
            let read = &each[at + "needs.".len()..];
            let read = &read[..read.find('.').unwrap_or(read.len())];
            assert!(
                needs.contains(&read) || (read == "*" && !needs.is_empty()),
                "{name} reads needs.{read} without needing it"
            );
        }
    }
}

/// Issue #2059: GitHub adds the check run of a job that needs others only once they finished,
/// as test-windows needs every part, so between the parts' end and test-windows's start every
/// check on a pull request's head would have finished. On a pull request labeled `windows`, and
/// on a push to a merge-queue batch branch (#2780), wait-for-test-windows keeps a check of the
/// run in progress, from when the changes job decided on the full run (#4473), until GitHub
/// lists test-windows on it, by the name its check run has (test-windows, or `<calling job> /
/// test-windows` in ci.yml's call), queued, running or finished: so neither a boss on a release
/// before this one nor a merge that reads only the head's checks finds them all passed in
/// between. It only lists the run's jobs, which ci.yml's call lets it, needs only changes and
/// nothing needs it, and it never fails, ending with a warning before its job's time limit.
#[test]
fn a_pull_requests_windows_checks_keep_running_until_test_windows_is_on_the_run() {
    let windows = workflow("windows.yml");
    let wait = job(&windows, "wait-for-test-windows");

    // For a pull request labeled `windows` and a push to a batch branch only, as soon as the
    // changes job decided on the full run.
    assert_eq!(
        job_block(wait, "if").join(" "),
        "!cancelled() && needs.changes.result != 'cancelled' \
         && (needs.changes.result != 'success' || (needs.changes.outputs.skills-only != 'true' \
         && needs.changes.outputs.version-bump != 'true')) \
         && ((github.event_name == 'push' \
         && startsWith(github.ref, 'refs/heads/proofkin/queue/')) \
         || (github.event_name == 'pull_request' && ((github.event.action == 'labeled' \
         && github.event.label.name == 'windows') || (github.event.action != 'labeled' \
         && contains(github.event.pull_request.labels.*.name, 'windows')))))"
    );
    assert!(wait.contains("\n    needs: changes\n"), "{wait}");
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
        script.contains("deadline=$((SECONDS + 170 * 60))"),
        "{script}"
    );
    assert!(wait.contains("\n    timeout-minutes: 180\n"), "{wait}");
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

    // Pull requests keep their paths: the UI, its server, the test peers, the scripts' bundling
    // (#3183) and the check.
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
            "scripts/bundle-ui.mjs",
            "build.rs",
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
    // merge ref (refs/pull/<n>/merge), so it never opens the issue. windows.yml's condition,
    // which a job cancelled at its time limit meets too (#3120).
    assert!(report.contains("\n    needs: [ux-shard, ux]\n"), "{report}");
    assert_eq!(job_block(report, "if"), REPORT_CONDITION, "{report}");
    assert_eq!(
        job_block(windows_report, "if"),
        REPORT_CONDITION,
        "{windows_report}"
    );
    assert_eq!(
        job_block(report, "permissions"),
        REPORT_PERMISSIONS,
        "{report}"
    );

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

/// The UX check's shard list, `[1, 2, 3]`: the one place its shard count is set.
fn ux_shards(shard: &str) -> Vec<u32> {
    let lines = job_block(shard, "strategy");
    let lists: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.strip_prefix("shard: "))
        .collect();
    let [list] = lists[..] else {
        panic!("one shard list in {shard}");
    };
    list.strip_prefix('[')
        .and_then(|list| list.strip_suffix(']'))
        .unwrap_or_else(|| panic!("a list: {list}"))
        .split(',')
        .map(|n| {
            n.trim()
                .parse()
                .unwrap_or_else(|_| panic!("{n:?} in {list}"))
        })
        .collect()
}

/// Issue #2883: the UX check's tests run in shards at once, each a job of its own on a runner
/// of its own, all to the end though one fails. Their count is the matrix's one shard list,
/// numbered from 1: Playwright's --shard reads it from the list's length, and no other line of
/// the workflow names it. Each shard writes a blob report and uploads it by its number, and the
/// first one alone repeats Board items, after its share.
#[test]
fn the_ux_check_runs_in_shards_whose_count_is_the_matrixs_one_shard_list() {
    let ux = workflow("ux.yml");
    let shard = job(&ux, "ux-shard");
    assert_eq!(
        replacing_uploads(&ux),
        [
            "ux-blob-${{ matrix.shard }}",
            "ux-board-items",
            "ux-summary",
            "ux-report",
            "perf-report",
        ]
    );

    let shards = ux_shards(shard);
    assert!(shards.len() >= 2, "{shards:?}");
    assert_eq!(shards, (1..=shards.len() as u32).collect::<Vec<_>>());
    assert!(
        job_block(shard, "strategy").contains(&"fail-fast: false"),
        "{shard}"
    );
    assert!(shard.contains("\n    runs-on: ubuntu-latest\n"), "{shard}");
    // Every event the workflow runs on: no condition, and nothing to wait for.
    for key in ["if", "needs"] {
        assert!(
            !shard.contains(&format!("\n    {key}:")),
            "{key} in {shard}"
        );
    }

    // The count from the list alone: --shard once, by the matrix's total, in its blob report.
    let run = "        run: npx playwright test --shard=${{ matrix.shard }}/${{ strategy.job-total }} \
               --reporter=list,blob\n";
    assert!(shard.contains(run), "{shard}");
    let code = |needle: &str| {
        ux.lines()
            .filter(|line| !line.trim_start().starts_with('#') && line.contains(needle))
            .count()
    };
    assert_eq!(code("--shard"), 1, "{ux}");
    assert_eq!(code("shard: ["), 1, "{ux}");
    let upload = &shard[shard
        .find("- name: Upload the shard's blob report\n")
        .expect("an upload of the shard's blob report")..];
    assert!(
        upload.starts_with(
            "- name: Upload the shard's blob report\n        if: always()\n        \
             uses: actions/upload-artifact@v7\n        with:\n          \
             name: ux-blob-${{ matrix.shard }}\n          path: e2e/blob-report/\n"
        ),
        "{upload}"
    );

    // Board items' repeats on the first shard alone, after its share passed.
    let repeat = &shard[shard
        .find("- name: Repeat Board items at 390 px light and 1024 px dark\n")
        .expect("Board items' repeats")..];
    assert!(
        repeat.contains(
            "Board items at 390 px light and 1024 px dark\n        if: matrix.shard == 1\n"
        ),
        "{repeat}"
    );
    assert!(
        shard.find(run) < shard.find("- name: Repeat Board items"),
        "{shard}"
    );
}

/// Issue #2883: the check that branch protection, the merge queue and a release wait for is
/// still named ux: one job, not a matrix, that needs the shards and runs whatever they ended
/// with. It merges their blob reports into the config's reports, uploads them as ux-report and
/// ux-summary, and fails unless every shard's result is success: a failed, cancelled or skipped
/// shard fails it. The failure issue's jobs follow it.
#[test]
fn the_ux_check_needs_every_shard_and_fails_on_any_result_but_success() {
    let ux = workflow("ux.yml");
    let check = job(&ux, "ux");

    assert!(check.contains("\n    needs: ux-shard\n"), "{check}");
    assert!(check.contains("\n    if: always()\n"), "{check}");
    for key in ["name", "strategy"] {
        assert!(
            !check.contains(&format!("\n    {key}:")),
            "{key} in {check}"
        );
    }
    // Merges the reports without building or testing anything.
    for builds in [
        "rust-toolchain",
        "rust-cache",
        "cargo ",
        "playwright install",
        "playwright test",
    ] {
        assert!(!check.contains(builds), "{builds} in {check}");
    }

    // Every shard's blob report, by the name each uploads it with, merged by the config.
    assert!(
        check.contains(
            "          pattern: ux-blob-*\n          merge-multiple: true\n          \
             path: e2e/blob-report\n"
        ),
        "{check}"
    );
    assert!(
        check.contains(
            "        run: npx playwright merge-reports --config playwright.config.mjs blob-report\n"
        ),
        "{check}"
    );
    for artifact in ["ux-summary", "ux-report"] {
        let upload = format!(
            "        if: always()\n        uses: actions/upload-artifact@v7\n        with:\n          \
             name: {artifact}\n"
        );
        assert!(check.contains(&upload), "{upload:?} in {check}");
    }

    // Its last step: whatever came before, it fails unless the shards' result is success.
    let (_, last) = check.rsplit_once("\n      - name: ").expect("a step");
    let lines: Vec<&str> = last
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        lines,
        [
            "The shards",
            "if: always()",
            "env:",
            "SHARDS: ${{ needs.ux-shard.result }}",
            "run: |",
            "if [ \"$SHARDS\" != success ]; then",
            "echo \"::error::a shard of the UX check (ux-shard) ended: $SHARDS\"",
            "exit 1",
            "fi",
        ],
        "{check}"
    );

    assert!(job(&ux, "report-failure").contains("\n    needs: [ux-shard, ux]\n"));
    assert!(job(&ux, "close-failure-issue").contains("\n    needs: ux\n"));
}

/// Issue #2883: ux runs on every event the one job did: pushes to main and to batch branches
/// (proofkin/queue/**), UI pull requests, nightly and by hand, as its condition is always()
/// alone. GitHub adds its check run only once the shards finished, so on a pull request and a
/// batch branch wait-for-ux keeps a check of the run in progress until ux is on it, as
/// wait-for-test-windows does for test-windows. It needs nothing, nothing needs it, it only
/// lists the run's jobs, and it never fails.
#[test]
fn the_ux_check_runs_on_pushes_to_main_pull_requests_and_batch_branches_held_by_wait_for_ux() {
    let ux = workflow("ux.yml");
    let header = workflow_header(&ux);
    assert!(
        header.contains("\n  push:\n    branches: [main, 'proofkin/queue/**']\n"),
        "{header}"
    );
    assert!(
        header.contains("\n  pull_request:\n    paths:\n"),
        "{header}"
    );
    assert!(job(&ux, "ux").contains("\n    if: always()\n"));

    let wait = job(&ux, "wait-for-ux");
    assert_eq!(
        job_block(wait, "if").join(" "),
        "github.event_name == 'pull_request' || (github.event_name == 'push' \
         && startsWith(github.ref, 'refs/heads/proofkin/queue/'))"
    );
    assert!(!wait.contains("\n    needs:"), "{wait}");
    assert!(
        ux.lines()
            .filter(|line| line.trim_start().starts_with("needs:"))
            .all(|line| !line.contains("wait-for-ux")),
        "{ux}"
    );
    assert_eq!(job_block(wait, "permissions"), ["actions: read"], "{wait}");
    assert!(!wait.contains("actions/checkout"), "{wait}");
    for line in [
        "status='.jobs[] | select(.name == \"ux\") | .status'",
        "if found=$(timeout 60 gh api \"$jobs\" --jq \"$status\"); then",
        "*queued* | *in_progress* | *completed*)",
    ] {
        assert!(wait.contains(line), "{line:?} in {wait}");
    }
    let script = &wait[wait.find("        run: |\n").expect("a script")..];
    let exits: Vec<&str> = script
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("exit"))
        .collect();
    assert_eq!(exits, ["exit 0", "exit 0"], "{script}");
    assert!(
        script.contains("deadline=$((SECONDS + 80 * 60))"),
        "{script}"
    );
    assert!(wait.contains("\n    timeout-minutes: 90\n"), "{wait}");
    let last = script.trim_end().lines().last().unwrap_or_default().trim();
    assert!(last.starts_with("echo \"::warning::"), "{script}");
}

/// Issue #3183: the UX check's browser tests run against the bundle a release serves. Each
/// shard bundles the page's scripts with release.yml's esbuild before it builds the test agent,
/// and builds and tests with PROOFKIN_UI_BUNDLE naming that folder, as release.yml builds with
/// it: the agent embeds the bundle, and the tests read the same folder to check the page loads
/// it.
#[test]
fn the_ux_check_builds_its_test_agent_with_the_bundle_a_release_serves() {
    let ux = workflow("ux.yml");
    let release = workflow("release.yml");
    let shard = job(&ux, "ux-shard");

    let folder = "PROOFKIN_UI_BUNDLE: target/ui-bundle";
    assert_eq!(job_block(shard, "env"), [folder], "{shard}");
    assert_eq!(shard.matches("PROOFKIN_UI_BUNDLE:").count(), 1, "{shard}");
    assert!(
        release.contains(&format!("          {folder}\n")),
        "{release}"
    );

    let bundle = shard
        .find("- name: Bundle the web UI\n")
        .expect("a step that bundles the web UI");
    let build = shard
        .find("- name: Build the test agent\n")
        .expect("the test agent's build");
    assert!(bundle < build, "{shard}");
    assert!(
        shard[bundle..build]
            .contains("        run: node scripts/bundle-ui.mjs \"$PROOFKIN_UI_BUNDLE\"\n"),
        "{shard}"
    );
    assert!(
        shard[build..].contains("        run: cargo build --locked --features test-peers\n"),
        "{shard}"
    );

    // The esbuild release.yml pins, in every place it does.
    let pins = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|line| line.trim().strip_prefix("ESBUILD_VERSION: "))
            .map(str::to_string)
            .collect()
    };
    let pinned = pins(&release);
    assert!(!pinned.is_empty(), "{release}");
    assert!(pinned.iter().all(|pin| *pin == pinned[0]), "{pinned:?}");
    assert_eq!(pins(shard), [pinned[0].clone()], "{shard}");
}

/// Issue #3185: the web UI's performance check is ux.yml's perf job. It runs on the pull
/// requests the UX check's paths take, on pushes to main, nightly and by hand, and never on a
/// batch branch, while the UX check's jobs keep running on every event. It needs no job and no
/// job needs it, and its failure fails the workflow on pull requests (#3688). It builds
/// the test agent on the release's bundle and runs the perf spec alone, which adds its report to
/// the job's summary; even a missing measurement fails on pull requests. It turns misses into
/// annotations and uploads results.json and summary.md. Nightly and by hand only, it runs the
/// check's own regression tests, whose failure only warns.
#[test]
fn the_perf_check_runs_on_ui_pull_requests_main_and_nightly_and_never_blocks_the_ux_check() {
    let ux = workflow("ux.yml");
    let perf = job(&ux, "perf");

    let condition = job_block(perf, "if").join(" ");
    let text = |value: &str| Value::Text(value.to_string());
    for (what, name, git_ref, runs) in [
        ("a pull request", "pull_request", "refs/pull/5/merge", true),
        ("a push to main", "push", "refs/heads/main", true),
        ("the nightly run", "schedule", "refs/heads/main", true),
        (
            "a run by hand",
            "workflow_dispatch",
            "refs/heads/topic",
            true,
        ),
        (
            "a push to a batch branch",
            "push",
            "refs/heads/proofkin/queue/7",
            false,
        ),
    ] {
        let context = HashMap::from([
            ("github.event_name", text(name)),
            ("github.ref", text(git_ref)),
        ]);
        assert_eq!(holds(&condition, &context, false), runs, "perf on {what}");
    }
    assert!(!job(&ux, "ux-shard").contains("\n    if:"));
    assert!(job(&ux, "ux").contains("\n    if: always()\n"));

    // Apart from the UX check: it waits for no job, no job waits for it, and its failure
    // doesn't fail the workflow a release waits for.
    assert!(!perf.contains("\n    needs:"), "{perf}");
    assert!(
        ux.lines()
            .filter(|line| line.trim_start().starts_with("needs:"))
            .all(|line| !line.contains("perf")),
        "{ux}"
    );
    let advisory = "continue-on-error: ${{ github.event_name != 'pull_request' }}";
    assert!(perf.contains(&format!("\n    {advisory}\n")), "{perf}");
    assert_eq!(job_block(perf, "permissions"), ["contents: read"], "{perf}");

    // The release's bundle, the test agent and the spec, in that order.
    assert_eq!(
        job_block(perf, "env"),
        ["PROOFKIN_UI_BUNDLE: target/ui-bundle"]
    );
    let at = |step: &str| {
        perf.find(step)
            .unwrap_or_else(|| panic!("{step:?} in {perf}"))
    };
    let bundle = at("        run: node scripts/bundle-ui.mjs \"$PROOFKIN_UI_BUNDLE\"\n");
    let build = at("        run: cargo build --locked --features test-peers\n");
    // A pull request must not pass if the spec failed before saving the measurements.
    let spec = at(&format!(
        "- name: Run the performance check\n        {advisory}\n        \
         working-directory: e2e\n        run: npx playwright test -c perf --project perf\n",
    ));
    let annotate = at("- name: Annotate the missed budgets\n        if: ${{ !cancelled() }}\n");
    let upload = at("- name: Upload the performance report\n        if: always()\n");
    let regressions = at("- name: Test the check on cold and live regressions\n");
    assert!(
        bundle < build
            && build < spec
            && spec < annotate
            && annotate < upload
            && upload < regressions,
        "{perf}"
    );
    assert!(
        perf[annotate..upload]
            .contains("node perf/report.mjs perf-report/results.json --annotate\n"),
        "{perf}"
    );
    assert!(
        perf[upload..regressions].contains(
            "          name: perf-report\n          path: |\n            \
             e2e/perf-report/results.json\n            e2e/perf-report/summary.md\n"
        ),
        "{perf}"
    );
    // The check's own tests: nightly and by hand only, and a failure there only warns.
    let tests = &perf[regressions..];
    let (_, condition) = tests
        .split_once("        if: >-\n")
        .unwrap_or_else(|| panic!("the regressions step's if in {tests}"));
    let when = condition
        .lines()
        .take_while(|line| line.starts_with("          "))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ");
    for (name, runs) in [
        ("pull_request", false),
        ("push", false),
        ("schedule", true),
        ("workflow_dispatch", true),
    ] {
        let context = HashMap::from([("github.event_name", text(name))]);
        assert_eq!(holds(&when, &context, false), runs, "regressions on {name}");
        assert!(!holds(&when, &context, true), "regressions once cancelled");
    }
    assert!(
        tests.contains("if npx playwright test -c perf --project regressions; then\n"),
        "{tests}"
    );
    assert!(!tests.contains("exit 1"), "{tests}");
    let spec_file = repo_file("e2e/perf/perf.spec.mjs");
    assert!(
        spec_file.contains("verdicts, { summary: true });"),
        "the spec adds its report to the job's summary"
    );
}

/// What a report-failure job runs right before it opens its issue (#1877): the `P0` label,
/// made if the repository lacks it.
const P0_LABEL: &str = "gh label create P0 --repo \"$GITHUB_REPOSITORY\" --color B60205 \
                        --description 'Priority 0: fix it first: main failing, a release or the \
                        boss blocked' 2>/dev/null || true";

/// Every report-failure job's condition: on main or the nightly run, after a job it needs
/// failed, or ended cancelled (#3120). always(), as GitHub may not count the run as cancelled
/// when it cancels a job at its time limit.
const REPORT_CONDITION: [&str; 2] = [
    "always() && (failure() || contains(needs.*.result, 'cancelled'))",
    "&& (github.ref == 'refs/heads/main' || github.event_name == 'schedule')",
];

/// What every report-failure job asks for: actions: read and checks: read for
/// scripts/ci_cancelled.py and scripts/evidence.py, which read the run's jobs, annotations and
/// logs, contents: read to check the scripts out, and issues: write.
const REPORT_PERMISSIONS: [&str; 4] = [
    "actions: read",
    "checks: read",
    "contents: read",
    "issues: write",
];

/// How every report-failure job's script starts (#3120): with the jobs GitHub cancelled at
/// their time limit, and a stop, before it touches an issue, when no job failed and none was
/// cancelled so: a person cancelled the run. When it can't tell, it fails rather than guess.
const REPORT_START: [&str; 12] = [
    "if ! cancelled=$(python3 scripts/ci_cancelled.py); then",
    "if [[ \"$CANCELLED_ONLY\" == true ]]; then",
    "echo \"::error::Could not tell whether GitHub or a person cancelled a job of this run.\"",
    "exit 1",
    "fi",
    "echo \"::warning::Could not read this run's cancelled jobs: the issue names none.\"",
    "cancelled=''",
    "fi",
    "if [[ \"$CANCELLED_ONLY\" == true && -z \"$cancelled\" ]]; then",
    "echo \"No job failed or ran past its time limit: a person cancelled it. Nothing to report.\"",
    "exit 0",
    "fi",
];

/// Issue #3120: on main (a push, the nightly run or a run by hand), each report-failure job of
/// ci.yml, windows.yml, ux.yml and whole-page.yml runs when a job it needs failed or ended
/// cancelled, whether or not the run counts as cancelled, and never for a pull request, a batch
/// branch or another branch. Its CANCELLED_ONLY is true when no job it needs failed and one was
/// cancelled. In the first three workflows, whose aggregates fail when a part or shard was cancelled
/// or skipped, it reads the jobs under them: none failed, and one was cancelled or skipped. It
/// checks out scripts/ci_cancelled.py and scripts/evidence.py alone, without credentials, runs
/// every step whatever the run ended with, and its script stops before any issue when only a
/// person cancelled; else the issue's body names the jobs cancelled at their time limit.
#[test]
fn report_failure_on_main_looks_into_cancelled_jobs_and_stops_when_a_person_cancelled() {
    let text = |value: &str| Value::Text(value.to_string());
    let events = [
        ("push", "refs/heads/main", true),
        ("schedule", "refs/heads/main", true),
        ("workflow_dispatch", "refs/heads/main", true),
        ("pull_request", "refs/pull/5/merge", false),
        ("push", "refs/heads/proofkin/queue/1", false),
        ("workflow_dispatch", "refs/heads/topic", false),
    ];
    let results = ["success", "failure", "cancelled", "skipped"];
    // Each workflow's jobs report-failure needs, and the ones a failure of which is its own,
    // when the others (test, test-windows, ux) fail for them.
    let files: [(&str, &[&str], &[&str]); 4] = [
        (
            "ci.yml",
            &["fmt-clippy", "test-build", "test-part", "test", "image"],
            &["fmt-clippy", "test-build", "test-part", "image"],
        ),
        (
            "windows.yml",
            &[
                "fmt-clippy",
                "test-windows-build",
                "test-windows-part",
                "test-windows",
            ],
            &["fmt-clippy", "test-windows-build", "test-windows-part"],
        ),
        ("ux.yml", &["ux-shard", "ux"], &["ux-shard"]),
        ("whole-page.yml", &["whole-page"], &["whole-page"]),
    ];
    for (file, needs, under) in files {
        let workflow = workflow(file);
        let report = job(&workflow, "report-failure");
        assert!(
            report.contains(&format!("\n    needs: [{}]\n", needs.join(", "))),
            "{file}: {report}"
        );
        assert_eq!(job_block(report, "if"), REPORT_CONDITION, "{file}");
        let condition = job_block(report, "if").join(" ");
        let cancelled_only = report
            .split_once("\n          CANCELLED_ONLY: >-\n")
            .map(|(_, rest)| {
                rest.lines()
                    .take_while(|line| line.starts_with("            "))
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_else(|| panic!("{file}: a CANCELLED_ONLY in {report}"));
        let mut ends: Vec<Vec<&str>> = vec![vec![]];
        for _ in needs {
            ends = ends
                .into_iter()
                .flat_map(|end| {
                    results.iter().map(move |result| {
                        let mut end = end.clone();
                        end.push(*result);
                        end
                    })
                })
                .collect();
        }
        let keys: Vec<String> = needs
            .iter()
            .map(|need| format!("needs.{need}.result"))
            .collect();
        for (event, git_ref, on_main) in events {
            for end in &ends {
                let mut context = HashMap::from([
                    ("github.event_name", text(event)),
                    ("github.ref", text(git_ref)),
                    (
                        "needs.*.result",
                        Value::List(end.iter().map(|result| text(result)).collect()),
                    ),
                ]);
                for (key, result) in keys.iter().zip(end) {
                    context.insert(key.as_str(), text(result));
                }
                let failed = end.contains(&"failure");
                let cancelled = end.contains(&"cancelled");
                for run_cancelled in [false, true] {
                    assert_eq!(
                        holds_after(&condition, &context, run_cancelled, failed),
                        on_main && (failed || cancelled),
                        "{file} report-failure on {event} {git_ref} after {end:?}, \
                         the run cancelled {run_cancelled}"
                    );
                }
                let expected = if under.is_empty() {
                    !failed && cancelled
                } else {
                    let own_failed = needs
                        .iter()
                        .zip(end)
                        .any(|(need, result)| under.contains(need) && *result == "failure");
                    !own_failed && (cancelled || end.contains(&"skipped"))
                };
                assert_eq!(
                    holds(&cancelled_only, &context, false),
                    expected,
                    "{file} CANCELLED_ONLY after {end:?}"
                );
            }
        }

        assert_eq!(
            job_block(report, "permissions"),
            REPORT_PERMISSIONS,
            "{file}"
        );
        assert_eq!(
            report.matches("uses: actions/checkout@").count(),
            1,
            "{file}: {report}"
        );
        assert!(
            report.contains(
                "          sparse-checkout: |\n            scripts/ci_cancelled.py\n            \
                 scripts/evidence.py\n          sparse-checkout-cone-mode: false\n          \
                 persist-credentials: false\n"
            ),
            "{file}: {report}"
        );
        assert_eq!(
            report.matches("\n        if: always()\n").count(),
            report.matches("\n      - ").count(),
            "{file}: every step runs: {report}"
        );

        let (_, script) = report
            .split_once("\n        run: |\n")
            .unwrap_or_else(|| panic!("{file}: a script in {report}"));
        let lines: Vec<&str> = script.lines().map(str::trim).collect();
        assert_eq!(lines[..REPORT_START.len()], REPORT_START, "{file}");
        assert!(
            lines[REPORT_START.len()].starts_with("title='"),
            "{file}: {script}"
        );
        let lookup = lines
            .iter()
            .position(|line| line.starts_with("issue=$(gh issue list"))
            .unwrap_or_else(|| panic!("{file}: an issue lookup in {script}"));
        assert!(
            lines[REPORT_START.len()..lookup]
                .iter()
                .any(|line| line.contains("\"$cancelled\"")),
            "{file}: the issue names the cancelled jobs: {script}"
        );
    }
}

/// Issue #4336: every report-failure job asks scripts/evidence.py for the steps GitHub stopped at
/// their time limit and the failing tests, and puts them in the issue after the cancelled jobs.
/// ci.yml's and windows.yml's give it the evidence report and every part's log, in order, from
/// the artifact their test job uploads: a part uploads its log though its tests timed out.
#[test]
fn report_failure_names_timed_out_steps_with_each_parts_progress() {
    for (file, artifact, tests_job, part_job, parts) in [
        ("ci.yml", "ci-evidence", "test", "test-part", 3),
        (
            "windows.yml",
            "windows-evidence",
            "test-windows",
            "test-windows-part",
            5,
        ),
        ("ux.yml", "", "", "", 0),
        ("whole-page.yml", "", "", "", 0),
    ] {
        let workflow = workflow(file);
        let report = job(&workflow, "report-failure");
        let what = report
            .find("what=$(python3 scripts/evidence.py --what-failed")
            .unwrap_or_else(|| panic!("{file}: {report}"));
        let written = report.rfind("\"$what\"").unwrap();
        assert!(what < written, "{file}: {report}");
        assert!(
            report.rfind("\"$cancelled\"").unwrap() < written,
            "{file}: after the cancelled jobs: {report}"
        );
        let logs: Vec<&str> = report
            .split("--part-log \"$logs/")
            .skip(1)
            .filter_map(|rest| rest.split_once('"').map(|(log, _)| log))
            .collect();
        let expected: Vec<String> = (1..=parts).map(|part| format!("test-{part}.log")).collect();
        assert_eq!(logs, expected, "{file}");
        if parts == 0 {
            continue;
        }

        assert!(
            report.contains(&format!("logs={artifact}/logs\n")),
            "{file}: {report}"
        );
        assert!(
            report.contains(&format!("{artifact}/report.json")),
            "{file}: {report}"
        );
        assert!(
            job(&workflow, tests_job).contains("\"target/evidence/logs/test-$part.log\""),
            "{file}"
        );
        let part = job(&workflow, part_job);
        assert!(
            part.contains(&format!(
                "- name: Tests (part ${{{{ matrix.part }}}} of {parts})\n        \
                 timeout-minutes: 50\n"
            )),
            "{file}: {part}"
        );
        assert!(
            part.contains("- name: Upload the part's results\n        if: always()\n"),
            "{file}: {part}"
        );
    }
}

/// The Python scripts run on: `python3` as CI runs them, else `python`.
fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|name| {
        std::process::Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

/// A stand-in for gh, run through PROOFKIN_GH: it logs its arguments to gh-calls.log and answers
/// from the JSON file FAKE_GH_STATE names. `jobs` are the jobs of attempt 2 of run 7 of o/r, and
/// `run` those of all its attempts, two a page (null: GitHub fails), `annotations` each check
/// run's, 100 a page, and `logs` whether each job's log is kept; a missing log answers as GitHub
/// did in #3120, BlobNotFound, and "error" with a server error.
const FAKE_GH: &str = r#"import json, os, sys
state_path = os.environ["FAKE_GH_STATE"]
here = os.path.dirname(state_path)
args = sys.argv[1:]
with open(os.path.join(here, "gh-calls.log"), "a") as log:
    print(" ".join(args), file=log)
with open(state_path) as saved:
    state = json.load(saved)
path = next(arg for arg in args if arg.startswith("repos/o/r/"))
parts = path.split("/")[3:]
page = next((int(arg[5:]) for arg in args if arg.startswith("page=")), 1)
if args[0] != "api":
    sys.exit(2)
if parts == ["actions", "runs", "7", "jobs"] and "filter=all" in args:
    if state["run"] is None:
        print("gh: Server Error (HTTP 502)", file=sys.stderr)
        sys.exit(1)
    jobs = state["run"][2 * (page - 1):2 * page]
    print(json.dumps({"total_count": len(state["run"]), "jobs": jobs}))
elif parts == ["actions", "runs", "7", "attempts", "2", "jobs"]:
    if state["jobs"] is None:
        print("gh: Server Error (HTTP 502)", file=sys.stderr)
        sys.exit(1)
    jobs = state["jobs"][2 * (page - 1):2 * page]
    print(json.dumps({"total_count": len(state["jobs"]), "jobs": jobs}))
elif len(parts) == 3 and parts[0] == "check-runs" and parts[2] == "annotations":
    annotations = state["annotations"].get(parts[1], [])
    print(json.dumps(annotations[100 * (page - 1):100 * page]))
elif len(parts) == 4 and parts[:2] == ["actions", "jobs"] and parts[3] == "logs":
    kept = state["logs"].get(parts[2])
    if kept == "error":
        print("gh: Server Error (HTTP 502)", file=sys.stderr)
        sys.exit(1)
    elif kept:
        print("2026-12-18T20:00:00.0000000Z Running the tests")
    else:
        print('gh: <?xml version="1.0" encoding="utf-8"?><Error><Code>BlobNotFound</Code>'
              '<Message>The specified blob does not exist.</Message></Error> (HTTP 404)',
              file=sys.stderr)
        sys.exit(1)
else:
    print("unexpected: " + " ".join(args), file=sys.stderr)
    sys.exit(2)
"#;

/// `python` in `dir`, for attempt 2 of run 7 of o/r, with the [`FAKE_GH`] answering from `state`.
fn with_fake_gh(python: &str, dir: &Path, state: &serde_json::Value) -> std::process::Command {
    std::fs::write(dir.join("fake_gh.py"), FAKE_GH).unwrap();
    let state_path = dir.join("state.json");
    std::fs::write(&state_path, state.to_string()).unwrap();
    let launcher = if cfg!(windows) {
        let launcher = dir.join("gh.cmd");
        let body = format!("@{python} \"%~dp0fake_gh.py\" %*\r\n");
        std::fs::write(&launcher, body).unwrap();
        launcher
    } else {
        let launcher = dir.join("gh");
        let body = format!("#!/bin/sh\nexec {python} \"$(dirname \"$0\")/fake_gh.py\" \"$@\"\n");
        std::fs::write(&launcher, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        launcher
    };
    let mut command = std::process::Command::new(python);
    command
        .current_dir(dir)
        .env("PROOFKIN_GH", launcher)
        .env("FAKE_GH_STATE", &state_path)
        .env("GITHUB_REPOSITORY", "o/r")
        .env("GITHUB_RUN_ID", "7")
        .env("GITHUB_RUN_ATTEMPT", "2");
    command
}

/// Runs scripts/ci_cancelled.py for attempt 2 of run 7 of o/r with the [`FAKE_GH`] answering
/// from `state`, and CANCELLED_ONLY `only`: its output, with LF line endings, and the gh calls
/// it made. None (and a note) when there is no Python.
fn cancelled_jobs(
    state: serde_json::Value,
    only: bool,
) -> Option<(std::process::Output, String, Vec<String>)> {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/ci_cancelled.py");
        return None;
    };
    let dir = tempfile::tempdir().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/ci_cancelled.py");
    let out = with_fake_gh(python, dir.path(), &state)
        .arg(script)
        .env("CANCELLED_ONLY", only.to_string())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    let calls = std::fs::read_to_string(dir.path().join("gh-calls.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    Some((out, stdout, calls))
}

/// A job of the fake run: its id, name, conclusion and check run.
fn run_job(id: u64, name: &str, conclusion: Option<&str>, check_run: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "status": if conclusion.is_some() { "completed" } else { "in_progress" },
        "conclusion": conclusion,
        "check_run_url": format!("https://api.github.com/repos/o/r/check-runs/{check_run}"),
    })
}

/// Issue #3120: scripts/ci_cancelled.py names each job of the run that GitHub cancelled at its
/// time limit, told by its check run's annotation "exceeded the maximum execution time" (in
/// any case) on any page of them, with the phrase Fix main first reads, the run's attempt, and
/// whether GitHub kept its log: "no" when the logs endpoint answers BlobNotFound. With
/// CANCELLED_ONLY true it ends with "No other job failed.". It reads every page of the run
/// attempt's jobs, and leaves out failed jobs, jobs still running and jobs a person cancelled,
/// whose logs it never reads. A run a person cancelled gives nothing; one whose jobs it can't
/// read fails it, and so does a log it can't read for another reason than GitHub having none,
/// after 3 tries.
#[test]
fn the_cancelled_jobs_script_names_jobs_past_their_time_limit_and_whether_their_log_was_kept() {
    let person = serde_json::json!([{ "message": "The run was canceled by @someone." }]);
    // The time limit's annotation on the second page of part 2's.
    let mut part_2: Vec<serde_json::Value> = (0..100)
        .map(|_| serde_json::json!({ "message": "Node.js 20 actions are deprecated." }))
        .collect();
    part_2.push(serde_json::json!({
        "message": "The job running on runner GitHub Actions 7 has EXCEEDED the maximum \
                    execution time of 90 minutes."
    }));
    let state = serde_json::json!({
        "jobs": [
            run_job(11, "test", Some("cancelled"), 11),
            run_job(12, "image", Some("cancelled"), 12),
            run_job(13, "latency", Some("failure"), 13),
            run_job(14, "test-windows (part 2)", Some("cancelled"), 114),
            run_job(15, "report-failure", None, 15),
        ],
        "annotations": {
            "11": [{ "message": "The job has exceeded the maximum execution time of 45m0s" }],
            "12": person.clone(),
            "114": part_2,
        },
        "logs": { "11": false, "14": true },
    });
    let Some((out, stdout, calls)) = cancelled_jobs(state.clone(), false) else {
        return;
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let found = "Job `test` was cancelled after running past its time limit in attempt 2.\n\
                 GitHub kept its log: no\n\
                 \n\
                 Job `test-windows (part 2)` was cancelled after running past its time limit \
                 in attempt 2.\n\
                 GitHub kept its log: yes\n";
    assert_eq!(stdout, found);
    let pages: Vec<&String> = calls
        .iter()
        .filter(|call| call.contains("/jobs "))
        .collect();
    assert_eq!(pages.len(), 3, "{calls:?}");
    let read = |part: &str| -> Vec<String> {
        calls
            .iter()
            .filter_map(|call| call.split(' ').find(|arg| arg.ends_with(part)))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(
        read("/annotations"),
        [
            "repos/o/r/check-runs/11/annotations",
            "repos/o/r/check-runs/12/annotations",
            "repos/o/r/check-runs/114/annotations",
            "repos/o/r/check-runs/114/annotations",
        ]
    );
    assert_eq!(
        read("/logs"),
        [
            "repos/o/r/actions/jobs/11/logs",
            "repos/o/r/actions/jobs/14/logs",
        ]
    );

    // No job the report needs failed: it says so last.
    let (out, stdout, _) = cancelled_jobs(state.clone(), true).unwrap();
    assert!(out.status.success());
    assert_eq!(stdout, format!("{found}\nNo other job failed.\n"));

    // A log GitHub doesn't answer for, as with a server error: tried 3 times, then it fails.
    let mut failing = state;
    failing["logs"]["14"] = serde_json::json!("error");
    let (out, stdout, calls) = cancelled_jobs(failing, false).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout, "");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("the log of job test-windows (part 2)"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.contains("actions/jobs/14/logs"))
            .count(),
        3,
        "{calls:?}"
    );

    // A run a person cancelled: nothing to report, and no log read.
    let state = serde_json::json!({
        "jobs": [
            run_job(21, "test", Some("cancelled"), 21),
            run_job(22, "image", Some("cancelled"), 22),
        ],
        "annotations": { "21": person.clone(), "22": person },
        "logs": {},
    });
    let (out, stdout, calls) = cancelled_jobs(state, true).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(stdout, "");
    assert!(
        !calls.iter().any(|call| call.contains("/logs")),
        "{calls:?}"
    );

    // GitHub doesn't answer: it can't tell, and fails.
    let state = serde_json::json!({ "jobs": null, "annotations": {}, "logs": {} });
    let (out, stdout, _) = cancelled_jobs(state, false).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout, "");
}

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
    assert!(
        report.contains("\n    needs: [fmt-clippy, test-build, test-part, test, image]\n"),
        "{report}"
    );
    assert_eq!(job_block(report, "if"), REPORT_CONDITION, "{report}");
    assert_eq!(
        job_block(windows_report, "if"),
        REPORT_CONDITION,
        "{windows_report}"
    );
    assert_eq!(
        job_block(report, "permissions"),
        REPORT_PERMISSIONS,
        "{report}"
    );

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
    assert!(report.contains("        if: always()\n"), "{report}");
    assert!(
        report.contains("evidence.py --what-failed --report ci-evidence/report.json "),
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
        "\"$what\"",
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
        (
            "whole-page.yml",
            "Whole-page clock check is failing on main",
        ),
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

/// Issue #3612: the whole-page tests' runs at 00:30 and 12:00 UTC are a workflow of their own,
/// on pushes to main, nightly and by hand, so they never lengthen a pull request's or a batch
/// branch's CI. As the run's own check for a renamed test then speaks up only on main, this one
/// checks here that each test it names exists. The next pass on main closes the issue a failure
/// opened.
#[test]
fn the_whole_page_clock_check_runs_on_main_and_nightly_and_never_on_a_pull_request() {
    let whole = workflow("whole-page.yml");
    let header = workflow_header(&whole);
    let on = &header[header.find("\non:\n").expect("triggers") + 1..];
    assert_eq!(
        on.trim_end(),
        "on:\n  push:\n    branches: [main]\n  schedule:\n    - cron: '0 5 * * *'\n  \
         workflow_dispatch:"
    );

    let check = job(&whole, "whole-page");
    assert!(!check.contains("\n    if:"), "{check}");
    assert!(check.contains("for clock in 00:30 12:00; do"), "{check}");
    for file in ["ci.yml", "windows.yml", "ux.yml"] {
        assert!(
            !workflow(file).to_lowercase().contains("faketime"),
            "{file}"
        );
    }

    let (_, names) = check
        .split_once("\n          tests=(\n")
        .unwrap_or_else(|| panic!("the tests' names in {check}"));
    let names: Vec<&str> = names
        .lines()
        .map(str::trim)
        .take_while(|line| *line != ")")
        .collect();
    assert!(!names.is_empty(), "{check}");
    let ui = test_target_source("ui");
    for name in names {
        assert!(
            ui.contains(&format!("\nasync fn {name}() {{\n"))
                || ui.contains(&format!("\nfn {name}() {{\n")),
            "the ui target has no test {name}"
        );
    }

    assert_a_pass_on_main_closes_the_failure_issue(
        &whole,
        "whole-page",
        "success()",
        "whole-page-failure-issue",
        "Whole-page clock check is failing on main",
    );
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

/// The step `name` of a job, up to its next step.
fn step<'a>(job: &'a str, name: &str) -> &'a str {
    job.split("\n      - ")
        .find(|step| step.starts_with(&format!("name: {name}\n")))
        .unwrap_or_else(|| panic!("a step {name}: {job}"))
}

/// The command of a step's folded `run: >-`, on one line.
fn folded_run(step: &str) -> String {
    let (_, run) = step
        .split_once("\n        run: >-\n")
        .unwrap_or_else(|| panic!("a folded run: {step}"));
    let lines: Vec<&str> = run
        .lines()
        .take_while(|line| line.starts_with("          "))
        .map(str::trim)
        .collect();
    lines.join(" ")
}

/// The latency job's strict gates: each one's step, test target, flag and tests.
const STRICT_GATES: [(&str, &str, &str, &[&str]); 3] = [
    (
        "Strict latency gate (release build)",
        "chat_memory_latency",
        "PROOFKIN_STRICT_LATENCY",
        &["a_probe_context_is_built_in_under_150_ms_at_p95_without_embeddings"],
    ),
    (
        "Strict first-view load budget (release build)",
        "ui",
        "PROOFKIN_STRICT_LOAD_BUDGET",
        &[
            "the_first_view_keeps_its_load_budget_at_todays_volume",
            "the_first_view_keeps_its_load_budget_at_ten_times_todays_volume",
        ],
    ),
    (
        "Strict Tasks progress draw (release build)",
        "ui",
        "PROOFKIN_STRICT_LOAD_BUDGET",
        &["a_tasks_progress_event_redraws_only_its_card_at_ten_times_todays_volume"],
    ),
];

/// Issue #4185: ci's latency job builds in release once, its three strict gates' test targets in
/// one Cargo command, with node already set up so that the gates have the build's environment.
/// None is a unit test, which would build the library a second time. Each gate then runs alone
/// from that build, in a step of its own with its own flag, its tests by their exact names, one
/// at a time. scripts/ci_timed.py runs all four, and a gate that fails doesn't stop those after
/// it.
#[test]
fn the_latency_job_builds_once_and_runs_each_strict_gate_alone_from_that_build() {
    let ci = workflow("ci.yml");
    let latency = job(&ci, "latency");
    let build_name = "Build the strict gates (release build)";
    let build = step(latency, build_name);
    let command = folded_run(build);
    assert!(
        command.starts_with("python3 scripts/ci_timed.py \"")
            && command.ends_with(
                "\" -- cargo test --release --locked --no-run --test chat_memory_latency --test ui"
            ),
        "{command}"
    );
    assert!(build.contains("\n        id: build\n"), "{build}");
    assert!(!build.contains("\n        env:"), "{build}");
    let at = |text: &str| {
        latency
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {latency}"))
    };
    assert!(at("uses: actions/setup-node@") < at(build_name));
    assert_eq!(latency.matches("cargo ").count(), 4, "{latency}");
    assert_eq!(latency.matches("--no-run").count(), 1, "{latency}");
    assert!(!latency.contains("--lib"), "{latency}");

    let mut after = at(build_name);
    for (index, (name, target, flag, tests)) in STRICT_GATES.into_iter().enumerate() {
        let gate = step(latency, name);
        let command = folded_run(gate);
        let run = format!(
            "\" -- cargo test --release --locked --test {target} -- --exact {} --nocapture \
             --test-threads=1",
            tests.join(" ")
        );
        assert!(
            command.starts_with("python3 scripts/ci_timed.py \"") && command.ends_with(&run),
            "{command}"
        );
        assert!(
            gate.contains(&format!(
                "\n        env:\n          {flag}: \"1\"\n        shell:"
            )),
            "{gate}"
        );
        assert_eq!(
            gate.contains(
                "\n        if: ${{ !cancelled() && steps.build.outcome == 'success' }}\n"
            ),
            index > 0,
            "{gate}"
        );
        assert!(after < at(name), "{name} is out of order");
        after = at(name);
        let source = test_target_source(target);
        for test in tests {
            assert!(
                source.contains(&format!("\nfn {test}() {{\n"))
                    || source.contains(&format!("\nasync fn {test}() {{\n")),
                "the {target} target has no test {test}"
            );
        }
    }

    // The gates name their tests exactly, so a new test of a strict budget must be added here.
    let ui = test_target_source("ui");
    let named: Vec<&str> = STRICT_GATES
        .iter()
        .flat_map(|gate| gate.3)
        .copied()
        .collect();
    for line in ui.lines() {
        let Some(test) = line
            .strip_prefix("async fn ")
            .and_then(|rest| rest.split('(').next())
        else {
            continue;
        };
        if test.starts_with("the_first_view_keeps_its_load_budget")
            || test.starts_with("a_tasks_progress_event_redraws_only_its_card")
        {
            assert!(named.contains(&test), "the latency job doesn't run {test}");
        }
    }
}

/// Issue #4185: scripts/ci_timed.py, which runs the latency job's build and gates, writes each
/// one's time and result to the job's summary, also when it fails, and exits as its command
/// does. A gate also fails when not all the tests it names passed (Cargo passes a filter that
/// matches none), when Cargo compiled anything again, and when it doesn't name its tests in full.
#[test]
fn a_latency_gate_fails_unless_its_named_tests_ran_from_the_jobs_one_build() {
    let Some(python) = python() else {
        eprintln!("skipping: no python3 or python on PATH to run scripts/ci_timed.py");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cargo = dir.path().join("cargo.py");
    std::fs::write(
        &cargo,
        "import os, sys\nprint(os.environ[\"SAYS\"])\nsys.exit(int(os.environ[\"CODE\"]))\n",
    )
    .unwrap();
    let summary = dir.path().join("summary.md");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/ci_timed.py");
    // The exit code, and what it added to the summary.
    let timed = |args: &[&str], says: &str, code: i32| {
        let _ = std::fs::remove_file(&summary);
        let out = std::process::Command::new(python)
            .arg(&script)
            .args(["Load budget", "--", python])
            .arg(&cargo)
            .args(args)
            .env("SAYS", says)
            .env("CODE", code.to_string())
            .env("GITHUB_STEP_SUMMARY", &summary)
            .output()
            .unwrap();
        let said = std::fs::read_to_string(&summary).unwrap_or_default();
        (out.status.code(), said.replace("\r\n", "\n"))
    };
    let passed = |count: usize| format!("test result: ok. {count} passed; 0 failed; 0 ignored");
    let compiled = "\u{1b}[1m\u{1b}[92m   Compiling\u{1b}[0m proofkin v1.0.0 (/w)";
    let gate = ["test", "--", "--exact", "one", "two", "--nocapture"];

    let (code, said) = timed(&gate, &passed(2), 0);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.starts_with("- **Load budget**: "), "{said}");
    assert!(said.ends_with(" s, passed\n"), "{said}");

    let (code, said) = timed(&gate, &passed(0), 0);
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.ends_with(" s, failed: 0 of the 2 tests it names passed\n"),
        "{said}"
    );

    let failed = "test result: FAILED. 1 passed; 1 failed; 0 ignored";
    let (code, said) = timed(&gate, failed, 101);
    assert_eq!(code, Some(101), "{said}");
    assert!(
        said.ends_with(" s, failed: exit code 101; 1 of the 2 tests it names passed\n"),
        "{said}"
    );

    let (code, said) = timed(&gate, &format!("{compiled}\n{}", passed(2)), 0);
    assert_eq!(code, Some(1), "{said}");
    assert!(
        said.ends_with(" s, failed: Cargo compiled proofkin again\n"),
        "{said}"
    );
    let (code, said) = timed(&["test", "--no-run"], compiled, 0);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.ends_with(" s, passed\n"), "{said}");

    let (code, said) = timed(&["test", "--", "one", "two"], &passed(2), 0);
    assert_eq!((code, said.as_str()), (Some(1), ""));
}

/// Issue #2324: the chat memory's strict latency gate (a probe's context built in under 150 ms
/// at p95) runs in a job of its own, ci's `latency`, for every pull request and push to main but
/// a pull request that changes only skills (#4473) or only bumps the version (#4838):
/// the gate alone, by the exact name of its test, in a release build, with
/// PROOFKIN_STRICT_LATENCY set, the flag without which that test measures nothing. The job reads
/// the repository only. Nothing else sets the flag, neither another job of any workflow nor the
/// claims gate, its nextest profile or cargo's config, so the test job's run of the whole suite
/// never checks the strict gate: there the context build's p95 is report-only.
#[test]
fn the_strict_latency_gate_runs_alone_in_a_release_build_in_a_job_of_its_own() {
    let ci = workflow("ci.yml");
    let latency = job(&ci, "latency");
    assert_eq!(
        job_block(latency, "if").join(" "),
        "!cancelled() \
         && (needs.changes.result != 'success' || (needs.changes.outputs.skills-only != 'true' \
         && needs.changes.outputs.version-bump != 'true'))",
        "{latency}"
    );
    assert_eq!(
        job_block(latency, "permissions"),
        ["contents: read"],
        "{latency}"
    );
    let (name, target, flag, _) = STRICT_GATES[0];
    let gate = step(latency, name);
    assert!(gate.contains(&format!("{flag}: \"1\"\n")), "{gate}");
    let run = format!("cargo test --release --locked --test {target} -- --exact ");
    assert!(folded_run(gate).contains(&run), "{run:?} in {gate}");

    // Its test measures only with the flag, which the report names too.
    for file in ["tests/chat_memory_latency.rs", "src/chats/evals.rs"] {
        let source = repo_file(file).replace("\r\n", "\n");
        assert!(
            source.contains(&format!("\nconst STRICT_LATENCY: &str = \"{flag}\";\n")),
            "{file}"
        );
    }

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
    let parts = job(&ci, "test-part");
    assert!(
        parts.contains("cargo nextest run --archive-file"),
        "{parts}"
    );
    assert!(parts.contains("--profile evidence"), "{parts}");
}

/// Issue #3182: the web UI's strict first-view load budget (a boss just started answers the
/// first view's GETs within 1.5 s in all) runs in ci's `latency` job, after the chat memory's
/// gate, with node set up: the ui target's two load budget tests and, in a step of its own, a
/// Tasks progress event's draw (#3184), one at a time, in a release build, each step with
/// PROOFKIN_STRICT_LOAD_BUDGET set, the flag without which they hold the time only to a
/// ceiling. Nothing else sets the flag, neither another job of any workflow nor the claims
/// gate, its nextest profile or cargo's config, so the test
/// job's run of the whole suite, a debug build among other tests' processes, never holds them
/// to the strict budget; their request and byte budgets hold everywhere.
#[test]
fn the_strict_load_budget_runs_alone_in_a_release_build_in_the_latency_job() {
    const FLAG: &str = "PROOFKIN_STRICT_LOAD_BUDGET";
    let ci = workflow("ci.yml");
    let latency = job(&ci, "latency");
    let (before, _) = latency
        .split_once("      - name: Strict first-view load budget (release build)\n")
        .unwrap_or_else(|| panic!("the load budget's step: {latency}"));
    assert!(
        before.contains("      - name: Strict latency gate (release build)\n"),
        "{latency}"
    );
    assert!(
        before.contains("      - uses: actions/setup-node@"),
        "{latency}"
    );
    // The load budget's step and the draw's, which hold the strict budget only with the flag.
    for (name, target, flag, _) in &STRICT_GATES[1..] {
        let gate = step(latency, name);
        assert_eq!((*target, *flag), ("ui", FLAG));
        assert!(gate.contains(&format!("{FLAG}: \"1\"\n")), "{gate}");
        let run = folded_run(gate);
        assert!(
            run.contains("cargo test --release --locked --test ui -- --exact ")
                && run.ends_with(" --nocapture --test-threads=1"),
            "{run}"
        );
    }
    let ui = test_target_source("ui");
    assert!(ui.contains(&format!("\nconst STRICT_LOAD_BUDGET: &str = \"{FLAG}\";\n")));

    let sets = |text: &str| {
        text.matches(&format!("{FLAG}:")).count() + text.matches(&format!("{FLAG}=")).count()
    };
    assert_eq!(sets(latency), 2, "{latency}");
    let workflows = Path::new(env!("CARGO_MANIFEST_DIR")).join(".github/workflows");
    for entry in std::fs::read_dir(workflows).unwrap() {
        let file = entry.unwrap().file_name().into_string().unwrap();
        let expected = if file == "ci.yml" { 2 } else { 0 };
        assert_eq!(sets(&workflow(&file)), expected, "{file} sets the flag");
    }
    for file in [
        "scripts/evidence.py",
        ".config/nextest.toml",
        ".cargo/config.toml",
    ] {
        assert!(!repo_file(file).contains(FLAG), "{file} sets the flag");
    }
}
