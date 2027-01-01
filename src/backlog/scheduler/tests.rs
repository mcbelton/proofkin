use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::plan::{Plan, StepState, preflight};
use crate::runs::RunRecord;
use crate::tracker::{Api, Reply};

const KEY: &str = "github.com/example/app";
const SAVED: &str = "track: #3\r\nwork @worker Keep this text exactly.  \r\n";
const DRAFT: &str = "claim: C-1 fixed\nreview approve @me claims=C-1 Check the fix";
const WORK: &str = "work @worker Do it";
const COMBINED: &str =
    "track: example/app#1\nwork @worker issue=#2 Fix it\nalso @worker issue=#3 Test it";

fn config() -> TrackerConfig {
    serde_json::from_value(json!({"host":"github.com","repo":"example/app"})).unwrap()
}

struct Github {
    blocked: Mutex<Option<u64>>,
    /// The issue with an open pull request, so it isn't Ready.
    pulled: Mutex<Option<u64>>,
    /// What differs from an issue the owner opened and nobody touched since.
    changes: Mutex<BTreeMap<u64, Value>>,
}

fn by(login: &str) -> Value {
    json!({"login":login, "__typename":"User"})
}

fn comments(author: Value) -> Value {
    json!({"nodes":[{"id":"C1", "body":"Run this too", "lastEditedAt":null,
        "author":author, "editor":null}], "pageInfo":{"hasNextPage":false}})
}

#[async_trait::async_trait]
impl Api for Github {
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
        assert_eq!(variables["owner"], "example");
        assert_eq!(variables["name"], "app");
        assert!(query.starts_with("query "));
        let repo = if query.starts_with("query Repo(") {
            json!({"id":"R","url":"https://github.com/example/app"})
        } else if query.starts_with("query IssueSource(") {
            let mut issue = json!({"title":"Issue", "body":"Fix it", "lastEditedAt":null,
                "author":by("owner"), "editor":null, "timelineItems":{"nodes":[]},
                "comments":{"nodes":[], "pageInfo":{"hasNextPage":false}}});
            let number = variables["number"].as_u64().unwrap();
            if let Some(changes) = self.changes.lock().unwrap().get(&number) {
                for (field, value) in changes.as_object().unwrap() {
                    issue[field] = value.clone();
                }
            }
            if variables["after"] == "page-2" {
                issue["comments"] = issue["next"].take();
            }
            json!({"issue":issue})
        } else {
            assert!(query.contains("issues(first:") && query.contains("blockedBy"));
            let blocked = *self.blocked.lock().unwrap();
            let pulled = *self.pulled.lock().unwrap();
            let nodes: Vec<_> = (1..=4).map(|number| {
                let needs: Vec<_> = (blocked == Some(number)).then(|| json!({
                    "number": 99, "title": "First", "state": "OPEN",
                    "url":"https://github.com/example/app/issues/99",
                    "repository":{"nameWithOwner":"example/app"}
                })).into_iter().collect();
                let pulls: Vec<_> = (pulled == Some(number))
                    .then(|| json!({"number": 50, "state": "OPEN"})).into_iter().collect();
                json!({"id":format!("I{number}"), "number":number, "state":"OPEN",
                    "closedByPullRequestsReferences":{"nodes":pulls},
                    "title":"Issue", "url":format!("https://github.com/example/app/issues/{number}"),
                    "repository":{"nameWithOwner":"example/app"}, "blockedBy":{"nodes":needs}})
            }).collect();
            json!({"issues":{"nodes":nodes,"pageInfo":{"hasNextPage":false}}})
        };
        Ok(Reply {
            data: json!({"repository":repo}),
            ..Default::default()
        })
    }
}

struct Fake {
    profile: Profile,
    github: Arc<Github>,
    time: u64,
    drafts: Mutex<Vec<u64>>,
    starts: Mutex<Vec<(String, String)>>,
    outside: Vec<Running>,
    written: HashMap<String, Arc<Plan>>,
    /// None as if the boss were still reading them: each pass then reads the board.
    kept: Option<Vec<Item>>,
    idle: Option<Idle>,
    boards: Mutex<usize>,
    /// The boss isn't admitting plans.
    closed: bool,
    interrupt: Option<Arc<tokio::sync::Notify>>,
    edited: bool,
    block_before_start: Option<u64>,
    change_before_start: Option<(u64, Value)>,
    reject_start: bool,
}

impl Fake {
    fn new(profile: &Profile, settings: Settings) -> Self {
        Backlogs::update(profile, &config(), |run| {
            run.settings = Settings {
                enabled: true,
                ..settings
            };
            Ok(())
        })
        .unwrap();
        Self {
            profile: profile.clone(),
            github: Arc::new(Github {
                blocked: Mutex::new(None),
                pulled: Mutex::default(),
                changes: Mutex::default(),
            }),
            time: 0,
            drafts: Mutex::default(),
            starts: Mutex::default(),
            outside: Vec::new(),
            written: HashMap::new(),
            kept: None,
            idle: None,
            boards: Mutex::default(),
            closed: false,
            interrupt: None,
            edited: false,
            block_before_start: None,
            change_before_start: None,
            reject_start: false,
        }
    }

    fn approve(&self, number: u64, text: &str) {
        Backlogs::update(&self.profile, &config(), |run| {
            run.save_plan(number, ReadyPlan::checked(text.into(), &[])?, false);
            run.approve(number, text)
        })
        .unwrap();
    }

    async fn at(&mut self, time: u64) -> Run {
        self.time = time;
        let profile = self.profile.reload().unwrap();
        let mut idle = self.idle.take();
        tick(&profile, KEY, self, &mut idle).await.unwrap();
        self.idle = idle;
        Backlogs::load(&profile).unwrap().0.remove(KEY).unwrap()
    }

    /// Runs plan `text` as `id` without the backlog having started it.
    fn run_outside(&mut self, id: &str, text: &str) {
        self.outside.push(Running {
            run: id.into(),
            ..Default::default()
        });
        let plan = Plan::parse(text).unwrap();
        self.written.insert(id.into(), Arc::new(plan));
    }

    fn restart(&self) -> Self {
        let profile = self.profile.reload().unwrap();
        let settings = Backlogs::load(&profile).unwrap().0[KEY].settings.clone();
        Self::new(&profile, settings)
    }

    fn save(&self, id: &str, text: &str, resumes: Option<&str>, passed: bool) {
        let plan = Plan::parse(text).unwrap();
        let state = if passed {
            StepState::Done {
                peer: "worker".into(),
                output: "Done.".into(),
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
        } else {
            StepState::Failed {
                peer: None,
                error: "failed".into(),
                evidence: None,
                verified: false,
                model: None,
                note: None,
                machine_stop: None,
                judged: None,
            }
        };
        let states = plan
            .steps
            .iter()
            .map(|s| (s.id.clone(), state.clone()))
            .collect();
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, self.time);
        record.id = id.into();
        record.finished_unix = self.time;
        record.resumes = resumes.map(str::to_owned);
        record.save(&self.profile.runs_dir()).unwrap();
    }
}

#[async_trait::async_trait]
impl Boss for Fake {
    fn now(&self) -> u64 {
        self.time
    }

    fn live(&self, host: &str) -> Live {
        assert_eq!(host, "github.com");
        let mut running = self.outside.clone();
        for (id, _) in self.starts.lock().unwrap().iter() {
            if !self.profile.runs_dir().join(id).join("run.json").is_file() {
                running.push(Running {
                    run: id.clone(),
                    ..Default::default()
                });
            }
        }
        Live {
            running,
            written: self.written.clone(),
            ..Default::default()
        }
    }

    async fn board(&self, repo: &str) -> Result<Tracker> {
        assert_eq!(repo, "example/app");
        *self.boards.lock().unwrap() += 1;
        Tracker::connect(self.github.clone(), config()).await
    }

    async fn kept_items(&self, repo: &str) -> Option<Vec<Item>> {
        assert_eq!(repo, "example/app");
        self.kept.clone()
    }

    async fn outsider(&self, _: &TrackerConfig, authors: &[Author]) -> Result<Option<String>> {
        Ok(authors
            .iter()
            .find(|a| !a.is_user("owner"))
            .map(|a| a.login.clone()))
    }

    async fn draft(&self, ask: Ask) -> Result<Option<ReadyPlan>> {
        ask.validate()?;
        let Some(Subject::Issue(NamedIssue::Qualified { repo, number })) = ask.issue else {
            panic!("not a qualified issue")
        };
        assert_eq!(repo, "example/app");
        self.drafts.lock().unwrap().push(number);
        if let Some(started) = &self.interrupt {
            started.notify_one();
            return std::future::pending().await;
        }
        if self.edited {
            self.approve(number, SAVED);
        }
        let text = if number == 1 {
            "claim: C-1 fixed\nreview approve @me Check the fix"
        } else {
            DRAFT
        };
        let problems = preflight(
            &Plan::parse(text)?,
            &[],
            &Default::default(),
            &self.profile.knowledge(),
            &self.profile.skills(),
            &Default::default(),
        );
        ReadyPlan::checked(text.into(), &problems).map(Some)
    }

    async fn prepare(&self, _: &str) {
        if let Some(number) = self.block_before_start {
            *self.github.blocked.lock().unwrap() = Some(number);
        }
        if let Some((number, change)) = &self.change_before_start {
            let mut changes = self.github.changes.lock().unwrap();
            changes.insert(*number, change.clone());
        }
    }

    fn start(&self, id: &str, text: String) -> Result<bool> {
        if self.closed {
            return Ok(false);
        }
        let saved = Backlogs::load(&self.profile)?;
        let run = saved.get(&config()).unwrap();
        let number = *run
            .current
            .iter()
            .find(|&&n| run.run_id(n) == Some(id))
            .unwrap();
        assert_eq!(run.run_id(number), Some(id));
        assert_eq!(run.plan(number).unwrap().text, text);
        ensure!(!self.reject_start, "plan could not start");
        self.starts.lock().unwrap().push((id.to_owned(), text));
        Ok(true)
    }
}

fn fixture() -> (tempfile::TempDir, Profile) {
    let dir = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(dir.path(), "boss").unwrap();
    profile.save().unwrap();
    (dir, profile)
}

#[tokio::test]
async fn ordered_starts_skip_waits_keep_saved_bytes_and_reuse_only_finished_slots() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            set_size: 2,
            next: vec![1, 2, 3],
            auto_draft: false,
            paused: true,
            ..Default::default()
        },
    );
    *fake.github.blocked.lock().unwrap() = Some(2);
    fake.approve(2, "two");
    fake.approve(3, SAVED);
    fake.approve(4, "four");
    assert!(fake.at(1).await.current.is_empty());
    Backlogs::update(&profile, &config(), |run| {
        run.settings.paused = false;
        Ok(())
    })
    .unwrap();
    let first = fake.at(10).await;
    assert_eq!(first.current, [3]);
    assert_eq!(fake.starts.lock().unwrap()[0].1, SAVED);
    *fake.github.blocked.lock().unwrap() = None;
    assert_eq!(fake.at(69).await.current, [3]);
    assert_eq!(fake.at(70).await.current, [3, 2]);
    assert_eq!(fake.at(3000).await.current, [3, 2]);
    fake.save(first.run_id(3).unwrap(), SAVED, None, false);
    let after = fake.at(3001).await;
    assert_eq!(after.current, [2, 4]);
    assert_eq!(after.needs_you()[&3], "failed: step work failed");
    assert!(fake.drafts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn drafting_off_waits_past_grace_and_a_saved_edit_waits_for_approval() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            auto_draft: false,
            set_size: 1,
            ..Default::default()
        },
    );
    fake.at(10).await;
    let mut fake = fake.restart();
    assert!(fake.at(5000).await.current.is_empty());
    assert!(fake.drafts.lock().unwrap().is_empty());
    fake.approve(2, WORK);
    let started = fake.at(5001).await;
    assert_eq!(started.current, [2]);
    fake.save(started.run_id(2).unwrap(), WORK, None, true);
    Backlogs::update(&profile, &config(), |run| {
        run.settings.auto_draft = true;
        run.save_plan(1, ReadyPlan::checked(WORK.into(), &[])?, false);
        Ok(())
    })
    .unwrap();
    let edited = fake.at(5100).await;
    assert!(edited.current.is_empty());
    assert!(fake.drafts.lock().unwrap().is_empty());
    Backlogs::update(&profile, &config(), |run| run.approve(1, WORK)).unwrap();
    assert_eq!(fake.at(5101).await.current, [1]);
    assert_eq!(fake.starts.lock().unwrap()[1].1, WORK);
}

#[tokio::test]
async fn grace_drafts_once_rejects_an_unverified_claim_and_runs_the_next_checked_draft() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            grace_secs: 15,
            ..Default::default()
        },
    );
    fake.at(100).await;
    fake.at(114).await;
    assert!(fake.drafts.lock().unwrap().is_empty());
    let refused = fake.at(115).await;
    assert!(
        refused.needs_you()[&1].contains("will end unverified"),
        "{refused:?}"
    );
    assert!(!refused.plan(1).unwrap().approved);
    assert!(fake.starts.lock().unwrap().is_empty());
    let next = fake.at(116).await;
    assert_eq!(next.current, [2]);
    assert_eq!(fake.starts.lock().unwrap()[0].1, DRAFT);
    assert_eq!(*fake.drafts.lock().unwrap(), [1, 2]);
}

pub(crate) async fn paused_with_failures(profile: &Profile) -> String {
    let mut fake = Fake::new(
        profile,
        Settings {
            grace_secs: 0,
            ..Default::default()
        },
    );
    fake.approve(2, WORK);
    let refused = fake.at(10).await;
    assert!(refused.needs_you()[&1].contains("will end unverified"));
    let started = fake.at(11).await;
    let id = started.run_id(2).unwrap();
    Change {
        paused: Some(true),
        ..Default::default()
    }
    .save(profile, &config())
    .unwrap();
    fake.save(id, WORK, None, false);
    let paused = fake.at(100).await;
    assert!(paused.current.is_empty());
    assert_eq!(paused.needs_you()[&2], "failed: step work failed");
    assert_eq!(*fake.drafts.lock().unwrap(), [1]);
    id.to_owned()
}

#[tokio::test]
async fn an_owner_edit_during_drafting_and_a_late_blocker_both_win_before_launch() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            next: vec![3],
            grace_secs: 0,
            ..Default::default()
        },
    );
    fake.edited = true;
    let edited = fake.at(10).await;
    assert_eq!(edited.plan(3).unwrap().text, SAVED);
    fake.block_before_start = Some(3);
    assert!(fake.at(11).await.current.is_empty());
    assert!(fake.starts.lock().unwrap().is_empty());
    fake.block_before_start = None;
    *fake.github.blocked.lock().unwrap() = None;
    assert_eq!(fake.at(12).await.current, [3]);
    assert_eq!(fake.starts.lock().unwrap()[0].1, SAVED);
}

#[tokio::test]
async fn a_rejected_launch_does_not_create_a_release_wait_or_consume_the_gap() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            wait_for_release: true,
            set_size: 1,
            ..Default::default()
        },
    );
    fake.approve(1, "one");
    fake.approve(2, "two");
    fake.reject_start = true;
    let refused = fake.at(10).await;
    assert!(refused.current.is_empty());
    assert_eq!(refused.needs_you()[&1], "plan could not start");
    assert!(!refused.plan(1).unwrap().approved);
    fake.reject_start = false;
    assert_eq!(fake.at(11).await.current, [2]);
}

#[tokio::test]
async fn a_checkpoint_and_chained_resumes_keep_one_slot_until_the_last_run_ends() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            set_size: 1,
            gap_secs: 0,
            ..Default::default()
        },
    );
    fake.approve(1, WORK);
    fake.approve(2, WORK);
    let first = fake.at(10).await;
    let original = first.run_id(1).unwrap();
    fake.save(original, WORK, None, false);
    let mut stopped = RunRecord::load(&profile.runs_dir(), original).unwrap();
    let StepState::Failed { machine_stop, .. } = &mut stopped.steps[0].state else {
        panic!("expected a failed step")
    };
    *machine_stop = Some("worker went offline".into());
    stopped.save(&profile.runs_dir()).unwrap();
    let saved = profile.runs_dir().join(original);
    std::fs::write(saved.join("auto-resume.pending"), "").unwrap();
    let pending = fake.at(11).await;
    assert_eq!(pending.current, [1]);
    assert!(pending.needs_you().is_empty());
    crate::resume::automatic::clear(&profile, original).unwrap();
    std::fs::write(
        saved.join("queued-resume.json"),
        json!({"run":original, "ask":{}, "queued_unix":11}).to_string(),
    )
    .unwrap();
    let queued = fake.at(12).await;
    assert_eq!(queued.current, [1]);
    assert!(queued.needs_you().is_empty());
    fake.save("resume-1", WORK, Some(original), false);
    let dir = profile.runs_in_progress_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let checkpoint = dir.join("resume-2.json");
    std::fs::write(
        &checkpoint,
        json!({
            "run_id":"resume-2", "resumes":{"run":"resume-1"}, "plan":12,
            "steps":{"work":13}, "started":10, "text":WORK
        })
        .to_string(),
    )
    .unwrap();
    let mut restarted = fake.restart();
    let going = restarted.at(30).await;
    assert_eq!(going.current, [1]);
    assert_eq!(going.run_id(1), Some("resume-2"));
    assert!(going.needs_you().is_empty());
    assert!(restarted.starts.lock().unwrap().is_empty());
    restarted.save("resume-2", WORK, Some("resume-1"), true);
    std::fs::remove_file(checkpoint).unwrap();
    let done = restarted.at(31).await;
    assert_eq!(done.outcome(1), Some(&Outcome::Passed));
    assert_eq!(done.current, [2]);
    assert_eq!(restarted.starts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failure_flags_the_item_and_moves_on_then_a_late_resume_clears_the_flag() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            set_size: 1,
            gap_secs: 0,
            ..Default::default()
        },
    );
    fake.approve(1, WORK);
    fake.approve(2, WORK);
    let started = fake.at(10).await;
    let id = started.run_id(1).unwrap();
    fake.save(id, WORK, None, false);
    let failed = fake.at(11).await;
    assert_eq!(failed.needs_you()[&1], "failed: step work failed");
    assert_eq!(failed.current, [2]);
    fake.outside.push(Running {
        run: "manual".into(),
        resumes: Some(id.into()),
        ..Default::default()
    });
    let resumed = fake.at(12).await;
    assert_eq!(resumed.run_id(1), Some("manual"));
    assert!(resumed.needs_you().is_empty());
    fake.outside.clear();
    fake.save("manual", WORK, Some(id), true);
    assert_eq!(fake.at(13).await.outcome(1), Some(&Outcome::Passed));
    assert_eq!(fake.starts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn an_outside_plan_takes_over_the_same_issue_but_not_its_number_in_another_repo() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            set_size: 1,
            gap_secs: 0,
            ..Default::default()
        },
    );
    fake.approve(1, WORK);
    fake.approve(2, WORK);
    let first = fake.at(10).await;
    fake.save(first.run_id(1).unwrap(), WORK, None, false);
    let text = "track: Example/App#1\nwork @worker issue=example/other#2 Do it";
    fake.run_outside("outside", text);
    let taken = fake.at(11).await;
    assert_eq!(taken.run_id(1), Some("outside"));
    assert_eq!(taken.current, [1]);
    assert!(taken.needs_you().is_empty());
    fake.save("outside", text, None, true);
    let mut restarted = fake.restart();
    let next = restarted.at(12).await;
    assert_eq!(next.outcome(1), Some(&Outcome::Passed));
    assert_eq!(next.current, [2]);
    assert_eq!(restarted.starts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_combined_ready_plan_reserves_and_finishes_every_folded_item_once() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            gap_secs: 0,
            set_size: 3,
            ..Default::default()
        },
    );
    fake.approve(1, COMBINED);
    fake.approve(4, WORK);
    *fake.github.blocked.lock().unwrap() = Some(2);
    let waiting = fake.at(9).await;
    assert_eq!(waiting.current, [4], "a folded blocker holds only its plan");
    *fake.github.blocked.lock().unwrap() = None;
    assert_eq!(fake.at(10).await.current, [4], "only two places are free");
    fake.save(waiting.run_id(4).unwrap(), WORK, None, true);
    fake.approve(2, WORK);
    fake.approve(3, WORK);
    let started = fake.at(10).await;
    assert_eq!(started.current, [1, 2, 3]);
    let id = started.run_id(1).unwrap();
    assert_eq!(fake.at(11).await.current, [1, 2, 3]);
    assert_eq!(fake.starts.lock().unwrap().len(), 2);
    fake.save(id, COMBINED, None, true);
    let mut restarted = fake.restart();
    let ended = restarted.at(12).await;
    for number in 1..=3 {
        assert_eq!(ended.run_id(number), Some(id));
        assert_eq!(ended.outcome(number), Some(&Outcome::Passed));
    }
    assert!(restarted.starts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_combined_outside_plan_between_passes_finishes_waiting_items_not_old_or_unrelated_work() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            grace_secs: 10,
            ..Default::default()
        },
    );
    fake.save(
        "old",
        "track: example/app#4\nwork @worker Do it",
        None,
        true,
    );
    fake.at(100).await;
    fake.save(
        "elsewhere",
        "tracker: other.example/example/app\ntrack: #4\nwork @worker Do it",
        None,
        true,
    );
    fake.save("combined", COMBINED, None, true);
    let mut restarted = fake.restart();
    let next = restarted.at(110).await;
    for number in 1..=3 {
        assert_eq!(next.run_id(number), Some("combined"));
        assert_eq!(next.outcome(number), Some(&Outcome::Passed));
    }
    assert_eq!(*restarted.drafts.lock().unwrap(), [4]);
    assert_eq!(next.current, [4]);
}

#[tokio::test]
async fn restart_keeps_the_grace_deadline_and_never_repeats_an_interrupted_draft_or_start() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            next: vec![2, 3],
            grace_secs: 15,
            gap_secs: 0,
            ..Default::default()
        },
    );
    fake.at(100).await;
    let mut drafting = fake.restart();
    drafting.at(114).await;
    assert!(drafting.drafts.lock().unwrap().is_empty());
    let started = Arc::new(tokio::sync::Notify::new());
    drafting.interrupt = Some(started.clone());
    tokio::select! {
        _ = drafting.at(115) => panic!("draft did not start at the original deadline"),
        () = started.notified() => {}
    }
    assert_eq!(*drafting.drafts.lock().unwrap(), [2]);
    let mut restarted = drafting.restart();
    let next = restarted.at(116).await;
    assert!(next.needs_you()[&2].contains("interrupted"));
    assert_eq!(*restarted.drafts.lock().unwrap(), [3]);
    assert_eq!(next.current, [3]);
    let mut again = restarted.restart();
    let recovered = again.at(117).await;
    assert!(recovered.needs_you()[&3].contains("No record"));
    assert_eq!(recovered.run_id(3), next.run_id(3));
    assert_eq!(*again.drafts.lock().unwrap(), [1]);
    assert!(again.starts.lock().unwrap().is_empty());
}

fn unattended(profile: &Profile, next: Vec<u64>) -> Fake {
    let settings = Settings {
        next,
        set_size: 2,
        grace_secs: 15,
        gap_secs: 0,
        ..Default::default()
    };
    Fake::new(profile, settings)
}

#[tokio::test]
async fn a_draft_with_an_outsiders_comment_waits_for_the_owner_and_an_owners_issue_starts() {
    let (_dir, profile) = fixture();
    let mut fake = unattended(&profile, vec![2, 3]);
    let comment = json!({"comments":comments(by("mallory"))});
    fake.github.changes.lock().unwrap().insert(2, comment);
    fake.at(100).await;
    let held = fake.at(115).await;
    assert_eq!(
        held.needs_you()[&2],
        "the drafted plan for #2 waits for your approval: it read text from mallory, who can't \
         write to the repository"
    );
    assert_eq!(held.plan(2).unwrap().text, DRAFT);
    assert!(!held.plan(2).unwrap().approved);
    assert!(fake.starts.lock().unwrap().is_empty());
    let owned = fake.at(116).await;
    assert_eq!(owned.current, [3], "the owner wrote all of #3");
    assert_eq!(*fake.drafts.lock().unwrap(), [2, 3]);
    Backlogs::update(&profile, &config(), |run| run.approve(2, DRAFT)).unwrap();
    let approved = fake.at(117).await;
    assert_eq!(approved.current, [3, 2]);
    assert!(approved.needs_you().is_empty());
}

#[tokio::test]
async fn a_draft_names_whoever_wrote_part_of_its_issue_without_write_access() {
    let edited = "2026-12-25T00:00:00Z";
    let mut first_page = comments(by("owner"));
    first_page["pageInfo"] = json!({"hasNextPage":true, "endCursor":"page-2"});
    let mut edited_comment = comments(by("owner"));
    edited_comment["nodes"][0]["lastEditedAt"] = json!(edited);
    edited_comment["nodes"][0]["editor"] = by("mallory");
    let renamed = json!({"nodes":[{"id":"E1", "actor":by("mallory")}]});
    let app = json!({"login":"owner", "__typename":"Bot"});
    for (change, who) in [
        (json!({"author":by("mallory")}), "mallory"),
        (
            json!({"lastEditedAt":edited, "editor":by("mallory")}),
            "mallory",
        ),
        (json!({"timelineItems":renamed}), "mallory"),
        (json!({"comments":edited_comment}), "mallory"),
        (
            json!({"comments":first_page, "next":comments(by("mallory"))}),
            "mallory",
        ),
        (
            json!({"comments":comments(Value::Null)}),
            "a deleted account",
        ),
        (json!({"author":app}), "owner"),
    ] {
        let (_dir, profile) = fixture();
        let mut fake = unattended(&profile, vec![2]);
        fake.github
            .changes
            .lock()
            .unwrap()
            .insert(2, change.clone());
        fake.at(100).await;
        let held = fake.at(115).await;
        let why = held.needs_you().get(&2).copied().unwrap_or_default();
        assert!(
            why.contains(&format!("text from {who}, who")),
            "{change}: {why}"
        );
        assert!(fake.starts.lock().unwrap().is_empty(), "{change}");
    }
}

#[tokio::test]
async fn an_issue_changed_since_its_draft_is_drafted_again_not_started_from_it() {
    let edited = "2026-12-25T00:00:00Z";
    let edit = |login: &str| json!({"body":"Do that", "lastEditedAt":edited, "editor":by(login)});
    for (change, starts) in [
        (edit("mallory"), false),
        (json!({"comments":comments(by("mallory"))}), false),
        (edit("owner"), true),
        // The text is the same again, but the drafter may have read it in between.
        (json!({"lastEditedAt":edited, "editor":by("owner")}), true),
    ] {
        let (_dir, profile) = fixture();
        let mut fake = unattended(&profile, vec![2]);
        fake.at(100).await;
        fake.change_before_start = Some((2, change.clone()));
        let stale = fake.at(115).await;
        assert!(stale.plan(2).is_none(), "{change}");
        assert!(fake.starts.lock().unwrap().is_empty(), "{change}");
        let again = fake.at(116).await;
        assert_eq!(*fake.drafts.lock().unwrap(), [2, 2], "{change}");
        assert_eq!(again.current.contains(&2), starts, "{change}");
        assert_eq!(again.needs_you().contains_key(&2), !starts, "{change}");
    }
}

fn quick(set_size: usize) -> Settings {
    Settings {
        set_size,
        gap_secs: 0,
        ..Default::default()
    }
}

fn app(slug: &str) -> Repo {
    Repo {
        name: "app".into(),
        slug: slug.into(),
        host: "github.com".into(),
        branch: "main".into(),
        path: "app".into(),
    }
}

#[tokio::test]
async fn a_retried_failure_takes_a_place_and_comes_back_if_its_new_plan_cannot_start() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(&profile, quick(1));
    fake.approve(2, WORK);
    let failed = fake.at(10).await;
    let id = failed.run_id(2).unwrap();
    fake.save(id, WORK, None, false);
    let combined = "track: example/app#1\nwork @worker issue=#2 Fix both";
    fake.approve(1, combined);
    assert!(fake.at(11).await.current.is_empty(), "it needs two places");

    Backlogs::update(&profile, &config(), |run| {
        run.settings.set_size = 2;
        Ok(())
    })
    .unwrap();
    fake.reject_start = true;
    let refused = fake.at(12).await;
    assert!(refused.current.is_empty());
    assert_eq!(refused.run_id(2), Some(id));
    assert_eq!(refused.needs_you()[&2], "failed: step work failed");
    fake.reject_start = false;
    fake.approve(1, combined);
    let retried = fake.at(13).await;
    assert_eq!(retried.current, [1, 2]);
    assert_eq!(retried.run_id(2), retried.run_id(1));
    assert!(retried.needs_you().is_empty());
}

#[tokio::test]
async fn an_outside_plan_on_a_folded_or_next_issue_that_was_never_ready_takes_its_place() {
    for (next, number) in [(vec![], 2), (vec![4], 4)] {
        let (_dir, profile) = fixture();
        let mut fake = Fake::new(&profile, Settings { next, ..quick(3) });
        *fake.github.pulled.lock().unwrap() = Some(number);
        fake.approve(1, COMBINED);
        let text = format!("track: example/app#{number}\nwork @worker Do it");
        fake.run_outside("outside", &text);
        let taken = fake.at(10).await;
        assert_eq!(taken.current, [number]);
        assert_eq!(taken.run_id(number), Some("outside"));
        assert!(fake.starts.lock().unwrap().is_empty());
        fake.outside.clear();
        fake.written.clear();
        fake.save("outside", &text, None, true);
        let after = fake.at(11).await;
        assert_eq!(after.outcome(number), Some(&Outcome::Passed));
        assert_eq!(fake.starts.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn bare_numbers_are_of_the_tracker_the_plans_run_uses() {
    let (_dir, mut profile) = fixture();
    profile.config.github = Some(crate::profile::GithubAuth::Gh {
        user: "owner".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    let mut other = config();
    other.repo = "example/other".into();
    other.save(&profile.tracker_path()).unwrap();
    let store = crate::github::RepoStore {
        repos: vec![app("example/code")],
    };
    store.save(&profile.repos_path()).unwrap();
    crate::tracker::RepoTrackers::update(&profile, |trackers| {
        let code = crate::repo_account::RepoRef {
            host: "github.com".into(),
            slug: "example/code".into(),
        };
        let tracker = crate::tracker::TrackerRef::parse("example/app", "github.com")?;
        trackers.map(code, tracker, None);
        Ok(())
    })
    .unwrap();

    let mut fake = Fake::new(&profile, quick(2));
    let mapped = "track: #1\nwork @worker:app issue=#2 Fix both";
    fake.approve(1, mapped);
    let started = fake.at(10).await;
    assert_eq!(started.current, [1, 2]);
    fake.save(started.run_id(1).unwrap(), mapped, None, true);
    fake.save("untracked", "work @worker:app issue=#3 Do it", None, true);
    fake.save("elsewhere", "work @worker issue=#4 Do it", None, true);
    fake.approve(4, "track: #4\nwork @worker Do it");
    let next = fake.at(11).await;
    assert_eq!(next.run_id(3), Some("untracked"));
    assert_eq!(next.outcome(3), Some(&Outcome::Passed));
    assert_eq!(next.run_id(4), None);
    assert_eq!(
        next.needs_you()[&4],
        "#4 in the plan means example/other#4; write example/app#4"
    );
    assert!(!next.plan(4).unwrap().approved);
    assert_eq!(fake.starts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_bare_number_of_a_same_named_tracker_on_another_host_isnt_the_backlog_item() {
    let (_dir, profile) = fixture();
    crate::project::tests::save_shop(&profile, &["corp.ghe.com/example/app"], None);
    let mut fake = Fake::new(&profile, quick(1));
    fake.approve(1, "project: shop\ntrack: #1\nwork @worker Do it");
    let refused = fake.at(10).await;
    assert_eq!(refused.run_id(1), None);
    assert_eq!(
        refused.needs_you()[&1],
        "#1 in the plan means corp.ghe.com/example/app#1; add tracker: github.com/example/app"
    );
    assert!(fake.starts.lock().unwrap().is_empty());

    fake.approve(
        1,
        "project: shop\ntracker: github.com/example/app\ntrack: #1\nwork @worker Do it",
    );
    assert_eq!(fake.at(11).await.current, [1]);
}

/// Issue #4430: a project's plan works on the project's issue, not on the backlog item of the
/// same repository name and number on the board's host.
#[tokio::test]
async fn a_projects_plan_on_another_hosts_issue_isnt_the_backlog_items_work() {
    let (_dir, profile) = fixture();
    crate::project::tests::save_shop(&profile, &["corp.ghe.com/example/app"], None);
    let mut fake = Fake::new(&profile, quick(1));
    fake.at(10).await;
    for (id, form) in [
        ("bare", "#3"),
        ("named", "example/app#3"),
        ("hosted", "corp.ghe.com/example/app#3"),
    ] {
        let text = format!("project: shop\ntrack: {form}\nwork @worker Do it");
        fake.save(id, &text, None, true);
    }
    assert_eq!(fake.at(11).await.run_id(3), None);
    // Without the project the same reference names the item.
    fake.save(
        "own",
        "track: example/app#3\nwork @worker Do it",
        None,
        true,
    );
    assert_eq!(fake.at(12).await.run_id(3), Some("own"));

    // The plan's tracker: doesn't place a step's bare number: its project does.
    fake.approve(
        1,
        "project: shop\ntracker: github.com/example/app\nwork @worker issue=#1 Do it",
    );
    assert_eq!(
        fake.at(13).await.needs_you()[&1],
        "#1 in the plan means corp.ghe.com/example/app#1; write github.com/example/app#1"
    );
}

#[tokio::test]
async fn issues_filed_to_track_a_run_are_not_the_backlog_items_it_works_on() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(&profile, quick(1));
    fake.at(10).await;
    fake.save("manual", "track: #3\nwork @worker Do it", None, true);
    let mut record = RunRecord::load(&profile.runs_dir(), "manual").unwrap();
    let filed = |number: u64| crate::tracker::IssueRef {
        number,
        url: format!("https://github.com/example/app/issues/{number}"),
    };
    record.tracked = Some(crate::tracker::TrackedRun {
        repo: Some("example/app".into()),
        issue: Some(filed(2)),
        continues: Some(3),
        steps: [("work".to_owned(), filed(4))].into(),
        ..Default::default()
    });
    record.save(&profile.runs_dir()).unwrap();
    let after = fake.at(11).await;
    assert_eq!(after.run_id(3), Some("manual"));
    assert_eq!((after.run_id(2), after.run_id(4)), (None, None));
}

#[tokio::test]
async fn a_plan_the_boss_is_not_admitting_stays_approved_and_starts_later() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(&profile, quick(1));
    fake.approve(1, WORK);
    fake.closed = true;
    let held = fake.at(10).await;
    assert!(held.current.is_empty() && held.needs_you().is_empty());
    assert!(held.plan(1).unwrap().approved);
    assert_eq!(held.last_start_unix, None);
    fake.closed = false;
    assert_eq!(fake.at(11).await.current, [1]);
}

#[tokio::test]
async fn an_idle_backlog_reads_the_board_only_after_a_change_or_a_deadline() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            grace_secs: 1000,
            ..quick(1)
        },
    );
    fake.kept = Some(Vec::new());
    let reads = |fake: &Fake| *fake.boards.lock().unwrap();
    for (time, expected) in [(10, 1), (20, 1), (309, 1), (310, 2), (320, 2)] {
        fake.at(time).await;
        assert_eq!(reads(&fake), expected, "at {time}");
    }
    let tracker = Tracker::connect(fake.github.clone(), config())
        .await
        .unwrap();
    fake.kept = Some(tracker.backlog_items().await.unwrap());
    fake.at(330).await;
    assert_eq!(reads(&fake), 3, "an item changed");

    let text = "track: example/app#4\nwork @worker Do it";
    fake.run_outside("outside", text);
    fake.at(340).await;
    assert_eq!(reads(&fake), 3, "the set is full");
    fake.outside.clear();
    fake.written.clear();
    fake.save("outside", text, None, true);
    fake.at(900).await;
    assert_eq!(reads(&fake), 4, "a place is free");
    fake.at(1009).await;
    assert_eq!(reads(&fake), 4);
    assert!(fake.drafts.lock().unwrap().is_empty());
    fake.at(1010).await;
    assert_eq!(
        *fake.drafts.lock().unwrap(),
        [1],
        "its grace period is over"
    );
}

#[tokio::test]
async fn a_release_does_not_end_the_wait_of_a_set_resumed_since_it_began() {
    let (_dir, profile) = fixture();
    let mut fake = Fake::new(
        &profile,
        Settings {
            wait_for_release: true,
            ..quick(1)
        },
    );
    let repo = app("example/app");
    fake.approve(1, WORK);
    let started = fake.at(10).await;
    let id = started.run_id(1).unwrap();
    fake.save(id, WORK, None, false);
    fake.at(11).await;
    let released = pending_set(&profile, &repo).unwrap();
    assert_eq!(released, Set::from([(1, id.to_owned())]));
    fake.save("resume-1", WORK, Some(id), true);
    assert_eq!(fake.at(12).await.outcome(1), Some(&Outcome::Passed));
    deployed(&profile, &repo, &released, "1.2.4").unwrap();
    let resumed = pending_set(&profile, &repo).unwrap();
    assert_eq!(resumed, Set::from([(1, "resume-1".to_owned())]));
    deployed(&profile, &repo, &resumed, "1.2.4").unwrap();
    assert!(pending_set(&profile, &repo).unwrap().is_empty());
}

pub(crate) async fn finish_set(profile: &Profile) {
    let mut fake = Fake::new(
        profile,
        Settings {
            wait_for_release: true,
            set_size: 2,
            ..Default::default()
        },
    );
    fake.approve(1, "one");
    fake.approve(2, "two");
    fake.approve(3, SAVED);
    fake.at(10).await;
    let started = fake.at(70).await;
    fake.save(started.run_id(1).unwrap(), WORK, None, true);
    let half = fake.at(130).await;
    assert_eq!(half.current, [1, 2]);
    assert!(!half.awaiting_release());
    fake.save(started.run_id(2).unwrap(), WORK, None, true);
    assert!(fake.at(131).await.awaiting_release());
    assert_eq!(fake.at(5000).await.current, [1, 2]);
    assert_eq!(fake.starts.lock().unwrap().len(), 2);
}

pub(crate) async fn start_next_set(profile: &Profile) {
    let settings = Backlogs::load(profile).unwrap().0[KEY].settings.clone();
    let mut fake = Fake::new(profile, settings);
    assert_eq!(fake.at(5001).await.current, [3]);
    assert_eq!(fake.starts.lock().unwrap()[0].1, SAVED);
}
