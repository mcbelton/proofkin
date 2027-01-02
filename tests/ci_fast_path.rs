//! CI's fast path (#4473): a pull request that changes only files under `.proofkin/skills/` runs
//! just the tests that read this repository's own skills and the claims' ids. One that only
//! bumps the version (#4838) runs just fmt and clippy. These tests work
//! out from ci.yml and windows.yml which jobs GitHub would run for an event and how the summary
//! jobs end, without running a workflow, and scan the repository's tests for any that read the
//! skills and aren't on the fast path's list.

#[path = "ci_fast_path/scan.rs"]
mod scan;
#[path = "ci_fast_path/workflow.rs"]
mod workflow;

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use workflow::{Event, Run, run, yaml};

const SKILL: &str = ".proofkin/skills/proofkin-dev.md";

fn repo_file(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .replace("\r\n", "\n")
}

fn workflow_file(name: &str) -> Value {
    yaml(&repo_file(&format!(".github/workflows/{name}")))
}

/// The fast path's tests, as a workflow's changes job lists them.
fn listed(workflow: &Value) -> Vec<String> {
    workflow["jobs"]["changes"]["outputs"]["skill-tests"]
        .as_str()
        .expect("the changes job lists the skill tests")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

fn pull_request(action: &'static str, labels: &[&'static str], files: &[&str]) -> Event {
    Event {
        name: "pull_request",
        git_ref: "refs/pull/5/merge",
        base: "main",
        action: Some(action),
        labels: labels.to_vec(),
        files: files.iter().map(|&file| file.to_owned()).collect(),
        ..Event::default()
    }
}

/// The label `label` added to a pull request, which then has the label `windows` too.
fn labeled(label: &'static str, files: &[&str]) -> Event {
    Event {
        label: Some(label),
        ..pull_request("labeled", &["windows", label], files)
    }
}

fn push(git_ref: &'static str) -> Event {
    Event {
        name: "push",
        git_ref,
        files: vec![SKILL.to_owned()],
        ..Event::default()
    }
}

/// `event`, with the job `job` ending as `result` if it runs.
fn ending(mut event: Event, job: &'static str, result: &'static str) -> Event {
    event.ends.insert(job, result);
    event
}

fn names(jobs: &[&str]) -> BTreeSet<String> {
    jobs.iter().map(|&job| job.to_owned()).collect()
}

const CI_FAST: [&str; 3] = ["changes", "skill-tests", "test"];
const CI_FULL: [&str; 5] = ["fmt-clippy", "latency", "test", "test-build", "test-part"];
const WINDOWS_FAST: [&str; 3] = ["changes", "skill-tests", "test-windows"];
const WINDOWS_FULL: [&str; 5] = [
    "fmt-clippy",
    "test-windows",
    "test-windows-build",
    "test-windows-part",
    "test-windows-times",
];

fn with(jobs: &[&str], more: &[&str]) -> BTreeSet<String> {
    names(&[jobs, more].concat())
}

/// The files of pull requests that don't take the fast path.
const NOT_ONLY_SKILLS: [(&str, &[&str]); 5] = [
    ("docs only", &["docs/skills.md"]),
    ("a skill and a .rs file", &[SKILL, "src/skills.rs"]),
    (
        "a skill and another file of .proofkin/",
        &[SKILL, ".proofkin/plan-conventions.md"],
    ),
    (
        "a file moved out of the folder, which GitHub lists by both paths",
        &[SKILL, "docs/proofkin-dev.md"],
    ),
    (
        "a folder whose name only starts alike",
        &[".proofkin/skills-old/x.md"],
    ),
];

#[test]
fn ci_runs_only_the_skill_tests_for_a_skills_only_pull_request_and_everything_for_any_other() {
    let ci = workflow_file("ci.yml");
    let ran = |event: &Event| run(&ci, event).ran();

    for files in [&[SKILL][..], &[SKILL, ".proofkin/skills/deep/er.md"]] {
        for action in ["opened", "synchronize", "reopened"] {
            assert_eq!(
                ran(&pull_request(action, &["docs"], files)),
                names(&CI_FAST)
            );
        }
        // With the label ci calls windows.yml, but not as the pull request opens.
        assert_eq!(
            ran(&pull_request("synchronize", &["windows"], files)),
            with(&CI_FAST, &["windows"])
        );
        assert_eq!(
            ran(&pull_request("opened", &["windows"], files)),
            names(&CI_FAST)
        );
    }
    for (what, files) in NOT_ONLY_SKILLS {
        assert_eq!(
            ran(&pull_request("synchronize", &[], files)),
            with(&CI_FULL, &["changes", "wait-for-test"]),
            "{what}"
        );
    }
    // Into another branch, as its base may become main without a new run.
    let stacked = Event {
        base: "x",
        ..pull_request("synchronize", &[], &[SKILL])
    };
    assert_eq!(ran(&stacked), with(&CI_FULL, &["changes", "wait-for-test"]));
    // The image's decision is as it was.
    assert_eq!(
        ran(&pull_request("synchronize", &[], &["Dockerfile", SKILL])),
        with(&CI_FULL, &["changes", "wait-for-test", "image"])
    );

    // Pushes never take the fast path, though they change only skills.
    assert_eq!(
        ran(&push("refs/heads/main")),
        with(&CI_FULL, &["image", "close-failure-issue"])
    );
    assert_eq!(
        ran(&push("refs/heads/proofkin/queue/7")),
        with(&CI_FULL, &["wait-for-test"])
    );

    // Nor does a pull request whose changes job said nothing, or didn't pass, though it said
    // 'true' first: the image's filter runs after the skills'.
    for no_outputs in [false, true] {
        let skills = || Event {
            no_outputs,
            ..pull_request("synchronize", &[], &[SKILL])
        };
        assert_eq!(
            ran(&ending(skills(), "changes", "failure")),
            with(&CI_FULL, &["changes", "wait-for-test", "image"])
        );
        assert_eq!(
            ran(&ending(skills(), "changes", "cancelled")),
            with(&CI_FULL, &["changes", "wait-for-test"])
        );
        if no_outputs {
            assert_eq!(
                ran(&skills()),
                with(&CI_FULL, &["changes", "wait-for-test"])
            );
        }
    }
}

#[test]
fn both_windows_entry_points_run_only_the_skill_tests_for_a_skills_only_pull_request() {
    let windows = workflow_file("windows.yml");
    let ran = |event: &Event| run(&windows, event).ran();
    // windows.yml's own run for the label, and ci's call of it.
    type Entry = fn(&[&str]) -> Event;
    let entries: [(&str, Entry); 2] = [
        ("the label", |files| labeled("windows", files)),
        ("ci's call", |files| {
            pull_request("synchronize", &["windows"], files)
        }),
    ];
    for (entry, event) in entries {
        assert_eq!(ran(&event(&[SKILL])), names(&WINDOWS_FAST), "{entry}");
        for (what, files) in NOT_ONLY_SKILLS {
            assert_eq!(
                ran(&event(files)),
                with(&WINDOWS_FULL, &["changes", "wait-for-test-windows"]),
                "{entry}: {what}"
            );
        }
        let silent = Event {
            no_outputs: true,
            ..event(&[SKILL])
        };
        let stacked = Event {
            base: "x",
            ..event(&[SKILL])
        };
        for unsure in [
            ending(event(&[SKILL]), "changes", "failure"),
            ending(silent.clone(), "changes", "failure"),
            silent,
            stacked,
        ] {
            assert_eq!(
                ran(&unsure),
                with(&WINDOWS_FULL, &["changes", "wait-for-test-windows"]),
                "{entry}"
            );
        }
        // Only a newer run cancels changes: this one's jobs would cancel the newer run's.
        assert_eq!(
            ran(&ending(event(&[SKILL]), "changes", "cancelled")),
            names(&["changes", "test-windows"]),
            "{entry}"
        );
    }
    // Without the label, or for another one, nothing runs.
    for event in [
        pull_request("synchronize", &[], &[SKILL]),
        labeled("docs", &[SKILL]),
        labeled("docs", &["src/skills.rs"]),
    ] {
        assert_eq!(ran(&event), names(&[]));
    }

    assert_eq!(
        ran(&push("refs/heads/main")),
        with(&WINDOWS_FULL, &["save-test-times", "close-failure-issue"])
    );
    assert_eq!(
        ran(&push("refs/heads/proofkin/queue/7")),
        with(&WINDOWS_FULL, &["wait-for-test-windows"])
    );
}

/// How the summary jobs end when `job` ends as `result`, on the fast path and on the full one.
fn summaries(event: &dyn Fn(&[&str]) -> Event, workflow: &Value, summary: &str) {
    let ends = |event: &Event| -> (String, Run) {
        let run = run(workflow, event);
        (run.results[summary].clone(), run)
    };
    let not_passed = ["failure", "cancelled", "skipped"];

    // The fast path: skill-tests decides alone, and none of the full path's steps run.
    let (result, fast) = ends(&event(&[SKILL]));
    assert_eq!(result, "success");
    assert_eq!(fast.steps[summary], Vec::<String>::new());
    for result in not_passed {
        let (ended, run) = ends(&ending(event(&[SKILL]), "skill-tests", result));
        assert_eq!(ended, "failure", "skill-tests {result}");
        assert_eq!(
            run.steps[summary],
            ["The skill tests and claims gate didn't pass"]
        );
    }

    // The full path: every part must pass, and the skill tests' job, skipped, doesn't count.
    let (result, full) = ends(&event(&["src/skills.rs"]));
    assert_eq!(result, "success");
    let evidence = "Evidence (gates, tests, claims)".to_owned();
    assert!(full.steps[summary].contains(&evidence));
    let needs = workflow["jobs"][summary]["needs"].as_array().unwrap();
    for part in needs.iter().map(|need| need.as_str().unwrap()) {
        if ["changes", "skill-tests"].contains(&part) {
            continue;
        }
        // `ends` holds static names: these are the parts of both workflows.
        let part = CI_FULL
            .into_iter()
            .chain(WINDOWS_FULL)
            .find(|name| *name == part)
            .unwrap_or_else(|| panic!("{summary} needs {part}, which the full path runs"));
        for result in not_passed {
            let (ended, _) = ends(&ending(event(&["src/skills.rs"]), part, result));
            assert_eq!(ended, "failure", "{part} {result}");
        }
    }

    // A changes job that didn't pass never lets the summary pass on the skill tests alone,
    // though it said 'true' first.
    for ended in ["failure", "cancelled"] {
        let unsure = ending(event(&[SKILL]), "changes", ended);
        let (result, run) = ends(&unsure);
        assert!(run.steps[summary].contains(&evidence), "changes {ended}");
        if summary == "test-windows" && ended == "cancelled" {
            // Its parts don't run then.
            assert_eq!(result, "failure");
            continue;
        }
        assert_eq!(result, "success", "the full path's parts passed");
        let (result, _) = ends(&ending(unsure, "fmt-clippy", "failure"));
        assert_eq!(result, "failure", "changes {ended}");
    }
}

#[test]
fn the_summary_jobs_pass_on_the_fast_path_only_with_the_skill_tests_and_else_need_every_part() {
    let ci = workflow_file("ci.yml");
    let windows = workflow_file("windows.yml");
    summaries(
        &|files| pull_request("synchronize", &[], files),
        &ci,
        "test",
    );
    summaries(&|files| labeled("windows", files), &windows, "test-windows");
    summaries(
        &|files| pull_request("synchronize", &["windows"], files),
        &windows,
        "test-windows",
    );
    // The required checks keep their names, which are their jobs' ids.
    for (workflow, summary) in [(&ci, "test"), (&windows, "test-windows")] {
        assert_eq!(workflow["jobs"][summary]["name"], Value::Null);
    }
}

/// A job that waits for another polls GitHub for the run's jobs: none does on the fast path,
/// and each still does for a pull request on the full one.
#[test]
fn no_job_polls_for_another_on_the_fast_path() {
    for (file, waits, event) in [
        (
            "ci.yml",
            "wait-for-test",
            pull_request("synchronize", &["windows"], &[]),
        ),
        (
            "windows.yml",
            "wait-for-test-windows",
            pull_request("synchronize", &["windows"], &[]),
        ),
        (
            "windows.yml",
            "wait-for-test-windows",
            labeled("windows", &[]),
        ),
    ] {
        let workflow = workflow_file(file);
        let jobs = workflow["jobs"].as_object().unwrap();
        let polling: BTreeSet<String> = jobs
            .iter()
            .filter(|(_, job)| {
                job.to_string()
                    .contains("/actions/runs/$GITHUB_RUN_ID/jobs")
            })
            .map(|(name, _)| name.clone())
            .collect();
        assert_eq!(polling, names(&[waits]), "{file}");
        let ran = |file: &str| {
            let files = vec![file.to_owned()];
            let event = Event {
                files,
                ..event.clone()
            };
            run(&workflow, &event).ran()
        };
        assert!(ran(SKILL).is_disjoint(&polling), "{file}");
        assert!(ran("src/skills.rs").is_superset(&polling), "{file}");
    }
}

/// `event` with the files of a version bump, of which the changes job's script says `said`.
fn bump(event: Event, said: Option<&'static str>) -> Event {
    Event {
        files: vec!["Cargo.toml".to_owned(), "Cargo.lock".to_owned()],
        version_bump: said,
        ..event
    }
}

/// `event` as pull requests that aren't known to only bump the version, though they change its
/// files: the script said false or nothing, or the pull request goes into another branch, whose
/// base may become main without a new run.
fn not_surely_a_bump(event: &Event) -> Vec<Event> {
    let stacked = Event {
        base: "x",
        ..event.clone()
    };
    vec![
        bump(event.clone(), Some("false")),
        bump(event.clone(), Some("")),
        bump(event.clone(), None),
        bump(stacked, Some("true")),
    ]
}

/// The jobs a version bump's pull request runs keep clippy's --locked, which fails when
/// Cargo.lock doesn't match, and no step of theirs is left out for it.
fn assert_checks_the_lock(workflow: &Value) {
    let steps = workflow["jobs"]["fmt-clippy"]["steps"].as_array().unwrap();
    let clippy = steps.iter().find(|step| step["id"] == "clippy").unwrap();
    let command = clippy["run"].as_str().unwrap();
    assert!(
        command.starts_with("cargo clippy ") && command.contains(" --locked "),
        "{command}"
    );
    assert_eq!(clippy["if"], "${{ !cancelled() }}");
}

#[test]
fn ci_runs_only_fmt_and_clippy_for_a_version_bump_and_everything_on_main_or_when_unsure() {
    let ci = workflow_file("ci.yml");
    let ran = |event: &Event| run(&ci, event).ran();
    let bumped = ["changes", "fmt-clippy", "test"];
    for action in ["opened", "synchronize", "reopened"] {
        let event = bump(pull_request(action, &["docs"], &[]), Some("true"));
        assert_eq!(ran(&event), names(&bumped), "{action}");
    }
    let labeled = bump(pull_request("synchronize", &["windows"], &[]), Some("true"));
    assert_eq!(ran(&labeled), with(&bumped, &["windows"]));
    assert_checks_the_lock(&ci);

    // The same files on main and on a batch branch.
    assert_eq!(
        ran(&bump(push("refs/heads/main"), Some("true"))),
        with(&CI_FULL, &["image", "close-failure-issue"])
    );
    assert_eq!(
        ran(&bump(push("refs/heads/proofkin/queue/7"), Some("true"))),
        with(&CI_FULL, &["wait-for-test"])
    );

    let event = pull_request("synchronize", &[], &[]);
    let full = with(&CI_FULL, &["changes", "wait-for-test", "image"]);
    for unsure in not_surely_a_bump(&event) {
        assert_eq!(
            ran(&unsure),
            full,
            "{:?} into {}",
            unsure.version_bump,
            unsure.base
        );
    }
    // A changes job that didn't pass, though it said 'true' first.
    for ended in ["failure", "cancelled"] {
        let unsure = ending(bump(event.clone(), Some("true")), "changes", ended);
        assert_eq!(ran(&unsure), full, "changes {ended}");
    }
}

#[test]
fn both_windows_entry_points_run_only_fmt_and_clippy_for_a_version_bump() {
    let windows = workflow_file("windows.yml");
    let ran = |event: &Event| run(&windows, event).ran();
    let full = with(&WINDOWS_FULL, &["changes", "wait-for-test-windows"]);
    for event in [
        labeled("windows", &[]),
        pull_request("synchronize", &["windows"], &[]),
    ] {
        let bumped = bump(event.clone(), Some("true"));
        assert_eq!(
            ran(&bumped),
            names(&["changes", "fmt-clippy", "test-windows"]),
            "{:?}",
            event.action
        );
        for unsure in not_surely_a_bump(&event) {
            assert_eq!(ran(&unsure), full, "{:?}", unsure.version_bump);
        }
        assert_eq!(ran(&ending(bumped.clone(), "changes", "failure")), full);
        // Only a newer run cancels changes.
        assert_eq!(
            ran(&ending(bumped, "changes", "cancelled")),
            names(&["changes", "test-windows"])
        );
    }
    let unlabeled = pull_request("synchronize", &[], &[]);
    assert_eq!(ran(&bump(unlabeled, Some("true"))), names(&[]));
    assert_checks_the_lock(&windows);

    assert_eq!(
        ran(&bump(push("refs/heads/main"), Some("true"))),
        with(&WINDOWS_FULL, &["save-test-times", "close-failure-issue"])
    );
    assert_eq!(
        ran(&bump(push("refs/heads/proofkin/queue/7"), Some("true"))),
        with(&WINDOWS_FULL, &["wait-for-test-windows"])
    );
}

/// On a version bump the required jobs pass, and say why, only when fmt-clippy passed and the
/// build and the parts were skipped, as the changes job decided. Without that decision a skipped
/// job fails them.
#[test]
fn the_summary_jobs_pass_on_a_version_bump_only_with_fmt_clippy_and_the_tests_skipped() {
    let ci = workflow_file("ci.yml");
    let windows = workflow_file("windows.yml");
    let labeled_push = pull_request("synchronize", &["windows"], &[]);
    let linux = ("test", ["test-build", "test-part"]);
    let on_windows = ("test-windows", ["test-windows-build", "test-windows-part"]);
    for (workflow, (summary, tests), event) in [
        (&ci, linux, pull_request("synchronize", &[], &[])),
        (&windows, on_windows, labeled("windows", &[])),
        (&windows, on_windows, labeled_push),
    ] {
        let bumped = bump(event.clone(), Some("true"));
        let passed = run(workflow, &bumped);
        assert_eq!(passed.results[summary], "success");
        assert_eq!(passed.steps[summary], ["Only the version changed"]);
        for job in tests {
            assert_eq!(passed.results[job], "skipped");
        }
        for result in ["failure", "cancelled", "skipped"] {
            let ended = run(workflow, &ending(bumped.clone(), "fmt-clippy", result));
            assert_eq!(ended.results[summary], "failure", "fmt-clippy {result}");
        }

        // A job that ran though the bump skips it, as after a mistake in its condition.
        for job in tests {
            let mut workflow = workflow.clone();
            workflow["jobs"][job]["if"] = "always()".into();
            for result in ["failure", "cancelled"] {
                let ended = run(&workflow, &ending(bumped.clone(), job, result));
                assert_eq!(ended.results[job], result);
                assert_eq!(ended.results[summary], "failure", "{job} {result}");
            }
        }

        // Skipped tests without the decision, or with one of a changes job that then failed.
        let mut unsure = not_surely_a_bump(&event);
        unsure.push(ending(bumped, "changes", "failure"));
        for event in unsure {
            assert_eq!(run(workflow, &event).results[summary], "success");
            for job in tests {
                let ended = run(workflow, &ending(event.clone(), job, "skipped"));
                assert_eq!(ended.results[summary], "failure", "{job} skipped");
            }
        }

        let steps = workflow["jobs"][summary]["steps"].as_array().unwrap();
        let step = steps
            .iter()
            .find(|step| step["name"] == "Only the version changed")
            .unwrap();
        let script = step["run"].as_str().unwrap();
        let (says, checks) = script.split_once('\n').unwrap();
        assert!(says.contains("only bumps the version"), "{says}");
        assert!(says.contains("Main runs them once it is merged"), "{says}");
        assert!(says.ends_with(">> \"$GITHUB_STEP_SUMMARY\""), "{says}");
        // Each of the three checks fails the step.
        assert_eq!(checks.matches("\n  failed=1\nfi\n").count(), 3, "{checks}");
        assert!(checks.ends_with("\nexit \"$failed\"\n"), "{checks}");
    }
}

/// The two changes jobs decide alike, from the merge commit and its first parent, and may only
/// read: the repository, and in ci.yml the pull request's files, for the image's filter. Each
/// job needs the jobs it reads.
#[test]
fn the_changes_jobs_decide_alike_from_the_merge_commit_and_may_only_read() {
    let ci = workflow_file("ci.yml");
    let windows = workflow_file("windows.yml");
    let decision = |workflow: &Value| {
        let job = &workflow["jobs"]["changes"];
        let steps = job["steps"].as_array().unwrap();
        assert_eq!(steps[0]["uses"], "actions/checkout@v7");
        assert_eq!(steps[0]["with"]["fetch-depth"], "2");
        // The event's own commit, also on a rerun.
        assert_eq!(steps[0]["with"]["ref"], Value::Null);
        assert_eq!(steps[1]["id"], "skills");
        assert_eq!(steps[2]["id"], "bump");
        let outputs = ["skills-only", "version-bump"].map(|name| job["outputs"][name].clone());
        (steps[..3].to_vec(), outputs)
    };
    assert_eq!(decision(&ci), decision(&windows));
    assert_eq!(
        ci["jobs"]["changes"]["permissions"],
        serde_json::json!({"contents": "read", "pull-requests": "read"})
    );
    assert_eq!(
        windows["jobs"]["changes"]["permissions"],
        serde_json::json!({"contents": "read"})
    );
    let steps = ci["jobs"]["changes"]["steps"].as_array().unwrap();
    let image = steps.iter().find(|step| step["id"] == "filter").unwrap();
    assert_eq!(image["with"]["predicate-quantifier"], Value::Null);

    for workflow in [&ci, &windows] {
        for (name, job) in workflow["jobs"].as_object().unwrap() {
            let needs = workflow::needs(job);
            let text = job.to_string();
            for (at, _) in text.match_indices("needs.") {
                let read = &text[at + "needs.".len()..];
                let read = &read[..read.find('.').unwrap_or(read.len())];
                assert!(
                    needs.iter().any(|need| need == read) || (read == "*" && !needs.is_empty()),
                    "{name} reads needs.{read} without needing it"
                );
            }
        }
    }
}

/// A repository in a temporary folder, on whose merge commits a changes job's script runs as the
/// runner runs it.
struct Repo {
    dir: tempfile::TempDir,
    /// The next commit's time, later for each git command: git lists the newest merge base first.
    clock: std::cell::Cell<u64>,
}

impl Repo {
    fn new(script: &str) -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
            clock: std::cell::Cell::new(1_700_000_000),
        };
        std::fs::create_dir(repo.path("")).unwrap();
        std::fs::write(repo.dir.path().join("script.sh"), script).unwrap();
        std::fs::write(repo.dir.path().join("gitconfig"), "").unwrap();
        repo.must(&["init", "-q", "-b", "main"]);
        repo
    }

    fn path(&self, file: &str) -> PathBuf {
        self.dir.path().join("repo").join(file)
    }

    fn git(&self, args: &[&str]) -> std::process::Output {
        let shell_path = |file: &str| {
            let path = self.dir.path().join(file);
            path.to_str().unwrap().replace('\\', "/")
        };
        self.clock.set(self.clock.get() + 1);
        std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "core.autocrlf=false", "-c", "gc.auto=0"])
            // Git's own shell finds bash on Windows too.
            .args(["-c", "alias.decide=!bash -e \"$SCRIPT\""])
            .args(args)
            .current_dir(self.path(""))
            .env("GIT_CONFIG_GLOBAL", self.dir.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_COMMITTER_DATE", format!("{} +0000", self.clock.get()))
            .env("SCRIPT", shell_path("script.sh"))
            .env("GITHUB_OUTPUT", shell_path("output"))
            .output()
            .unwrap()
    }

    fn must(&self, args: &[&str]) {
        let done = self.git(args);
        let error = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {args:?}: {error}");
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.path(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit(&self) {
        self.must(&["add", "-A"]);
        self.must(&["commit", "-qm", "c"]);
    }

    /// Whether the script passes on the commit checked out, and what it says.
    fn decide(&self) -> (bool, String) {
        let output = self.dir.path().join("output");
        std::fs::write(&output, "").unwrap();
        let passed = self.git(&["decide"]).status.success();
        (passed, std::fs::read_to_string(&output).unwrap())
    }

    /// What the script says of a pull request with `change`, from the branch `start`, merged
    /// into main.
    fn decision(&self, change: &dyn Fn()) -> (bool, String) {
        self.must(&["checkout", "-qB", "pull", "start"]);
        change();
        self.commit();
        self.must(&["checkout", "-q", "--detach", "main"]);
        self.must(&["merge", "-q", "--no-ff", "-m", "m", "pull"]);
        self.decide()
    }
}

/// Runs the changes jobs' script on merge commits, as the runner does: it says `only` for a pull
/// request that changes skills and nothing else, whatever main changed since the branch left it,
/// and finds the one other file among more than the 3,000 GitHub lists. Without the base commit
/// it fails, which gets the full CI.
#[test]
fn the_changes_jobs_script_finds_only_skills_in_the_merge_commit_whatever_its_size() {
    let ci = workflow_file("ci.yml");
    let repo = Repo::new(ci["jobs"]["changes"]["steps"][1]["run"].as_str().unwrap());
    let write = |file: &str, text: &str| repo.write(file, text);
    let decision = |change: &dyn Fn()| repo.decision(change);

    write(SKILL, "one\ntwo\nthree\n");
    write("src/lib.rs", "one\n");
    repo.commit();
    assert_eq!(repo.decide(), (false, String::new()), "no base commit");
    repo.must(&["branch", "start"]);
    write("build.rs", "main moved on\n");
    repo.commit();

    let only = (true, "only=true\n".to_owned());
    let not_only = (true, String::new());
    assert_eq!(decision(&|| write(SKILL, "one\ntwo\nfour\n")), only);
    assert_eq!(
        decision(&|| write(".proofkin/skills/deep/er.md", "a\n")),
        only
    );
    for (what, files) in NOT_ONLY_SKILLS {
        let change = || files.iter().for_each(|file| write(file, "changed\n"));
        assert_eq!(decision(&change), not_only, "{what}");
    }
    let moved_out = || {
        std::fs::create_dir_all(repo.path("docs")).unwrap();
        std::fs::rename(repo.path(SKILL), repo.path("docs/moved.md")).unwrap();
    };
    assert_eq!(decision(&moved_out), not_only, "moved out");
    let moved_in = || {
        std::fs::rename(
            repo.path("src/lib.rs"),
            repo.path(".proofkin/skills/lib.md"),
        )
        .unwrap()
    };
    assert_eq!(decision(&moved_in), not_only, "moved in");
    let many = || {
        for n in 0..3001 {
            write(&format!(".proofkin/skills/pad/{n}.txt"), "");
        }
        write("src/lib.rs", "two\n");
    };
    assert_eq!(decision(&many), not_only, "more files than GitHub lists");
}

/// The path of a Python with tomllib (3.11), which scripts/ci_version_bump.py needs. CI must have
/// one. Not the name that found it: `py` would follow the script's first line to another Python.
fn python() -> Option<String> {
    let found = ["python3", "python", "py"].into_iter().find_map(|name| {
        let out = std::process::Command::new(name)
            .args(["-c", "import sys, tomllib; print(sys.executable)"])
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
    });
    if found.is_none() {
        assert!(std::env::var_os("CI").is_none(), "CI has no Python 3.11");
        eprintln!("skipping: no Python 3.11 on PATH to run scripts/ci_version_bump.py");
    }
    found
}

const BUMP_SCRIPT: &str = "scripts/ci_version_bump.py";

fn bump_says(answer: bool) -> (bool, String) {
    (true, format!("version_bump={answer}\n"))
}

/// A repository whose main has [`BUMP_SCRIPT`] and a package, on which the changes jobs' other
/// script runs. None (and a note) when there is no Python.
fn bump_repo() -> Option<Repo> {
    let ci = workflow_file("ci.yml");
    let script = ci["jobs"]["changes"]["steps"][2]["run"].as_str().unwrap();
    let call = "| python3 -I - ";
    assert_eq!(script.matches(call).count(), 1, "{script}");
    let python = python()?.replace('\\', "/");
    let repo = Repo::new(&script.replace(call, &format!("| \"{python}\" -I - ")));
    repo.write(BUMP_SCRIPT, &repo_file(BUMP_SCRIPT));
    repo.set_manifest("0.1.0");
    repo.set_lock("0.1.0");
    repo.write("src/lib.rs", "one\n");
    repo.commit();
    repo.must(&["branch", "start"]);
    Some(repo)
}

impl Repo {
    fn set_manifest(&self, version: &str) {
        let text = format!("[package]\nname = \"app\"\nversion = \"{version}\"\n");
        self.write("Cargo.toml", &text);
    }

    fn set_lock(&self, version: &str) {
        let text = format!("version = 4\n\n[[package]]\nname = \"app\"\nversion = \"{version}\"\n");
        self.write("Cargo.lock", &text);
    }

    fn bump(&self) {
        self.set_manifest("0.2.0");
        self.set_lock("0.2.0");
    }
}

/// Runs the changes jobs' other script on merge commits: it asks scripts/ci_version_bump.py about
/// the whole pull request, as the merge commit changes main, not about its last commit, nor what
/// main changed since. Without a base commit it says nothing, which gets the full CI.
#[test]
fn the_changes_jobs_script_finds_a_version_bump_in_the_whole_pull_request() {
    let Some(repo) = bump_repo() else { return };
    assert_eq!(repo.decide(), (true, String::new()), "no base commit");
    repo.write("build.rs", "main moved on\n");
    repo.commit();

    let bump = || repo.bump();
    assert_eq!(repo.decision(&bump), bump_says(true), "one commit");
    let main_merged_in = || {
        repo.set_manifest("0.2.0");
        repo.commit();
        repo.must(&["merge", "-q", "--no-ff", "-m", "m", "main"]);
        repo.set_lock("0.2.0");
    };
    assert_eq!(
        repo.decision(&main_merged_in),
        bump_says(true),
        "two commits, with main merged in between"
    );
    let more_before = || {
        repo.write("src/lib.rs", "two\n");
        repo.commit();
        repo.bump();
    };
    assert_eq!(
        repo.decision(&more_before),
        bump_says(false),
        "only the last commit is a bump"
    );
}

/// A bump whose merge takes a feature out of main isn't one, though a diff from the newer of its
/// two merge bases shows only the bump. Main's copy of scripts/ci_version_bump.py decides, not
/// the pull request's, and when main has none there is no answer, which gets the full CI.
#[test]
fn the_bases_script_judges_a_bump_by_what_the_merge_does_to_the_base() {
    let Some(repo) = bump_repo() else { return };
    repo.must(&["checkout", "-qb", "feature"]);
    repo.write("src/feature.rs", "feature\n");
    repo.commit();
    repo.must(&["checkout", "-q", "main"]);
    repo.write("build.rs", "main moved on\n");
    repo.commit();

    let lenient_script = || {
        let script = repo_file(BUMP_SCRIPT);
        let not_a_bump = "answer, reason = \"false\", str(error)";
        assert_eq!(script.matches(not_a_bump).count(), 1);
        let a_bump = not_a_bump.replace("false", "true");
        repo.write(BUMP_SCRIPT, &script.replace(not_a_bump, &a_bump));
        repo.bump();
    };
    assert_eq!(
        repo.decision(&lenient_script),
        bump_says(false),
        "the pull request's own script calls everything a bump"
    );

    let feature_dropped = || {
        repo.must(&["reset", "-q", "--hard", "main"]);
        repo.must(&["merge", "-q", "--no-ff", "-m", "m", "feature"]);
        repo.must(&["revert", "--no-edit", "-m", "1", "HEAD"]);
        repo.must(&["checkout", "-q", "main"]);
        repo.must(&["merge", "-q", "--no-ff", "-m", "m", "feature"]);
        repo.must(&["checkout", "-q", "pull"]);
        repo.bump();
    };
    assert_eq!(
        repo.decision(&feature_dropped),
        bump_says(false),
        "the merge takes the feature out of main"
    );
    assert!(!repo.path("src/feature.rs").exists());
    // The history is the one meant: from the merge base git names first, only the bump shows.
    let says = |args: &[&str]| String::from_utf8(repo.git(args).stdout).unwrap();
    let bases = says(&["merge-base", "--all", "HEAD^1", "HEAD^2"]);
    assert_eq!(bases.lines().count(), 2, "{bases}");
    let first = says(&["merge-base", "HEAD^1", "HEAD^2"]);
    let changed = says(&["diff", "--name-only", first.trim(), "HEAD^2"]);
    assert_eq!(changed, "Cargo.lock\nCargo.toml\n");

    repo.must(&["checkout", "-q", "main"]);
    repo.must(&["rm", "-q", BUMP_SCRIPT]);
    repo.commit();
    let bump = || repo.bump();
    let nothing = (true, String::new());
    assert_eq!(repo.decision(&bump), nothing, "no script on main");
}

/// The tests the list must keep. The scan finds only those that read this repository's skills,
/// so it wouldn't name the last one, which uses temporary repositories, if the list lost it.
const REQUIRED: [&str; 3] = [
    "the_repositorys_proofkin_dev_skill_goes_with_its_steps_and_names_only_what_exists",
    "a_written_lesson_quoting_markdown_keeps_the_proofkin_dev_skill_linking_only_to_what_exists",
    "a_step_may_name_a_skill_only_its_folders_repository_keeps_and_its_worker_follows_it",
];

/// Both skill-tests jobs run the listed tests, all of them by their full names, and the part of
/// the claims gate that needs no results. The two lists are one, it has the required tests, and
/// each test on it exists.
#[test]
fn the_fast_path_runs_its_listed_tests_which_all_exist_and_the_claims_gate_without_results() {
    let ci = workflow_file("ci.yml");
    let windows = workflow_file("windows.yml");
    let list = listed(&ci);
    assert_eq!(list, listed(&windows), "the two workflows' lists");
    for test in REQUIRED {
        assert!(list.iter().any(|listed| listed == test), "no {test}");
    }
    let unique: BTreeSet<&String> = list.iter().collect();
    assert_eq!(unique.len(), list.len(), "{list:?}");

    let agents = scan::rust_tests(&repo_file("tests/agents.rs"));
    for test in &list {
        assert!(agents.contains(test), "tests/agents.rs has no test {test}");
    }

    for (workflow, python) in [(&ci, "python3"), (&windows, "python")] {
        let job = &workflow["jobs"]["skill-tests"];
        assert_eq!(job["permissions"], serde_json::json!({"contents": "read"}));
        let steps = job["steps"].as_array().unwrap();
        let runs: Vec<(&str, &Value)> = steps
            .iter()
            .filter_map(|step| Some((step["run"].as_str()?, step)))
            .collect();
        let find = |part: &str| {
            let found: Vec<_> = runs.iter().filter(|(run, _)| run.contains(part)).collect();
            assert_eq!(found.len(), 1, "one step runs {part}");
            found[0]
        };
        let (_, tests) = find(&format!(
            "{python} scripts/ci_timed.py \"Skill tests\" -- \\\n  \
             cargo test --locked --test agents -- --exact $SKILL_TESTS"
        ));
        assert_eq!(
            tests["env"]["SKILL_TESTS"],
            "${{ needs.changes.outputs.skill-tests }}"
        );
        let (claims, _) = find("scripts/evidence.py");
        assert_eq!(
            claims.trim(),
            format!("{python} scripts/evidence.py --ids-only")
        );
        // A step that may fail, or be left out, wouldn't fail the job.
        for step in steps {
            assert_eq!(step["continue-on-error"], Value::Null, "{step}");
            assert_eq!(step["if"], Value::Null, "{step}");
        }
    }
}

/// Tests that list every file of the repository, but read none under `.proofkin/skills/`, with
/// what keeps the fast path safe without them.
/// [`the_docs_link_only_to_the_skill_the_listed_tests_read_and_to_no_heading_of_it`] holds it.
const LISTS_EVERY_FILE: [&str; 1] = ["tests/docs_links.test.cjs"];

/// The tests that read the repository's own skills and are on neither list, by name.
fn unlisted(found: &BTreeMap<String, String>, list: &[String]) -> Vec<String> {
    found
        .iter()
        .filter(|(test, _)| {
            let agents = test.strip_prefix("tests/agents.rs::");
            !agents.is_some_and(|name| list.iter().any(|listed| listed == name))
                && !LISTS_EVERY_FILE.contains(&test.as_str())
        })
        .map(|(test, why)| format!("{test}: {why}"))
        .collect()
}

#[test]
fn every_test_that_reads_the_repositorys_skills_is_on_the_fast_paths_list() {
    let found = scan::readers(&scan::repository(Path::new(env!("CARGO_MANIFEST_DIR"))));
    let list = listed(&workflow_file("ci.yml"));
    assert_eq!(
        unlisted(&found, &list),
        Vec::<String>::new(),
        "tests that read this repository's .proofkin/skills/ but don't run for a pull request \
         that changes only skills: add each to skill-tests in the changes jobs of ci.yml and \
         windows.yml"
    );
    // The scan sees the readers there are, so an empty answer means something.
    for test in &list[..2] {
        let test = format!("tests/agents.rs::{test}");
        assert!(found.contains_key(&test), "{test}: {found:?}");
    }
    for test in LISTS_EVERY_FILE {
        assert!(found.contains_key(test), "{test} no longer lists the files");
    }
}

/// tests/docs_links.test.cjs, which the fast path leaves out, checks that git tracks the files
/// the docs link to and that a linked heading exists. A pull request that changes only skills
/// can break it only through a link into `.proofkin/skills/`: the docs link to no heading there,
/// and only to a file whose absence fails the listed tests.
#[test]
fn the_docs_link_only_to_the_skill_the_listed_tests_read_and_to_no_heading_of_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("README.md")];
    scan::walk(&root.join("docs"), &mut files);
    let mut links = BTreeSet::new();
    for file in files
        .iter()
        .filter(|file| file.extension().is_some_and(|e| e == "md"))
    {
        let text = std::fs::read_to_string(file).unwrap();
        for (at, _) in text.match_indices("](") {
            let target = text[at + 2..].split([')', '\n']).next().unwrap();
            if target.contains(".proofkin/skills") && !target.starts_with("https://") {
                links.insert(target.trim_start_matches("../").to_owned());
            }
        }
    }
    assert_eq!(links, names(&[SKILL]));
}

/// The scan's own proof: made-up tests that read the repository's skills are caught and named,
/// however they come by the path, and those that only write such a path in a temporary folder,
/// or name it, aren't.
#[test]
fn the_scan_names_a_made_up_unlisted_test_and_no_test_that_only_writes_to_a_temporary_folder() {
    let readers = [
        (
            "tests/direct.rs",
            r##"fn borrows(a: &str) -> impl Fn() + use<'_> { move || drop(a) }
            #[test]
            fn reads_directly() {
                let root = Path::new(env!("CARGO_MANIFEST_DIR"));
                let text = std::fs::read_to_string(root.join(".proofkin/skills/x.md")).unwrap();
            }"##,
        ),
        (
            "tests/constant.rs",
            r##"const FOLDER: &str = ".proofkin/skills";
            fn repo_file(path: &str) -> String {
                let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
                std::fs::read_to_string(&path).unwrap()
            }
            #[tokio::test(flavor = "multi_thread")]
            async fn reads_by_a_helper_and_a_constant() {
                assert!(repo_file(&format!("{FOLDER}/x.md")).contains("Lessons"));
            }"##,
        ),
        (
            "tests/helper.rs",
            r##"fn skill() -> String {
                let mut parts = [".proofkin", "skills"].iter();
                let read = |folder: &Path| std::fs::read_dir(folder.join("skills"));
                read(&root().join(".proofkin"))
            }
            fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")) }
            #[test]
            fn reads_by_helpers_without_arguments() { assert!(skill().len() > 1); }"##,
        ),
        (
            "tests/loops.rs",
            r##"#[test]
            fn reads_in_a_loop() {
                for (file, needle) in [("docs/a.md", "a"), (".proofkin/skills/x.md", "b")] {
                    let path = format!("{}/{file}", env!("CARGO_MANIFEST_DIR"));
                    assert!(std::fs::read_to_string(path).unwrap().contains(needle));
                }
            }"##,
        ),
        (
            "tests/included.rs",
            r##"const TEXT: &str = include_str!("../.proofkin/skills/x.md");
            #[test]
            fn includes_it() { assert!(TEXT.contains("a")); }"##,
        ),
        (
            "tests/relative.rs",
            r##"#[test]
            fn reads_from_the_working_folder() {
                std::fs::read_to_string(".proofkin/skills/x.md").unwrap();
            }"##,
        ),
        (
            "src/method.rs",
            r##"struct Reader;
            impl Reader {
                fn fetch(&self, path: &str) { std::fs::canonicalize(path); }
            }
            #[test]
            fn reads_by_a_method() { reader().fetch(".proofkin/skills/x.md"); }"##,
        ),
        (
            "src/loads.rs",
            r##"#[cfg(test)]
            mod tests {
                #[test]
                fn loads_by_the_library() {
                    let repo = Repo { path: Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf() };
                    crate::repository_skills::load(&repo.path);
                }
            }"##,
        ),
        (
            "tests/split.test.cjs",
            r##"const root = path.join(__dirname, "..");
            const read = (...parts) => fs.readFileSync(path.join(root, ...parts), "utf8");
            test("reads it", () => { assert.match(read(".proofkin/skills/x.md"), /a"b/); });"##,
        ),
        (
            "tests/template.test.mjs",
            r##"const here = path.dirname(fileURLToPath(import.meta.url));
            function skill(name) { return fs.readFileSync(`${here}/../.proofkin/skills/${name}`); }
            test("reads it", () => skill("x.md"));"##,
        ),
        (
            "tests/imported.test.cjs",
            r##"const { read } = require("./fixtures/read.cjs");
            test("reads it", () => read("skills/x.md"));"##,
        ),
        (
            "tests/imported_whole.test.cjs",
            r##"const helper = require("./fixtures/read.cjs");
            test("reads it", () => helper.read("skills/x.md"));"##,
        ),
        (
            "tests/later.test.cjs",
            r##"const files = [];
            const all = () => files.map((file) => fs.readFileSync(file));
            all();
            files.push(path.join(__dirname, "..", ".proofkin", "skills", "x.md"));
            all();"##,
        ),
        (
            "tests/tracked.test.cjs",
            r##"const files = execFileSync("git", ["ls-files"], { cwd: path.join(__dirname, "..") });"##,
        ),
    ];
    let library = (
        "src/repository_skills.rs",
        r##"pub const DIR: &str = ".proofkin/skills";
        pub fn load(root: &Path) -> Loaded { read_all(root) }
        fn read_all(root: &Path) -> Loaded { std::fs::read_dir(root.join(DIR)) }"##,
    );
    let helper = (
        "tests/fixtures/read.cjs",
        r##"const root = path.join(__dirname, "..", "..");
        const read = (file) => fs.readFileSync(path.join(root, ".proofkin", file), "utf8");
        module.exports = { read };"##,
    );
    let others = [
        (
            "tests/imports.test.cjs",
            r##"const { read } = require("./fixtures/read.cjs");
            test("reads another", () => read("plan-conventions.md"));"##,
        ),
        (
            "tests/temporary.rs",
            r##"const SKILL: &str = ".proofkin/skills/x.md";
            fn repo_file(path: &str) -> String {
                std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
            }
            #[test]
            fn writes_in_a_temporary_folder() {
                let root = Path::new(env!("CARGO_MANIFEST_DIR"));
                let script = root.join("tests/fixtures/fake.mjs");
                let dir = tempfile::tempdir().unwrap();
                std::fs::create_dir_all(dir.path().join(".proofkin/skills")).unwrap();
                std::fs::write(dir.path().join(SKILL), repo_file("docs/skills.md")).unwrap();
                proofkin::repository_skills::load(dir.path());
                assert_eq!(run(&script, dir.path()), [SKILL, ".proofkin/skills/y.md"]);
            }
            #[test]
            fn reads_another_file_of_the_folder_above() {
                // root.join(".proofkin/skills/x.md") in a comment is nothing.
                assert!(repo_file(".proofkin/plan-conventions.md").contains(SKILL));
            }
            fn never_called() { repo_file(SKILL); }"##,
        ),
        (
            "src/same_name.rs",
            r##"struct Tools;
            impl Tools {
                fn locate(found: &str, search: &str) { std::fs::canonicalize(search); }
            }
            impl Workspace {
                fn locate(&self, path: &str) -> bool { path.contains("x") }
            }
            #[test]
            fn calls_a_method_named_as_another_types_function_without_self() {
                workspace().locate(".proofkin/skills/x.md");
            }"##,
        ),
        (
            "tests/temporary.test.cjs",
            r##"const ui = path.join(__dirname, "..", "ui");
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "x-"));
            fs.writeFileSync(path.join(dir, ".proofkin/skills/x.md"), "a");
            assert.equal(fs.readFileSync(path.join(ui, "app.css")), ".proofkin/skills/x.md");"##,
        ),
    ];
    let sources: Vec<(String, String)> = readers
        .iter()
        .chain([&library, &helper])
        .chain(&others)
        .map(|(file, text)| (file.to_string(), text.to_string()))
        .collect();
    let found = scan::readers(&sources);
    let expected = [
        "src/loads.rs::loads_by_the_library",
        "src/method.rs::reads_by_a_method",
        "tests/constant.rs::reads_by_a_helper_and_a_constant",
        "tests/direct.rs::reads_directly",
        "tests/helper.rs::reads_by_helpers_without_arguments",
        "tests/imported.test.cjs",
        "tests/imported_whole.test.cjs",
        "tests/included.rs::includes_it",
        "tests/later.test.cjs",
        "tests/loops.rs::reads_in_a_loop",
        "tests/relative.rs::reads_from_the_working_folder",
        "tests/split.test.cjs",
        "tests/template.test.mjs",
        "tests/tracked.test.cjs",
    ];
    assert_eq!(
        found.keys().map(String::as_str).collect::<Vec<_>>(),
        expected,
        "{found:#?}"
    );

    // Not on the list, each is named; on it, it isn't.
    let list = ["reads_directly".to_owned()];
    assert_eq!(unlisted(&found, &list).len(), expected.len());
    let agents = BTreeMap::from([
        ("tests/agents.rs::reads_directly".to_owned(), String::new()),
        ("tests/agents.rs::made_up".to_owned(), "reads it".to_owned()),
    ]);
    assert_eq!(
        unlisted(&agents, &list),
        ["tests/agents.rs::made_up: reads it"]
    );
}
