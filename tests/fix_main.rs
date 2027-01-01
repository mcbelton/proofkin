//! Fix main first (#1879) with a fake gh (`tests/fixtures/fix_main_gh.cjs`, run as
//! `PROOFKIN_GH`): the boss takes the open `P0` issues of acme/app, which it links, triages
//! them and drafts and starts their plans, and changes a plan's priority when its issue is
//! relabeled. While a real break's issue is open it holds the merges of acme/app's pull requests
//! but the fix, and proposes a revert, which asks the owner first, when no fix merged in time.
//! A fake boss stands in for the drafter, the plans that run and the owner's approvals (see
//! [`fix_main::Boss`]). Each test runs in a process of its own, with its own fake gh and state.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use proofkin::agent::PeerLoad;
use proofkin::audit::{AuditLog, AuditRecord, FixMainEvent};
use proofkin::fix_main::hold::{health, holding};
use proofkin::fix_main::revert::{Finding, Progress};
use proofkin::fix_main::{self, Boss, LivePlan, Members, State, Verdict};
use proofkin::plan::{Plan, Priority, SquadStore, StepState};
use proofkin::plan_draft::Subject;
use proofkin::runs::RunRecord;
use proofkin::shares::ShareInfo;
use proofkin::tracker::{IssueRef, TrackedRun};
use proofkin::{Access, PeerInfo, Profile, Provider, TrustedPeer};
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
        .env("PROOFKIN_TEST_GH_LOCKS", gh.join("gh-locks"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// Profile `name`, signed in to GitHub as alice, the account its owner's agents share, linking
/// acme/app: with no squads, no allowlist and no plans, it is no boss yet.
fn agent(home: &Path, name: &str) -> Profile {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::profile::GithubAuth;

    let mut profile = Profile::open_in(&home.join("profiles"), name).unwrap();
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

/// `profile` gets squad devs, of worker: it runs plans for its owner.
fn with_squad(profile: Profile) -> Profile {
    let mut squads = SquadStore::default();
    squads.set("devs", vec!["worker".into()]).unwrap();
    squads.save(&profile.squads_path()).unwrap();
    profile
}

/// Profile boss: an [`agent`] with a squad, so Fix main first is on by default.
fn boss(home: &Path) -> Profile {
    with_squad(agent(home, "boss"))
}

/// `profile`'s allowlist gets peer `name`, which may delegate to it (`delegates`), as a worker's
/// boss may, or not, as a boss's worker.
fn allow(profile: &Profile, name: &str, delegates: bool) {
    profile
        .update_trust(|trust| {
            trust.allow(TrustedPeer {
                name: name.into(),
                id: proofkin::SecretKey::generate().public(),
                addrs: Default::default(),
                can_delegate: delegates,
                can_upgrade: false,
                can_control: false,
                paused: false,
                tasks_per_hour: 60,
                access: Access::Full,
                shares: vec!["app".into()],
                m365: None,
                own: true,
                github: None,
                agents: Vec::new(),
            });
            Ok(())
        })
        .unwrap();
}

/// `profile`'s agent's endpoint id, which its take comments' markers name.
fn id(profile: &Profile) -> iroh::EndpointId {
    profile.identity().unwrap().public()
}

/// Whether comment `body` ends with the marker of `profile`'s agent.
fn marked_by(body: &str, profile: &Profile) -> bool {
    let marker = format!("<!-- proofkin-fix-main-taken-by: {} ", id(profile));
    body.lines()
        .last()
        .is_some_and(|line| line.starts_with(&marker))
}

/// Puts on issue 7 a take comment of another agent of the owner (`by`), as alice, posted and
/// last refreshed `idle_mins` minutes ago.
fn taken_by_another(gh: &Path, by: iroh::EndpointId, idle_mins: i64) {
    let at = (chrono::Utc::now() - chrono::Duration::minutes(idle_mins)).to_rfc3339();
    change_state(gh, |state| {
        state["comments"] = json!([{
            "id": 1, "issue": 7, "author": "alice", "created_at": at, "updated_at": at,
            "body": format!(
                "Proofkin's boss took this issue (Fix main first): it re-runs the failed jobs of \
                 run 100 once.\n\n<!-- proofkin-fix-main-taken-by: {by} 1 -->"
            ),
        }]);
    });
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

/// Run 100 in the fake gh's `state`.
fn run_100(state: &mut Value) -> &mut Value {
    state["runs"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|run| run["id"] == 100)
        .unwrap()
}

/// Another agent, or a person, re-ran the failed jobs of run 100, which failed on attempt 1:
/// its attempt 2 is `status`, with `conclusion`.
fn rerun_by_another(gh: &Path, status: &str, conclusion: Option<&str>) {
    change_state(gh, |state| {
        let run = run_100(state);
        run["attempts"] = json!([
            { "run_attempt": 1, "status": "completed", "conclusion": "failure" }
        ]);
        run["run_attempt"] = json!(2);
        run["status"] = json!(status);
        run["conclusion"] = json!(conclusion);
    });
}

/// Run 100's latest attempt ends with `conclusion`.
fn attempt_ends(gh: &Path, conclusion: &str) {
    change_state(gh, |state| {
        let run = run_100(state);
        run["status"] = json!("completed");
        run["conclusion"] = json!(conclusion);
    });
}

/// What the feed says as the boss waits for a re-run of run 100 that another agent or a person
/// started.
const WAITS: &str = "Fix main first: run 100 of acme/app is being re-run already, by another \
                     agent or a person, so the boss waits for that attempt's result";
/// How issue #7's verdict comment starts once attempt 2 of run 100 passed, or failed.
const PASSED: &str = "**Flaky**: the re-run of the failed jobs of \
                      [run 100](https://github.com/acme/app/actions/runs/100) passed (attempt 2)";
const FAILED: &str = "**Real**: the re-run of the failed jobs of \
                      [run 100](https://github.com/acme/app/actions/runs/100) failed again \
                      (attempt 2)";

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
    live: Arc<Mutex<Vec<LivePlan>>>,
    priorities: Mutex<Vec<(u64, Priority, String)>>,
    feed: Mutex<Vec<String>>,
    progress: Mutex<BTreeMap<String, Progress>>,
    /// The approvals asked of the owner, as `(key, title, text)`, each once; and the owner's
    /// answer to them, none while they wait.
    asked: Mutex<Vec<(String, String, String)>>,
    answer: Mutex<Option<bool>>,
    /// Runs once, as the next draft is written.
    on_draft: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The plan its drafter writes, if not the usual one.
    draft: Option<String>,
    /// Who may run the plans' steps, and whether work is kept off its machine.
    members: Option<Members>,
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

    fn finding(&self, run: &str, find: Finding, shipping: bool) {
        self.progress
            .lock()
            .unwrap()
            .insert(run.into(), Progress { find, shipping });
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
        if let Some(drafted) = self.on_draft.lock().unwrap().take() {
            drafted();
        }
        if let Some(draft) = &self.draft {
            return Ok(draft.clone());
        }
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
            issues: named_issues(&plan),
        });
        Ok((id, run))
    }

    fn members(&self) -> Option<Members> {
        self.members.clone()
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

    fn fix_progress(&self, run: &str) -> Option<Progress> {
        self.progress.lock().unwrap().get(run).cloned()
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
            change_state(gh, |state| {
                state["jobs"] = json!({ "100": [
                    { "id": 501, "name": "test", "conclusion": "failure" },
                    { "id": 502, "name": "image", "conclusion": "success" },
                ] });
                state["logs"] = json!({
                    "501": "test\tRun tests\trunning 2 tests\n\
                            test\tRun tests\tthread 'a_peer_reconnects' panicked: timed out\n",
                });
            });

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
                "`No merge broke main` and why",
                "Name that step find. Steps can't run gh: the boss adds the failing jobs",
                "Then the plan fixes the break forward",
                "Put issue=acme/app#7 on the step that makes the fix",
            ] {
                assert!(goal.contains(words), "{words:?} in {goal}");
            }
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
            let fix = &plan.steps.iter().find(|s| s.id == "fix").unwrap().prompt;
            for words in [
                "Failing jobs of run 100: `test`.",
                "thread 'a_peer_reconnects' panicked: timed out",
            ] {
                assert!(fix.contains(words), "{words:?} in {fix}");
            }
            assert!(!fix.contains("`image`"), "{fix}");
            assert!(!fix.contains("Missing"), "{fix}");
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

/// A drafted plan that runs its steps on alice, an agent on the boss's own machine, but find,
/// which is on squad devs.
const ON_ALICE: &str = "// Drafted by copilot (planner-1): issue acme/app#7
about: Fix main.
find #devs:app Find which merge broke main. Change no files.
fix after find @alice:app apply=find issue=acme/app#7 Fix it
  as @alice:app says in the issue
review after fix @alice:app or #devs apply=fix Review the fix
ship after fix,review pr @alice:app
";

/// Connected peer `name` on machine `machine`, sharing `folder` for edits and pull requests.
fn member(name: &str, machine: &str, folder: &str) -> PeerInfo {
    PeerInfo {
        name: name.into(),
        version: None,
        id: proofkin::SecretKey::generate().public(),
        capabilities: vec![Provider::Copilot],
        shares: vec![ShareInfo {
            name: folder.into(),
            access: Access::Full,
            worktrees: true,
            pull_requests: true,
            ..Default::default()
        }],
        owner: None,
        role: None,
        agent: None,
        load: None,
        paused: false,
        can_control: false,
        control_scope: Default::default(),
        availability: Default::default(),
        machine: Some(
            serde_json::from_value(json!({
                "id": machine, "tasks_running": 0, "checks_running": 0, "checks_waiting": 0,
            }))
            .unwrap(),
        ),
        models: Default::default(),
        offers: Default::default(),
        refusals: Vec::new(),
    }
}

/// A boss whose drafter writes `draft`, with alice on its own machine and `others` connected,
/// while work is kept off that machine (`work_off`) or not.
fn drafting(draft: &str, work_off: bool, others: Vec<PeerInfo>) -> FakeBoss {
    let mut peers = vec![member("alice", "boss-machine", "app")];
    peers.extend(others);
    let mut squads = SquadStore::default();
    squads
        .set("devs", ["alice", "bob", "worker"].map(String::from).into())
        .unwrap();
    FakeBoss {
        draft: Some(draft.into()),
        members: Some(Members {
            work_off,
            machine: Some("boss-machine".into()),
            peers,
            squads,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The plan the boss starts for a real break, set up as [`drafting`] does.
async fn started_with(gh: &Path, draft: &str, work_off: bool, others: Vec<PeerInfo>) -> String {
    let home = tempfile::tempdir().unwrap();
    let profile = boss(home.path());
    seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
    let fake = drafting(draft, work_off, others);
    fix_main::look(&profile, &fake).await.unwrap();
    fix_main::look(&profile, &fake).await.unwrap();
    let started = fake.started();
    assert_eq!(started.len(), 1, "{:?}", fake.feed());
    started[0].clone()
}

/// A drafted plan that waits for other work in every way a draft can write: #4925, #4926 and
/// #5001 are open pull requests.
const HELD: &str = "// Drafted by copilot (planner-1): issue acme/app#7
about: Fix main.
wait: plan 5353
wait: #4925
wait: acme/app#5001
wait: overlapping
find after plan-5354 #devs:app Find which merge broke main. Change no files.
fix after find,#4926 #devs:app issue=acme/app#7 Fix it
  after plan 5353, which wait: #4925 names
ship after fix pr #devs:app
";
/// What the plan's card and issue #7 say of [`HELD`]'s waits.
const NOT_WAITED_FOR: &str = "Fix main first starts this plan without waiting for plan 5353, pull \
                              request #4925, pull request acme/app#5001, overlapping work, plan \
                              5354 and pull request #4926.";

/// [`drafting`] `draft` for issue 7, a real break, with [`HELD`]'s pull requests open and release
/// issue #4800 too: the boss after the looks that start the plan.
async fn starts_held(gh: &Path, profile: &Profile, draft: &str) -> FakeBoss {
    let release = json!({
        "number": 4800, "title": "Release 1.2.4", "author": "alice", "labels": [], "body": "",
    });
    seed(
        gh,
        json!([ci_issue(), release]),
        json!({ "conclusion": "failure" }),
    );
    change_state(gh, |state| state["open_pulls"] = json!([4925, 4926, 5001]));
    let fake = drafting(
        draft,
        false,
        vec![member("worker", "worker-machine", "app")],
    );
    look_again(profile, &fake).await;
    look_again(profile, &fake).await;
    assert_eq!(fake.started().len(), 1, "{:?}", fake.feed());
    fake
}

/// Issue #4938: the plan of a real break starts while every plan and pull request its draft
/// waits for is still going on, with its own steps in order and their text as drafted. Its card
/// and the issue name what was left out in the same words, and its drafter was told the rule.
#[test]
fn a_fix_starts_without_the_plans_and_pull_requests_its_draft_waits_for() {
    with_fake_gh(
        "a_fix_starts_without_the_plans_and_pull_requests_its_draft_waits_for",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = starts_held(gh, &profile, HELD).await;
            let text = fake.started()[0].clone();
            let plan = Plan::parse(&text).unwrap();
            assert!(plan.waits.is_empty() && plan.wait_off, "{text}");
            let after: Vec<_> = plan.steps.iter().map(|s| s.after.join(",")).collect();
            assert_eq!(after, ["", "find", "fix"], "{text}");
            assert!(
                text.contains("\n  after plan 5353, which wait: #4925 names\n"),
                "{text}"
            );
            let about = plan.about.unwrap();
            assert_eq!(about, format!("Fix main.\n\n{NOT_WAITED_FOR}"));
            let said = comments(gh, 7);
            let started: Vec<_> = said
                .iter()
                .filter(|c| c.starts_with("The boss started plan 41 "))
                .collect();
            assert_eq!(started.len(), 1, "{said:?}");
            assert!(started[0].ends_with(NOT_WAITED_FOR), "{started:?}");
            let (goal, _) = fake.drafts()[0].clone();
            assert!(goal.contains("write no wait: line"), "{goal}");
        },
    );
}

/// Issue #4938: a wait for a release's issue is no wait for other work: the fix keeps it, and
/// its card and the issue say so beside what was left out.
#[test]
fn a_fix_still_waits_for_a_releases_issue() {
    with_fake_gh("a_fix_still_waits_for_a_releases_issue", async |gh| {
        let home = tempfile::tempdir().unwrap();
        let profile = boss(home.path());
        let draft = HELD.replace("wait: plan 5353\n", "wait: plan 5353\nwait: #4800\n");
        let fake = starts_held(gh, &profile, &draft).await;
        let plan = Plan::parse(&fake.started()[0]).unwrap();
        let waits: Vec<_> = plan.waits.iter().map(ToString::to_string).collect();
        assert_eq!(waits, ["#4800"]);
        assert!(!plan.wait_off);
        let words = format!("{NOT_WAITED_FOR} It still waits for #4800.");
        assert!(plan.about.unwrap().ends_with(&words));
        assert!(comments(gh, 7).iter().any(|c| c.ends_with(&words)));
    });
}

/// Looks while GitHub refuses the next two reads of what `fake`'s draft, [`HELD`], waits for:
/// each refusal costs one draft and holds the next for 30 minutes, the feed says why once, and
/// the plan starts once GitHub answers.
async fn drafts_once_per_refused_read(gh: &Path, profile: &Profile, fake: &FakeBoss) {
    let (drafts, started) = (fake.drafts().len(), fake.started().len());
    change_state(gh, |state| {
        state["open_pulls"] = json!([4925, 4926, 5001]);
        state["wait_fails"] = json!(2);
    });
    for refused in 1..=2 {
        for _ in 0..5 {
            fix_main::look(profile, fake).await.unwrap();
        }
        assert_eq!(fake.drafts().len(), drafts + refused, "{:?}", fake.feed());
        assert_eq!(fake.started().len(), started);
        assert_eq!(state(gh)["wait_fails"], 2 - refused);
        let why = "acme/app#7: couldn't read what its plan waits for: ";
        let said = fake.feed().iter().filter(|l| l.contains(why)).count();
        assert_eq!(said, 1, "{:?}", fake.feed());

        let mut kept = State::load(profile).unwrap();
        let issues = &mut kept.repos.get_mut("acme/app").unwrap().issues;
        let problem = issues.get_mut(&7).unwrap().problem.as_mut().unwrap();
        problem.at_ms -= 30 * 60 * 1000;
        fs::write(State::path(profile), serde_json::to_vec(&kept).unwrap()).unwrap();
    }
    look_again(profile, fake).await;
    assert_eq!(fake.started().len(), started + 1, "{:?}", fake.feed());
}

/// Issue #4938: while GitHub refuses to say what a fix's draft waits for, no look has the plan
/// drafted again before the boss's next try.
#[test]
fn a_fix_is_not_drafted_at_every_look_while_github_refuses_what_it_waits_for() {
    with_fake_gh(
        "a_fix_is_not_drafted_at_every_look_while_github_refuses_what_it_waits_for",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let worker = member("worker", "worker-machine", "app");
            let fake = drafting(HELD, false, vec![worker]);
            drafts_once_per_refused_read(gh, &profile, &fake).await;
        },
    );
}

/// Issue #4938: nor is the plan of a revert its owner approved.
#[test]
fn a_revert_is_not_drafted_at_every_look_while_github_refuses_what_it_waits_for() {
    with_fake_gh(
        "a_revert_is_not_drafted_at_every_look_while_github_refuses_what_it_waits_for",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, mut fake) = overdue_fix(home.path(), gh).await;
            fake.draft = Some(HELD.into());
            fake.finding("run-41", Finding::read("`Broke main: #41`"), false);
            *fake.answer.lock().unwrap() = Some(true);
            drafts_once_per_refused_read(gh, &profile, &fake).await;
        },
    );
}

/// Issue #4938: the pull requests the fix doesn't wait for are held until it has merged: only
/// the one that closes the issue may merge before them.
#[test]
fn a_fix_merges_before_the_pull_requests_its_draft_waited_for() {
    with_fake_gh(
        "a_fix_merges_before_the_pull_requests_its_draft_waited_for",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = starts_held(gh, &profile, HELD).await;
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7), "#4925");
            let other = ["acme/app#9".to_owned()];
            assert_eq!(holding(&profile, "acme/app", &other), Some(7), "#5001");
            let fix = ["acme/app#7".to_owned()];
            assert_eq!(holding(&profile, "acme/app", &fix), None);

            change_state(gh, |state| state["issues"][0]["state"] = json!("closed"));
            look_again(&profile, &fake).await;
            assert_eq!(holding(&profile, "acme/app", &[]), None);
        },
    );
}

/// Who runs each step of plan `text`, as `step target`.
fn targets(text: &str) -> Vec<String> {
    let plan = Plan::parse(text).unwrap();
    plan.steps
        .iter()
        .map(|step| format!("{} {}", step.id, step.target))
        .collect()
}

/// While work is kept off the boss's machine and a member elsewhere can run the steps, no step
/// of the plan names the boss's machine's agent, though the draft did: they go to the squad the
/// plan uses, and their text stays as drafted.
#[test]
fn with_work_kept_off_the_plans_steps_go_to_members_on_other_machines() {
    with_fake_gh(
        "with_work_kept_off_the_plans_steps_go_to_members_on_other_machines",
        async |gh| {
            let worker = member("worker", "worker-machine", "app");
            let text = started_with(gh, ON_ALICE, true, vec![worker]).await;
            assert_eq!(
                targets(&text),
                ["find #devs", "fix #devs", "review #devs", "ship #devs"],
                "{text}"
            );
            assert!(
                text.contains("\n  as @alice:app says in the issue\n"),
                "{text}"
            );
            let about = Plan::parse(&text).unwrap().about.unwrap();
            assert_eq!(about, "Fix main.");
        },
    );
}

/// While work is kept off the boss's machine but no other member can run the steps (none is
/// connected, or the one that is lacks the folder or is paused), they run on the boss's
/// machine's agent, and the plan's description, which its card shows, says why.
#[test]
fn with_work_kept_off_steps_no_other_member_can_run_stay_and_the_card_says_why() {
    with_fake_gh(
        "with_work_kept_off_steps_no_other_member_can_run_stay_and_the_card_says_why",
        async |gh| {
            let paused = PeerInfo {
                paused: true,
                ..member("worker", "worker-machine", "app")
            };
            for (others, why) in [
                (vec![], "no member of #devs on another machine is connected"),
                (
                    vec![member("worker", "worker-machine", "web")],
                    "worker doesn't share folder app",
                ),
                (vec![paused], "worker is paused or on standby"),
            ] {
                let text = started_with(gh, ON_ALICE, true, others).await;
                assert_eq!(
                    targets(&text),
                    ["find @alice", "fix @alice", "review @alice", "ship @alice"],
                    "{text}"
                );
                let about = Plan::parse(&text).unwrap().about.unwrap();
                assert!(about.starts_with("Fix main."), "{about}");
                let note = format!(
                    "Work is kept off this machine, but find, fix and review run on it (alice), \
                     because no other member can run them: {why}."
                );
                assert!(about.contains(&note), "{note:?} in {about}");
            }
        },
    );
}

/// Issue #3938's own plan: the draft names the boss's machine's agent for the fix and its review
/// only, and its pull request step is on a squad already. While work is kept off that machine,
/// they go to that squad, so the branch is made where its pull request can be opened.
#[test]
fn with_work_kept_off_a_fix_goes_to_the_squad_of_its_pull_request_step() {
    with_fake_gh(
        "with_work_kept_off_a_fix_goes_to_the_squad_of_its_pull_request_step",
        async |gh| {
            let draft = "about: Fix main.
fix @alice:app issue=acme/app#7 Fix it
review after fix @alice:app apply=fix Review the fix
ship after fix,review pr #devs:app
";
            let worker = member("worker", "worker-machine", "app");
            let text = started_with(gh, draft, true, vec![worker]).await;
            assert_eq!(
                targets(&text),
                ["fix #devs", "review #devs", "ship #devs"],
                "{text}"
            );
            let about = Plan::parse(&text).unwrap().about.unwrap();
            assert_eq!(about, "Fix main.");
        },
    );
}

/// A step the draft keeps on the boss's machine's agent with `pin=own` stays there while work is
/// kept off that machine, though a member elsewhere could run it, and its pull request step goes
/// with it. The plan's description says why, also when the draft gave it none.
#[test]
fn with_work_kept_off_a_pin_own_step_stays_with_its_pull_request_step_and_the_card_says_why() {
    with_fake_gh(
        "with_work_kept_off_a_pin_own_step_stays_with_its_pull_request_step_and_the_card_says_why",
        async |gh| {
            let draft = "// Drafted by copilot (planner-1): issue acme/app#7
find #devs:app Find which merge broke main. Change no files.
fix after find @alice:app pin=own issue=acme/app#7 Fix it
ship after fix pr #devs:app
";
            let worker = member("worker", "worker-machine", "app");
            let text = started_with(gh, draft, true, vec![worker]).await;
            assert_eq!(
                targets(&text),
                ["find #devs", "fix @alice", "ship @alice"],
                "{text}"
            );
            let about = Plan::parse(&text).unwrap().about.unwrap();
            assert_eq!(
                about,
                "Work is kept off this machine, but fix runs on it (alice), because no other \
                 member can run it: pin=own keeps fix on its peer. The branch is made here, so \
                 ship runs here too."
            );
        },
    );
}

/// A description with no room for both what the plan doesn't wait for and why a step runs on the
/// boss's machine is cut before both, so the steps still go where they are placed.
#[test]
fn with_work_kept_off_a_long_description_keeps_both_notes_and_the_steps_are_placed() {
    with_fake_gh(
        "with_work_kept_off_a_long_description_keeps_both_notes_and_the_steps_are_placed",
        async |gh| {
            // The first has room for what was left out alone, the second for neither.
            for chars in [5_800, 6_000] {
                let words = "x".repeat(chars - "Fix main.\n\n".len());
                let draft = format!(
                    "about: Fix main.\n\n  {words}
wait: plan 5353
find #devs:app Find which merge broke main. Change no files.
fix after find @alice:app pin=own issue=acme/app#7 Fix it
ship after fix pr #devs:app
"
                );
                let worker = member("worker", "worker-machine", "app");
                let text = started_with(gh, &draft, true, vec![worker]).await;
                assert_eq!(
                    targets(&text),
                    ["find #devs", "fix @alice", "ship @alice"],
                    "{chars}"
                );
                let about = Plan::parse(&text).unwrap().about.unwrap();
                let notes = "x…\n\nFix main first starts this plan without waiting for plan 5353.\
                             \n\nWork is kept off this machine, but fix runs on it (alice), \
                             because no other member can run it: pin=own keeps fix on its peer. \
                             The branch is made here, so ship runs here too.";
                assert!(about.starts_with("Fix main.\n\nxx"), "{about}");
                assert!(about.ends_with(notes), "{about}");
                assert_eq!(about.chars().count(), 6_000);
            }
        },
    );
}

/// While work is kept off the boss's machine, who can run a step is told by the model it runs
/// on, the plan's here: a member elsewhere that offers it runs the steps, though its own default
/// isn't offered, and with none elsewhere they go to the agent on that machine that allows it.
#[test]
fn with_work_kept_off_steps_are_placed_by_the_model_the_plan_gives_them() {
    with_fake_gh(
        "with_work_kept_off_steps_are_placed_by_the_model_the_plan_gives_them",
        async |gh| {
            let on = |name: &str, machine: &str, choice: Value| PeerInfo {
                models: serde_json::from_value(json!({ "copilot": choice })).unwrap(),
                offers: serde_json::from_value(json!({ "copilot": [{ "id": "gpt-5" }] })).unwrap(),
                ..member(name, machine, "app")
            };
            let draft = format!("model: gpt-5\n{ON_ALICE}");
            let worker = on("worker", "worker-machine", json!({ "default": "retired" }));
            let text = started_with(gh, &draft, true, vec![worker]).await;
            assert_eq!(
                targets(&text),
                ["find #devs", "fix #devs", "review #devs", "ship #devs"],
                "{text}"
            );

            let draft = "model: gpt-5
find #devs:app Find which merge broke main. Change no files.
fix after find #devs:app apply=find issue=acme/app#7 Fix it
";
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let bob = on("bob", "boss-machine", json!({ "allowed": ["gpt-5"] }));
            let mut fake = drafting(draft, true, vec![bob]);
            let alice = on("alice", "boss-machine", json!({ "allowed": ["other"] }));
            fake.members.as_mut().unwrap().peers[0] = alice;
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            let started = fake.started();
            assert_eq!(targets(&started[0]), ["find @bob", "fix @bob"]);
        },
    );
}

/// While work is kept off the boss's machine and only its agents can run the steps, a review
/// goes to the one that didn't do the work, also when its line is before the work's. The pull
/// request step goes with the review, whose branch it opens.
#[test]
fn with_work_kept_off_a_review_written_before_its_fix_goes_to_the_other_agent() {
    with_fake_gh(
        "with_work_kept_off_a_review_written_before_its_fix_goes_to_the_other_agent",
        async |gh| {
            let draft = "about: Fix main.
review after fix #devs:app apply=fix Review the fix
fix @alice:app issue=acme/app#7 Fix it
ship after fix,review pr #devs:app
";
            let bob = member("bob", "boss-machine", "app");
            let text = started_with(gh, draft, true, vec![bob]).await;
            assert_eq!(
                targets(&text),
                ["review @bob", "fix @alice", "ship @bob"],
                "{text}"
            );
        },
    );
}

/// While work is kept off the boss's machine and only its agents can run a squad step, it goes
/// to one with room; when each has a full queue it still goes to one, where it waits its turn,
/// as on the squad it would wait for good.
#[test]
fn with_work_kept_off_a_step_waits_for_a_full_agent_here_when_no_other_can_run_it() {
    with_fake_gh(
        "with_work_kept_off_a_step_waits_for_a_full_agent_here_when_no_other_can_run_it",
        async |gh| {
            let bob = member("bob", "boss-machine", "app");
            for (others, runs_on) in [(vec![], "@alice"), (vec![bob], "@bob")] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
                let mut fake = drafting(ON_ALICE, true, others);
                fake.members.as_mut().unwrap().peers[0].load = Some(PeerLoad {
                    running: 1,
                    queued: 2,
                    slots: 1,
                    queue_limit: Some(2),
                    ..Default::default()
                });
                fix_main::look(&profile, &fake).await.unwrap();
                fix_main::look(&profile, &fake).await.unwrap();
                let text = fake.started()[0].clone();
                assert_eq!(targets(&text)[0], format!("find {runs_on}"), "{text}");
            }
        },
    );
}

/// A step kept on the boss's machine because no other member can run it loses its `or #squad`,
/// where it would wait for good, and keeps its other options and its text. One that runs on
/// another machine keeps its own.
#[test]
fn with_work_kept_off_a_step_kept_here_has_no_fallback_squad() {
    with_fake_gh(
        "with_work_kept_off_a_step_kept_here_has_no_fallback_squad",
        async |gh| {
            let draft = "about: Fix main.
find @worker:web or #devs move-after=5 Find which merge broke main. Change no files.
fix after find @alice:app issue=acme/app#7 Fix it
review after fix @alice:app or #devs move-after=5 apply=fix Review it or #devs will
";
            let worker = member("worker", "worker-machine", "web");
            let text = started_with(gh, draft, true, vec![worker]).await;
            assert_eq!(
                targets(&text),
                ["find @worker", "fix @alice", "review @alice"],
                "{text}"
            );
            let steps = Plan::parse(&text).unwrap().steps;
            assert_eq!(steps[0].fallback.as_ref().unwrap().squad, "devs");
            let review =
                "review after fix @alice:app move-after=5 apply=fix Review it or #devs will";
            assert!(text.lines().any(|line| line == review), "{text}");
        },
    );
}

/// The plan of a revert its owner approved is placed as a fix's is: while work is kept off the
/// boss's machine, no step of it names that machine's agent.
#[test]
fn with_work_kept_off_an_approved_reverts_steps_go_to_members_on_other_machines() {
    with_fake_gh(
        "with_work_kept_off_an_approved_reverts_steps_go_to_members_on_other_machines",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            profile.set_fix_main_revert_after(1).unwrap();
            let profile = profile.reload().unwrap();
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let worker = member("worker", "worker-machine", "app");
            let fake = drafting(ON_ALICE, true, vec![worker]);
            fix_main::look(&profile, &fake).await.unwrap();
            fake.finding("run-41", Finding::read("`Broke main: #42`"), false);
            // Found real two minutes ago.
            let mut kept = State::load(&profile).unwrap();
            let issues = &mut kept.repos.get_mut("acme/app").unwrap().issues;
            let taken = issues.get_mut(&7).unwrap();
            taken.real_ms = taken.real_ms.map(|ms| ms - 2 * 60 * 1000);
            fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();
            *fake.answer.lock().unwrap() = Some(true);
            for _ in 0..3 {
                fix_main::look(&profile, &fake).await.unwrap();
            }
            assert!(
                fake.said("started plan 42 at priority urgent to revert #42"),
                "{:?}",
                fake.feed()
            );
            let text = fake.started()[1].clone();
            assert_eq!(
                targets(&text),
                ["find #devs", "fix #devs", "review #devs", "ship #devs"],
                "{text}"
            );
        },
    );
}

/// Issue #4938: the plan of a revert its owner approved waits for no other work either, and its
/// card and the issue say what was left out.
#[test]
fn an_approved_revert_starts_without_the_work_its_draft_waits_for() {
    with_fake_gh(
        "an_approved_revert_starts_without_the_work_its_draft_waits_for",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, mut fake) = overdue_fix(home.path(), gh).await;
            change_state(gh, |state| state["open_pulls"] = json!([4925, 4926, 5001]));
            fake.draft = Some(HELD.into());
            fake.finding("run-41", Finding::read("`Broke main: #41`"), false);
            *fake.answer.lock().unwrap() = Some(true);
            for _ in 0..3 {
                look_again(&profile, &fake).await;
            }
            assert_eq!(fake.started().len(), 2, "{:?}", fake.feed());
            let plan = Plan::parse(&fake.started()[1]).unwrap();
            assert!(plan.waits.is_empty() && plan.wait_off);
            assert!(plan.about.unwrap().ends_with(NOT_WAITED_FOR));
            let said = comments(gh, 7);
            let of_revert = |c: &&String| c.starts_with("The owner approved reverting #41: ");
            let started = said.iter().find(of_revert).expect("the comment");
            assert!(started.ends_with(NOT_WAITED_FOR), "{started}");
        },
    );
}

/// While work is on, the plan starts with its steps where the draft put them, on the boss's
/// machine's agent too, though a member elsewhere could run them, and its card says nothing.
#[test]
fn with_work_on_the_plans_steps_stay_where_the_draft_put_them() {
    with_fake_gh(
        "with_work_on_the_plans_steps_stay_where_the_draft_put_them",
        async |gh| {
            let worker = member("worker", "worker-machine", "app");
            let text = started_with(gh, ON_ALICE, false, vec![worker]).await;
            assert_eq!(
                targets(&text),
                ["find #devs", "fix @alice", "review @alice", "ship @alice"],
                "{text}"
            );
            let about = Plan::parse(&text).unwrap().about.unwrap();
            assert_eq!(about, "Fix main.");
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

            change_state(gh, windows_fails_too);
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

/// Run `id` of windows on main, on `sha`, with `status` and `conclusion`.
fn windows_run(id: u64, sha: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": id, "workflow_id": 6, "name": "windows", "head_branch": "main", "head_sha": sha,
        "status": status, "conclusion": conclusion, "run_attempt": 1,
    })
}

/// Issue 8, "Windows CI is failing on main", opens about run 200, on [`BAD`], which fails again
/// when its failed jobs are re-run.
fn windows_fails_too(state: &mut Value) {
    state["issues"].as_array_mut().unwrap().push(json!({
        "number": 8, "title": "Windows CI is failing on main",
        "author": "github-actions[bot]", "labels": ["P0"],
        "body": "[Windows CI run](https://github.com/acme/app/actions/runs/200)\n\n\
                 Failing tests:\n\n- `agents::a_peer_reconnects`\n",
    }));
    let run = windows_run(200, BAD, "completed", Some("failure"));
    state["runs"].as_array_mut().unwrap().push(run);
    state["rerun"]["200"] = json!({ "conclusion": "failure" });
}

/// The commit pull request #43, the fix of main's break, merged as in issue #3851's tests:
/// after [`BAD`], and before [`NEWER`].
const FIX: &str = "5555555555555555555555555555555555555555";

/// Issue #8 joined the plan for #7: the boss's own plan 41, or, `followed`, plan 9, which
/// someone else started. That plan then ended, its pull request #43 `merged` as [`FIX`], which
/// closed #7, or not merged. `runs` of windows were started on main meanwhile. Between the
/// plan's end and its run being saved, the boss looks once, and drafts nothing.
async fn joined_plan_ended(
    gh: &Path,
    profile: &Profile,
    fake: &FakeBoss,
    followed: bool,
    merged: bool,
    runs: &[Value],
) {
    const TEXT: &str = "fix @alice:app issue=acme/app#7 Fix it\nship after fix pr @alice:app";
    seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
    rerun_by_another(gh, "completed", Some("failure"));
    let (plan, run) = if followed {
        (9, "run-9")
    } else {
        (41, "run-41")
    };
    if followed {
        fake.live.lock().unwrap().push(other_plan(TEXT));
    }
    fix_main::look(profile, fake).await.unwrap();
    change_state(gh, windows_fails_too);
    for _ in 0..2 {
        fix_main::look(profile, fake).await.unwrap();
    }
    let kept = State::load(profile).unwrap();
    let issues = &kept.repos["acme/app"].issues;
    assert_eq!(issues[&7].plan.as_ref().unwrap().run, run);
    assert_eq!(issues[&8].joined, Some(7));
    let drafted = usize::from(!followed);
    assert_eq!(fake.drafts().len(), drafted);

    change_state(gh, |state| {
        let started = state["runs"].as_array_mut().unwrap();
        started.extend(runs.iter().cloned());
        for (base, head) in [(BAD, FIX), (BAD, NEWER), (FIX, NEWER)] {
            state["compare"][format!("{base}...{head}")] = json!(["Fix the parser (#43)"]);
        }
        if merged {
            state["pulls"] = json!({ "43": FIX });
            state["issues"][0]["state"] = json!("closed");
        }
    });
    fake.live.lock().unwrap().clear();
    let going = profile.runs_in_progress_dir();
    fs::create_dir_all(&going).unwrap();
    let progress = going.join(format!("{plan}.json"));
    fs::write(&progress, json!({ "run_id": run }).to_string()).unwrap();
    let looked = fix_main::look(profile, fake).await.unwrap();
    assert!(looked.problems.is_empty(), "{:?}", looked.problems);
    assert_eq!(fake.drafts().len(), drafted, "its run isn't saved yet");

    let shipped = if merged {
        done("Pull request #43 was merged: https://github.com/acme/app/pull/43")
    } else {
        StepState::Cancelled {
            peer: None,
            by: "alice".into(),
            why: None,
        }
    };
    let states = [("fix", done("Fixed.")), ("ship", shipped)];
    save_run(profile, (run, plan), TEXT, &states, 7, &[]);
    fs::remove_file(&progress).unwrap();
}

fn done(output: &str) -> StepState {
    StepState::Done {
        peer: "alice".into(),
        output: output.into(),
        evidence: None,
        verified: true,
        patch: None,
        model: None,
        note: None,
        pull: None,
        built_on: None,
        repo: None,
        handed_on_by: Vec::new(),
    }
}

/// Run `id` of the fake gh ends with `conclusion`.
fn run_ends(gh: &Path, id: u64, conclusion: &str) {
    change_state(gh, |state| {
        let runs = state["runs"].as_array_mut().unwrap();
        let run = runs.iter_mut().find(|run| run["id"] == id).unwrap();
        run["status"] = json!("completed");
        run["conclusion"] = json!(conclusion);
    });
}

/// The boss looks twice while run 210 of windows, on `sha`, tries the fix `plan` merged:
/// `drafted` plans were drafted before, and no more are now, and issue #8 says why, once.
async fn waits_for_run_210(
    gh: &Path,
    profile: &Profile,
    fake: &FakeBoss,
    (plan, drafted): (u64, usize),
    sha: &str,
) {
    for _ in 0..2 {
        let looked = fix_main::look(profile, fake).await.unwrap();
        assert!(looked.problems.is_empty(), "{:?}", looked.problems);
        assert_eq!(fake.drafts().len(), drafted, "{:?}", fake.drafts());
        assert_eq!(issue_state(gh, 8), "open");
    }
    let said = comments(gh, 8);
    let waits = format!(
        "Plan {plan} ended with its fix merged, and \
         [run 210](https://github.com/acme/app/actions/runs/210) of the windows workflow on \
         commit {}, which has that fix, hasn't ended yet: the boss starts no plan",
        &sha[..12]
    );
    let told = said.iter().filter(|c| c.starts_with(&waits)).count();
    assert_eq!(told, 1, "{said:?}");
    let feed = fake.feed();
    let waits = "acme/app#8 gets no plan until run 210 of the windows workflow ends";
    let told = feed.iter().filter(|line| line.contains(waits)).count();
    assert_eq!(told, 1, "{feed:?}");
    assert_eq!(holding(profile, "acme/app", &[]), Some(8));
}

/// The cases of the two tests below: whether issue #8 joined a plan the boss only follows, and
/// the status and commit of run 210, on the merged fix or on a commit after it.
const TRIES_THE_FIX: [(bool, &str, &str); 2] =
    [(false, "in_progress", NEWER), (true, "queued", FIX)];

/// Issue #3851: issue #8 joined a plan, the boss's own or one it follows, that ended with its
/// pull request merged. While the run of its workflow that tries that fix is queued or in
/// progress, on the merged commit or a later one, the boss drafts no plan for it, also when
/// GitHub fails to list the runs. The run passes: main has recovered, and the issue closes with
/// no plan.
#[test]
fn a_joined_issue_waits_for_the_run_that_tries_the_merged_fix_and_closes_once_it_passes() {
    with_fake_gh(
        "a_joined_issue_waits_for_the_run_that_tries_the_merged_fix_and_closes_once_it_passes",
        async |gh| {
            for (followed, status, sha) in TRIES_THE_FIX {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let fake = FakeBoss::default();
                let runs = [windows_run(210, sha, status, None)];
                joined_plan_ended(gh, &profile, &fake, followed, true, &runs).await;
                let drafted = usize::from(!followed);
                let plan = if followed { 9 } else { 41 };

                let list = "GET repos/acme/app/actions/workflows/6/runs?branch=main&per_page=50";
                change_state(gh, |state| {
                    state["fail"] = json!({ list: { "status": 403, "message": "Forbidden" } });
                });
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert_eq!(looked.problems.len(), 1, "{:?}", looked.problems);
                assert_eq!(fake.drafts().len(), drafted);

                waits_for_run_210(gh, &profile, &fake, (plan, drafted), sha).await;
                run_ends(gh, 210, "success");
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(issue_state(gh, 8), "closed");
                let said = comments(gh, 8);
                assert!(
                    said.last().unwrap().starts_with("**Recovered**: [run 200]"),
                    "{said:?}"
                );
                assert_eq!(fake.drafts().len(), drafted, "{:?}", fake.drafts());
                assert_eq!(holding(&profile, "acme/app", &[]), None);
            }
        },
    );
}

/// Issue #3851: as above, but the run that tries the merged fix fails: the issue goes on as
/// before, and gets its urgent plan.
#[test]
fn a_joined_issue_gets_its_plan_once_the_run_that_tries_the_merged_fix_fails() {
    with_fake_gh(
        "a_joined_issue_gets_its_plan_once_the_run_that_tries_the_merged_fix_fails",
        async |gh| {
            for (followed, status, sha) in TRIES_THE_FIX {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let fake = FakeBoss::default();
                let runs = [windows_run(210, sha, status, None)];
                joined_plan_ended(gh, &profile, &fake, followed, true, &runs).await;
                let drafted = usize::from(!followed);
                let plan = if followed { 9 } else { 41 };

                waits_for_run_210(gh, &profile, &fake, (plan, drafted), sha).await;
                run_ends(gh, 210, "failure");
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(issue_state(gh, 8), "open");
                let drafts = fake.drafts();
                assert_eq!(drafts.len(), drafted + 1, "{drafts:?}");
                let (goal, issue) = drafts.last().unwrap();
                assert_eq!(issue, "acme/app#8");
                assert!(
                    goal.contains(&format!("The failing commit: {sha}.")),
                    "{goal}"
                );
                let started = Plan::parse(fake.started().last().unwrap()).unwrap();
                assert_eq!(started.priority, Some(Priority::Urgent));
            }
        },
    );
}

/// Issue #3851: the issue waits for run 210 alone. A later push starts run 220, on a commit that
/// has the fix too: once run 210 fails, the issue gets its plan though run 220 hasn't ended, or a
/// busy main would keep it waiting for ever. Only when run 210 is cancelled, which says nothing,
/// does it wait for run 220 instead, without saying so again.
#[test]
fn a_run_of_a_later_push_keeps_a_joined_issue_waiting_only_if_the_awaited_one_is_cancelled() {
    with_fake_gh(
        "a_run_of_a_later_push_keeps_a_joined_issue_waiting_only_if_the_awaited_one_is_cancelled",
        async |gh| {
            for ended in ["failure", "cancelled"] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let fake = FakeBoss::default();
                let runs = [windows_run(210, FIX, "in_progress", None)];
                joined_plan_ended(gh, &profile, &fake, false, true, &runs).await;
                waits_for_run_210(gh, &profile, &fake, (41, 1), FIX).await;

                change_state(gh, |state| {
                    let runs = state["runs"].as_array_mut().unwrap();
                    runs.push(windows_run(220, NEWER, "queued", None));
                });
                waits_for_run_210(gh, &profile, &fake, (41, 1), FIX).await;
                let said = comments(gh, 8).len();
                run_ends(gh, 210, ended);
                if ended == "cancelled" {
                    waits_for_run_210(gh, &profile, &fake, (41, 1), FIX).await;
                    assert_eq!(comments(gh, 8).len(), said, "{:?}", comments(gh, 8));
                    run_ends(gh, 220, "failure");
                }
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                let drafts = fake.drafts();
                assert_eq!(drafts.len(), 2, "{ended}: {drafts:?}");
                assert_eq!(drafts[1].1, "acme/app#8", "{ended}");
            }
        },
    );
}

/// Issue #3851: a joined issue waits only for a run that can show the fix: it gets its plan at
/// once when the plan it joined merged nothing, when the only run that goes on is on a commit
/// without the fix, and when a newer run on a commit with it has failed already.
#[test]
fn a_joined_issue_with_no_run_left_that_can_show_the_fix_gets_its_plan_at_once() {
    const BESIDE: &str = "6666666666666666666666666666666666666666";
    with_fake_gh(
        "a_joined_issue_with_no_run_left_that_can_show_the_fix_gets_its_plan_at_once",
        async |gh| {
            let going = |sha: &str| windows_run(210, sha, "in_progress", None);
            let failed = windows_run(220, NEWER, "completed", Some("failure"));
            for (case, merged, runs) in [
                ("nothing merged", false, vec![going(NEWER)]),
                ("a commit without the fix", true, vec![going(BESIDE)]),
                ("a newer run failed", true, vec![going(FIX), failed]),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let fake = FakeBoss::default();
                joined_plan_ended(gh, &profile, &fake, false, merged, &runs).await;
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{case}: {:?}", looked.problems);
                let drafts = fake.drafts();
                assert_eq!(drafts.len(), 2, "{case}: {drafts:?}");
                assert_eq!(drafts[1].1, "acme/app#8", "{case}");
            }
        },
    );
}

/// Issue #3851: windows passed in run 205, on a commit after the failing one but without the
/// fix, before run 210 started to try that fix. That older pass doesn't close issue #8, which
/// goes on holding merges, while run 210 hasn't ended.
#[test]
fn a_pass_older_than_the_run_that_tries_the_merged_fix_closes_no_joined_issue() {
    const BETWEEN: &str = "4444444444444444444444444444444444444444";
    with_fake_gh(
        "a_pass_older_than_the_run_that_tries_the_merged_fix_closes_no_joined_issue",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = FakeBoss::default();
            joined_plan_ended(gh, &profile, &fake, false, true, &[]).await;
            change_state(gh, |state| {
                let runs = state["runs"].as_array_mut().unwrap();
                runs.push(windows_run(205, BETWEEN, "completed", Some("success")));
                runs.push(windows_run(210, FIX, "queued", None));
                state["compare"][format!("{BAD}...{BETWEEN}")] = json!(["Speed up the parser"]);
            });
            waits_for_run_210(gh, &profile, &fake, (41, 1), FIX).await;
        },
    );
}

/// Issue #3851: while the boss drafts issue #8's plan, a run that tries the merged fix is
/// queued: the drafted plan doesn't start, and the issue waits for that run.
#[test]
fn a_run_that_tries_the_merged_fix_queued_during_the_draft_keeps_the_plan_from_starting() {
    with_fake_gh(
        "a_run_that_tries_the_merged_fix_queued_during_the_draft_keeps_the_plan_from_starting",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = FakeBoss::default();
            joined_plan_ended(gh, &profile, &fake, false, true, &[]).await;
            let path = gh.to_path_buf();
            *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                change_state(&path, |state| {
                    let runs = state["runs"].as_array_mut().unwrap();
                    runs.push(windows_run(210, FIX, "queued", None));
                });
            }));
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(fake.drafts().len(), 2, "{:?}", fake.drafts());
            waits_for_run_210(gh, &profile, &fake, (41, 2), FIX).await;
            assert_eq!(fake.started().len(), 1, "{:?}", fake.started());
        },
    );
}

/// Issue #3851: main passes on a later commit while the boss drafts issue #7's plan: the drafted
/// plan doesn't start, and the issue closes as recovered.
#[test]
fn main_recovering_while_the_plan_is_drafted_closes_the_issue_and_starts_no_plan() {
    with_fake_gh(
        "main_recovering_while_the_plan_is_drafted_closes_the_issue_and_starts_no_plan",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            let path = gh.to_path_buf();
            *fake.on_draft.lock().unwrap() =
                Some(Box::new(move || change_state(&path, main_passed_again)));
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(fake.drafts().len(), 1);
            assert!(fake.started().is_empty(), "{:?}", fake.started());
            assert_eq!(comments(gh, 7).last(), Some(&recovered_comment(2)));
            assert_eq!(issue_state(gh, 7), "closed");
        },
    );
}

/// Issue #3851: GitHub refuses the comment that says issue #8 waits for run 210. The boss waits
/// for that run all the same, also once a later push started run 220, and says so on the next
/// look; run 210 fails, and the issue gets its plan though run 220 goes on.
#[test]
fn a_joined_issue_waits_for_the_same_run_when_github_refuses_the_comment_that_says_so() {
    with_fake_gh(
        "a_joined_issue_waits_for_the_same_run_when_github_refuses_the_comment_that_says_so",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = FakeBoss::default();
            let runs = [windows_run(210, FIX, "in_progress", None)];
            joined_plan_ended(gh, &profile, &fake, false, true, &runs).await;
            change_state(gh, |state| {
                let post = "POST repos/acme/app/issues/8/comments";
                state["fail"] = json!({ post: { "status": 502, "message": "Server Error" } });
            });
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(looked.problems.len(), 1, "{:?}", looked.problems);

            change_state(gh, |state| {
                let runs = state["runs"].as_array_mut().unwrap();
                runs.push(windows_run(220, NEWER, "queued", None));
            });
            waits_for_run_210(gh, &profile, &fake, (41, 1), FIX).await;
            run_ends(gh, 210, "failure");
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(fake.drafts().len(), 2, "{:?}", fake.drafts());
        },
    );
}

/// Plan 9, `text`, which Fix main first didn't start, running on the boss's agent; a bare issue
/// number in it is of acme/app.
fn other_plan(text: &str) -> LivePlan {
    let plan = Plan::parse(text).unwrap();
    LivePlan {
        plan: 9,
        run: "run-9".into(),
        priority: plan.priority(),
        issues: named_issues(&plan),
    }
}

/// The issues `plan` names, as the boss gives them: a bare number is of acme/app.
fn named_issues(plan: &Plan) -> Vec<(String, u64)> {
    let steps = plan.steps.iter().filter_map(|step| step.issue.as_ref());
    let named = plan.run_issue().into_iter().chain(steps);
    named
        .map(|issue| (issue.repo().unwrap_or("acme/app").into(), issue.number()))
        .collect()
}

/// What issue #7 says once, when plan 9 works on it already.
const NO_OTHER_PLAN: &str =
    "Plan 9 (run run-9) works on this already: Fix main first starts no other plan.";

/// Two more looks change nothing: plan 9 is issue #7's plan, which says so once, and it runs on
/// as it was, at its own priority; nothing was started.
async fn plan_9_is_followed(gh: &Path, profile: &Profile, fake: &FakeBoss) {
    let was = fake.plans();
    for _ in 0..2 {
        let looked = fix_main::look(profile, fake).await.unwrap();
        assert!(looked.problems.is_empty(), "{:?}", looked.problems);
    }
    let said = comments(gh, 7);
    let told = said.iter().filter(|c| *c == NO_OTHER_PLAN).count();
    assert_eq!(told, 1, "{said:?}");
    assert!(fake.started().is_empty(), "{:?}", fake.started());
    assert_eq!(was.len(), 1);
    assert_eq!(fake.plans(), was, "plan 9 is left as it was");
    assert!(fake.priorities.lock().unwrap().is_empty());
    let feed = fake.feed();
    let told = "Fix main first: acme/app#7 starts no other plan: plan 9 works on it already";
    assert_eq!(feed.iter().filter(|l| *l == told).count(), 1, "{feed:?}");
    let kept = State::load(profile).unwrap();
    let plan = kept.repos["acme/app"].issues[&7].plan.clone().unwrap();
    assert_eq!((plan.plan, plan.run.as_str()), (9, "run-9"));
    assert!(plan.followed);
    let joined = (FixMainEvent::Joined, 7);
    let audit = audited(profile);
    assert_eq!(
        audit.iter().filter(|a| **a == joined).count(),
        1,
        "{audit:?}"
    );
    assert!(!audit.contains(&(FixMainEvent::Planned, 7)), "{audit:?}");
}

/// Issue #3851: plan 9, which someone else started, works on issue #7, really broken main: a
/// step of it names the issue (`issue=#7`, or a later step does after one on another issue), or
/// it tracks its run on it (`track: #7`). Fix main first drafts no plan, says so on the issue
/// once and leaves plan 9 as it is. Main's break still holds the other merges.
#[test]
fn a_real_issue_a_running_plan_works_on_gets_no_plan_and_says_which_plan_does() {
    with_fake_gh(
        "a_real_issue_a_running_plan_works_on_gets_no_plan_and_says_which_plan_does",
        async |gh| {
            for text in [
                "fix @alice:app issue=#7 Fix it\nship after fix pr @alice:app",
                "docs @alice:app issue=#5 Fix the docs\nfix @alice:app issue=#7 Fix it",
                "track: #7\nfix @alice:app Fix it\nship after fix pr @alice:app",
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let docs = json!({
                    "number": 5, "title": "Fix the docs", "author": "alice", "labels": [],
                    "body": "They are wrong.",
                });
                let issues = json!([ci_issue(), docs]);
                seed(gh, issues, json!({ "conclusion": "failure" }));
                rerun_by_another(gh, "completed", Some("failure"));
                let fake = FakeBoss::default();
                fake.live.lock().unwrap().push(other_plan(text));

                plan_9_is_followed(gh, &profile, &fake).await;
                assert!(fake.drafts().is_empty(), "{text}: {:?}", fake.drafts());
                assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
                assert_eq!(
                    health_texts(&profile, &["run-9".into()], 1),
                    ["main is failing (#7): plan 9, 1 pull request held"]
                );
            }
        },
    );
}

/// Issue #3851: plan 9 starts on issue #7 while the boss drafts its own plan for it: the look
/// right before the start sees it, so the drafted plan doesn't start, and the issue says that
/// plan 9 works on it.
#[test]
fn a_plan_that_starts_on_the_issue_while_its_plan_is_drafted_is_followed_instead() {
    with_fake_gh(
        "a_plan_that_starts_on_the_issue_while_its_plan_is_drafted_is_followed_instead",
        async |gh| {
            for text in [
                "fix @alice:app issue=#7 Fix it\nship after fix pr @alice:app",
                "track: #7\nfix @alice:app Fix it\nship after fix pr @alice:app",
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
                rerun_by_another(gh, "completed", Some("failure"));
                let fake = FakeBoss::default();
                let (live, plan) = (fake.live.clone(), other_plan(text));
                *fake.on_draft.lock().unwrap() =
                    Some(Box::new(move || live.lock().unwrap().push(plan)));

                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(fake.drafts().len(), 1);
                plan_9_is_followed(gh, &profile, &fake).await;
                assert_eq!(fake.drafts().len(), 1, "it drafts no more");
            }
        },
    );
}

/// Issue #3851: plan 9, which tracks its run on issue #7, is followed as the issue's plan: while
/// it runs, main passing again resolves nothing; once it ended with its pull request #43 merged
/// and main green, the boss closes #7, naming plan 9.
#[test]
fn an_issue_another_plan_works_on_is_resolved_once_that_plan_ended_and_main_is_green() {
    with_fake_gh(
        "an_issue_another_plan_works_on_is_resolved_once_that_plan_ended_and_main_is_green",
        async |gh| {
            const PULL: &str = "https://github.com/acme/app/pull/43";
            const TEXT: &str = "track: #7\nfix @alice:app Fix it\nship after fix pr @alice:app";
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            fake.live.lock().unwrap().push(other_plan(TEXT));
            fix_main::look(&profile, &fake).await.unwrap();
            plan_9_is_followed(gh, &profile, &fake).await;

            change_state(gh, main_passed_again);
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(issue_state(gh, 7), "open", "plan 9 still runs");

            let done = |output: &str| StepState::Done {
                peer: "alice".into(),
                output: output.into(),
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            let shipped = done(&format!("Pull request #43 was merged: {PULL}"));
            let states = [("fix", done("Fixed.")), ("ship", shipped)];
            save_run(&profile, ("run-9", 9), TEXT, &states, 7, &[]);
            fake.live.lock().unwrap().clear();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);

            assert_eq!(issue_state(gh, 7), "closed");
            let said = comments(gh, 7);
            assert!(
                said.last().unwrap().starts_with(&format!(
                    "**Resolved**: plan 9 (run `run-9`) passed and pull request [#43]({PULL}) \
                     merged, and main is green again"
                )),
                "{said:?}"
            );
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            assert!(fake.drafts().is_empty() && fake.started().is_empty());
        },
    );
}

/// Issue #3851: main passed on a later commit by the time the boss finds that plan 9 works on
/// issue #7: the issue stays open, and holds merges, until that plan ends.
#[test]
fn a_pass_of_main_closes_no_issue_that_a_running_plan_works_on() {
    with_fake_gh(
        "a_pass_of_main_closes_no_issue_that_a_running_plan_works_on",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            change_state(gh, |state| {
                state["compare"][format!("{BAD}...{NEWER}")] = json!(["Fix the parser"]);
                state["runs_later"] =
                    json!({ "after": 1, "runs": [ci_run(110, NEWER, "success")] });
            });
            let fake = FakeBoss::default();
            let text = "fix @alice:app issue=#7 Fix it\nship after fix pr @alice:app";
            fake.live.lock().unwrap().push(other_plan(text));
            plan_9_is_followed(gh, &profile, &fake).await;
            assert_eq!(issue_state(gh, 7), "open");
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
        },
    );
}

/// Issue #3851: GitHub refuses the comment that says plan 9 works on issue #7, and that plan ends
/// before the next look: the boss follows it all the same, so it drafts no second plan, and the
/// next look says so on the issue, once.
#[test]
fn another_plan_is_followed_though_github_refuses_the_comment_that_says_so() {
    with_fake_gh(
        "another_plan_is_followed_though_github_refuses_the_comment_that_says_so",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            let (live, path) = (fake.live.clone(), gh.to_path_buf());
            *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                let plan = other_plan("fix @alice:app issue=#7 Fix it");
                live.lock().unwrap().push(plan);
                change_state(&path, |state| {
                    let post = "POST repos/acme/app/issues/7/comments";
                    state["fail"] = json!({ post: { "status": 502, "message": "Server Error" } });
                });
            }));
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(looked.problems.len(), 1, "{:?}", looked.problems);
            fake.live.lock().unwrap().clear();
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            assert_eq!(fake.drafts().len(), 1, "{:?}", fake.drafts());
            assert!(fake.started().is_empty(), "{:?}", fake.started());
            let said = comments(gh, 7);
            let told = "Plan 9 (run run-9) worked on this already: Fix main first started no \
                        other plan.";
            assert_eq!(said.iter().filter(|c| *c == told).count(), 1, "{said:?}");
        },
    );
}

/// Issue #3851: nothing tracked the run of plan 9 (`track: off`), which names issue #7 in a
/// step: once it ended with its pull request merged and main is green, the issue is resolved by
/// that run's own record.
#[test]
fn an_issue_an_untracked_plan_worked_on_is_resolved_once_main_is_green() {
    with_fake_gh(
        "an_issue_an_untracked_plan_worked_on_is_resolved_once_main_is_green",
        async |gh| {
            const PULL: &str = "https://github.com/acme/app/pull/43";
            const TEXT: &str =
                "track: off\nfix @alice:app issue=#7 Fix it\nship after fix pr @alice:app";
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            fake.live.lock().unwrap().push(other_plan(TEXT));
            plan_9_is_followed(gh, &profile, &fake).await;

            let done = |output: String| StepState::Done {
                peer: "alice".into(),
                output,
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            let states = BTreeMap::from([
                ("fix".to_owned(), done("Fixed.".into())),
                (
                    "ship".to_owned(),
                    done(format!("Pull request #43 was merged: {PULL}")),
                ),
            ]);
            let plan = Plan::parse(TEXT).unwrap();
            let mut record = RunRecord::new("boss", "id", TEXT, &plan, &states, 0);
            record.id = "run-9".into();
            record.plan = Some(9);
            record.save(&profile.runs_dir()).unwrap();
            fake.live.lock().unwrap().clear();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(issue_state(gh, 7), "open", "main still fails");

            change_state(gh, main_passed_again);
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(issue_state(gh, 7), "closed");
            let said = comments(gh, 7);
            assert!(
                said.last()
                    .unwrap()
                    .starts_with("**Resolved**: plan 9 (run `run-9`) passed"),
                "{said:?}"
            );
        },
    );
}

/// Issue #3851: plan 9 ended without a fix, and without saying which of the two pull requests
/// merged since main last passed broke it. Past the revert's limit the boss can't propose a
/// revert, so it says on the issue and in the feed, once, which ones there are and what its
/// owner can do; not while plan 9 runs, which may still say it.
#[test]
fn a_plan_that_ended_with_no_fix_and_no_culprit_has_the_owner_told_what_to_do_once() {
    with_fake_gh(
        "a_plan_that_ended_with_no_fix_and_no_culprit_has_the_owner_told_what_to_do_once",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            profile.set_fix_main_revert_after(1).unwrap();
            let profile = profile.reload().unwrap();
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            let plan = other_plan("fix @alice:app issue=#7 Fix it");
            fake.live.lock().unwrap().push(plan);
            fix_main::look(&profile, &fake).await.unwrap();
            let mut kept = State::load(&profile).unwrap();
            let issues = &mut kept.repos.get_mut("acme/app").unwrap().issues;
            let taken = issues.get_mut(&7).unwrap();
            taken.real_ms = taken.real_ms.map(|ms| ms - 2 * 60 * 1000);
            fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();

            let stuck = |c: &&String| c.contains("the boss can't propose a revert");
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(comments(gh, 7).iter().filter(stuck).count(), 0);

            fake.live.lock().unwrap().clear();
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            let said = comments(gh, 7);
            assert_eq!(said.iter().filter(stuck).count(), 1, "{said:?}");
            let last = said.last().unwrap();
            for words in [
                "Merged since main last passed: #41, #42.",
                "`issue=acme/app#7`",
                "**Merge anyway**",
            ] {
                assert!(last.contains(words), "{words:?} in {last}");
            }
            let feed = fake.feed();
            let told = feed.iter().filter(|l| l.contains("acme/app#7 needs you"));
            assert_eq!(told.count(), 1, "{feed:?}");
            assert!(fake.asked.lock().unwrap().is_empty());
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
        },
    );
}

/// Issue #3851: issue #7 closes while the boss drafts its plan, and plan 9 starts on it too: the
/// draft is dropped, which the issue and the audit log say, and plan 9 isn't followed. Open
/// again once plan 9 ended, the issue gets its plan.
#[test]
fn an_issue_closed_while_its_plan_is_drafted_follows_no_plan_that_started_meanwhile() {
    with_fake_gh(
        "an_issue_closed_while_its_plan_is_drafted_follows_no_plan_that_started_meanwhile",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            let (live, path) = (fake.live.clone(), gh.to_path_buf());
            *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                let plan = other_plan("fix @alice:app issue=#7 Fix it");
                live.lock().unwrap().push(plan);
                change_state(&path, |state| state["issues"][0]["state"] = json!("closed"));
            }));
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            let kept = State::load(&profile).unwrap();
            let plan = &kept.repos["acme/app"].issues[&7].plan;
            assert!(plan.is_none(), "{plan:?}");
            let last = audited(&profile).pop();
            assert_eq!(last, Some((FixMainEvent::Dropped, 7)));

            fake.live.lock().unwrap().clear();
            change_state(gh, |state| state["issues"][0]["state"] = json!("open"));
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(fake.started().len(), 1, "{:?}", fake.started());
        },
    );
}

/// Issue #3851: issue #7 was closed, or its `P0` label taken off, while the boss drafted its
/// plan: the drafted plan doesn't start, the issue says why, once, and it holds no merge. Open
/// and labeled `P0` again, it gets its plan.
#[test]
fn an_issue_closed_or_no_longer_p0_while_its_plan_is_drafted_gets_none_and_says_why() {
    with_fake_gh(
        "an_issue_closed_or_no_longer_p0_while_its_plan_is_drafted_gets_none_and_says_why",
        async |gh| {
            for (field, gone, why) in [
                ("state", json!("closed"), "was closed"),
                ("labels", json!(["P1"]), "lost its `P0` label"),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
                rerun_by_another(gh, "completed", Some("failure"));
                let fake = FakeBoss::default();
                let path = gh.to_path_buf();
                *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                    change_state(&path, |state| state["issues"][0][field] = gone);
                }));

                for _ in 0..3 {
                    let looked = fix_main::look(&profile, &fake).await.unwrap();
                    assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                }
                assert_eq!(fake.drafts().len(), 1);
                assert!(fake.started().is_empty(), "{:?}", fake.started());
                let says = format!(
                    "This issue {why} while the boss drafted its plan: Fix main first starts no \
                     plan for it. Open and labeled `P0` again, it gets one."
                );
                let said = comments(gh, 7);
                assert_eq!(said.iter().filter(|c| **c == says).count(), 1, "{said:?}");
                assert!(fake.said(&format!(
                    "Fix main first: acme/app#7 {why} while its plan was drafted: the boss \
                     starts no plan for it"
                )));
                assert_eq!(holding(&profile, "acme/app", &[]), None);
                assert_eq!(
                    audited(&profile),
                    [
                        (FixMainEvent::Taken, 7),
                        (FixMainEvent::Real, 7),
                        (FixMainEvent::Dropped, 7)
                    ]
                );

                change_state(gh, |state| {
                    state["issues"][0]["state"] = json!("open");
                    state["issues"][0]["labels"] = json!(["P0"]);
                });
                fix_main::look(&profile, &fake).await.unwrap();
                assert_eq!(fake.drafts().len(), 2);
                assert_eq!(fake.started().len(), 1);
            }
        },
    );
}

/// Issue #3851: GitHub refuses the comment that says why the drafted plan of a closed issue
/// doesn't start: the feed and the audit log say why all the same, and no later look drafts.
#[test]
fn a_dropped_plan_is_in_the_feed_and_the_audit_log_when_github_refuses_its_comment() {
    with_fake_gh(
        "a_dropped_plan_is_in_the_feed_and_the_audit_log_when_github_refuses_its_comment",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            let path = gh.to_path_buf();
            *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                change_state(&path, |state| {
                    state["issues"][0]["state"] = json!("closed");
                    let post = "POST repos/acme/app/issues/7/comments";
                    state["fail"] = json!({ post: { "status": 502, "message": "Server Error" } });
                });
            }));

            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(looked.problems.len(), 1, "{:?}", looked.problems);
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            let feed = fake.feed();
            let why = "Fix main first: acme/app#7 was closed while its plan was drafted: the boss \
                       starts no plan for it";
            assert_eq!(feed.iter().filter(|l| *l == why).count(), 1, "{feed:?}");
            let audit = audited(&profile);
            assert_eq!(audit.last(), Some(&(FixMainEvent::Dropped, 7)), "{audit:?}");
            assert_eq!(fake.drafts().len(), 1);
            assert!(fake.started().is_empty(), "{:?}", fake.started());
        },
    );
}

/// Issue #3851: the boss itself takes `P0` off a flaky issue, which still gets its plan; one
/// closed while its plan was drafted gets none, says why once, and leaves the Health card.
#[test]
fn a_flaky_issue_closed_while_its_plan_is_drafted_gets_none_and_says_why() {
    with_fake_gh(
        "a_flaky_issue_closed_while_its_plan_is_drafted_gets_none_and_says_why",
        async |gh| {
            for closed in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "success" }));
                rerun_by_another(gh, "completed", Some("success"));
                let fake = FakeBoss::default();
                let path = gh.to_path_buf();
                *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                    if closed {
                        change_state(&path, |state| {
                            state["issues"][0]["state"] = json!("closed");
                        });
                    }
                }));

                for _ in 0..3 {
                    let looked = fix_main::look(&profile, &fake).await.unwrap();
                    assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                }
                assert_eq!(labels(gh, 7), ["flaky"]);
                assert_eq!(fake.drafts().len(), 1);
                assert_eq!(fake.started().len(), usize::from(!closed));
                let said = comments(gh, 7);
                let told = said
                    .iter()
                    .filter(|c| c.starts_with("This issue was closed while the boss drafted"))
                    .count();
                assert_eq!(told, usize::from(closed), "{said:?}");
                let shown = health_texts(&profile, &["run-41".into()], 0);
                assert_eq!(shown.is_empty(), closed, "{shown:?}");
            }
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
                issues: vec![("acme/app".into(), 21)],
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

/// Issue #3851: plan 9, which the boss follows as issue #7's plan, names issue #5 first.
/// Relabeled from P1 to P3, #5 leaves plan 9's priority as it is: the boss never changes a plan
/// it follows.
#[test]
fn relabeling_the_first_issue_of_a_followed_plan_leaves_its_priority() {
    with_fake_gh(
        "relabeling_the_first_issue_of_a_followed_plan_leaves_its_priority",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let docs = json!({
                "number": 5, "title": "Fix the docs", "author": "alice", "labels": ["P1"],
                "body": "They are wrong.",
            });
            let issues = json!([docs, ci_issue()]);
            seed(gh, issues, json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            let fake = FakeBoss::default();
            let text = "docs @alice:app issue=#5 Fix the docs\nfix @alice:app issue=#7 Fix it";
            fake.live.lock().unwrap().push(other_plan(text));
            plan_9_is_followed(gh, &profile, &fake).await;

            change_state(gh, |state| state["issues"][0]["labels"] = json!(["P3"]));
            plan_9_is_followed(gh, &profile, &fake).await;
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

/// Only #41 merged in the range. The verdict, not that coincidence, decides what to revert.
async fn overdue_fix(home: &Path, gh: &Path) -> (Profile, FakeBoss) {
    let profile = boss(home);
    profile.set_fix_main_revert_after(1).unwrap();
    let profile = profile.reload().unwrap();
    seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
    rerun_by_another(gh, "completed", Some("failure"));
    change_state(gh, |state| {
        state["compare"][format!("{GOOD}...{BAD}")] = json!(["Speed up the parser (#41)"]);
    });
    let fake = FakeBoss {
        draft: Some(ON_ALICE.into()),
        ..Default::default()
    };
    look_again(&profile, &fake).await;
    let mut kept = State::load(&profile).unwrap();
    let issues = &mut kept.repos.get_mut("acme/app").unwrap().issues;
    let taken = issues.get_mut(&7).unwrap();
    assert_eq!(taken.facts.as_ref().unwrap().pulls, [41]);
    assert_eq!(taken.plan.as_ref().unwrap().run, "run-41");
    *taken.real_ms.as_mut().unwrap() -= 2 * 60 * 1000;
    fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();
    (profile, fake)
}

async fn look_again(profile: &Profile, fake: &FakeBoss) {
    let looked = fix_main::look(profile, fake).await.unwrap();
    assert!(looked.problems.is_empty(), "{:?}", looked.problems);
}

fn no_proposal(profile: &Profile, fake: &FakeBoss) {
    assert!(fake.asked.lock().unwrap().is_empty());
    assert!(!fake.said("proposes reverting"));
    assert!(
        !audited(profile)
            .iter()
            .any(|(event, _)| *event == FixMainEvent::RevertProposed)
    );
    assert!(
        State::load(profile).unwrap().repos["acme/app"]
            .issues
            .values()
            .all(|t| t.revert.is_none())
    );
}

#[test]
fn a_joined_report_gets_no_revert_until_its_workflow_fails_with_the_merged_fix() {
    with_fake_gh(
        "a_joined_report_gets_no_revert_until_its_workflow_fails_with_the_merged_fix",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = FakeBoss::default();
            joined_plan_ended(gh, &profile, &fake, false, true, &[]).await;
            // GitHub hasn't listed a Windows run on the fix yet, so #8 gets its own plan.
            look_again(&profile, &fake).await;
            let mut kept = State::load(&profile).unwrap();
            let issues = &mut kept.repos.get_mut("acme/app").unwrap().issues;
            let report = issues.get_mut(&8).unwrap();
            assert_eq!(report.plan.as_ref().unwrap().run, "run-42");
            report.real_ms = Some(1);
            fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();
            fake.finding("run-42", Finding::read("Broke main: #41"), false);
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);

            change_state(gh, |state| {
                let runs = state["runs"].as_array_mut().unwrap();
                runs.push(windows_run(210, FIX, "queued", None));
            });
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);
            run_ends(gh, 210, "success");
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);
            assert!(
                !comments(gh, 8)
                    .iter()
                    .any(|c| c.contains("proposes reverting"))
            );

            run_ends(gh, 210, "failure");
            look_again(&profile, &fake).await;
            let asked = fake.asked.lock().unwrap();
            assert_eq!(asked.len(), 1);
            assert_eq!(
                asked[0].1,
                "Revert #41 of acme/app? Main is failing (acme/app#8)"
            );
        },
    );
}

#[test]
fn find_says_no_merge_broke_main_so_after_the_limit_the_issue_and_feed_explain_why_not_to_revert() {
    with_fake_gh(
        "find_says_no_merge_broke_main_so_after_the_limit_the_issue_and_feed_explain_why_not_to_revert",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            let verdict = "**No merge broke main.** CI upgraded Rust from 1.100 to 1.101.";
            fake.finding("run-41", Finding::read(verdict), false);
            for _ in 0..2 {
                look_again(&profile, &fake).await;
            }
            no_proposal(&profile, &fake);
            for messages in [comments(gh, 7), fake.feed()] {
                let explains = messages.iter().filter(|m| {
                    m.contains("revert wouldn't help") && m.contains("CI upgraded Rust")
                });
                assert_eq!(explains.count(), 1, "{messages:?}");
            }
        },
    );
}

#[test]
fn only_the_saved_runs_find_names_the_pull_request_and_the_sign_off_quotes_its_verdict() {
    with_fake_gh(
        "only_the_saved_runs_find_names_the_pull_request_and_the_sign_off_quotes_its_verdict",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            fake.live.lock().unwrap().clear();
            let verdict = "Broke main: #42 - drops empty lines";
            let states = [("find", done(verdict)), ("fix", done("Broke main: #41"))];
            save_run(&profile, ("run-41", 41), ON_ALICE, &states, 7, &[]);
            look_again(&profile, &fake).await;
            let asked = fake.asked.lock().unwrap();
            assert_eq!(asked.len(), 1);
            let (_, title, text) = &asked[0];
            assert!(title.starts_with("Revert #42 "), "{title}");
            assert!(text.contains(&format!("\"{verdict}\"")), "{text}");
            assert!(!text.contains("#41"), "{text}");
        },
    );
}

#[test]
fn no_revert_while_the_fix_is_shipping_or_its_pull_request_is_open_after_the_plan_stops() {
    with_fake_gh(
        "no_revert_while_the_fix_is_shipping_or_its_pull_request_is_open_after_the_plan_stops",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            let verdict = "Broke main: #41";
            fake.finding("run-41", Finding::read(verdict), true);
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);

            fake.live.lock().unwrap().clear();
            fake.progress.lock().unwrap().clear();
            let states = [
                ("find", done(verdict)),
                ("ship", StepState::failed(None, "review stopped".into())),
            ];
            save_run(&profile, ("run-41", 41), ON_ALICE, &states, 7, &[]);
            let replacement = other_plan("fix @alice:app issue=acme/app#7 Fix it");
            fake.live.lock().unwrap().push(replacement);
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);
            fake.live.lock().unwrap().clear();

            let receipts = profile.pull_retries_dir();
            fs::create_dir_all(&receipts).unwrap();
            let mut receipt = json!({
                "run": "run-41", "step": "ship", "task": 45,
                "pull": { "number": 43, "url": "https://github.com/acme/app/pull/43" }
            });
            fs::write(receipts.join("45.json"), receipt.to_string()).unwrap();
            look_again(&profile, &fake).await;
            assert!(calls(gh).contains(&"GRAPHQL MergedPullRequest".to_owned()));
            no_proposal(&profile, &fake);

            // A resume may be the one that opened the pull request.
            let mut resumed = RunRecord::load(&profile.runs_dir(), "run-41").unwrap();
            resumed.resumes = Some("run-41".into());
            resumed.id = "run-42".into();
            resumed.plan = Some(42);
            resumed.save(&profile.runs_dir()).unwrap();
            receipt["run"] = json!("run-42");
            fs::write(receipts.join("45.json"), receipt.to_string()).unwrap();
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);
            change_state(gh, |state| state["pulls"] = json!({ "43": FIX }));
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);
        },
    );
}

#[test]
fn no_revert_while_a_stopped_replacement_plans_pull_request_is_open() {
    with_fake_gh(
        "no_revert_while_a_stopped_replacement_plans_pull_request_is_open",
        async |gh| {
            const TEXT: &str =
                "fix @alice:app issue=acme/app#7 Fix it\nship after fix pr @alice:app";
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            fake.live.lock().unwrap().clear();
            let stopped = || StepState::failed(None, "review stopped".into());
            let states = [("find", done("Broke main: #41")), ("ship", stopped())];
            save_run(&profile, ("run-41", 41), ON_ALICE, &states, 7, &[]);

            // Plan 9 replaced it and stopped too, but its run isn't saved yet.
            let going = profile.runs_in_progress_dir();
            fs::create_dir_all(&going).unwrap();
            let progress =
                json!({ "run_id": "run-9", "text": TEXT, "started": 1, "plan": 9, "steps": {} });
            fs::write(going.join("9.json"), progress.to_string()).unwrap();
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);

            let states = [("fix", done("Fixed.")), ("ship", stopped())];
            save_run(&profile, ("run-9", 9), TEXT, &states, 20, &[]);
            fs::remove_file(going.join("9.json")).unwrap();
            let receipts = profile.pull_retries_dir();
            fs::create_dir_all(&receipts).unwrap();
            let receipt = json!({
                "run": "run-9", "step": "ship", "task": 45,
                "pull": { "number": 43, "url": "https://github.com/acme/app/pull/43" }
            });
            fs::write(receipts.join("45.json"), receipt.to_string()).unwrap();
            look_again(&profile, &fake).await;
            assert!(calls(gh).contains(&"GRAPHQL MergedPullRequest".to_owned()));
            no_proposal(&profile, &fake);

            // Without a pull request of its own, the replacement blocks nothing.
            fs::remove_file(receipts.join("45.json")).unwrap();
            look_again(&profile, &fake).await;
            assert!(fake.asked.lock().unwrap()[0].1.starts_with("Revert #41 "));
        },
    );
}

#[test]
fn no_revert_and_no_verdict_notice_while_a_stopped_run_waits_to_be_resumed() {
    with_fake_gh(
        "no_revert_and_no_verdict_notice_while_a_stopped_run_waits_to_be_resumed",
        async |gh| {
            const TEXT: &str =
                "fix @alice:app issue=acme/app#7 Fix it\nship after fix pr @alice:app";
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            fake.live.lock().unwrap().clear();
            let runs = profile.runs_dir();
            let ticket = |run: &str| runs.join(run).join("auto-resume.pending");
            let waits = async || {
                look_again(&profile, &fake).await;
                no_proposal(&profile, &fake);
                assert!(!audited(&profile).contains(&(FixMainEvent::NoPullToRevert, 7)));
            };

            let timed_out = [("find", StepState::failed(None, "timed out".into()))];
            save_run(&profile, ("run-41", 41), ON_ALICE, &timed_out, 7, &[]);
            fs::write(ticket("run-41"), "").unwrap();
            waits().await;

            let refused = || StepState::failed(None, "GitHub refused the push".into());
            let states = [("find", done("Broke main: #41")), ("ship", refused())];
            save_run(&profile, ("run-41", 41), ON_ALICE, &states, 7, &[]);
            waits().await;

            // The first resume stopped too, and waits for the second.
            fs::remove_file(ticket("run-41")).unwrap();
            let mut resumed = RunRecord::load(&runs, "run-41").unwrap();
            resumed.resumes = Some("run-41".into());
            resumed.id = "run-42".into();
            resumed.plan = Some(42);
            resumed.save(&runs).unwrap();
            fs::write(ticket("run-42"), "").unwrap();
            waits().await;
            fs::remove_file(ticket("run-42")).unwrap();

            let queued = runs.join("run-42").join("queued-resume.json");
            let ask = json!({ "steps": { "ship": { "how": "again" } } });
            let resume = json!({ "run": "run-42", "ask": ask, "queued_unix": 1 });
            fs::write(&queued, resume.to_string()).unwrap();
            waits().await;
            fs::remove_file(&queued).unwrap();

            let states = [("fix", done("Fixed.")), ("ship", refused())];
            save_run(&profile, ("run-9", 9), TEXT, &states, 20, &[]);
            fs::write(ticket("run-9"), "").unwrap();
            waits().await;

            // With automatic resumes off, the ticket resumes nothing.
            profile.set_auto_resume(false).unwrap();
            look_again(&profile.reload().unwrap(), &fake).await;
            assert!(fake.asked.lock().unwrap()[0].1.starts_with("Revert #41 "));
        },
    );
}

#[test]
fn a_resumed_find_that_says_no_merge_broke_main_explains_so_after_the_no_verdict_notice() {
    with_fake_gh(
        "a_resumed_find_that_says_no_merge_broke_main_explains_so_after_the_no_verdict_notice",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            fake.live.lock().unwrap().clear();
            let failed = [("find", StepState::failed(None, "timed out".into()))];
            save_run(&profile, ("run-41", 41), ON_ALICE, &failed, 7, &[]);
            look_again(&profile, &fake).await;
            assert!(fake.said("found no pull request to revert, so the owner decides"));

            let verdict = "No merge broke main. CI upgraded Rust from 1.100 to 1.101.";
            let mut resumed = RunRecord::load(&profile.runs_dir(), "run-41").unwrap();
            resumed.resumes = Some("run-41".into());
            resumed.id = "run-42".into();
            resumed.plan = Some(42);
            let find = resumed.steps.iter_mut().find(|s| s.step.id == "find");
            find.unwrap().state = done(verdict);
            resumed.save(&profile.runs_dir()).unwrap();
            for _ in 0..2 {
                look_again(&profile, &fake).await;
            }
            no_proposal(&profile, &fake);
            for messages in [comments(gh, 7), fake.feed()] {
                let explains = messages.iter().filter(|m| m.contains("CI upgraded Rust"));
                assert_eq!(explains.count(), 1, "{messages:?}");
            }
        },
    );
}

#[test]
fn find_still_running_after_the_limit_waits_without_a_revert_until_its_verdict() {
    with_fake_gh(
        "find_still_running_after_the_limit_waits_without_a_revert_until_its_verdict",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let (profile, fake) = overdue_fix(home.path(), gh).await;
            fake.finding("run-41", Finding::Pending, false);
            fake.finding("run-40", Finding::read("Broke main: #41"), false);
            look_again(&profile, &fake).await;
            no_proposal(&profile, &fake);
            assert!(!audited(&profile).contains(&(FixMainEvent::NoPullToRevert, 7)));
            fake.finding("run-41", Finding::read("Broke main: #42"), false);
            look_again(&profile, &fake).await;
            assert!(fake.asked.lock().unwrap()[0].1.starts_with("Revert #42 "));
        },
    );
}

#[test]
fn find_ended_without_a_verdict_so_issue_feed_and_audit_leave_the_revert_to_the_owner_once() {
    with_fake_gh(
        "find_ended_without_a_verdict_so_issue_feed_and_audit_leave_the_revert_to_the_owner_once",
        async |gh| {
            for find in [
                done("I tested #41 but couldn't isolate the failure."),
                StepState::failed(None, "Broke main: #41".into()),
            ] {
                let home = tempfile::tempdir().unwrap();
                let (profile, fake) = overdue_fix(home.path(), gh).await;
                if let StepState::Done { output, .. } = &find {
                    // The rest of the plan needn't have ended to tell the owner.
                    fake.finding("run-41", Finding::read(output), false);
                    look_again(&profile, &fake).await;
                    assert!(audited(&profile).contains(&(FixMainEvent::NoPullToRevert, 7)));
                    fake.progress.lock().unwrap().clear();
                }
                fake.live.lock().unwrap().clear();
                let states = [("find", find), ("fix", done("Broke main: #41"))];
                save_run(&profile, ("run-41", 41), ON_ALICE, &states, 7, &[]);
                for _ in 0..2 {
                    look_again(&profile, &fake).await;
                }
                no_proposal(&profile, &fake);
                let audit: Vec<String> = AuditLog::read_records(&profile.audit_path(), 100)
                    .unwrap()
                    .into_iter()
                    .filter_map(|record| match record {
                        AuditRecord::FixMain(fix) if fix.issue == 7 => Some(fix.describe()),
                        _ => None,
                    })
                    .collect();
                let decision = "found no pull request to revert, so the owner decides";
                for messages in [comments(gh, 7), fake.feed(), audit] {
                    let said = messages.iter().filter(|m| m.contains(decision));
                    assert_eq!(said.count(), 1, "{messages:?}");
                }
            }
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
        fake.finding(
            "run-41",
            Finding::read("Tested #41 and #42: #42 drops the empty lines.\n`Broke main: #42`"),
            false,
        );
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
            text.contains("Plan 41's find step said: \"Broke main: #42\""),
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

/// Issue #3851: the owner approved the revert, but the issue closes, or loses its `P0`, while the
/// revert's plan is drafted: it doesn't start, so nothing reverts a pull request once main's
/// break is over, and the issue says why once. Open and labeled `P0` again, the revert starts.
#[test]
fn an_approved_revert_doesnt_start_once_its_issue_closed_or_lost_p0_while_it_was_drafted() {
    with_fake_gh(
        "an_approved_revert_doesnt_start_once_its_issue_closed_or_lost_p0_while_it_was_drafted",
        async |gh| {
            for (field, gone, why) in [
                ("state", json!("closed"), "was closed"),
                ("labels", json!(["P1"]), "lost its `P0` label"),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                profile.set_fix_main_revert_after(1).unwrap();
                let profile = profile.reload().unwrap();
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
                rerun_by_another(gh, "completed", Some("failure"));
                let fake = FakeBoss::default();
                fix_main::look(&profile, &fake).await.unwrap();
                assert_eq!(fake.started().len(), 1);
                fake.finding("run-41", Finding::read("`Broke main: #42`"), false);
                let mut kept = State::load(&profile).unwrap();
                let issues = &mut kept.repos.get_mut("acme/app").unwrap().issues;
                let taken = issues.get_mut(&7).unwrap();
                taken.real_ms = taken.real_ms.map(|ms| ms - 2 * 60 * 1000);
                fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();

                *fake.answer.lock().unwrap() = Some(true);
                let path = gh.to_path_buf();
                *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                    change_state(&path, |state| state["issues"][0][field] = gone);
                }));
                for _ in 0..3 {
                    let looked = fix_main::look(&profile, &fake).await.unwrap();
                    assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                }
                assert_eq!(fake.drafts().len(), 2, "{:?}", fake.drafts());
                assert_eq!(fake.started().len(), 1, "{:?}", fake.started());
                let says = format!(
                    "This issue {why} while the boss drafted the revert's plan: Fix main first \
                     starts no plan for it. Open and labeled `P0` again, it gets one."
                );
                let said = comments(gh, 7);
                assert_eq!(said.iter().filter(|c| **c == says).count(), 1, "{said:?}");

                change_state(gh, |state| {
                    state["issues"][0]["state"] = json!("open");
                    state["issues"][0]["labels"] = json!(["P0"]);
                });
                fix_main::look(&profile, &fake).await.unwrap();
                assert_eq!(fake.started().len(), 2);
                assert!(fake.said("started plan 42 at priority urgent to revert #42"));
            }
        },
    );
}

/// The state of issue `number` in the fake gh, and why it was closed, if the tracker said.
fn closed_as(gh: &Path, number: u64) -> (String, Option<String>) {
    let state = state(gh);
    let issue = state["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["number"] == number)
        .unwrap()
        .clone();
    (
        issue["state"].as_str().unwrap_or("open").to_owned(),
        issue["state_reason"].as_str().map(str::to_owned),
    )
}

/// Saves run `id` of plan `plan`, `text`, in `profile`'s runs: its steps in `states`, tracked on
/// run issue `issue` and step issues `steps` of acme/app.
fn save_run(
    profile: &Profile,
    (id, plan): (&str, u64),
    text: &str,
    states: &[(&str, StepState)],
    issue: u64,
    steps: &[(&str, u64)],
) {
    let at = |number: u64| IssueRef {
        number,
        url: format!("https://github.com/acme/app/issues/{number}"),
    };
    let states: BTreeMap<String, StepState> = states
        .iter()
        .map(|(step, state)| ((*step).to_owned(), state.clone()))
        .collect();
    let parsed = Plan::parse(text).unwrap();
    let mut record = RunRecord::new("boss", "id", text, &parsed, &states, 0);
    record.id = id.into();
    record.plan = Some(plan);
    record.tracked = Some(TrackedRun {
        repo: Some("acme/app".into()),
        issue: Some(at(issue)),
        steps: steps
            .iter()
            .map(|(step, number)| ((*step).to_owned(), at(*number)))
            .collect(),
        ..TrackedRun::default()
    });
    record.save(&profile.runs_dir()).unwrap();
}

/// Issue #2813: a real break's issue is resolved by a later plan, and closes with the step
/// issues an earlier plan on it left open. Plan 41 failed in its find step, leaving its find
/// and ship step issues open under its run issue #20; plan 42 fixed it, and its pull request #43
/// merged. While main still fails, nothing closes, nor while another plan on #7 runs. Once a
/// newer run on main passed and no plan on it runs, the boss
/// closes those step issues as not planned, each with a comment naming plan 42 and #43, then
/// closes #7 saying what resolved it, and #20, with nothing open under it, closes too. A step
/// issue closed already is left as it is. The feed and the audit log say so, once.
#[test]
fn a_resolved_issue_closes_with_the_step_issues_earlier_runs_left_open() {
    with_fake_gh(
        "a_resolved_issue_closes_with_the_step_issues_earlier_runs_left_open",
        async |gh| {
            const FIXED: &str = "3333333333333333333333333333333333333333";
            const PULL: &str = "https://github.com/acme/app/pull/43";
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issue = |number: u64, title: &str, body: String, state: &str| {
                json!({ "number": number, "title": title, "author": "alice", "labels": [],
                        "body": body, "state": state, "parent": 20 })
            };
            let step = |number: u64, step: &str, state: &str| {
                let body = format!("<!-- proofkin:step={step} -->\n\nStep of run `run-41`");
                issue(number, step, body, state)
            };
            let mut seven = ci_issue();
            seven["parent"] = json!(20);
            let mut run_issue = issue(
                20,
                "Run run-41",
                "Run `run-41`\n\n<!-- proofkin:run=run-41 -->".into(),
                "open",
            );
            run_issue["parent"] = Value::Null;
            let issues = json!([
                seven,
                run_issue,
                step(21, "find", "open"),
                step(22, "ship", "open"),
                step(24, "check", "closed"),
            ]);
            seed(gh, issues, json!({ "conclusion": "failure" }));
            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            assert!(fake.said("Fix main first: started plan 41 at priority urgent"));

            // Plan 41 failed in its find step and ended; plan 42 fixed it.
            fake.live.lock().unwrap().clear();
            let failed = StepState::Failed {
                peer: Some("alice".into()),
                error: "The fix doesn't build.".into(),
                evidence: None,
                verified: false,
                model: None,
                note: None,
                machine_stop: None,
                judged: None,
            };
            let done = |output: &str| StepState::Done {
                peer: "alice".into(),
                output: output.into(),
                evidence: None,
                verified: true,
                patch: None,
                model: None,
                note: None,
                pull: None,
                built_on: None,
                repo: None,
                handed_on_by: Vec::new(),
            };
            save_run(
                &profile,
                ("run-41", 41),
                "find @alice:app Find the merge that broke main\n\
                 check after find @alice:app apply=find Check it\n\
                 fix after check @alice:app apply=check issue=acme/app#7 Fix it\n\
                 ship after fix pr @alice:app",
                &[("find", failed)],
                20,
                &[("find", 21), ("check", 24), ("fix", 7), ("ship", 22)],
            );
            save_run(
                &profile,
                ("run-42", 42),
                "fix @alice:app issue=acme/app#7 Fix it\nship after fix pr @alice:app",
                &[
                    ("fix", done("Fixed.")),
                    (
                        "ship",
                        done(&format!("Pull request #43 was merged: {PULL}")),
                    ),
                ],
                30,
                &[("fix", 7)],
            );
            // Plan 42 ended while #7 was open: its record says it finished nothing.
            let runs = profile.runs_dir();
            let mut fixer = RunRecord::load(&runs, "run-42").unwrap();
            fixer.tracked.as_mut().unwrap().completed = Some(Vec::new());
            fixer.save(&runs).unwrap();

            // Main still fails: nothing closes.
            fix_main::look(&profile, &fake).await.unwrap();
            for number in [7, 20, 21, 22] {
                assert_eq!(closed_as(gh, number).0, "open", "#{number}");
            }

            // A newer run on main passed.
            change_state(gh, |state| {
                state["runs"].as_array_mut().unwrap().push(json!({
                    "id": 110, "workflow_id": 5, "name": "ci", "head_branch": "main",
                    "head_sha": FIXED, "status": "completed", "conclusion": "success",
                    "run_attempt": 1,
                }));
                state["compare"][format!("{BAD}...{FIXED}")] =
                    json!({ "status": "ahead", "commits": ["Keep empty lines again (#43)"] });
            });
            // Another plan on #7 still runs: nothing closes until it ends.
            fake.live.lock().unwrap().push(LivePlan {
                plan: 43,
                run: "run-43".into(),
                priority: Priority::Urgent,
                issues: vec![("acme/app".into(), 7)],
            });
            fix_main::look(&profile, &fake).await.unwrap();
            for number in [7, 21, 22] {
                assert_eq!(closed_as(gh, number).0, "open", "#{number}");
            }
            fake.live.lock().unwrap().clear();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);

            for (number, step) in [(21, "find"), (22, "ship")] {
                assert_eq!(
                    closed_as(gh, number),
                    ("closed".into(), Some("NOT_PLANNED".into())),
                    "#{number}"
                );
                let said = comments(gh, number);
                assert_eq!(said.len(), 1, "{said:?}");
                assert!(
                    said[0].contains(&format!(
                        "Plan 42 (run `run-42`) passed and pull request [#43]({PULL}) merged, \
                         doing the work plan 41 (run `run-41`) was for. That run ended without \
                         finishing it, so its step `{step}` won't be done: this issue is closed \
                         as not planned."
                    )),
                    "{said:?}"
                );
            }
            assert_eq!(closed_as(gh, 24), ("closed".into(), None));
            assert!(comments(gh, 24).is_empty());

            assert_eq!(closed_as(gh, 7).0, "closed");
            let resolved = comments(gh, 7);
            let resolved = resolved.last().unwrap();
            assert!(
                resolved.starts_with(&format!(
                    "**Resolved**: plan 42 (run `run-42`) passed and pull request [#43]({PULL}) \
                     merged, and main is green again: \
                     [run 110](https://github.com/acme/app/actions/runs/110) of the ci workflow \
                     passed on commit"
                )),
                "{resolved}"
            );
            assert!(
                resolved.ends_with(
                    "The boss closes this issue and the 2 step issues earlier runs on it left \
                     open, as not planned."
                ),
                "{resolved}"
            );
            assert_eq!(
                closed_as(gh, 20),
                ("closed".into(), Some("COMPLETED".into()))
            );
            assert!(fake.said("Fix main first: acme/app#7 is resolved, plan 42 (run `run-42`)"));
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            // Plan 42's record keeps that it finished #7, so plan 41 stays superseded by it.
            let fixer = RunRecord::load(&runs, "run-42").unwrap();
            let done = fixer.tracked.unwrap().completed.unwrap();
            assert_eq!(done.iter().map(|i| i.number).collect::<Vec<_>>(), [7]);
            let found = proofkin::tracker::superseded_by(&runs);
            assert_eq!(found["run-41"].by.run, "run-42");
            assert!(found["run-41"].left.is_empty());

            // Once: the next look closes and says nothing more.
            let said = state(gh)["comments"].as_array().unwrap().len();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(state(gh)["comments"].as_array().unwrap().len(), said);
            let resolutions: Vec<_> = audited(&profile)
                .into_iter()
                .filter(|(event, _)| *event == FixMainEvent::Resolved)
                .collect();
            assert_eq!(resolutions, [(FixMainEvent::Resolved, 7)]);
        },
    );
}

/// Issue #2347: a worker, with no squads and no plans of its own, whose allowlist has only its
/// boss (which delegates to it), doesn't run Fix main first by default: look after look, it asks
/// GitHub nothing, and takes, comments on and drafts nothing.
#[test]
fn a_worker_without_squads_or_plans_takes_no_p0_issue_by_default() {
    with_fake_gh(
        "a_worker_without_squads_or_plans_takes_no_p0_issue_by_default",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let worker = agent(home.path(), "worker");
            allow(&worker, "boss", true);
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));

            assert!(!fix_main::on(&worker));
            let fake = FakeBoss::default();
            for _ in 0..2 {
                let looked = fix_main::look(&worker, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            assert_eq!(calls(gh), Vec::<String>::new());
            assert!(comments(gh, 7).is_empty());
            assert!(fake.drafts().is_empty() && fake.feed().is_empty());
            assert!(audited(&worker).is_empty());
            assert_eq!(State::load(&worker).unwrap(), State::default());
        },
    );
}

/// Issue #2347: Fix main first is on by default for an agent that runs plans for its owner. Each
/// of three bosses takes the P0 issue, its take comment marked with its endpoint id: one with a
/// squad, one whose allowlist has a worker it delegates to (a peer it doesn't let delegate to
/// it), and one with a saved run of a plan of its own.
#[test]
fn a_boss_with_squads_workers_or_plan_runs_takes_p0_issues_by_default() {
    with_fake_gh(
        "a_boss_with_squads_workers_or_plan_runs_takes_p0_issues_by_default",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let squads = with_squad(agent(home.path(), "squads"));
            let delegating = agent(home.path(), "delegating");
            allow(&delegating, "worker", false);
            let planned = agent(home.path(), "planned");
            let run = planned.runs_dir().join("20261212-120000-abcde");
            fs::create_dir_all(&run).unwrap();
            let saved = json!({ "id": "20261212-120000-abcde", "plan": 41 });
            fs::write(run.join("run.json"), saved.to_string()).unwrap();

            for boss in [&squads, &delegating, &planned] {
                assert!(fix_main::on(boss), "{}", boss.name);
                seed(
                    gh,
                    json!([ci_issue()]),
                    json!({ "status": "in_progress", "conclusion": null }),
                );
                let fake = FakeBoss::default();
                let looked = fix_main::look(boss, &fake).await.unwrap();
                assert!(
                    looked.problems.is_empty(),
                    "{}: {:?}",
                    boss.name,
                    looked.problems
                );
                let took = comments(gh, 7);
                assert_eq!(took.len(), 1, "{}: {took:?}", boss.name);
                assert!(marked_by(&took[0], boss), "{}: {}", boss.name, took[0]);
                assert!(fake.said("Fix main first: took P0 issue acme/app#7"));
                assert_eq!(reruns(gh), 1, "{}", boss.name);
            }
        },
    );
}

/// Issue #2347: `proofkin plans fix-main-first off` turns Fix main first off for a boss, which
/// then asks GitHub nothing, and `on` turns it on for a worker, which then takes the P0 issue;
/// the profile keeps each as its owner set it.
#[test]
fn fix_main_first_on_or_off_overrides_the_default_either_way() {
    with_fake_gh(
        "fix_main_first_on_or_off_overrides_the_default_either_way",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let boss = boss(home.path());
            boss.set_fix_main_first(false).unwrap();
            let boss = boss.reload().unwrap();
            assert_eq!(boss.config.fix_main_first(), Some(false));
            assert!(!fix_main::on(&boss));
            seed(
                gh,
                json!([ci_issue()]),
                json!({ "status": "in_progress", "conclusion": null }),
            );
            fix_main::look(&boss, &FakeBoss::default()).await.unwrap();
            assert_eq!(calls(gh), Vec::<String>::new());

            let worker = agent(home.path(), "worker");
            allow(&worker, "boss", true);
            worker.set_fix_main_first(true).unwrap();
            let worker = worker.reload().unwrap();
            assert_eq!(worker.config.fix_main_first(), Some(true));
            assert!(fix_main::on(&worker));
            let fake = FakeBoss::default();
            let looked = fix_main::look(&worker, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let took = comments(gh, 7);
            assert_eq!(took.len(), 1, "{took:?}");
            assert!(marked_by(&took[0], &worker), "{}", took[0]);
            assert_eq!(reruns(gh), 1);
        },
    );
}

/// Issue #2347: `proofkin plans fix-main-first`, without on or off, shows whether Fix main first
/// is on for the profile's agent and why: off by default for a worker, on by default for a
/// boss, and as its owner set it once they did, which showing leaves as it is.
#[test]
fn plans_fix_main_first_shows_whether_it_is_on_for_the_agent_and_why() {
    let home = tempfile::tempdir().unwrap();
    let worker = agent(home.path(), "worker");
    allow(&worker, "boss", true);
    boss(home.path());
    let shown = |name: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", home.path())
            .args(["plans", "fix-main-first", "--profile", name])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };

    let said = shown("worker");
    assert!(
        said.starts_with(
            "Fix main first is off for 'worker', by default: it runs no plans for you, so it \
             leaves P0 issues to its boss. Turn it on with: proofkin plans fix-main-first on \
             --profile worker"
        ),
        "{said}"
    );
    let said = shown("boss");
    assert!(
        said.starts_with(
            "Fix main first is on for 'boss', by default: it runs plans for you (it has squads, \
             workers it delegates to or plan runs of its own). If no fix merged within 120 \
             minutes"
        ),
        "{said}"
    );
    worker.set_fix_main_first(true).unwrap();
    let said = shown("worker");
    assert!(
        said.starts_with("Fix main first is on for 'worker', as you set it."),
        "{said}"
    );
    assert_eq!(worker.reload().unwrap().config.fix_main_first(), Some(true));
}

/// Issue #2347: two bosses of one owner link acme/app and share its GitHub account. The first to
/// look takes P0 issue #7, and the hidden marker of its take comment names its endpoint id. The
/// second reads that marker and leaves the issue to it, look after look: it keeps who took it,
/// says so in its feed once, and posts, re-runs and drafts nothing.
#[test]
fn of_two_agents_linking_a_repository_one_takes_its_p0_issue_and_the_other_leaves_it() {
    with_fake_gh(
        "of_two_agents_linking_a_repository_one_takes_its_p0_issue_and_the_other_leaves_it",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let first = boss(home.path());
            let second = with_squad(agent(home.path(), "office"));
            seed(
                gh,
                json!([ci_issue()]),
                json!({ "status": "in_progress", "conclusion": null }),
            );
            let (one, two) = (FakeBoss::default(), FakeBoss::default());
            fix_main::look(&first, &one).await.unwrap();
            for _ in 0..2 {
                let looked = fix_main::look(&second, &two).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }

            let took = comments(gh, 7);
            assert_eq!(took.len(), 1, "{took:?}");
            assert!(marked_by(&took[0], &first), "{}", took[0]);
            assert_eq!(reruns(gh), 1);
            let kept = State::load(&second).unwrap();
            let issues = &kept.repos["acme/app"];
            assert!(issues.issues.is_empty(), "{:?}", issues.issues);
            assert_eq!(issues.others[&7].by, id(&first));
            assert_eq!(
                two.feed(),
                [format!(
                    "Fix main first: leaving P0 issue acme/app#7 (CI is failing on main) to agent \
                     {}, which took it first",
                    id(&first).fmt_short()
                )]
            );
            assert!(two.drafts().is_empty() && audited(&second).is_empty());
            let first_kept = State::load(&first).unwrap();
            assert_eq!(first_kept.open_issues("acme/app").len(), 1);
        },
    );
}

/// Issue #2347: P0 issue #7 gets one take comment, look after look: of the boss that took it,
/// of another boss that looks between, and of the boss again once its fix-main.json is lost, as
/// it finds its own marker and goes on with the issue.
#[test]
fn a_p0_issue_gets_one_take_comment_across_repeated_looks() {
    with_fake_gh(
        "a_p0_issue_gets_one_take_comment_across_repeated_looks",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let first = boss(home.path());
            let second = with_squad(agent(home.path(), "office"));
            seed(
                gh,
                json!([ci_issue()]),
                json!({ "status": "in_progress", "conclusion": null }),
            );
            let (one, two) = (FakeBoss::default(), FakeBoss::default());
            for _ in 0..3 {
                fix_main::look(&first, &one).await.unwrap();
                fix_main::look(&second, &two).await.unwrap();
            }
            fs::remove_file(State::path(&first)).unwrap();
            let looked = fix_main::look(&first, &FakeBoss::default()).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);

            let took = comments(gh, 7);
            assert_eq!(took.len(), 1, "{took:?}");
            assert!(marked_by(&took[0], &first), "{}", took[0]);
            let kept = State::load(&first).unwrap();
            let taken = &kept.repos["acme/app"].issues[&7];
            assert!(taken.commented && taken.comment.is_some(), "{taken:?}");
            assert_eq!(reruns(gh), 1);
        },
    );
}

/// Issue #2435: the boss took P0 issues #7 and #9 on a release before the markers: its
/// fix-main.json keeps them with no take comment's id, and no other agent of the owner would
/// find them taken. #7's take comment has no marker; #9's is gone. The next look reads their
/// comments all the same: #7's take comment ends with the boss's marker, keeping its words, and
/// #9 gets a take comment with it, while the feed and the audit log say no new take. Another
/// boss then leaves both issues to it, and the boss's next look adds no marker again.
#[test]
fn an_old_format_state_with_a_taken_issue_gets_a_marker_on_the_next_look() {
    with_fake_gh(
        "an_old_format_state_with_a_taken_issue_gets_a_marker_on_the_next_look",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let person = json!({
                "number": 9, "title": "The boss is blocked", "author": "alice",
                "labels": ["P0"], "body": "It starts no plan since the upgrade.",
            });
            seed(
                gh,
                json!([ci_issue(), person]),
                json!({ "conclusion": "failure" }),
            );
            rerun_by_another(gh, "in_progress", None);
            let long_ago = (chrono::Utc::now() - chrono::Duration::hours(3)).to_rfc3339();
            let took = "Proofkin's boss took this issue (Fix main first): it re-runs the failed \
                        jobs of run 100 once, to tell a flaky test from a real break.";
            change_state(gh, |state| {
                state["comments"] = json!([{
                    "id": 1, "issue": 7, "author": "alice", "created_at": long_ago,
                    "updated_at": long_ago, "body": took,
                }]);
            });
            // As a release before the markers kept them: no take comment's id, no last act.
            let ci = json!({
                "title": "CI is failing on main", "url": "https://github.com/acme/app/issues/7",
                "taken_ms": 1, "source": { "by": "workflow", "run": 100 }, "open": true,
                "labels": ["P0"], "commented": true, "told": false, "labeled": false,
                "rerun": 1,
            });
            let urgent = json!({
                "title": "The boss is blocked", "url": "https://github.com/acme/app/issues/9",
                "taken_ms": 1, "source": { "by": "person", "login": "alice" }, "open": true,
                "labels": ["P0"], "commented": true, "verdict": "urgent", "told": true,
                "labeled": false, "plan": { "plan": 9, "run": "run-9", "priority": "urgent" },
            });
            let old = json!({ "repos": { "acme/app": { "issues": { "7": ci, "9": urgent } } } });
            fs::write(State::path(&profile), old.to_string()).unwrap();

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let on_7 = comments(gh, 7);
            assert_eq!(on_7.len(), 1, "{on_7:?}");
            assert!(
                on_7[0].starts_with(took) && marked_by(&on_7[0], &profile),
                "{}",
                on_7[0]
            );
            assert!(calls(gh).contains(&"PATCH repos/acme/app/issues/comments/1".to_owned()));
            let on_9 = comments(gh, 9);
            assert_eq!(on_9.len(), 1, "{on_9:?}");
            assert!(
                on_9[0].starts_with(
                    "Proofkin's boss took this issue (Fix main first): a person opened it with P0"
                ) && marked_by(&on_9[0], &profile),
                "{}",
                on_9[0]
            );
            assert!(fake.feed().is_empty(), "{:?}", fake.feed());
            assert!(audited(&profile).is_empty());
            let kept = State::load(&profile).unwrap();
            let issues = &kept.repos["acme/app"].issues;
            assert_eq!(issues[&7].comment, Some(1));
            assert!(issues[&7].acted_ms.is_some(), "{:?}", issues[&7]);
            assert!(
                issues[&9].comment.is_some() && issues[&9].acted_ms.is_some(),
                "{:?}",
                issues[&9]
            );

            let second = with_squad(agent(home.path(), "office"));
            let looked = fix_main::look(&second, &FakeBoss::default()).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let left = State::load(&second).unwrap();
            let others = &left.repos["acme/app"].others;
            assert_eq!((others[&7].by, others[&9].by), (id(&profile), id(&profile)));

            let edits = |made: Vec<String>| made.iter().filter(|c| c.starts_with("PATCH ")).count();
            let edited = edits(calls(gh));
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(edits(calls(gh)), edited, "the marker is added once");
            assert_eq!((comments(gh, 7).len(), comments(gh, 9).len()), (1, 1));
        },
    );
}

/// Issue #2347: another agent of the owner takes P0 issue #7 at the same moment as the boss, its
/// take comment landing just before the boss's. Reading the comments again, the boss finds that
/// the first take holds the issue: it deletes its own take comment and leaves the issue to that
/// agent for an hour at least. Its feed says only that, its audit log keeps no take, and it
/// re-runs nothing, also at its next look.
#[test]
fn of_two_takes_at_the_same_moment_the_later_deletes_its_comment_and_leaves_the_issue() {
    with_fake_gh(
        "of_two_takes_at_the_same_moment_the_later_deletes_its_comment_and_leaves_the_issue",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let first = proofkin::SecretKey::generate().public();
            change_state(gh, |state| {
                state["comment_first"] = json!({ "7": {
                    "author": "alice",
                    "body": format!(
                        "Proofkin's boss took this issue (Fix main first): it re-runs the failed \
                         jobs of run 100 once.\n\n<!-- proofkin-fix-main-taken-by: {first} 1 -->"
                    ),
                } });
            });

            let fake = FakeBoss::default();
            let before = chrono::Utc::now().timestamp_millis().unsigned_abs();
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            let said = comments(gh, 7);
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(said[0].ends_with(&format!("{first} 1 -->")), "{}", said[0]);
            assert!(
                calls(gh).contains(&"DELETE repos/acme/app/issues/comments/2".to_owned()),
                "{:?}",
                calls(gh)
            );
            assert_eq!(
                fake.feed(),
                [format!(
                    "Fix main first: leaving P0 issue acme/app#7 (CI is failing on main) to agent \
                     {}, which took it first",
                    first.fmt_short()
                )]
            );
            assert!(audited(&profile).is_empty());
            assert_eq!(reruns(gh), 0);
            let kept = State::load(&profile).unwrap();
            assert!(kept.repos["acme/app"].issues.is_empty());
            let other = &kept.repos["acme/app"].others[&7];
            assert_eq!(other.by, first);
            assert!(
                other.acted_ms >= before,
                "left for an hour from now at least"
            );
        },
    );
}

/// Issue #2435: two bosses of one owner take P0 issue #7 at the same moment, while run 100's
/// attempt 1 still runs, and GitHub lists the issue's comments late: the second's two reads miss
/// the first's take comment, so each boss reads its own take holding the issue, which gets two
/// take comments. Once the run failed, the second reads the comments again right before it
/// re-runs the failed jobs: the first's take came first, so it deletes its own take comment and
/// leaves the issue, re-running nothing, and its feed says so. The first re-runs them once, posts
/// the verdict and starts the plan: one taker and one take comment. The second drafts nothing,
/// and holds the merges once the first posted Real.
#[test]
fn a_race_with_read_lag_ends_with_one_taker_and_one_take_comment() {
    with_fake_gh(
        "a_race_with_read_lag_ends_with_one_taker_and_one_take_comment",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let first = boss(home.path());
            let second = with_squad(agent(home.path(), "office"));
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            change_state(gh, |state| {
                let run = run_100(state);
                run["status"] = json!("in_progress");
                run["conclusion"] = Value::Null;
            });
            let (one, two) = (FakeBoss::default(), FakeBoss::default());
            fix_main::look(&first, &one).await.unwrap();
            change_state(gh, |state| {
                state["lag"] = json!({ "7": { "hide": [1], "reads": 2 } });
            });
            let looked = fix_main::look(&second, &two).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let took = comments(gh, 7);
            assert_eq!(took.len(), 2, "{took:?}");
            assert!(
                marked_by(&took[0], &first) && marked_by(&took[1], &second),
                "{took:?}"
            );
            assert!(
                two.said("Fix main first: took P0 issue acme/app#7"),
                "{:?}",
                two.feed()
            );

            attempt_ends(gh, "failure");
            let looked = fix_main::look(&second, &two).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 0, "the second re-runs nothing");
            assert!(
                calls(gh).contains(&"DELETE repos/acme/app/issues/comments/2".to_owned()),
                "{:?}",
                calls(gh)
            );
            assert!(
                two.said(&format!(
                    "Fix main first: leaving P0 issue acme/app#7 (CI is failing on main) to \
                     agent {}, which took it first",
                    id(&first).fmt_short()
                )),
                "{:?}",
                two.feed()
            );
            let kept = State::load(&second).unwrap();
            assert!(kept.repos["acme/app"].issues.is_empty());
            assert_eq!(kept.repos["acme/app"].others[&7].by, id(&first));

            for _ in 0..2 {
                for (profile, fake) in [(&first, &one), (&second, &two)] {
                    let looked = fix_main::look(profile, fake).await.unwrap();
                    assert!(
                        looked.problems.is_empty(),
                        "{}: {:?}",
                        profile.name,
                        looked.problems
                    );
                }
            }
            let said = comments(gh, 7);
            let takes: Vec<&String> = said
                .iter()
                .filter(|c| c.contains("proofkin-fix-main-taken-by"))
                .collect();
            assert_eq!(takes.len(), 1, "{said:?}");
            assert!(marked_by(takes[0], &first), "{}", takes[0]);
            assert_eq!(
                said.iter().filter(|c| c.starts_with(FAILED)).count(),
                1,
                "{said:?}"
            );
            assert_eq!(reruns(gh), 1);
            assert_eq!(one.started().len(), 1);
            assert!(two.drafts().is_empty(), "{:?}", two.drafts());
            assert_eq!(holding(&second, "acme/app", &[]), Some(7));
        },
    );
}

/// Issue #2347: another agent of the owner took P0 issue #7, and its take comment, posted as
/// alice, hasn't changed for 90 minutes: it hasn't acted on the issue for over an hour. The boss
/// takes it over: its own take comment says so and carries its marker, the feed and the audit
/// log say it took it, and it triages the issue.
#[test]
fn a_taker_idle_for_over_an_hour_is_taken_over() {
    with_fake_gh("a_taker_idle_for_over_an_hour_is_taken_over", async |gh| {
        let home = tempfile::tempdir().unwrap();
        let profile = boss(home.path());
        seed(
            gh,
            json!([ci_issue()]),
            json!({ "status": "in_progress", "conclusion": null }),
        );
        let idle = proofkin::SecretKey::generate().public();
        taken_by_another(gh, idle, 90);

        let fake = FakeBoss::default();
        let looked = fix_main::look(&profile, &fake).await.unwrap();
        assert!(looked.problems.is_empty(), "{:?}", looked.problems);
        let said = comments(gh, 7);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(
            said[1].starts_with(&format!(
                "Proofkin's boss took this issue over (Fix main first) from agent `{}`, which \
                 hadn't acted on it for ",
                idle.fmt_short()
            )),
            "{}",
            said[1]
        );
        assert!(marked_by(&said[1], &profile), "{}", said[1]);
        assert!(
            fake.said(&format!(
                "Fix main first: took P0 issue acme/app#7 (CI is failing on main) over from \
                 agent {}, which hadn't acted on it for ",
                idle.fmt_short()
            )),
            "{:?}",
            fake.feed()
        );
        assert_eq!(audited(&profile), [(FixMainEvent::Taken, 7)]);
        assert_eq!(reruns(gh), 1);
        let kept = State::load(&profile).unwrap();
        assert_eq!(kept.open_issues("acme/app").len(), 1);
        assert!(kept.repos["acme/app"].others.is_empty());
    });
}

/// Issue #2347: another agent of the owner took P0 issue #7 and last acted on it 50 minutes ago,
/// within the hour: the boss leaves the issue to it, keeping who took it and when it last acted,
/// and its feed says so once. Look after look, it posts, re-runs and drafts nothing.
#[test]
fn a_taker_idle_for_less_than_an_hour_is_not_taken_over() {
    with_fake_gh(
        "a_taker_idle_for_less_than_an_hour_is_not_taken_over",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let active = proofkin::SecretKey::generate().public();
            taken_by_another(gh, active, 50);

            let fake = FakeBoss::default();
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            assert_eq!(comments(gh, 7).len(), 1);
            assert_eq!(reruns(gh), 0);
            let kept = State::load(&profile).unwrap();
            assert!(kept.open_issues("acme/app").is_empty());
            let other = &kept.repos["acme/app"].others[&7];
            assert_eq!(other.by, active);
            let now = chrono::Utc::now().timestamp_millis().unsigned_abs();
            let idle = now - other.acted_ms;
            assert!((50 * 60_000..51 * 60_000).contains(&idle), "{idle}");
            assert_eq!(
                fake.feed(),
                [format!(
                    "Fix main first: leaving P0 issue acme/app#7 (CI is failing on main) to agent \
                     {}, which took it first",
                    active.fmt_short()
                )]
            );
            assert!(fake.drafts().is_empty() && audited(&profile).is_empty());
        },
    );
}

/// Issue #2347: the boss that took P0 issue #7 and started plan 41 for it refreshes its take
/// comment's marker once 20 minutes passed since it last acted, keeping one take comment. Once
/// another agent of the owner took the issue over (the boss's marker unchanged for two hours),
/// the boss's next refresh sees it: it leaves the issue to that agent, and its feed says so, and
/// that plan 41 goes on until the owner stops it. Issue #2435: the boss found the issue real,
/// so it still holds the merges of acme/app.
#[test]
fn a_taker_refreshes_its_marker_and_leaves_an_issue_taken_over_from_it() {
    with_fake_gh(
        "a_taker_refreshes_its_marker_and_leaves_an_issue_taken_over_from_it",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
            let acted_before = |minutes: u64| {
                let mut kept = State::load(&profile).unwrap();
                let taken = kept.repos.get_mut("acme/app").unwrap().issues.get_mut(&7);
                let taken = taken.unwrap();
                taken.acted_ms = taken.acted_ms.map(|ms| ms - minutes * 60_000);
                fs::write(State::path(&profile), serde_json::to_vec(&kept).unwrap()).unwrap();
            };

            acted_before(25);
            let took = comments(gh, 7)[0].clone();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(calls(gh).contains(&"PATCH repos/acme/app/issues/comments/1".to_owned()));
            let refreshed = comments(gh, 7)[0].clone();
            assert_ne!(refreshed, took);
            assert!(marked_by(&refreshed, &profile), "{refreshed}");
            let text = |body: &str| body.lines().next().unwrap().to_owned();
            assert_eq!(text(&refreshed), text(&took));
            assert_eq!(
                comments(gh, 7)
                    .iter()
                    .filter(|c| c.contains("proofkin-fix-main-taken-by"))
                    .count(),
                1
            );

            let over = proofkin::SecretKey::generate().public();
            let long_ago = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
            let now = chrono::Utc::now().to_rfc3339();
            change_state(gh, |state| {
                let comments = state["comments"].as_array_mut().unwrap();
                comments[0]["created_at"] = json!(long_ago);
                comments[0]["updated_at"] = json!(long_ago);
                comments.push(json!({
                    "id": 99, "issue": 7, "author": "alice", "created_at": now,
                    "updated_at": now,
                    "body": format!(
                        "Proofkin's boss took this issue over (Fix main first).\n\n\
                         <!-- proofkin-fix-main-taken-by: {over} 1 -->"
                    ),
                }));
            });
            acted_before(25);
            let before = comments(gh, 7).len();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(comments(gh, 7).len(), before);
            let kept = State::load(&profile).unwrap();
            assert!(kept.repos["acme/app"].issues.is_empty());
            assert_eq!(kept.repos["acme/app"].others[&7].by, over);
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
            assert!(
                fake.said(&format!(
                    "Fix main first: agent {} took P0 issue acme/app#7 (CI is failing on main) \
                     over, so this agent no longer acts on it; plan 41, which it started for the \
                     issue, goes on until you stop it",
                    over.fmt_short()
                )),
                "{:?}",
                fake.feed()
            );
        },
    );
}

/// Issue #2435: two bosses of one owner link acme/app. The first takes P0 issue #7 and re-runs
/// its failed jobs; the second leaves the issue to it, holding no merge while the triage runs.
/// The re-run fails again, and the first posts **Real**. At its next look, the second reads it
/// and holds the merges of acme/app too, all but the fix's: its Health card says main is
/// failing, and its feed says why, once. It re-runs, comments and drafts nothing, and reads the
/// issue no more. The first's marker, refreshed, says the issue is real too: with no **Real**
/// comment, a third boss that leaves the issue to it holds the merges from that. Once the issue
/// closes, the second holds nothing.
#[test]
fn with_two_bosses_the_one_that_left_the_issue_holds_merges_after_the_other_posts_real() {
    with_fake_gh(
        "with_two_bosses_the_one_that_left_the_issue_holds_merges_after_the_other_posts_real",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let first = boss(home.path());
            let second = with_squad(agent(home.path(), "office"));
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            let (one, two) = (FakeBoss::default(), FakeBoss::default());
            fix_main::look(&first, &one).await.unwrap();
            fix_main::look(&second, &two).await.unwrap();
            assert_eq!(reruns(gh), 1);
            assert_eq!(holding(&second, "acme/app", &[]), None, "no verdict yet");

            fix_main::look(&first, &one).await.unwrap();
            let posted = comments(gh, 7);
            assert!(posted.iter().any(|c| c.starts_with(FAILED)), "{posted:?}");
            assert_eq!(holding(&first, "acme/app", &[]), Some(7));
            let looked = fix_main::look(&second, &two).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(holding(&second, "acme/app", &[]), Some(7));
            assert_eq!(holding(&second, "acme/app", &["acme/app#7".into()]), None);
            assert_eq!(holding(&second, "acme/lib", &[]), None);
            assert_eq!(
                health_texts(&second, &[], 2),
                ["main is failing (#7): another agent took it, 2 pull requests held"]
            );
            let read = calls(gh).len();
            fix_main::look(&second, &two).await.unwrap();
            let since = &calls(gh)[read..];
            assert!(!since.iter().any(|c| c.contains("/comments")), "{since:?}");
            let by = id(&first).fmt_short();
            let issue = "P0 issue acme/app#7 (CI is failing on main)";
            assert_eq!(
                two.feed(),
                [
                    format!("Fix main first: leaving {issue} to agent {by}, which took it first"),
                    format!(
                        "Fix main first: {issue}, which agent {by} acts on, is a real break of \
                         main, so this agent merges no other pull request of acme/app until it \
                         closes"
                    ),
                ]
            );
            assert_eq!(comments(gh, 7), posted);
            assert_eq!(reruns(gh), 1);
            assert!(two.drafts().is_empty() && audited(&second).is_empty());

            // Its marker's refresh, 20 minutes on, says what the first found.
            let mut kept = State::load(&first).unwrap();
            let taken = kept.repos.get_mut("acme/app").unwrap().issues.get_mut(&7);
            let taken = taken.unwrap();
            taken.acted_ms = taken.acted_ms.map(|ms| ms - 25 * 60_000);
            fs::write(State::path(&first), serde_json::to_vec(&kept).unwrap()).unwrap();
            fix_main::look(&first, &one).await.unwrap();
            let took = comments(gh, 7)[0].clone();
            assert!(
                marked_by(&took, &first) && took.ends_with(" real -->"),
                "{took}"
            );
            change_state(gh, |state| {
                let comments = state["comments"].as_array_mut().unwrap();
                comments.retain(|c| !c["body"].as_str().unwrap().starts_with("**Real**"));
            });
            let third = with_squad(agent(home.path(), "laptop"));
            fix_main::look(&third, &FakeBoss::default()).await.unwrap();
            assert_eq!(holding(&third, "acme/app", &[]), Some(7));

            change_state(gh, |state| state["issues"][0]["state"] = json!("closed"));
            fix_main::look(&second, &two).await.unwrap();
            assert_eq!(holding(&second, "acme/app", &[]), None);
            assert!(health_texts(&second, &[], 2).is_empty());
        },
    );
}

/// Issue #2347: the boss re-runs the failed jobs of run 100, issue #7's, just after another
/// agent did, so GitHub refuses it (HTTP 403 "This workflow is already running"). That is no
/// verdict: the boss posts none and waits for that attempt, saying so in the feed, also at a
/// look while it still runs. Once the attempt ended with `conclusion`, the boss's next look
/// judges from it, re-running nothing more.
async fn refused_as_already_running(gh: &Path, profile: &Profile, conclusion: &str) -> FakeBoss {
    seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
    change_state(gh, |state| state["rerun_first"] = json!({ "100": true }));
    let fake = FakeBoss::default();
    for _ in 0..2 {
        let looked = fix_main::look(profile, &fake).await.unwrap();
        assert!(looked.problems.is_empty(), "{:?}", looked.problems);
        assert!(looked.soon, "it looks again soon for that attempt's result");
        assert_eq!(
            comments(gh, 7).len(),
            1,
            "no verdict: {:?}",
            comments(gh, 7)
        );
    }
    assert!(fake.said(WAITS), "{:?}", fake.feed());
    let kept = State::load(profile).unwrap();
    assert_eq!(kept.repos["acme/app"].issues[&7].verdict, None);

    attempt_ends(gh, conclusion);
    let looked = fix_main::look(profile, &fake).await.unwrap();
    assert!(looked.problems.is_empty(), "{:?}", looked.problems);
    assert_eq!(reruns(gh), 1, "the boss asked once, and GitHub refused it");
    fake
}

/// Issue #2347: GitHub refuses the boss's re-run as already running, and the attempt another
/// agent started passes: issue #7 is flaky, never real (see [`refused_as_already_running`]).
#[test]
fn a_rerun_refused_as_already_running_waits_for_that_attempt_and_its_pass_is_flaky() {
    with_fake_gh(
        "a_rerun_refused_as_already_running_waits_for_that_attempt_and_its_pass_is_flaky",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = refused_as_already_running(gh, &profile, "success").await;
            let said = comments(gh, 7);
            assert!(said[1].starts_with(PASSED), "{said:?}");
            assert!(!said.iter().any(|c| c.starts_with("**Real**")), "{said:?}");
            assert_eq!(labels(gh, 7), ["flaky"]);
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Flaky)
            );
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::High));
        },
    );
}

/// Issue #2347: GitHub refuses the boss's re-run as already running, and the attempt another
/// agent started fails: issue #7 is a real break, from that attempt's result (see
/// [`refused_as_already_running`]).
#[test]
fn a_rerun_refused_as_already_running_waits_for_that_attempt_and_its_failure_is_real() {
    with_fake_gh(
        "a_rerun_refused_as_already_running_waits_for_that_attempt_and_its_failure_is_real",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let fake = refused_as_already_running(gh, &profile, "failure").await;
            let said = comments(gh, 7);
            assert!(said[1].starts_with(FAILED), "{said:?}");
            assert_eq!(labels(gh, 7), ["P0"]);
            assert_eq!(State::load(&profile).unwrap().failing("acme/app"), Some(7));
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
        },
    );
}

/// Issue #2435: GitHub answers the boss's re-run of the failed jobs of run 100, issue #7's, with
/// HTTP 502, though it started attempt 2. That is no definitive refusal: the boss posts no
/// verdict, and the look reports the failure. Its next look finds attempt 2, asks for no other
/// re-run and waits for it, saying so in the feed; once it passed, the issue is flaky, not real.
#[test]
fn a_502_on_the_rerun_posts_no_verdict_and_the_next_look_finds_the_attempt() {
    with_fake_gh(
        "a_502_on_the_rerun_posts_no_verdict_and_the_next_look_finds_the_attempt",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(
                gh,
                json!([ci_issue()]),
                json!({ "status": "in_progress", "conclusion": null }),
            );
            change_state(gh, |state| {
                state["fail"] = json!({
                    "POST repos/acme/app/actions/runs/100/rerun-failed-jobs": {
                        "status": 502, "message": "Bad Gateway", "done": true,
                    },
                });
            });

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(looked.problems.len(), 1, "{:?}", looked.problems);
            assert!(
                looked.problems[0].contains("(HTTP 502)"),
                "{:?}",
                looked.problems
            );
            assert_eq!(reruns(gh), 1);
            assert_eq!(
                comments(gh, 7).len(),
                1,
                "no verdict: {:?}",
                comments(gh, 7)
            );
            assert!(!fake.said("is a real break of main"), "{:?}", fake.feed());
            let kept = State::load(&profile).unwrap();
            let taken = &kept.repos["acme/app"].issues[&7];
            assert_eq!((taken.verdict, taken.rerun), (None, None));

            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(looked.soon, "it looks again soon for that attempt's result");
            assert_eq!(reruns(gh), 1, "attempt 2 answers: no other re-run");
            assert!(fake.said(WAITS), "{:?}", fake.feed());
            assert_eq!(comments(gh, 7).len(), 1, "{:?}", comments(gh, 7));

            attempt_ends(gh, "success");
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 1);
            let said = comments(gh, 7);
            assert!(said[1].starts_with(PASSED), "{said:?}");
            assert!(!said.iter().any(|c| c.starts_with("**Real**")), "{said:?}");
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Flaky)
            );
        },
    );
}

/// GitHub answers the read of issue #9's comments right after the boss drafted its plan with
/// HTTP 502. That costs no 30-minute wait: the look reports the failure but keeps no problem,
/// says nothing of a plan it couldn't start, and the next look drafts again and starts it.
#[test]
fn a_failed_read_of_who_holds_the_issue_after_drafting_is_tried_again_on_the_next_look() {
    with_fake_gh(
        "a_failed_read_of_who_holds_the_issue_after_drafting_is_tried_again_on_the_next_look",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issue = json!({
                "number": 9, "title": "The boss is blocked", "author": "alice",
                "labels": ["P0"], "body": "It starts no plan since the upgrade.",
            });
            seed(gh, json!([issue]), json!({}));
            let fake = FakeBoss::default();
            let path = gh.to_path_buf();
            *fake.on_draft.lock().unwrap() = Some(Box::new(move || {
                change_state(&path, |state| {
                    state["fail"] = json!({
                        "GET repos/acme/app/issues/9/comments?per_page=100&page=1": {
                            "status": 502, "message": "Bad Gateway",
                        },
                    });
                });
            }));

            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(looked.problems.len(), 1, "{:?}", looked.problems);
            assert!(
                looked.problems[0].contains("(HTTP 502)"),
                "{:?}",
                looked.problems
            );
            assert_eq!(fake.drafts().len(), 1);
            assert!(fake.started().is_empty());
            assert!(!fake.said("couldn't start its plan"), "{:?}", fake.feed());
            let kept = State::load(&profile).unwrap();
            assert!(kept.repos["acme/app"].issues[&9].problem.is_none());

            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(fake.drafts().len(), 2);
            assert_eq!(fake.started().len(), 1);
        },
    );
}

/// Issue #2347: another agent, or a person, re-ran the failed jobs of run 100 before the boss
/// took issue #7, and that attempt, 2, still runs. Whoever started it, it answers the triage:
/// the boss re-runs nothing, waits for it and says so in the feed, then judges from its result:
/// passed, the issue is flaky; failed, it is real.
#[test]
fn a_newer_attempt_someone_else_started_answers_the_triage_without_a_rerun() {
    with_fake_gh(
        "a_newer_attempt_someone_else_started_answers_the_triage_without_a_rerun",
        async |gh| {
            for (conclusion, verdict, words) in [
                ("success", Verdict::Flaky, PASSED),
                ("failure", Verdict::Real, FAILED),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
                rerun_by_another(gh, "in_progress", None);
                let fake = FakeBoss::default();
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert!(looked.soon, "it looks again soon for that attempt's result");
                assert_eq!(comments(gh, 7).len(), 1, "{:?}", comments(gh, 7));
                assert!(fake.said(WAITS), "{:?}", fake.feed());

                attempt_ends(gh, conclusion);
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(reruns(gh), 0, "{conclusion}");
                let said = comments(gh, 7);
                assert!(said[1].starts_with(words), "{said:?}");
                let kept = State::load(&profile).unwrap();
                assert_eq!(kept.repos["acme/app"].issues[&7].verdict, Some(verdict));
            }
        },
    );
}

/// Issue #2347, as on #2333: the boss took issue #7 while run 100's attempt 1 still ran, so its
/// record has no re-run. Then attempt 1 failed, and another agent's re-run of its failed jobs
/// passed. The boss's next look asks for no re-run, as the run has no failed job, and finds the
/// issue flaky, not real.
#[test]
fn a_record_without_a_rerun_takes_a_passed_newer_attempt_as_flaky_not_real() {
    with_fake_gh(
        "a_record_without_a_rerun_takes_a_passed_newer_attempt_as_flaky_not_real",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            change_state(gh, |state| {
                let run = run_100(state);
                run["status"] = json!("in_progress");
                run["conclusion"] = Value::Null;
            });
            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let kept = State::load(&profile).unwrap();
            let taken = &kept.repos["acme/app"].issues[&7];
            assert_eq!((taken.verdict, taken.rerun), (None, None));

            rerun_by_another(gh, "completed", Some("success"));
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 0);
            let said = comments(gh, 7);
            assert!(said[1].starts_with(PASSED), "{said:?}");
            assert!(!said.iter().any(|c| c.starts_with("**Real**")), "{said:?}");
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Flaky)
            );
            assert_eq!(kept.failing("acme/app"), None);
        },
    );
}

/// Issue #2347: a person who can push opens P0 issue #9 about run 100, which failed on main on
/// its attempt 1 and which another agent or a person has re-run since: its attempt 2 runs. The
/// run failed on main, so the issue is triaged from that attempt, not taken as urgent work
/// naming no failed run: the boss re-runs nothing, waits for it, and finds the issue flaky once
/// it passed.
#[test]
fn a_persons_p0_issue_naming_a_run_re_run_since_is_triaged_from_that_attempt() {
    with_fake_gh(
        "a_persons_p0_issue_naming_a_run_re_run_since_is_triaged_from_that_attempt",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let issue = json!({
                "number": 9, "title": "Main is broken", "author": "alice", "labels": ["P0"],
                "body": "CI fails on main: https://github.com/acme/app/actions/runs/100",
            });
            seed(gh, json!([issue]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "in_progress", None);

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let took = comments(gh, 9);
            assert!(
                took[0].contains("a person opened it with P0 about run 100, which failed on main"),
                "{took:?}"
            );
            assert!(fake.said(WAITS), "{:?}", fake.feed());

            attempt_ends(gh, "success");
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 0);
            let said = comments(gh, 9);
            assert!(said[1].starts_with(PASSED), "{said:?}");
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&9].verdict,
                Some(Verdict::Flaky)
            );
        },
    );
}

/// The commit after [`BAD`] that main passed on once more, in issue #2617's tests.
const NEWER: &str = "3333333333333333333333333333333333333333";

/// What issue #7's comment says when run 110, on [`NEWER`], shows main recovered from run 100
/// at its attempt `attempt`.
fn recovered_comment(attempt: u32) -> String {
    format!(
        "**Recovered**: [run 100](https://github.com/acme/app/actions/runs/100) failed on commit \
         badbadbadbad (attempt {attempt}), but a newer run of the ci workflow on main, \
         [run 110](https://github.com/acme/app/actions/runs/110), passed on commit 333333333333, \
         which comes after it. Main has recovered, so the boss closes this issue as recovered: it \
         drafts no plan and holds no merge."
    )
}

/// Run `id` of ci on main, at its attempt 1, on `sha`, that ended with `conclusion`.
fn ci_run(id: u64, sha: &str, conclusion: &str) -> Value {
    json!({
        "id": id, "workflow_id": 5, "name": "ci", "head_branch": "main", "head_sha": sha,
        "status": "completed", "conclusion": conclusion, "run_attempt": 1,
    })
}

/// Run 110 of ci passed on [`NEWER`], which comes after [`BAD`].
fn main_passed_again(state: &mut Value) {
    state["runs"]
        .as_array_mut()
        .unwrap()
        .insert(0, ci_run(110, NEWER, "success"));
    state["compare"][format!("{BAD}...{NEWER}")] = json!(["Fix the parser"]);
}

/// Whether issue `number` is open or closed.
fn issue_state(gh: &Path, number: u64) -> String {
    let state = state(gh);
    let issue = state["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["number"] == number)
        .unwrap()
        .clone();
    issue["state"].as_str().unwrap_or("open").to_owned()
}

/// Issue #2617, as on #2610: when the boss takes issue #7, run 100 failed on BAD, and run 110 on
/// NEWER, a later commit, has passed since. Whether run 100 is at attempt 1 or another agent or
/// a person re-ran it and attempt 2 failed too, main has recovered: the boss re-runs nothing,
/// closes the issue as recovered, naming run 110, its link and its commit, drafts no plan and
/// holds no merge.
#[test]
fn an_issue_taken_after_main_passed_on_a_later_commit_is_closed_as_recovered() {
    with_fake_gh(
        "an_issue_taken_after_main_passed_on_a_later_commit_is_closed_as_recovered",
        async |gh| {
            for attempt in [1, 2] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
                change_state(gh, main_passed_again);
                if attempt == 2 {
                    rerun_by_another(gh, "completed", Some("failure"));
                }

                let fake = FakeBoss::default();
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(reruns(gh), 0, "attempt {attempt}");
                let said = comments(gh, 7);
                assert_eq!(said.len(), 2, "{said:?}");
                assert_eq!(said[1], recovered_comment(attempt));
                assert_eq!(issue_state(gh, 7), "closed");
                assert!(
                    calls(gh).contains(&"PATCH repos/acme/app/issues/7".to_owned()),
                    "{:?}",
                    calls(gh)
                );
                assert!(
                    fake.said(
                        "Fix main first: main of acme/app has recovered, so the boss closed \
                         acme/app#7"
                    ),
                    "{:?}",
                    fake.feed()
                );
                assert!(fake.drafts().is_empty());
                assert!(fake.started().is_empty());
                assert_eq!(holding(&profile, "acme/app", &[]), None);
                let kept = State::load(&profile).unwrap();
                let taken = &kept.repos["acme/app"].issues[&7];
                assert_eq!(taken.verdict, Some(Verdict::Recovered));
                assert!(!taken.open);
                assert_eq!(kept.failing("acme/app"), None);
                assert_eq!(
                    audited(&profile),
                    [(FixMainEvent::Taken, 7), (FixMainEvent::Recovered, 7)]
                );

                // The next look leaves it as it is.
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(comments(gh, 7).len(), 2);
                assert!(fake.drafts().is_empty());
            }
        },
    );
}

/// Issue #2617: run 100's attempt 2, which another agent or a person started, failed, so the
/// triage finds the break real. Run 110 on NEWER, a later commit, passes before the boss drafts
/// the plan: the read of main right before the draft finds it recovered, and the boss closes
/// the issue as recovered, drafting no plan and holding no merge.
#[test]
fn main_recovering_before_the_plan_is_drafted_closes_the_issue_with_no_plan() {
    with_fake_gh(
        "main_recovering_before_the_plan_is_drafted_closes_the_issue_with_no_plan",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            change_state(gh, |state| {
                state["compare"][format!("{BAD}...{NEWER}")] = json!(["Fix the parser"]);
                state["runs_later"] =
                    json!({ "after": 1, "runs": [ci_run(110, NEWER, "success")] });
            });

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 0);
            let said = comments(gh, 7);
            assert_eq!(said.len(), 3, "{said:?}");
            assert!(said[1].starts_with(FAILED), "{said:?}");
            assert_eq!(said[2], recovered_comment(2));
            assert_eq!(issue_state(gh, 7), "closed");
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
            assert!(fake.started().is_empty());
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            let kept = State::load(&profile).unwrap();
            let taken = &kept.repos["acme/app"].issues[&7];
            assert_eq!(taken.verdict, Some(Verdict::Recovered));
            assert!(taken.plan.is_none());
            assert_eq!(
                audited(&profile),
                [
                    (FixMainEvent::Taken, 7),
                    (FixMainEvent::Real, 7),
                    (FixMainEvent::Recovered, 7),
                ]
            );
        },
    );
}

/// Issue #2617: after run 100 failed on BAD, run 105 passed on a later commit, and run 110 failed
/// on NEWER, later still; run 120 still runs. Main is still failing, so the break is real: the
/// newest run on a later commit failed, and one in progress says nothing. The urgent plan names
/// run 105's commit as the last pass, the newest passing run, and NEWER as the failing commit,
/// and the boss holds merges.
#[test]
fn a_newer_run_that_failed_or_still_runs_keeps_main_failing_and_the_last_pass_newest() {
    const BETWEEN: &str = "4444444444444444444444444444444444444444";
    with_fake_gh(
        "a_newer_run_that_failed_or_still_runs_keeps_main_failing_and_the_last_pass_newest",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            seed(gh, json!([ci_issue()]), json!({ "conclusion": "failure" }));
            rerun_by_another(gh, "completed", Some("failure"));
            change_state(gh, |state| {
                let mut running = ci_run(120, NEWER, "success");
                running["status"] = json!("in_progress");
                running["conclusion"] = Value::Null;
                let runs = state["runs"].as_array_mut().unwrap();
                runs.insert(0, ci_run(105, BETWEEN, "success"));
                runs.insert(0, ci_run(110, NEWER, "failure"));
                runs.insert(0, running);
                state["compare"][format!("{BAD}...{NEWER}")] = json!(["Break the parser"]);
                state["compare"][format!("{BAD}...{BETWEEN}")] = json!(["Speed up the parser"]);
                state["compare"][format!("{BETWEEN}...{NEWER}")] =
                    json!(["Merge pull request #43 from acme/break\n\nBreak the parser"]);
            });

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let said = comments(gh, 7);
            assert!(said[1].starts_with(FAILED), "{said:?}");
            assert!(
                !said.iter().any(|c| c.starts_with("**Recovered**")),
                "{said:?}"
            );
            assert_eq!(issue_state(gh, 7), "open");
            let drafts = fake.drafts();
            assert_eq!(drafts.len(), 1);
            let (goal, _) = &drafts[0];
            for words in [
                format!("The failing commit: {NEWER}."),
                format!("The last commit main passed on: {BETWEEN}."),
                "The pull requests merged between: #43.".to_owned(),
            ] {
                assert!(goal.contains(&words), "{words:?} in {goal}");
            }
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Real)
            );
        },
    );
}

/// What failed in run 100 besides its `test` job, which GitHub cancelled past its time limit.
#[derive(Clone, Copy, PartialEq)]
enum Besides {
    /// Nothing: report-failure says no other job failed.
    Nothing,
    /// Tests of its other jobs, which the issue lists.
    Tests,
    /// The `image` job, which lists no test.
    Image,
}

/// Issue #7 as report-failure opens it about run 100 when GitHub cancelled its `test` job in
/// attempt `attempt` after it ran past its time limit and kept no log (#3120), with what failed
/// `besides`. Run 100's latest attempt is `attempt`: it ended cancelled, or failed with what
/// else failed; its earlier attempts, a person cancelled.
fn time_limit_issue(gh: &Path, besides: Besides, attempt: u32, rerun: Value) {
    let (opening, image, tail) = match besides {
        // As ci.yml's report-failure words it: "did not finish" when no job it needs failed.
        Besides::Nothing => ("CI did not finish", "success", "\nNo other job failed.\n"),
        Besides::Tests => (
            "CI failed",
            "success",
            "\n\nFailing tests:\n\n- `agents::a_peer_reconnects`\n",
        ),
        Besides::Image => ("CI failed", "failure", ""),
    };
    let issue = json!({
        "number": 7, "title": "CI is failing on main", "author": "github-actions[bot]",
        "labels": ["P0"],
        "body": format!(
            "{opening}: [ci run](https://github.com/acme/app/actions/runs/100) on commit \
             [badbadb](https://github.com/acme/app/commit/{BAD}). Its jobs: `test` cancelled, \
             `image` {image}.\n\nJob `test` was cancelled after running past its time \
             limit in attempt {attempt}.\nGitHub kept its log: no\n{tail}"
        ),
    });
    seed(gh, json!([issue]), rerun);
    change_state(gh, |state| {
        let run = run_100(state);
        run["conclusion"] = json!(if besides == Besides::Nothing {
            "cancelled"
        } else {
            "failure"
        });
        run["attempts"] = (1..attempt)
            .map(|earlier| {
                json!({ "run_attempt": earlier, "status": "completed", "conclusion": "cancelled" })
            })
            .collect();
        run["run_attempt"] = json!(attempt);
    });
}

/// Issue #3120: GitHub cancelled run 100's `test` job on main after it ran past its time limit,
/// keeping no log, and no test failed. The boss takes the issue and re-runs the job once,
/// though the run ended cancelled, not failed. The re-run passes: the issue was GitHub's
/// failure, not a flaky test, so the boss closes it with no `flaky` label and drafts no plan.
#[test]
fn a_job_cancelled_past_its_time_limit_is_rerun_once_and_its_pass_closes_the_issue() {
    with_fake_gh(
        "a_job_cancelled_past_its_time_limit_is_rerun_once_and_its_pass_closes_the_issue",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            time_limit_issue(gh, Besides::Nothing, 1, json!({ "conclusion": "success" }));

            let fake = FakeBoss::default();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(looked.soon, "it looks again soon for the re-run's result");
            assert_eq!(reruns(gh), 1);
            let took = comments(gh, 7);
            assert_eq!(took.len(), 1, "{took:?}");
            assert!(
                took[0].starts_with(
                    "Proofkin's boss took this issue (Fix main first): it re-runs the failed \
                     jobs of run 100 once, unless a newer run of that workflow already passed or \
                     someone else re-ran them: GitHub cancelled `test` (GitHub kept no log) \
                     after running past its time limit, and no test failed. Passed, it closes \
                     this issue as GitHub's failure, with no `flaky` label and no plan."
                ),
                "{}",
                took[0]
            );
            assert!(fake.said(
                "Fix main first: re-running the failed jobs of run 100 of acme/app once, to tell \
                 GitHub's failure from a real break"
            ));

            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let said = comments(gh, 7);
            assert_eq!(said.len(), 2, "{said:?}");
            assert_eq!(
                said[1],
                "**GitHub's failure**: the re-run of the failed jobs of \
                 [run 100](https://github.com/acme/app/actions/runs/100) passed (attempt 2), with \
                 no change. GitHub cancelled `test` (GitHub kept no log) after running past its \
                 time limit, and no test failed, so main isn't broken. The boss closes this \
                 issue: it drafts no plan and labels nothing `flaky`."
            );
            assert_eq!(issue_state(gh, 7), "closed");
            assert!(!labels(gh, 7).contains(&"flaky".to_owned()));
            assert!(fake.said("Fix main first: acme/app#7 was GitHub's failure"));
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
            assert!(fake.started().is_empty());
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            let kept = State::load(&profile).unwrap();
            let taken = &kept.repos["acme/app"].issues[&7];
            assert_eq!(taken.verdict, Some(Verdict::GithubFailure));
            assert!(!taken.open);
            assert_eq!(
                audited(&profile),
                [(FixMainEvent::Taken, 7), (FixMainEvent::GithubFailure, 7)]
            );

            // The next look re-runs, says and drafts nothing more.
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert!(!looked.soon);
            assert_eq!(reruns(gh), 1);
            assert_eq!(comments(gh, 7).len(), 2);
            assert!(fake.drafts().is_empty());
        },
    );
}

/// Issue #3120: as in
/// [`a_job_cancelled_past_its_time_limit_is_rerun_once_and_its_pass_closes_the_issue`], but the
/// re-run fails again: a real break, so the boss drafts an urgent plan, as for a failure, and
/// holds merges while the issue is open.
#[test]
fn a_job_cancelled_past_its_time_limit_whose_rerun_fails_again_gets_an_urgent_plan() {
    with_fake_gh(
        "a_job_cancelled_past_its_time_limit_whose_rerun_fails_again_gets_an_urgent_plan",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            time_limit_issue(gh, Besides::Nothing, 1, json!({ "conclusion": "failure" }));

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 1);
            let said = comments(gh, 7);
            assert!(said[1].starts_with(FAILED), "{said:?}");
            assert_eq!(issue_state(gh, 7), "open");
            assert_eq!(labels(gh, 7), ["P0"]);
            let drafts = fake.drafts();
            assert_eq!(drafts.len(), 1, "{drafts:?}");
            assert_eq!(drafts[0].1, "acme/app#7");
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Real)
            );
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

/// Issue #3120: an issue that names failing tests besides a job GitHub cancelled past its time
/// limit is a test failure, as a CI-fix round re-runs GitHub's failures only when no other
/// check failed (#1267): its re-run passing makes it flaky, labeled so, with a plan at priority
/// high to make the tests deterministic, as before.
#[test]
fn an_issue_with_failing_tests_besides_a_job_cancelled_past_its_time_limit_is_flaky() {
    with_fake_gh(
        "an_issue_with_failing_tests_besides_a_job_cancelled_past_its_time_limit_is_flaky",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            time_limit_issue(gh, Besides::Tests, 1, json!({ "conclusion": "success" }));

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 1);
            let said = comments(gh, 7);
            assert!(said[1].starts_with(PASSED), "{said:?}");
            assert_eq!(labels(gh, 7), ["flaky"]);
            let drafts = fake.drafts();
            assert_eq!(drafts.len(), 1, "{drafts:?}");
            assert!(
                drafts[0]
                    .0
                    .contains("Make the failing tests of issue acme/app#7 deterministic."),
                "{}",
                drafts[0].0
            );
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::High));
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Flaky)
            );
        },
    );
}

/// Issue #3120: an issue that names a job GitHub cancelled past its time limit, and no failing
/// test, but doesn't say no other job failed, as when the image build failed too, is no
/// GitHub's failure: its re-run passing makes it flaky, labeled so, with a plan, as before.
#[test]
fn an_issue_whose_other_job_failed_besides_a_job_cancelled_past_its_time_limit_is_flaky() {
    with_fake_gh(
        "an_issue_whose_other_job_failed_besides_a_job_cancelled_past_its_time_limit_is_flaky",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            time_limit_issue(gh, Besides::Image, 1, json!({ "conclusion": "success" }));

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            let took = comments(gh, 7);
            assert!(
                took[0].contains("to tell a flaky test from a real break"),
                "{}",
                took[0]
            );
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            assert_eq!(reruns(gh), 1);
            let said = comments(gh, 7);
            assert!(said[1].starts_with(PASSED), "{said:?}");
            assert_eq!(labels(gh, 7), ["flaky"]);
            assert_eq!(fake.drafts().len(), 1, "{:?}", fake.drafts());
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::Flaky)
            );
        },
    );
}

/// The line report-failure writes for a step that timed out (#4336), with its test count.
const STEP_LINE: &str = "Tests (part 1 of 5) timed out after 50 minutes, at test 1,694 of 2,069";

/// The jobs of run 100's attempt 1 whose `Tests (part 1 of 5)` step timed out: its job failed,
/// and so did the job that sums up the parts; `image` ended as `image`.
fn timed_out_jobs(image: &str) -> Value {
    json!([
        {
            "id": 1, "name": "windows / test-windows (part 1)", "conclusion": "failure",
            "steps": [
                { "name": "Set up job", "conclusion": "success" },
                { "name": "Tests (part 1 of 5)", "conclusion": "failure" },
                { "name": "Show test failures", "conclusion": "success" },
            ],
        },
        { "id": 2, "name": "windows / test-windows (part 2)", "conclusion": "success" },
        {
            "id": 3, "name": "windows / test-windows", "conclusion": "failure",
            "steps": [{ "name": "The jobs it needs", "conclusion": "failure" }],
        },
        {
            "id": 4, "name": "image", "conclusion": image,
            "steps": [{ "name": "Build the image", "conclusion": image }],
        },
    ])
}

/// Issue #7 as report-failure opens it about run 100 when a step of it timed out (#4336): its
/// job failed, so the text doesn't say that no other job failed. `said` follows the jobs'
/// results in the text, `jobs` are those of the failed attempt, and `rerun` is how the re-run
/// ends. GitHub's annotation on job 1 says its step `said` starts with timed out.
fn step_timeout_issue(gh: &Path, said: &str, jobs: Value, rerun: &str) {
    let mut issue = ci_issue();
    issue["body"] = json!(format!(
        "CI failed: [ci run](https://github.com/acme/app/actions/runs/100) on commit \
         [badbadb](https://github.com/acme/app/commit/{BAD}). Its jobs: `test-windows` \
         failure.\n\n{said}\n"
    ));
    seed(gh, json!([issue]), json!({ "conclusion": rerun }));
    let step = said.split(" timed out after ").next().unwrap();
    change_state(gh, |state| {
        state["annotations"] = json!({ "1": [
            { "message": format!("The action '{step}' has timed out after 50 minutes.") },
        ] });
        state["attempt_jobs"] = json!({ "100": { "1": jobs } });
    });
}

/// Looks twice as a new boss: it takes issue #7 and re-runs run 100's failed jobs once, then
/// finds how that ended. The issue's comments: the take's, then the verdict's.
async fn look_twice(gh: &Path, profile: &Profile, fake: &FakeBoss) -> Vec<String> {
    for _ in 0..2 {
        let looked = fix_main::look(profile, fake).await.unwrap();
        assert!(looked.problems.is_empty(), "{:?}", looked.problems);
    }
    assert_eq!(reruns(gh), 1);
    comments(gh, 7)
}

fn verdict(profile: &Profile) -> Option<Verdict> {
    State::load(profile).unwrap().repos["acme/app"].issues[&7].verdict
}

/// Issue #7 is flaky, as any failure whose re-run passed: labeled so, with a plan at priority
/// high.
fn assert_flaky(gh: &Path, profile: &Profile, fake: &FakeBoss, said: &[String]) {
    assert!(said[1].starts_with(PASSED), "{said:?}");
    assert_eq!(labels(gh, 7), ["flaky"]);
    assert_eq!(fake.drafts().len(), 1, "{:?}", fake.drafts());
    let plan = Plan::parse(&fake.started()[0]).unwrap();
    assert_eq!(plan.priority, Some(Priority::High));
    assert_eq!(verdict(profile), Some(Verdict::Flaky));
}

/// Issue #4336: a step of run 100 timed out, so its job, and the one that sums up its parts,
/// failed. The boss re-runs them once; they pass, so it closes the issue as GitHub's or a slow
/// runner's failure, with no `flaky` label and no plan.
#[test]
fn a_step_that_timed_out_is_rerun_once_and_its_pass_closes_the_issue() {
    with_fake_gh(
        "a_step_that_timed_out_is_rerun_once_and_its_pass_closes_the_issue",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            step_timeout_issue(gh, STEP_LINE, timed_out_jobs("success"), "success");

            let fake = FakeBoss::default();
            let said = look_twice(gh, &profile, &fake).await;
            assert_eq!(said.len(), 2, "{said:?}");
            assert!(
                said[0].contains(
                    "someone else re-ran them: step `Tests (part 1 of 5)` timed out after 50 \
                     minutes, at test 1,694 of 2,069, and no test failed. Passed, it closes this \
                     issue as GitHub's or a slow runner's failure, with no `flaky` label and no \
                     plan."
                ),
                "{}",
                said[0]
            );
            assert!(fake.said(
                "Fix main first: re-running the failed jobs of run 100 of acme/app once, to tell \
                 GitHub's or a slow runner's failure from a real break"
            ));
            assert_eq!(
                said[1],
                "**GitHub's failure**: the re-run of the failed jobs of \
                 [run 100](https://github.com/acme/app/actions/runs/100) passed (attempt 2), with \
                 no change. The step `Tests (part 1 of 5)` timed out after 50 minutes, at test \
                 1,694 of 2,069, and no test failed, so main isn't broken: it was GitHub's or a \
                 slow runner's failure. The boss closes this issue: it drafts no plan and labels \
                 nothing `flaky`."
            );
            assert_eq!(issue_state(gh, 7), "closed");
            assert_eq!(labels(gh, 7), ["P0"]);
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
            assert!(fake.started().is_empty());
            assert_eq!(holding(&profile, "acme/app", &[]), None);
            assert_eq!(verdict(&profile), Some(Verdict::GithubFailure));
            assert_eq!(
                audited(&profile),
                [(FixMainEvent::Taken, 7), (FixMainEvent::GithubFailure, 7)]
            );
        },
    );
}

/// Issue #4336: the workflow's close job sees the re-run pass first and closes the issue: the
/// boss then labels nothing `flaky`, says nothing more and drafts no plan.
#[test]
fn a_timed_out_step_whose_issue_the_close_job_closes_first_gets_no_label_and_no_plan() {
    with_fake_gh(
        "a_timed_out_step_whose_issue_the_close_job_closes_first_gets_no_label_and_no_plan",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            step_timeout_issue(gh, STEP_LINE, timed_out_jobs("success"), "success");

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(reruns(gh), 1);
            change_state(gh, |state| state["issues"][0]["state"] = json!("closed"));
            for _ in 0..2 {
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            }
            assert_eq!(reruns(gh), 1);
            assert_eq!(comments(gh, 7).len(), 1, "{:?}", comments(gh, 7));
            assert_eq!(labels(gh, 7), ["P0"]);
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
            assert_eq!(holding(&profile, "acme/app", &[]), None);
        },
    );
}

/// Issue #4336: a step that runs no tests has no test count, and is treated as one with it.
#[test]
fn a_timed_out_step_that_runs_no_tests_needs_no_count() {
    with_fake_gh(
        "a_timed_out_step_that_runs_no_tests_needs_no_count",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let jobs = json!([{
                "id": 1, "name": "test-build", "conclusion": "failure",
                "steps": [{ "name": "Build the Linux tests once", "conclusion": "failure" }],
            }]);
            let line = "Build the Linux tests once timed out after 50 minutes";
            step_timeout_issue(gh, line, jobs, "success");

            let fake = FakeBoss::default();
            let said = look_twice(gh, &profile, &fake).await;
            assert!(
                said[1].contains(
                    "The step `Build the Linux tests once` timed out after 50 minutes, and no \
                     test failed"
                ),
                "{}",
                said[1]
            );
            assert_eq!(issue_state(gh, 7), "closed");
            assert_eq!(labels(gh, 7), ["P0"]);
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
            assert_eq!(verdict(&profile), Some(Verdict::GithubFailure));
        },
    );
}

/// Issue #4336: a part of the tests that timed out before any test started, as its line says, has
/// no count but hides no failed test: when GitHub's jobs and annotations show no other failure, a
/// pass gets no `flaky` label and no plan, also when the workflow's close job closes the issue
/// before the boss does.
#[test]
fn a_test_part_that_timed_out_before_any_test_started_gets_no_label_and_no_plan() {
    with_fake_gh(
        "a_test_part_that_timed_out_before_any_test_started_gets_no_label_and_no_plan",
        async |gh| {
            let line = "Tests (part 1 of 5) timed out after 50 minutes, before any test started";
            for closed_first in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                step_timeout_issue(gh, line, timed_out_jobs("success"), "success");

                let fake = FakeBoss::default();
                fix_main::look(&profile, &fake).await.unwrap();
                if closed_first {
                    change_state(gh, |state| state["issues"][0]["state"] = json!("closed"));
                }
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(reruns(gh), 1);
                let said = comments(gh, 7);
                if closed_first {
                    assert_eq!(said.len(), 1, "{said:?}");
                } else {
                    assert!(
                        said[1].contains(
                            "The step `Tests (part 1 of 5)` timed out after 50 minutes, before \
                             any test started, and no test failed"
                        ),
                        "{}",
                        said[1]
                    );
                    assert_eq!(verdict(&profile), Some(Verdict::GithubFailure));
                }
                assert_eq!(issue_state(gh, 7), "closed");
                assert_eq!(labels(gh, 7), ["P0"]);
                assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
                assert_eq!(holding(&profile, "acme/app", &[]), None);
            }
        },
    );
}

/// Issue #4336: the re-run times out again: a real break, whose urgent plan names the step and
/// how far its tests got, as the issue names no failing test. It holds merges.
#[test]
fn a_step_that_times_out_twice_is_a_real_break_whose_plan_names_it() {
    with_fake_gh(
        "a_step_that_times_out_twice_is_a_real_break_whose_plan_names_it",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            step_timeout_issue(gh, STEP_LINE, timed_out_jobs("success"), "failure");

            let fake = FakeBoss::default();
            let said = look_twice(gh, &profile, &fake).await;
            assert!(said[1].starts_with(FAILED), "{said:?}");
            assert_eq!(issue_state(gh, 7), "open");
            assert_eq!(labels(gh, 7), ["P0"]);
            assert_eq!(verdict(&profile), Some(Verdict::Real));
            let named = "says step `Tests (part 1 of 5)` timed out after 50 minutes, at test \
                         1,694 of 2,069";
            let drafts = fake.drafts();
            assert_eq!(drafts.len(), 1, "{drafts:?}");
            assert!(drafts[0].0.contains(named), "{}", drafts[0].0);
            let plan = Plan::parse(&fake.started()[0]).unwrap();
            assert_eq!(plan.priority, Some(Priority::Urgent));
            assert!(
                plan.steps[0].prompt.contains(named),
                "{}",
                plan.steps[0].prompt
            );
            assert_eq!(holding(&profile, "acme/app", &[]), Some(7));
        },
    );
}

/// Issue #4336: an issue that lists failing tests besides the step that timed out is a test
/// failure, though its jobs show no other: flaky when its re-run passes.
#[test]
fn an_issue_with_failing_tests_besides_a_timed_out_step_is_flaky() {
    with_fake_gh(
        "an_issue_with_failing_tests_besides_a_timed_out_step_is_flaky",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            let said = format!("{STEP_LINE}\n\nFailing tests:\n\n- `agents::a_peer_reconnects`");
            step_timeout_issue(gh, &said, timed_out_jobs("success"), "success");

            let fake = FakeBoss::default();
            let said = look_twice(gh, &profile, &fake).await;
            assert_flaky(gh, &profile, &fake, &said);
        },
    );
}

/// Issue #4336: GitHub's list of the attempt's jobs shows that the image build really failed
/// besides the step that timed out, though the issue names no failing test: flaky when its
/// re-run passes. So it is when that job failed only after the boss took the issue.
#[test]
fn a_job_that_really_failed_besides_a_timed_out_step_is_flaky() {
    with_fake_gh(
        "a_job_that_really_failed_besides_a_timed_out_step_is_flaky",
        async |gh| {
            for late in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let at_first = if late { "success" } else { "failure" };
                step_timeout_issue(gh, STEP_LINE, timed_out_jobs(at_first), "success");

                let fake = FakeBoss::default();
                fix_main::look(&profile, &fake).await.unwrap();
                let took = comments(gh, 7);
                assert_eq!(
                    took[0].contains("to tell a flaky test from a real break"),
                    !late,
                    "{}",
                    took[0]
                );
                change_state(gh, |state| {
                    state["attempt_jobs"]["100"]["1"] = timed_out_jobs("failure");
                });
                let looked = fix_main::look(&profile, &fake).await.unwrap();
                assert!(looked.problems.is_empty(), "{:?}", looked.problems);
                assert_eq!(reruns(gh), 1);
                assert_flaky(gh, &profile, &fake, &comments(gh, 7));
            }
        },
    );
}

/// Issue #4336: a job that failed by itself at a step with the name of the one that timed out in
/// another job, which only GitHub's annotations tell apart, or a job that sums up the parts but
/// failed at its own download, is a failure of its own: flaky when the re-run passes.
#[test]
fn a_failure_that_only_looks_like_the_timed_out_step_is_flaky() {
    with_fake_gh(
        "a_failure_that_only_looks_like_the_timed_out_step_is_flaky",
        async |gh| {
            let step = "Install Linux build dependencies";
            let failed = |id: u64, name: &str, step: &str| {
                json!({
                    "id": id, "name": name, "conclusion": "failure",
                    "steps": [{ "name": step, "conclusion": "failure" }],
                })
            };
            let shared = json!([failed(1, "test-build", step), failed(2, "fmt-clippy", step)]);
            let mut download = timed_out_jobs("success");
            download[2] = failed(3, "windows / test-windows", "Download every part's results");
            for (line, jobs) in [
                (format!("{step} timed out after 6 minutes"), shared),
                (STEP_LINE.to_owned(), download),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                step_timeout_issue(gh, &line, jobs, "success");
                change_state(gh, |state| {
                    state["annotations"]["2"] =
                        json!([{ "message": "Process completed with exit code 100." }]);
                });

                let fake = FakeBoss::default();
                let said = look_twice(gh, &profile, &fake).await;
                assert_flaky(gh, &profile, &fake, &said);
            }
        },
    );
}

/// Issue #4336: `clippy` runs though `fmt` timed out before it in the same job, so its own failure
/// isn't the timeout's: flaky when the re-run passes. When it timed out too, nothing else failed.
#[test]
fn a_step_that_failed_after_a_timed_out_one_in_its_job_is_flaky() {
    with_fake_gh(
        "a_step_that_failed_after_a_timed_out_one_in_its_job_is_flaky",
        async |gh| {
            let jobs = json!([{
                "id": 1, "name": "fmt-clippy", "conclusion": "failure",
                "steps": [
                    { "name": "fmt", "conclusion": "failure" },
                    { "name": "clippy", "conclusion": "failure" },
                ],
            }]);
            let fmt = "fmt timed out after 2 minutes";
            let both = format!("{fmt}\n\nclippy timed out after 50 minutes");
            for (said, clippy, flaky) in [
                (fmt, "Process completed with exit code 101.", true),
                (
                    &both,
                    "The action 'clippy' has timed out after 50 minutes.",
                    false,
                ),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                step_timeout_issue(gh, said, jobs.clone(), "success");
                change_state(gh, |state| {
                    let annotations = state["annotations"]["1"].as_array_mut().unwrap();
                    annotations.push(json!({ "message": clippy }));
                });

                let fake = FakeBoss::default();
                let comments = look_twice(gh, &profile, &fake).await;
                if flaky {
                    assert_flaky(gh, &profile, &fake, &comments);
                } else {
                    assert_eq!(labels(gh, 7), ["P0"]);
                    assert_eq!(verdict(&profile), Some(Verdict::GithubFailure));
                }
            }
        },
    );
}

/// Issue #4336: a step that runs tests and whose line has no count, as the whole-page tests',
/// whose output report-failure doesn't read, or a part's whose log was lost, may hide a test that
/// failed before the time limit: flaky when its re-run passes.
#[test]
fn a_timed_out_test_step_whose_output_was_not_read_is_flaky() {
    with_fake_gh(
        "a_timed_out_test_step_whose_output_was_not_read_is_flaky",
        async |gh| {
            let whole_page = "Whole-page tests at 00:30 and 12:00 UTC";
            let whole_page_jobs = json!([{
                "id": 1, "name": "whole-page", "conclusion": "failure",
                "steps": [{ "name": whole_page, "conclusion": "failure" }],
            }]);
            for (step, jobs) in [
                (whole_page, whole_page_jobs),
                ("Tests (part 1 of 5)", timed_out_jobs("success")),
            ] {
                let home = tempfile::tempdir().unwrap();
                let profile = boss(home.path());
                let line = format!("{step} timed out after 50 minutes");
                step_timeout_issue(gh, &line, jobs, "success");

                let fake = FakeBoss::default();
                let said = look_twice(gh, &profile, &fake).await;
                assert!(
                    said[0].contains("to tell a flaky test from a real break"),
                    "{}",
                    said[0]
                );
                assert_flaky(gh, &profile, &fake, &said);
            }
        },
    );
}

/// Issue #4336: the line counts only in the issue's own text, as #3120's does: in someone's
/// comment on the issue, it changes nothing.
#[test]
fn a_timed_out_step_named_only_in_a_comment_changes_nothing() {
    with_fake_gh(
        "a_timed_out_step_named_only_in_a_comment_changes_nothing",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            step_timeout_issue(gh, "", timed_out_jobs("success"), "success");
            change_state(gh, |state| {
                state["comments"] = json!([{
                    "id": 1, "issue": 7, "author": "mallory", "body": STEP_LINE,
                    "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
                }]);
            });

            let fake = FakeBoss::default();
            let said = look_twice(gh, &profile, &fake).await;
            assert_flaky(gh, &profile, &fake, &said[1..]);
        },
    );
}

/// Issue #3120: a person cancelled attempt 1 of run 100, and GitHub cancelled attempt 2's
/// `test` job past its time limit, as the issue says. Only attempt 2 counts as failed: the boss
/// re-runs it once, rather than take attempt 2 for the re-run of a failed attempt 1, and the
/// pass closes the issue as GitHub's failure.
#[test]
fn only_the_attempt_the_issue_names_counts_as_cancelled_past_its_time_limit() {
    with_fake_gh(
        "only_the_attempt_the_issue_names_counts_as_cancelled_past_its_time_limit",
        async |gh| {
            let home = tempfile::tempdir().unwrap();
            let profile = boss(home.path());
            time_limit_issue(gh, Besides::Nothing, 2, json!({ "conclusion": "success" }));

            let fake = FakeBoss::default();
            fix_main::look(&profile, &fake).await.unwrap();
            assert_eq!(reruns(gh), 1);
            let looked = fix_main::look(&profile, &fake).await.unwrap();
            assert!(looked.problems.is_empty(), "{:?}", looked.problems);
            let said = comments(gh, 7);
            assert_eq!(said.len(), 2, "{said:?}");
            assert!(
                said[1].starts_with(
                    "**GitHub's failure**: the re-run of the failed jobs of \
                     [run 100](https://github.com/acme/app/actions/runs/100) passed (attempt 3)"
                ),
                "{}",
                said[1]
            );
            assert_eq!(issue_state(gh, 7), "closed");
            assert!(fake.drafts().is_empty(), "{:?}", fake.drafts());
            let kept = State::load(&profile).unwrap();
            assert_eq!(
                kept.repos["acme/app"].issues[&7].verdict,
                Some(Verdict::GithubFailure)
            );
        },
    );
}
