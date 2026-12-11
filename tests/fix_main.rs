//! Fix main first (#1879) with a fake gh (`tests/fixtures/fix_main_gh.cjs`, run as
//! `PROOFKIN_GH`): the boss takes the open `P0` issues of acme/app, which it links, triages
//! them and drafts and starts their plans, and changes a plan's priority when its issue is
//! relabeled. While a real break's issue is open it holds the merges of acme/app's pull requests
//! but the fix, and proposes a revert, which asks the owner first, when no fix merged in time.
//! A fake boss stands in for the drafter, the plans that run and the owner's approvals (see
//! [`fix_main::Boss`]). Each test runs in a process of its own, with its own fake gh and state.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use anyhow::Result;
use proofkin::Profile;
use proofkin::audit::{AuditLog, AuditRecord, FixMainEvent};
use proofkin::fix_main::hold::{health, holding};
use proofkin::fix_main::{self, Boss, LivePlan, State, Verdict};
use proofkin::plan::{Plan, Priority};
use proofkin::plan_draft::Subject;
use serde_json::{Value, json};

const DIR: &str = "PROOFKIN_TEST_FIX_MAIN_GH_DIR";
/// The commit main last passed on, and the one it failed on.
const GOOD: &str = "1111111111111111111111111111111111111111";
const BAD: &str = "badbadbadbad2222222222222222222222222222";

/// Runs `test` in a process of its own, whose `PROOFKIN_GH` is the fake gh in a folder of its
/// own; `run` gets that folder.
fn with_fake_gh(test: &str, run: impl AsyncFnOnce(&Path)) {
    if let Some(gh) = std::env::var_os(DIR) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(Box::pin(run(Path::new(&gh))));
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let gh = tmp.path();
    let script = gh.join("fake-gh.cjs");
    fs::write(&script, include_str!("fixtures/fix_main_gh.cjs")).unwrap();
    let fake = gh.join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    let launcher = if cfg!(windows) {
        format!("@node \"{}\" %*\r\n", script.display())
    } else {
        format!("#!/bin/sh\nexec node '{}' \"$@\"\n", script.display())
    };
    fs::write(&fake, launcher).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .envs([(DIR, gh), ("PROOFKIN_GH", fake.as_path())])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// Profile boss, signed in to GitHub as alice, linking acme/app.
fn boss(home: &Path) -> Profile {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::profile::GithubAuth;

    let mut profile = Profile::open_in(&home.join("profiles"), "boss").unwrap();
    profile.config.github = Some(GithubAuth::Gh {
        user: "alice".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: home.join("app"),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    profile
}

/// The fake gh's state: `issues`, the workflow runs of acme/app (ci's run 90 passed on
/// [`GOOD`], its run 100 failed on [`BAD`]), what a re-run of run 100's failed jobs gives
/// (`rerun`), the commits between the two: pull requests #41 and #42 merged; and who can push
/// to acme/app: alice, its admin.
fn seed(gh: &Path, issues: Value, rerun: Value) {
    let run = |id: u64, sha: &str, conclusion: &str| {
        json!({
            "id": id, "workflow_id": 5, "name": "ci", "head_branch": "main", "head_sha": sha,
            "status": "completed", "conclusion": conclusion, "run_attempt": 1,
        })
    };
    let state = json!({
        "issues": issues,
        "runs": [run(90, GOOD, "success"), run(100, BAD, "failure")],
        "rerun": { "100": rerun },
        "compare": { format!("{GOOD}...{BAD}"): [
            "Merge pull request #41 from acme/speed\n\nSpeed up the parser",
            "Keep empty lines (#42)",
            "Bump the version",
        ] },
        "permissions": { "alice": "admin" },
    });
    fs::write(gh.join("state.json"), state.to_string()).unwrap();
    fs::write(gh.join("calls.jsonl"), "").unwrap();
}

/// Issue 7, "CI is failing on main", as ci.yml opens it (#1877) about its run 100.
fn ci_issue() -> Value {
    json!({
        "number": 7, "title": "CI is failing on main", "author": "github-actions[bot]",
        "labels": ["P0"],
        "body": format!(
            "CI failed: [ci run](https://github.com/acme/app/actions/runs/100) on commit \
             [badbadb](https://github.com/acme/app/commit/{BAD}). Its jobs: `test` failure, \
             `image` success.\n\nFailing tests:\n\n- `agents::a_peer_reconnects`\n\
             - `lib::plan::priority::tests::a_step_moves_up`\n"
        ),
    })
}

fn state(gh: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(gh.join("state.json")).unwrap()).unwrap()
}

fn change_state(gh: &Path, change: impl FnOnce(&mut Value)) {
    let mut now = state(gh);
    change(&mut now);
    fs::write(gh.join("state.json"), now.to_string()).unwrap();
}

/// The API calls the fake gh took, as `METHOD endpoint`.
fn calls(gh: &Path) -> Vec<String> {
    fs::read_to_string(gh.join("calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| {
            let call: Value = serde_json::from_str(line).unwrap();
            format!(
                "{} {}",
                call["method"].as_str().unwrap(),
                call["endpoint"].as_str().unwrap()
            )
        })
        .collect()
}

/// The comments posted on issue `number`.
fn comments(gh: &Path, number: u64) -> Vec<String> {
    state(gh)["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["issue"] == number)
        .map(|c| c["body"].as_str().unwrap().to_owned())
        .collect()
}

fn labels(gh: &Path, number: u64) -> Vec<String> {
    let state = state(gh);
    let issue = state["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["number"] == number)
        .unwrap()
        .clone();
    serde_json::from_value(issue["labels"].clone()).unwrap()
}

fn reruns(gh: &Path) -> usize {
    calls(gh)
        .iter()
        .filter(|c| c.ends_with("/rerun-failed-jobs"))
        .count()
}

/// The audit's Fix main first records, as `(event, issue)`.
fn audited(profile: &Profile) -> Vec<(FixMainEvent, u64)> {
    AuditLog::read_records(&profile.audit_path(), 100)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            AuditRecord::FixMain(fix) => Some((fix.fix_main, fix.issue)),
            _ => None,
        })
        .collect()
}

/// A boss whose drafter writes a plan that works on the issue asked for, and whose plans
/// start as live plans.
#[derive(Default)]
struct FakeBoss {
    /// The goal and issue of each draft asked for.
    drafts: Mutex<Vec<(String, String)>>,
    started: Mutex<Vec<String>>,
    live: Mutex<Vec<LivePlan>>,
    priorities: Mutex<Vec<(u64, Priority, String)>>,
    feed: Mutex<Vec<String>>,
    /// What the steps of each plan that ended said, by plan.
    results: Mutex<Vec<(u64, String)>>,
    /// The approvals asked of the owner, as `(key, title, text)`, each once; and the owner's
    /// answer to them, none while they wait.
    asked: Mutex<Vec<(String, String, String)>>,
    answer: Mutex<Option<bool>>,
}

impl FakeBoss {
    fn drafts(&self) -> Vec<(String, String)> {
        self.drafts.lock().unwrap().clone()
    }

    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }

    fn feed(&self) -> Vec<String> {
        self.feed.lock().unwrap().clone()
    }

    fn said(&self, text: &str) -> bool {
        self.feed().iter().any(|line| line.contains(text))
    }
}

#[async_trait::async_trait]
impl Boss for FakeBoss {
    async fn draft(&self, ask: proofkin::plan_draft::Ask) -> Result<String> {
        let issue = match ask.issue {
            Some(Subject::Issue(issue)) => issue.to_string(),
            Some(Subject::WorkItem(item)) => item.to_string(),
            None => String::new(),
        };
        self.drafts
            .lock()
            .unwrap()
            .push((ask.goal.unwrap_or_default(), issue.clone()));
        Ok(format!(
            "// Drafted by copilot (planner-1): issue {issue}\n\
             fix @alice:app issue={issue} Fix it\nship after fix pr @alice:app\n"
        ))
    }

    async fn start(&self, text: String) -> Result<(u64, String)> {
        let plan = Plan::parse(&text)?;
        let mut started = self.started.lock().unwrap();
        started.push(text.clone());
        let id = 40 + started.len() as u64;
        let run = format!("run-{id}");
        self.live.lock().unwrap().push(LivePlan {
            plan: id,
            run: run.clone(),
            priority: plan.priority(),
            issue: fix_main::plan_issue(&plan, None),
        });
        Ok((id, run))
    }

    fn plans(&self) -> Vec<LivePlan> {
        self.live.lock().unwrap().clone()
    }

    fn set_priority(&self, plan: u64, to: Priority, by: &str) -> Option<Priority> {
        let mut live = self.live.lock().unwrap();
        let running = live.iter_mut().find(|p| p.plan == plan)?;
        let was = running.priority;
        (was != to).then(|| {
            running.priority = to;
            self.priorities
                .lock()
                .unwrap()
                .push((plan, to, by.to_owned()));
            was
        })
    }

    fn tell(&self, _level: &str, text: &str) {
        self.feed.lock().unwrap().push(text.to_owned());
    }

    fn results(&self, plan: u64) -> Vec<String> {
        let results = self.results.lock().unwrap();
        results
            .iter()
            .filter(|(of, _)| *of == plan)
            .map(|(_, result)| result.clone())
            .collect()
    }

    fn approval(&self, key: &str, title: &str, text: &str) -> Option<bool> {
        let mut asked = self.asked.lock().unwrap();
        if !asked.iter().any(|(k, ..)| k == key) {
            asked.push((key.to_owned(), title.to_owned(), text.to_owned()));
        }
        *self.answer.lock().unwrap()
    }
}

/// A `P0` issue ci.yml opened about its failed run is taken once, across a restart too: one
/// comment says the boss took it and what it will do, the feed and the audit log say so once,
/// and the run's failed jobs are re-run once. While that re-run runs, nothing more happens.
#[test]
fn a_p0_issue_a_workflow_opened_is_taken_once_with_a_comment_the_feed_and_the_audit() {
    with_fake_gh(
        "a_p0_issue_a_workflow_opened_is_taken_once_with_a_comment_the_feed_and_the_audit",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(
                gh,
                json!([ci_issue()]),
                json!({ "status": "in_progress", "conclusion": null }),
            );

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(looked.soon, "it looks again soon for the re-run's result");
            let took = comments(gh, 7);
            assert_eq!(took.len(), 1, "{took:?}");
            assert!(
                took[0].starts_with(
                    "Proofkin's boss took this issue (Fix main first): it re-runs the failed \
                     jobs of run 100 once"
                ),
                "{}",
                took[0]
            );
            assert!(fake.said("Fix main first: took P0 issue acme/app#7 (CI is failing on main)"));
            assert!(fake.said("Fix main first: re-running the failed jobs of run 100 of acme/app"));
            assert_eq!(reruns(gh), 1);

            fix_main::look(&profile, &fake).await.unwrap();
            // The boss restarts: what it took is kept.
            let restarted = FakeBoss::default();
            fix_main::look(&profile, &restarted).await.unwrap();
            assert_eq!(comments(gh, 7).len(), 1);
            assert_eq!(reruns(gh), 1);
            assert!(!restarted.said("took P0 issue"), "{:?}", restarted.feed());
            assert_eq!(audited(&profile), [(FixMainEvent::Taken, 7)]);
            assert!(fake.drafts().is_empty() && restarted.drafts().is_empty());
            let kept = State::load(&profile).unwrap();
            let open = kept.open_issues("acme/app");
            assert_eq!(open.len(), 1);
            assert_eq!((open[0].0, open[0].1.verdict), (7, None));
        },
    );
}

/// The re-run of the failed jobs passes: the issue is flaky. The boss says so on it with the
/// run, labels it flaky and removes P0, and drafts a plan for it at priority high that makes
/// each failing test deterministic, never by a timeout or a retry. A flaky issue isn't main
/// failing.
#[test]
fn a_rerun_that_passes_makes_the_issue_flaky_with_a_high_plan() {
    with_fake_gh(
        "a_rerun_that_passes_makes_the_issue_flaky_with_a_high_plan",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "success" }));

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            assert!(fake.drafts().is_empty(), "it waits for the re-run's result");
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);

            let said = comments(gh, 7);
            assert_eq!(said.len(), 3, "{said:?}");
            assert!(
                said[1].starts_with(
                    "**Flaky**: the re-run of the failed jobs of \
                     [run 100](https://github.com/acme/app/actions/runs/100) passed (attempt 2)"
                ),
                "{}",
                said[1]
            );
            assert!(said[2].contains("started plan 41"), "{}", said[2]);
            assert_eq!(labels(gh, 7), ["flaky"]);
            assert!(fake.said("Fix main first: acme/app#7 is flaky"));
            let drafts = fake.drafts();
            assert_eq!(drafts.len(), 1);
            let (goal, issue) = &drafts[0];
            assert_eq!(issue, "acme/app#7");
            for words in [
                "Make the failing tests of issue acme/app#7 deterministic.",
                "`agents::a_peer_reconnects`, `lib::plan::priority::tests::a_step_moves_up`",
                "a race, a lost wake-up, a hang",
                "Never raise a timeout or add a retry to make it pass.",
                "Put issue=acme/app#7 on the step that makes the fix",
            ] {
                assert!(goal.contains(words), "{words:?} in {goal}");
            }
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::High));

            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(fake.drafts().len(), 1, "one plan for the issue");
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.failing("acme/app"),
                None,
                "a flaky issue holds nothing"
            );
            let taken = &kept.repos["acme/app"].issues[&7];
            assert_eq!(taken.verdict, Some(Verdict::Flaky));
            assert_eq!(
                taken.plan.as_ref().map(|p| p.priority),
                Some(Priority::High)
            );
            assert_eq!(
                audited(&profile),
                [
                    (FixMainEvent::Taken, 7),
                    (FixMainEvent::Flaky, 7),
                    (FixMainEvent::Planned, 7)
                ]
            );
        },
    );
}

/// A newer run of the failed workflow on main that passed answers the triage: no re-run, and
/// the issue is flaky, its comment naming that run.
#[test]
fn a_newer_run_on_main_that_passed_answers_the_triage_without_a_rerun() {
    with_fake_gh(
        "a_newer_run_on_main_that_passed_answers_the_triage_without_a_rerun",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            change_state(gh, |state| {
                state["runs"].as_array_mut().unwrap().push(json!({
                    "id": 110, "workflow_id": 5, "name": "ci", "head_branch": "main",
                    "head_sha": GOOD, "status": "completed", "conclusion": "success",
                    "run_attempt": 1,
                }));
            });

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(reruns(gh), 0);
            let said = comments(gh, 7);
            assert!(
                said[1].starts_with(
                    "**Flaky**: a newer run of the ci workflow on main, \
                     [run 110](https://github.com/acme/app/actions/runs/110), passed"
                ),
                "{said:?}"
            );
            assert_eq!(labels(gh, 7), ["flaky"]);
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::High));
        },
    );
}

/// The re-run fails again: a real break. The boss says so on the issue and drafts an urgent
/// plan for it that names the failing tests, the failing commit, the last commit main passed on
/// and the pull requests merged between, and whose first step finds the merge that broke main,
/// then fixes it forward. Main is failing until the issue closes.
#[test]
fn a_rerun_that_fails_again_gives_an_urgent_plan_naming_the_tests_commits_and_merges() {
    with_fake_gh(
        "a_rerun_that_fails_again_gives_an_urgent_plan_naming_the_tests_commits_and_merges",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);

            let said = comments(gh, 7);
            assert!(
                said[1].starts_with(
                    "**Real**: the re-run of the failed jobs of \
                     [run 100](https://github.com/acme/app/actions/runs/100) failed again \
                     (attempt 2). Main is broken. The boss drafts an urgent plan: its first step \
                     finds which merge broke main among the 2 pull requests merged between \
                     111111111111 (the last pass) and badbadbadbad"
                ),
                "{said:?}"
            );
            assert_eq!(labels(gh, 7), ["P0"]);
            assert!(fake.said("Fix main first: acme/app#7 is a real break of main"));
            let drafts = fake.drafts();
            assert_eq!(drafts.len(), 1);
            let (goal, issue) = &drafts[0];
            assert_eq!(issue, "acme/app#7");
            for words in [
                "`agents::a_peer_reconnects`, `lib::plan::priority::tests::a_step_moves_up`",
                &format!("The failing commit: {BAD}."),
                &format!("The last commit main passed on: {GOOD}."),
                "The pull requests merged between: #41, #42.",
                "The plan's first step finds which merge broke main: it tests the merges in \
                 that range",
                "Then the plan fixes the break forward",
                "Put issue=acme/app#7 on the step that makes the fix",
            ] {
                assert!(goal.contains(words), "{words:?} in {goal}");
            }
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
            assert!(fake.said("Fix main first: started plan 41 at priority urgent for acme/app#7"));
            let kept = State::load(&profile).unwrap();
            assert_eq!(kept.failing("acme/app"), Some(7));
            let facts = kept.repos["acme/app"].issues[&7].facts.clone().unwrap();
            assert_eq!(facts.pulls, [41, 42]);
            assert_eq!(
                audited(&profile),
                [
                    (FixMainEvent::Taken, 7),
                    (FixMainEvent::Real, 7),
                    (FixMainEvent::Planned, 7)
                ]
            );
        },
    );
}

/// One plan per break: while plan 41 fixes main's break (#7), Windows CI's new P0 issue, a real
/// failure too, starts no other plan. The boss notes it on both issues; the plan's steps read
/// #7's comments.
#[test]
fn a_new_failure_while_main_is_failing_starts_no_other_plan() {
    with_fake_gh(
        "a_new_failure_while_main_is_failing_starts_no_other_plan",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(fake.started().len(), 1);

            change_state(gh, |state| {
                state["issues"].as_array_mut().unwrap().push(json!({
                    "number": 8, "title": "Windows CI is failing on main",
                    "author": "github-actions[bot]", "labels": ["P0"],
                    "body": "[Windows CI run](https://github.com/acme/app/actions/runs/200)\n\n\
                             Failing tests:\n\n- `agents::a_peer_reconnects`\n",
                }));
                state["runs"].as_array_mut().unwrap().push(json!({
                    "id": 200, "workflow_id": 6, "name": "windows", "head_branch": "main",
                    "head_sha": BAD, "status": "completed", "conclusion": "failure",
                    "run_attempt": 1,
                }));
                state["rerun"]["200"] = json!({ "conclusion": "failure" });
            });
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();

            assert_eq!(fake.drafts().len(), 1, "no other plan: {:?}", fake.drafts());
            let on_new = comments(gh, 8);
            assert!(
                on_new
                    .iter()
                    .any(|c| c.starts_with("Main is already failing (#7): the boss's plan 41")),
                "{on_new:?}"
            );
            let on_first = comments(gh, 7);
            let noted: Vec<_> = on_first
                .iter()
                .filter(|c| c.starts_with("Main failed again: #8, run 200."))
                .collect();
            assert_eq!(noted.len(), 1, "{on_first:?}");
            assert!(fake.said("acme/app#8 starts no other plan: plan 41"));
        },
    );
}

/// A P0 issue a person who can push opened that names no failed run on main skips the triage:
/// no run is re-run, its plan is urgent, and it holds no merge, since P0 also means a release or
/// the boss is blocked. #9 names no run; #10 names one that failed on a release's tag, not main.
#[test]
fn a_persons_p0_issue_naming_no_failed_run_on_main_gets_an_urgent_plan_and_holds_no_merge() {
    with_fake_gh(
        "a_persons_p0_issue_naming_no_failed_run_on_main_gets_an_urgent_plan_and_holds_no_merge",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issues = json!([
                {
                    "number": 9, "title": "The boss is blocked", "author": "alice",
                    "labels": ["P0", "bug"], "body": "It starts no plan since the upgrade.",
                },
                {
                    "number": 10, "title": "The release is blocked", "author": "alice",
                    "labels": ["P0"],
                    "body": "See https://github.com/acme/app/actions/runs/300 for the failed \
                             release.",
                },
            ]);
            seed(gh, issues, json!({}));
            change_state(gh, |state| {
                state["runs"].as_array_mut().unwrap().push(json!({
                    "id": 300, "workflow_id": 7, "name": "release", "head_branch": "v1.2.0",
                    "head_sha": BAD, "status": "completed", "conclusion": "failure",
                    "run_attempt": 1,
                }));
            });

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(!looked.soon);
            assert_eq!(reruns(gh), 0);
            for number in [9, 10] {
                let said = comments(gh, number);
                assert!(
                    said[0].contains(
                        "a person opened it with P0, naming no failed run on main, so it skips \
                         the triage and drafts an urgent plan to fix it. Main isn't shown \
                         failing, so it holds no merge."
                    ),
                    "{said:?}"
                );
            }
            let drafts = fake.drafts();
            assert_eq!(
                drafts
                    .iter()
                    .map(|(_, issue)| issue.as_str())
                    .collect::<Vec<_>>(),
                ["acme/app#9", "acme/app#10"]
            );
            assert!(
                drafts[0]
                    .0
                    .starts_with("Fix issue acme/app#9 first: a person labeled it P0"),
                "{}",
                drafts[0].0
            );
            for started in fake.started() {
                let plan = Plan::parse(&started).unwrap();
                assert_eq!(plan.priority, Some(Priority::Urgent));
            }
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            let kept = State::load(&profile).unwrap();
            assert_eq!(kept.failing("acme/app"), None);
            assert_eq!(
                kept.repos["acme/app"].issues[&10].verdict,
                Some(Verdict::Urgent)
            );
            assert!(health_texts(&profile, &["run-41".into(), "run-42".into()], 0).is_empty());
        },
    );
}

/// A P0 issue from an account that can't push to acme/app isn't taken, look after look, though
/// it names a run that failed on main: no comment, re-run or plan, nothing in the feed or the
/// audit log, and it holds no merge.
#[test]
fn a_p0_issue_from_an_account_that_cant_push_isnt_taken() {
    with_fake_gh(
        "a_p0_issue_from_an_account_that_cant_push_isnt_taken",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issue = json!({
                "number": 9, "title": "Main is broken", "author": "mallory", "labels": ["P0"],
                "body": "See https://github.com/acme/app/actions/runs/100.",
            });
            seed(gh, json!([issue]), json!({ "conclusion": "failure" }));
            change_state(gh, |state| state["permissions"]["mallory"] = json!("read"));

            let fake = FakeBoss::default();
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            assert!(
                calls(gh).contains(&"GET repos/acme/app/collaborators/mallory/permission".into()),
                "{:?}",
                calls(gh)
            );
            assert!(
                !calls(gh).iter().any(|c| c.contains("/actions/")),
                "{:?}",
                calls(gh)
            );
            assert!(comments(gh, 9).is_empty());
            assert!(fake.drafts().is_empty() && fake.feed().is_empty());
            assert!(audited(&profile).is_empty());
            assert!(
                State::load(&profile)
                    .unwrap()
                    .open_issues("acme/app")
                    .is_empty()
            );
            assert_eq!(holding(&profile, "acme/app", &[]), None);
        },
    );
}

/// A P0 issue a person who can push opened about a run that failed on main is triaged as a
/// workflow's: the run's failed jobs are re-run once and, failing again, it is a real break
/// whose urgent plan finds the merge that broke main, and it holds acme/app's other merges.
#[test]
fn a_persons_p0_issue_naming_a_failed_run_on_main_is_triaged_and_holds_while_real() {
    with_fake_gh(
        "a_persons_p0_issue_naming_a_failed_run_on_main_is_triaged_and_holds_while_real",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issue = json!({
                "number": 9, "title": "Main is broken", "author": "alice", "labels": ["P0"],
                "body": "CI fails on main: https://github.com/Acme/App/actions/runs/100/job/7",
            });
            seed(gh, json!([issue]), json!({ "conclusion": "failure" }));

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(looked.soon, "it looks again soon for the re-run's result");
            assert_eq!(reruns(gh), 1);
            let took = comments(gh, 9);
            assert!(
                took[0].contains(
                    "a person opened it with P0 about run 100, which failed on main, so it \
                     re-runs the failed jobs of run 100 once"
                ),
                "{took:?}"
            );
            assert_eq!(
                holding(&profile, "acme/app", &[]),
                None,
                "not before the triage ends"
            );

            fix_main::look(&profile, &fake).await.unwrap();
            let said = comments(gh, 9);
            assert!(
                said[1].starts_with("**Real**: the re-run of the failed jobs of [run 100]"),
                "{said:?}"
            );
            let (goal, issue) = fake.drafts()[0].clone();
            assert_eq!(issue, "acme/app#9");
            assert!(
                goal.contains("The pull requests merged between: #41, #42."),
                "{goal}"
            );
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
            assert_eq!(holding(&profile, "acme/app", &[]), Some(9));
            assert_eq!(holding(&profile, "acme/app", &["acme/app#9".into()]), None);
        },
    );
}

/// With Fix main first off, nothing happens: no issue is read, taken or commented on, and no
/// plan is drafted.
#[test]
fn with_fix_main_first_off_nothing_happens() {
    with_fake_gh("with_fix_main_first_off_nothing_happens", async |gh| {
        let home = tempfile::tempdir().unwrap();
        let profile = boss(home.path());
        profile.set_fix_main_first(false).unwrap();
        let profile = profile.reload().unwrap();
        seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));

        let fake = FakeBoss::default();
        fix_main::look(&profile, &fake).await.unwrap();
        fix_main::look(&profile, &fake).await.unwrap();
        assert_eq!(calls(gh), Vec::<String>::new());
        assert!(comments(gh, 7).is_empty());
        assert!(fake.drafts().is_empty() && fake.feed().is_empty());
        assert!(audited(&profile).is_empty());
        assert_eq!(State::load(&profile).unwrap(), State::default());
    });
}

/// Plan 9 waits for issue acme/app#21, labeled P1 (high, as its drafter made it). Relabeled P3,
/// the plan's priority goes down to low, by that label, and the feed says so; once.
#[test]
fn relabeling_an_issue_p3_lowers_its_plans_priority_and_the_feed_says_so() {
    with_fake_gh(
        "relabeling_an_issue_p3_lowers_its_plans_priority_and_the_feed_says_so",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issue = json!({
                "number": 21, "title": "Speed up the parser", "author": "alice",
                "labels": ["P1", "enhancement"], "body": "It is slow.",
            });
            seed(gh, json!([issue]), json!({}));
            let fake = FakeBoss::default();
            fake.live.lock().unwrap().push(LivePlan {
                plan: 9,
                run: "run-9".into(),
                priority: Priority::High,
                issue: Some(("acme/app".into(), 21)),
            });

            fix_main::look(&profile, &fake).await.unwrap();
            assert!(fake.priorities.lock().unwrap().is_empty());

            change_state(gh, |state| {
                state["issues"][0]["labels"] = json!(["P3", "enhancement"])
            });
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(
                *fake.priorities.lock().unwrap(),
                [(
                    9,
                    Priority::Low,
                    "the label P3 of issue acme/app#21".to_owned()
                )]
            );
            let feed = fake.feed();
            assert_eq!(
                feed,
                ["Plan 9's priority is now low (was high): issue acme/app#21 is labeled P3 now"]
            );
            assert!(fake.drafts().is_empty(), "a P1 or P3 issue isn't taken");
        },
    );
}

/// The Health card's lines, in words.
fn health_texts(profile: &Profile, live: &[String], held: usize) -> Vec<String> {
    let state = State::load(profile).unwrap();
    health(&state, live, |_, _| held)
        .into_iter()
        .map(|line| line.text)
        .collect()
}

/// A re-run that passes makes the issue flaky, which holds nothing: every pull request of
/// acme/app may merge. The Health card says "flaky: #7" while its plan runs.
#[test]
fn a_rerun_that_passes_holds_nothing() {
    with_fake_gh("a_rerun_that_passes_holds_nothing", async |gh| {
        let home = tempfile::tempdir().unwrap();
        let profile = boss(home.path());
        seed(gh, json!([ci_issue()]), json!({ "conclusion": "success" }));
        let fake = FakeBoss::default();
        fix_main::look(&profile, &fake).await.unwrap();
        assert_eq!(
            holding(&profile, "acme/app", &[]),
            None,
            "waiting for the re-run"
        );
        fix_main::look(&profile, &fake).await.unwrap();

        assert_eq!(labels(gh, 7), ["flaky"]);
        assert_eq!(holding(&profile, "acme/app", &[]), None);
        assert_eq!(holding(&profile, "acme/app", &["acme/app#7".into()]), None);
        assert_eq!(health_texts(&profile, &["run-41".into()], 0), ["flaky: #7"]);
    });
}

/// During a real break (#7), every other pull request of acme/app is held, "held: main is
/// failing (#7)", while one whose Closes names #7 fixes main and isn't; another repository's
/// aren't. The Health card says "main is failing (#7): plan 41, 1 pull request held". Once the
/// issue closes on GitHub, the next look releases the hold. With Fix main first off, nothing is
/// held.
#[test]
fn a_real_break_holds_other_pull_requests_but_its_fix_until_the_issue_closes() {
    with_fake_gh(
        "a_real_break_holds_other_pull_requests_but_its_fix_until_the_issue_closes",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            assert!(fake.said("Fix main first: started plan 41 at priority urgent"));

            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
            assert_eq!(fix_main::hold::held_words(7), "held: main is failing (#7)");
            assert_eq!(
                holding(&profile, "Acme/App", &["acme/app#9".into()]),
                Some(7)
            );
            assert_eq!(holding(&profile, "acme/app", &["acme/app#7".into()]), None);
            assert_eq!(holding(&profile, "acme/lib", &[]), None);
            assert_eq!(
                health_texts(&profile, &["run-41".into()], 1),
                ["main is failing (#7): plan 41, 1 pull request held"]
            );

            profile.set_fix_main_first(false).unwrap();
            assert_eq!(holding(&profile.reload().unwrap(), "acme/app", &[]), None);
            profile.set_fix_main_first(true).unwrap();
            let profile = profile.reload().unwrap();

            // The fix merged and closed the issue.
            change_state(gh, |state| state["issues"][0]["state"] = json!("closed"));
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            assert!(health_texts(&profile, &["run-41".into()], 1).is_empty());
        },
    );
}

/// No fix of the real break merged within the limit (1 minute here): the boss proposes
/// reverting #42, which plan 41 found broke main, comments so on the issue and asks the owner
/// first, though Fix main first is on. While the owner hasn't answered, nothing is reverted and
/// they are asked once. Approved, it drafts and starts an urgent plan that reverts #42, whose
/// pull request closes #7; once.
#[test]
fn a_revert_asks_the_owner_first() {
    with_fake_gh("a_revert_asks_the_owner_first", async |gh| {
        let home = tempfile::tempdir().unwrap();
        let profile = boss(home.path());
        profile.set_fix_main_revert_after(1).unwrap();
        let profile = profile.reload().unwrap();
        seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
        let fake = FakeBoss::default();
        fix_main::look(&profile, &fake).await.unwrap();
        fix_main::look(&profile, &fake).await.unwrap();
        fake.results.lock().unwrap().push((
            41,
            "Tested #41 and #42: #42 drops the empty lines.\n`Broke main: #42`".into(),
        ));
        fix_main::look(&profile, &fake).await.unwrap();
        assert!(fake.asked.lock().unwrap().is_empty(), "within the limit");

        // Found real two minutes ago.
        let mut kept = State::load(&profile).unwrap();
        let found = kept.repos.get_mut("acme/app").unwrap();
        let taken = found.issues.get_mut(&7).unwrap();
        taken.real_ms = taken.real_ms.map(|ms| ms - 2 * 60 * 1000);
        fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();

        let looked = fix_main::look(&profile, &fake).await.unwrap();
        assert!(looked.problems.is_empty(), "{:?}", looked.problems);
        fix_main::look(&profile, &fake).await.unwrap();
        let asked = fake.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "asked once: {asked:?}");
        let (_, title, text) = &asked[0];
        assert_eq!(
            title,
            "Revert #42 of acme/app? Main is failing (acme/app#7)"
        );
        assert!(
            text.contains("Pull request #42 broke main (its plan found it broke main)."),
            "{text}"
        );
        assert!(
            text.contains("Approve to have the boss revert #42"),
            "{text}"
        );
        assert_eq!(fake.drafts().len(), 1, "nothing reverted before an answer");
        let proposed = comments(gh, 7);
        assert!(
            proposed.iter().any(|c| c.contains(
                "The boss proposes reverting #42 (its plan found it broke main), and asks its \
                 owner first"
            )),
            "{proposed:?}"
        );
        assert!(fake.said("the boss proposes reverting #42 of acme/app"));

        *fake.answer.lock().unwrap() = Some(true);
        fix_main::look(&profile, &fake).await.unwrap();
        fix_main::look(&profile, &fake).await.unwrap();
        let drafts = fake.drafts();
        assert_eq!(drafts.len(), 2, "one revert: {drafts:?}");
        let (goal, issue) = &drafts[1];
        assert_eq!(issue, "acme/app#7");
        assert!(
            goal.starts_with("Revert pull request #42 of acme/app: it broke main"),
            "{goal}"
        );
        assert!(goal.contains("Put issue=acme/app#7 on that step"), "{goal}");
        let plan = Plan::parse(&fake.started()[1]).unwrap();
        assert_eq!(plan.priority, Some(Priority::Urgent));
        assert!(fake.said("started plan 42 at priority urgent to revert #42 of acme/app"));
        assert!(
            comments(gh, 7)
                .iter()
                .any(|c| c.starts_with("The owner approved reverting #42"))
        );
        let reverts: Vec<(FixMainEvent, Option<u64>)> =
            AuditLog::read_records(&profile.audit_path(), 100)
                .unwrap()
                .into_iter()
                .filter_map(|record| match record {
                    AuditRecord::FixMain(fix) if fix.pull.is_some() => {
                        Some((fix.fix_main, fix.pull))
                    }
                    _ => None,
                })
                .collect();
        assert_eq!(
            reverts,
            [
                (FixMainEvent::RevertProposed, Some(42)),
                (FixMainEvent::RevertApproved, Some(42)),
                (FixMainEvent::Reverting, Some(42)),
            ]
        );
    });
}
