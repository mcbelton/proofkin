use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::FutureExt;
use serde_json::json;
use tokio::io::{AsyncWriteExt, DuplexStream};

use super::*;
use crate::github_events::{INSTALL_EXTENSION, LOOK_DOWN, Status, Subject};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const SECOND: Duration = Duration::from_secs(1);
/// What gh prints when the websocket of its forward drops.
const DROPPED: &str = "websocket: close 1006 (abnormal closure): unexpected EOF";

/// What the fake does at a connect.
enum Then {
    /// It runs until killed or ended.
    Stay,
    /// It starts, says this and ends at once.
    Say(&'static str),
    /// It doesn't start, for this reason.
    Refuse(&'static str),
}

/// A fake gh: its forwards print what a test writes, over in-memory pipes.
#[derive(Default)]
struct Fake {
    state: Mutex<FakeState>,
}

#[derive(Default)]
struct FakeState {
    extension: Option<bool>,
    plans: VecDeque<Then>,
    started: Vec<(String, String)>,
    conns: Vec<Conn>,
    /// How long killing a forward's process takes.
    kill_takes: Duration,
    /// Whether a forward started while one it started before still ran.
    overlapped: bool,
}

/// A forward's connection, as the test sees it.
#[derive(Clone, Default)]
struct Conn {
    pipes: Arc<Mutex<Option<Pipes>>>,
    killed: Arc<AtomicBool>,
}

/// The ends a forward writes its output to.
struct Pipes {
    stdout: DuplexStream,
    stderr: DuplexStream,
}

/// A forward's process, and how long killing it takes: killing it closes its output.
struct Process(Conn, Duration);

impl Drop for Process {
    fn drop(&mut self) {
        std::thread::sleep(self.1);
        self.0.killed.store(true, Ordering::SeqCst);
        self.0.pipes.lock().unwrap().take();
    }
}

impl Conn {
    /// Prints `text` on its output.
    fn print(&self, text: &str) {
        let mut pipes = self.pipes.lock().unwrap();
        let pipes = pipes.as_mut().expect("it runs");
        let written = pipes.stdout.write_all(text.as_bytes()).now_or_never();
        written.expect("the pipe has room").unwrap();
    }

    /// Ends it, as gh ends saying `said`.
    fn end(&self, said: &str) {
        if let Some(mut pipes) = self.pipes.lock().unwrap().take() {
            let line = format!("{said}\n");
            let written = pipes.stderr.write_all(line.as_bytes()).now_or_never();
            written.expect("the pipe has room").unwrap();
        }
    }

    fn killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }
}

impl Fake {
    fn plan(&self, plans: impl IntoIterator<Item = Then>) {
        self.state.lock().unwrap().plans.extend(plans);
    }

    fn set_extension(&self, extension: Option<bool>) {
        self.state.lock().unwrap().extension = extension;
    }

    /// The forwards it started: each one's repository and events.
    fn started(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().started.clone()
    }

    fn conn(&self, n: usize) -> Conn {
        self.state.lock().unwrap().conns[n].clone()
    }
}

#[async_trait]
impl Runner for Fake {
    async fn has_extension(&self) -> Option<bool> {
        self.state.lock().unwrap().extension
    }

    async fn forward(&self, slug: &str, events: &str) -> Result<Running, String> {
        let mut state = self.state.lock().unwrap();
        state.started.push((slug.to_owned(), events.to_owned()));
        state.overlapped |= state.conns.iter().any(|conn| !conn.killed());
        let then = state.plans.pop_front().unwrap_or(Then::Stay);
        if let Then::Refuse(why) = then {
            return Err(why.to_owned());
        }
        let (stdout, out) = tokio::io::duplex(1 << 16);
        let (stderr, err) = tokio::io::duplex(1 << 16);
        let conn = Conn::default();
        *conn.pipes.lock().unwrap() = Some(Pipes { stdout, stderr });
        if let Then::Say(said) = then {
            conn.end(said);
        }
        state.conns.push(conn.clone());
        Ok(Running {
            stdout: Box::new(out),
            stderr: Box::new(err),
            process: Box::new(Process(conn, state.kill_takes)),
        })
    }
}

/// Lets the forwards' tasks run what they can now.
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// Lets `time` pass, then the forwards' tasks run what they can.
async fn after(time: Duration) {
    tokio::time::sleep(time).await;
    settle().await;
}

fn looking(why: Why, detail: Option<&str>) -> Status {
    Status::Looking {
        why,
        detail: detail.map(str::to_owned),
    }
}

/// The first hold that can run a repository's forward starts it, with the union of the events
/// every part needs; other holds share it, so a repository has one forward, however its name
/// is written. A delivery it prints, wrapped with its headers over several lines, is published
/// as an event with only what routes it, queued for the subscription it wakes and counted. A
/// repository on GHE.com or Azure Repos runs none, and says why.
#[tokio::test(start_paused = true)]
async fn the_first_hold_starts_one_forward_for_every_event_and_publishes_what_it_hears() {
    let hub = Hub::default();
    let fake = Arc::new(Fake::default());
    let hold = hub.hold_with("Octo/Repo", fake.clone());
    let sub = hold.subscribe(&["check_suite.completed"], Subject::PullRequest(12));
    let other = hub.hold_with("github.com/octo/repo", fake.clone());
    hold.settled().await;
    settle().await;
    assert_eq!(fake.started(), [("octo/repo".to_owned(), EVENTS.join(","))]);
    let status = other.status().unwrap();
    assert!(status.status.listening(), "{status:?}");
    assert_eq!((status.holders, status.reconnects), (3, 1));

    let payload = json!({
        "action": "completed",
        "check_suite": {
            "head_sha": "abc", "head_branch": "feature", "pull_requests": [{ "number": 12 }],
        },
        "repository": { "default_branch": "main" },
        "sender": { "login": "ben" },
    });
    let delivery = json!({
        "header": { "X-Github-Event": ["check_suite"] },
        "body": payload.to_string(),
    });
    let pretty = serde_json::to_string_pretty(&delivery).unwrap();
    fake.conn(0).print(&format!("{pretty}\n"));
    settle().await;
    let heard = GithubEvent {
        repo: "github.com/octo/repo".to_owned(),
        event: "check_suite".to_owned(),
        action: Some("completed".to_owned()),
        pulls: vec![12],
        head: Some("abc".to_owned()),
        reference: Some("feature".to_owned()),
        ..GithubEvent::default()
    };
    assert_eq!(sub.heard(), [heard]);
    assert!(sub.heard().is_empty());
    let Status::Listening { heard, .. } = hold.status().unwrap().status else {
        panic!("it listens");
    };
    assert_eq!(
        heard,
        std::collections::BTreeMap::from([("check_suite".to_owned(), 1)])
    );

    let ghe = hub.hold_with("octo.ghe.com/octo/repo", fake.clone());
    let azure = hub.hold_with("dev.azure.com/org/project/repo", fake.clone());
    ghe.settled().await;
    azure.settled().await;
    settle().await;
    assert_eq!(fake.started().len(), 1);
    assert_eq!(ghe.status().unwrap().status, looking(Why::GheCom, None));
    let status = azure.status().unwrap().status;
    assert_eq!(status, looking(Why::AzureRepos, None));
}

/// A forward renews every 24 hours: it kills the old one before it starts the new, and each
/// connect raises the reconnect counter, so its parts read again. One that drops after it
/// lasted says why and connects again a minute later; one that then ends at once, five minutes
/// later; and once it didn't connect three times in a row, a day later, saying so meanwhile.
#[tokio::test(start_paused = true)]
async fn a_forward_renews_daily_and_connects_again_after_a_minute_then_five_then_a_day() {
    let hub = Hub::default();
    let fake = Arc::new(Fake::default());
    let hold = hub.hold_with("octo/repo", fake.clone());
    let mut sub = hold.subscribe(&["push"], Subject::Repository);
    hold.settled().await;
    settle().await;
    assert!(sub.reconnected());

    after(DAY - SECOND).await;
    assert_eq!(fake.started().len(), 1);
    assert!(!fake.conn(0).killed());
    after(SECOND).await;
    assert_eq!(fake.started().len(), 2);
    assert!(fake.conn(0).killed());
    assert_eq!(hold.reconnects(), 2);
    assert!(sub.reconnected());

    after(HOUR).await;
    fake.conn(1).end(DROPPED);
    settle().await;
    let ended = format!("gh webhook forward ended: {DROPPED}");
    let status = hold.status().unwrap().status;
    assert_eq!(status, looking(Why::Disconnected, Some(&ended)));
    assert!(!sub.reconnected());
    assert_eq!(hold.look_every("octo/repo#1"), LOOK_DOWN);

    fake.plan([Then::Say(DROPPED), Then::Say(DROPPED)]);
    after(MINUTE - SECOND).await;
    assert_eq!(fake.started().len(), 2);
    after(SECOND).await;
    assert_eq!(fake.started().len(), 3);
    after(5 * MINUTE - SECOND).await;
    assert_eq!(fake.started().len(), 3);
    after(SECOND).await;
    assert_eq!(fake.started().len(), 4);
    let in_a_day = format!(
        "{ended}; it didn't connect {MAX_TRIES} times in a row, so it tries again in a day"
    );
    let status = hold.status().unwrap().status;
    assert_eq!(status, looking(Why::Disconnected, Some(&in_a_day)));

    after(DAY - SECOND).await;
    assert_eq!(fake.started().len(), 4);
    after(SECOND).await;
    assert_eq!(fake.started().len(), 5);
    assert!(hold.listening());
    assert_eq!(hold.reconnects(), 5);
}

/// A forward runs while any hold on its repository is kept and stops once none is: its
/// process is killed, the repository shows no more, and nothing starts it again.
#[tokio::test(start_paused = true)]
async fn the_forward_stops_with_its_process_once_no_hold_is_left() {
    let hub = Hub::default();
    let fake = Arc::new(Fake::default());
    let hold = hub.hold_with("octo/repo", fake.clone());
    let sub = hold.subscribe(&["pull_request"], Subject::PullRequest(1));
    hold.settled().await;
    settle().await;
    let conn = fake.conn(0);

    drop(hold);
    settle().await;
    assert!(!conn.killed());
    drop(sub);
    settle().await;
    assert!(conn.killed());
    assert!(hub.statuses().is_empty());
    after(2 * DAY).await;
    assert_eq!(fake.started().len(), 1);
}

/// Without gh's webhook extension, no forward runs: the repository looks and says how to
/// install it. It checks again every five minutes, however long it goes without, never waiting
/// a day; so once a person installs it, it connects within five minutes, or at once on a retry.
#[tokio::test(start_paused = true)]
async fn without_its_webhook_extension_gh_isnt_run_and_it_says_how_to_get_it() {
    let hub = Hub::default();
    let fake = Arc::new(Fake::default());
    fake.set_extension(Some(false));
    let hold = hub.hold_with("octo/repo", fake.clone());
    hold.settled().await;
    settle().await;
    let status = hold.status().unwrap();
    assert_eq!(status.status, looking(Why::NoExtension, None));
    assert_eq!(status.fix, Some(INSTALL_EXTENSION));
    assert!(fake.started().is_empty());

    fake.set_extension(Some(true));
    hub.retry();
    settle().await;
    assert_eq!(fake.started().len(), 1);
    assert!(hold.listening());

    let other = hub.hold_with("octo/other", fake.clone());
    fake.set_extension(Some(false));
    fake.conn(0).end(DROPPED);
    settle().await;
    after(HOUR).await;
    assert_eq!(fake.started().len(), 1);
    assert_eq!(
        other.status().unwrap().status,
        looking(Why::NoExtension, None)
    );
    fake.set_extension(Some(true));
    after(5 * MINUTE).await;
    assert_eq!(fake.started().len(), 3, "both connect within five minutes");
    assert!(hold.listening() && other.listening());
}

/// A part that holds a repository without a runner of its own, as a plan's pull request step,
/// Fix main first, the tracker and merge rules do, starts its forward with the agent's runner
/// once the agent set it: those it held before then start theirs at once, and later holds at
/// theirs. A repository still has one forward, whichever hold started it, and one on GHE.com
/// runs none.
#[tokio::test(start_paused = true)]
async fn a_hold_without_a_runner_starts_the_forward_with_the_agents() {
    let hub = Hub::default();
    let early = hub.hold("octo/repo");
    settle().await;
    assert_eq!(
        early.status().unwrap().status,
        looking(Why::NotStarted, None)
    );

    let fake = Arc::new(Fake::default());
    hub.run_with(fake.clone());
    early.settled().await;
    settle().await;
    assert_eq!(fake.started(), [("octo/repo".to_owned(), EVENTS.join(","))]);
    assert!(early.listening());

    let later = hub.hold("github.com/octo/later");
    let shared = hub.hold_with("octo/later", fake.clone());
    let ghe = hub.hold("octo.ghe.com/octo/repo");
    later.settled().await;
    settle().await;
    let started: Vec<String> = fake.started().into_iter().map(|(slug, _)| slug).collect();
    assert_eq!(started, ["octo/repo", "octo/later"]);
    assert!(later.listening() && shared.listening());
    assert_eq!(ghe.status().unwrap().status, looking(Why::GheCom, None));
}

/// A forward that can't run says why: GitHub refused the repository's webhooks to its
/// account, gh says it has no webhook command, or gh didn't start. A missing extension doesn't
/// count toward the connects in a row that make it wait a day.
#[tokio::test(start_paused = true)]
async fn a_forward_that_cant_run_says_why() {
    let hub = Hub::default();
    let fake = Arc::new(Fake::default());
    let refused = "gh: HTTP 404: Not Found (https://api.github.com/repos/octo/repo/hooks)";
    let missing = "gh isn't installed, so gh webhook forward can't run";
    fake.plan([
        Then::Say(refused),
        Then::Say("unknown command \"webhook\" for \"gh\""),
        Then::Refuse(missing),
    ]);
    let hold = hub.hold_with("octo/repo", fake.clone());
    hold.settled().await;
    settle().await;
    let said = format!("gh webhook forward ended: {refused}");
    let status = hold.status().unwrap();
    assert_eq!(status.status, looking(Why::NoRight, Some(&said)));
    assert_eq!(status.says, Some(Why::NoRight.says()));

    after(MINUTE).await;
    let status = hold.status().unwrap().status;
    assert_eq!(status, looking(Why::NoExtension, None));

    after(5 * MINUTE).await;
    let status = hold.status().unwrap().status;
    assert_eq!(status, looking(Why::Disconnected, Some(missing)));
    assert_eq!(fake.started().len(), 3);
}

/// gh-webhook's own 403, which names no hooks URL, says the account may not manage the
/// repository's webhooks.
#[test]
fn gh_webhook_s_403_says_the_account_may_not_manage_webhooks() {
    let said = "error creating webhook: HTTP 403: You do not have access to this feature";
    assert_eq!(why_of(said), Why::NoRight);
    assert_eq!(why_of("connection reset by peer"), Why::Disconnected);
}

/// A repository held again soon after its last hold let go starts its forward once the one
/// that stopped ended, as GitHub lets a repository have only one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forward_started_again_waits_for_the_one_that_stopped_to_end() {
    let hub = Hub::default();
    let fake = Arc::new(Fake::default());
    fake.state.lock().unwrap().kill_takes = Duration::from_millis(300);
    let hold = hub.hold_with("octo/repo", fake.clone());
    hold.settled().await;
    assert!(hold.listening());
    drop(hold);
    let again = hub.hold_with("octo/repo", fake.clone());
    tokio::time::timeout(Duration::from_secs(20), again.settled())
        .await
        .expect("it starts again");
    assert_eq!(fake.started().len(), 2);
    assert!(fake.conn(0).killed());
    assert!(
        !fake.state.lock().unwrap().overlapped,
        "it started before the one that stopped ended"
    );
}

/// Each delivery becomes the event it is, with what routes it: its name from its headers or
/// its payload's keys, its action, its pull requests (a pull request's, a check suite's, run's
/// or workflow run's, an issue comment's on a pull request), its issue, branch and head commit,
/// whether it is about the default branch, and its label; what isn't an event is none.
#[test]
fn a_delivery_becomes_an_event_with_only_what_routes_it() {
    let of = |value: Value| GithubEvent::of("Octo/Repo", &value);
    let main = json!({ "default_branch": "main" });

    let run = of(json!({
        "action": "completed",
        "workflow_run": {
            "head_branch": "main", "head_sha": "abc", "pull_requests": [{ "number": 3 }],
        },
        "repository": main,
    }))
    .unwrap();
    assert_eq!(run.repo, "github.com/octo/repo");
    assert_eq!(run.event, "workflow_run");
    assert_eq!(run.action.as_deref(), Some("completed"));
    assert_eq!((run.pulls, run.default_branch), (vec![3], true));
    assert_eq!(run.head.as_deref(), Some("abc"));

    let push = |reference: &str| {
        of(json!({ "ref": reference, "before": "a", "after": "b", "repository": main })).unwrap()
    };
    assert!(push("refs/heads/main").default_branch);
    assert!(!push("refs/heads/feature").default_branch);
    assert_eq!(push("refs/heads/main").event, "push");

    let check = of(json!({
        "action": "completed",
        "check_run": { "head_sha": "def", "pull_requests": [{ "number": 4 }, { "number": 5 }] },
    }))
    .unwrap();
    assert_eq!(
        (check.event.as_str(), check.pulls),
        ("check_run", vec![4, 5])
    );

    let comment = of(json!({
        "action": "created",
        "issue": { "number": 7, "pull_request": { "url": "…" } },
        "comment": { "body": "Looks good." },
    }))
    .unwrap();
    assert_eq!(comment.event, "issue_comment");
    assert_eq!((comment.issue, comment.pulls), (Some(7), vec![7]));

    let labeled = of(json!({
        "action": "labeled", "issue": { "number": 8 }, "label": { "name": "P0" },
    }))
    .unwrap();
    assert_eq!(labeled.event, "issues");
    let routed = (labeled.issue, labeled.label.as_deref());
    assert_eq!(routed, (Some(8), Some("P0")));
    assert!(labeled.pulls.is_empty());

    let review = of(json!({
        "action": "submitted", "review": { "state": "approved" },
        "pull_request": { "number": 9, "head": { "sha": "fed" } },
    }))
    .unwrap();
    assert_eq!(review.event, "pull_request_review");
    assert_eq!(
        (review.pulls, review.head.as_deref()),
        (vec![9], Some("fed"))
    );

    let named = json!({
        "Header": { "x-github-event": "repository_ruleset" },
        "Body": { "action": "edited", "repository_ruleset": { "id": 1 } },
    });
    assert_eq!(of(named).unwrap().event, "repository_ruleset");

    assert_eq!(of(json!({ "zen": "Keep it logically awesome." })), None);
    assert_eq!(of(json!("not an event")), None);
}

/// `proofkin doctor` can tell whether gh has its webhook extension and install it: gh is asked
/// to install it only when asked for, and lists it after.
#[tokio::test]
async fn gh_installs_its_webhook_extension_only_when_asked() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("gh.log");
    std::fs::write(
        format!("{}.github.json", log.display()),
        json!({ "extension": false }).to_string(),
    )
    .unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/repo_account_gh.cjs");
    let gh = Cli::with_program(
        "node",
        vec![fixture.display().to_string(), log.display().to_string()],
    );
    let calls = || {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        log.lines()
            .map(|line| {
                let call: Value = serde_json::from_str(line).unwrap();
                serde_json::from_value::<Vec<String>>(call["args"].clone()).unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(has_extension(&gh).await, Some(false));
    assert_eq!(calls(), [["extension", "list"]]);

    install_extension(&gh).await.unwrap();
    assert_eq!(has_extension(&gh).await, Some(true));
    let list = vec!["extension", "list"];
    let install = vec!["extension", "install", EXTENSION];
    assert_eq!(calls(), [list.clone(), install, list]);
}
