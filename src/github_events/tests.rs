use serde_json::json;

use super::*;

/// Whether `sub` was woken since it last was.
async fn woke(sub: &Subscription) -> bool {
    tokio::time::timeout(Duration::ZERO, sub.woken())
        .await
        .is_ok()
}

/// What a step's subscription to its pull request's checks wants to hear.
const CHECKS: &[&str] = &[
    "check_suite.completed",
    "workflow_run.completed",
    "pull_request",
];

fn checks_done(repo: &str, pulls: &[u64], head: &str) -> GithubEvent {
    GithubEvent {
        repo: repo.to_owned(),
        event: "check_suite".to_owned(),
        action: Some("completed".to_owned()),
        pulls: pulls.to_vec(),
        head: Some(head.to_owned()),
        ..GithubEvent::default()
    }
}

/// An event wakes each subscription of its repository whose event names and subject it is
/// about, and no other: a check suite completed on pull request 12 wakes the step of 12, not
/// the step of 13 nor the same pull request in another repository; a check suite requested
/// doesn't wake a step that wants only completed ones; a fork's checks, which name no pull
/// request, wake the step whose head they ran on; an issue's comment wakes the issue's
/// subscription only; a workflow run on the default branch wakes Fix main first and one on
/// another branch doesn't; a label wakes its subscription in any case; and a repository-wide
/// subscription hears every event it names.
#[tokio::test]
async fn an_event_wakes_only_the_subscriptions_it_is_about() {
    let hub = Hub::default();
    let hold = hub.hold("Octo/Repo");
    let other = hub.hold("github.com/octo/other");
    let step = hold.subscribe(CHECKS, Subject::PullRequest(12));
    let sibling = hold.subscribe(CHECKS, Subject::PullRequest(13));
    let elsewhere = other.subscribe(CHECKS, Subject::PullRequest(12));
    let issue = hold.subscribe(&["issue_comment"], Subject::Issue(12));
    let main = hold.subscribe(&["workflow_run.completed"], Subject::DefaultBranch);
    let p0 = hold.subscribe(&["issues.labeled"], Subject::Label("P0".to_owned()));
    let rules = hold.subscribe(
        &[
            "repository_ruleset",
            "branch_protection_rule",
            "merge_group",
        ],
        Subject::Repository,
    );

    assert_eq!(
        hub.publish(&checks_done("github.com/octo/repo", &[12], "abc")),
        1
    );
    assert!(woke(&step).await);
    for sub in [&sibling, &elsewhere, &issue, &main, &p0, &rules] {
        assert!(!woke(sub).await);
    }

    let mut requested = checks_done("octo/repo", &[12], "abc");
    requested.action = Some("requested".to_owned());
    assert_eq!(hub.publish(&requested), 0);
    assert!(!woke(&step).await);

    sibling.set_head(Some("fork"));
    assert_eq!(hub.publish(&checks_done("octo/repo", &[], "fork")), 1);
    assert!(woke(&sibling).await);
    assert!(!woke(&step).await);

    let comment = GithubEvent {
        repo: "octo/repo".to_owned(),
        event: "issue_comment".to_owned(),
        action: Some("created".to_owned()),
        issue: Some(12),
        ..GithubEvent::default()
    };
    assert_eq!(hub.publish(&comment), 1);
    assert!(woke(&issue).await);
    assert!(!woke(&step).await);

    let mut run = GithubEvent {
        repo: "octo/repo".to_owned(),
        event: "workflow_run".to_owned(),
        action: Some("completed".to_owned()),
        reference: Some("feature".to_owned()),
        ..GithubEvent::default()
    };
    assert_eq!(hub.publish(&run), 0);
    run.reference = Some("main".to_owned());
    run.default_branch = true;
    assert_eq!(hub.publish(&run), 1);
    assert!(woke(&main).await);

    let mut labeled = GithubEvent {
        repo: "octo/repo".to_owned(),
        event: "issues".to_owned(),
        action: Some("labeled".to_owned()),
        issue: Some(40),
        label: Some("bug".to_owned()),
        ..GithubEvent::default()
    };
    assert_eq!(hub.publish(&labeled), 0);
    labeled.label = Some("p0".to_owned());
    assert_eq!(hub.publish(&labeled), 1);
    assert!(woke(&p0).await);
    assert!(!woke(&issue).await);

    for name in ["repository_ruleset", "merge_group"] {
        let event = GithubEvent {
            repo: "octo/repo".to_owned(),
            event: name.to_owned(),
            ..GithubEvent::default()
        };
        assert_eq!(hub.publish(&event), 1);
        assert!(woke(&rules).await);
    }
}

/// An event that names its pull requests wakes only their steps, even when another pull
/// request shares its head: a review on 13 doesn't wake the step of 12 on the same head,
/// while checks that name no pull request wake each step on that head.
#[tokio::test]
async fn a_numbered_event_wakes_only_its_pull_requests_even_on_a_shared_head() {
    let hub = Hub::default();
    let hold = hub.hold("github.com/octo/repo");
    let names = &["pull_request_review", "check_suite.completed"];
    let twelve = hold.subscribe(names, Subject::PullRequest(12));
    let thirteen = hold.subscribe(names, Subject::PullRequest(13));
    twelve.set_head(Some("abc"));
    thirteen.set_head(Some("abc"));

    let review = GithubEvent {
        repo: "octo/repo".to_owned(),
        event: "pull_request_review".to_owned(),
        action: Some("submitted".to_owned()),
        pulls: vec![13],
        head: Some("abc".to_owned()),
        ..GithubEvent::default()
    };
    assert_eq!(hub.publish(&review), 1);
    assert!(woke(&thirteen).await);
    assert!(!woke(&twelve).await);

    assert_eq!(hub.publish(&checks_done("octo/repo", &[], "abc")), 2);
    assert!(woke(&twelve).await);
    assert!(woke(&thirteen).await);
}

/// Each connect of a repository's subscription, the first and every one after it dropped,
/// raises its reconnect counter and wakes every subscription of the repository, whatever it
/// wants, and each sees once that it should read again; a drop wakes them too, without a
/// reconnect. While it listens, it counts the events it hears by name, from the last connect.
#[tokio::test]
async fn every_connect_wakes_each_holder_once_to_read_again() {
    let hub = Hub::default();
    let hold = hub.hold("octo/repo");
    let mut step = hold.subscribe(CHECKS, Subject::PullRequest(12));
    let mut issue = hold.subscribe(&["issue_comment"], Subject::Issue(3));
    assert_eq!(hold.reconnects(), 0);
    assert!(!step.reconnected());

    hub.connected("octo/repo", 100);
    assert_eq!(hold.reconnects(), 1);
    for sub in [&mut step, &mut issue] {
        assert!(woke(sub).await);
        assert!(sub.reconnected());
        assert!(!sub.reconnected());
    }
    hub.publish(&checks_done("octo/repo", &[12], "abc"));
    hub.publish(&checks_done("octo/repo", &[13], "def"));
    assert!(woke(&step).await);
    let [status] = hub.statuses().try_into().expect("one repository");
    let heard = BTreeMap::from([("check_suite".to_owned(), 2)]);
    assert_eq!(status.status, Status::Listening { since: 100, heard });

    hub.looking("octo/repo", Why::Disconnected, Some("gh ended".to_owned()));
    assert!(woke(&step).await && woke(&issue).await);
    assert!(!step.reconnected());

    hub.connected("octo/repo", 200);
    assert_eq!(hold.reconnects(), 2);
    assert!(woke(&issue).await);
    assert!(issue.reconnected());
    let [status] = hub.statuses().try_into().expect("one repository");
    let heard = BTreeMap::new();
    assert_eq!(status.status, Status::Listening { since: 200, heard });
}

/// A part looks every 60 s while its repository's subscription is down, and between 5 and 10
/// minutes while it is up, the same for the same part each time and spread across parts; once
/// the subscription drops, it is back to 60 s.
#[test]
fn a_part_looks_every_minute_while_down_and_every_5_to_10_minutes_while_up() {
    assert_eq!(
        look_interval(false, "octo/repo#12"),
        Duration::from_secs(60)
    );
    let up: Vec<Duration> = (0..50)
        .map(|n| look_interval(true, &format!("octo/repo#{n}")))
        .collect();
    assert!(
        up.iter()
            .all(|every| (LOOK_UP_MIN..=LOOK_UP_MAX).contains(every))
    );
    assert!(up.iter().any(|every| *every != up[0]));
    assert_eq!(look_interval(true, "octo/repo#1"), up[1]);

    let hub = Hub::default();
    let hold = hub.hold("octo/repo");
    assert_eq!(hold.look_every("octo/repo#1"), LOOK_DOWN);
    hub.connected("octo/repo", 100);
    assert_eq!(hold.look_every("octo/repo#1"), up[1]);
    hub.looking("octo/repo", Why::Disconnected, None);
    assert_eq!(hold.look_every("octo/repo#1"), LOOK_DOWN);
}

/// A repository's subscription runs while any hold on it is kept, a subscription's included,
/// and stops once none is: the web API then shows it no more. Until it connects, it looks and
/// says why, as the web API shows it: not started on github.com, or its host's reason.
#[test]
fn a_subscription_stops_once_no_hold_is_left_and_says_why_it_looks() {
    let hub = Hub::default();
    let hold = hub.hold("octo/repo");
    let sub = hold.subscribe(CHECKS, Subject::PullRequest(1));
    let ghe = hub.hold("octo.ghe.com/octo/repo");
    drop(hold);
    hub.looking("octo/repo", Why::NoExtension, None);
    let shown = serde_json::to_value(hub.statuses()).expect("it serializes");
    assert_eq!(
        shown,
        json!([
            {
                "repo": "github.com/octo/repo", "state": "looking", "why": "no_extension",
                "says": "gh has no webhook extension",
                "fix": "gh extension install cli/gh-webhook", "holders": 1, "reconnects": 0,
            },
            {
                "repo": "octo.ghe.com/octo/repo", "state": "looking", "why": "ghe_com",
                "says": Why::GheCom.says(), "holders": 1, "reconnects": 0,
            },
        ])
    );
    drop(sub);
    drop(ghe);
    assert!(hub.statuses().is_empty());
    assert_eq!(hub.publish(&checks_done("octo/repo", &[1], "abc")), 0);
}
