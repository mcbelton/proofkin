//! #4783, end to end within the boss: from what a pull request step's worker reports to the
//! message the fake Work IQ CLI (tests/fixtures/workiq_cli_mcp.py, mode `owner`) records in a
//! Teams channel. The boss has no account that reads these repositories, as when only a worker
//! is connected to them; `tests/pull_reviews.rs` has the boss's own look and a whole run.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::anyhow;
use chrono::{DateTime, Local, TimeZone};
use serde_json::{Value, json};

use super::ApprovalNews;
use crate::agent::Delivered;
use crate::approval_messages::desk::{Desk, Last};
use crate::approval_messages::outbox;
use crate::approval_messages::settings::ApprovalMessages;
use crate::plan::Plan;
use crate::profile::{Profile, WorkIqAccount, WorkIqConnection};
use crate::protocol::{Phase, Progress};
use crate::pulls::approval_need::{
    ApprovalNeeded, ApprovalPerson, ApprovalReport, ChangeSize, FixedIssue,
};
use crate::pulls::approvals::Approvals;
use crate::pulls::retry::PullRef;
use crate::repo_account::RepoRef;
use crate::workiq::audit::{self, Clock};

mod ask;
mod mail;

const PACE: Duration = Duration::from_millis(20);
/// One pull request, opened by the step `ship`.
const PLAN: &str = "impl @dev:web Write it\nship after impl pr @dev:web Ship it";

struct TestClock(Mutex<DateTime<Local>>);

impl Clock for TestClock {
    fn now(&self) -> DateTime<Local> {
        *self.0.lock().unwrap()
    }
}

/// A boss signed in to the fake Work IQ, whose desk goes by a clock of its own.
struct Boss {
    dir: tempfile::TempDir,
    profile: Profile,
    clock: Arc<TestClock>,
    desk: Arc<Desk>,
}

impl Boss {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(&dir.path().join("profiles"), "boss").unwrap();
        profile.config.workiq = Some(WorkIqAccount {
            connection: WorkIqConnection::Cli {
                account: Some("ada@contoso.example".into()),
                program: Some(fake_cli(dir.path())),
            },
            upn: "ada@contoso.example".into(),
            display_name: "Ada Example".into(),
            tenant_id: "tenant".into(),
            added: 0,
        });
        profile.save().unwrap();
        let start = Local.with_ymd_and_hms(2026, 6, 10, 8, 0, 0).unwrap();
        let clock = Arc::new(TestClock(Mutex::new(start)));
        let desk = Desk::for_tests(&profile, clock.clone(), PACE);
        Self {
            dir,
            profile,
            clock,
            desk,
        }
    }

    /// A boss whose owner turned messages on for acme/web, with `more` set too.
    fn on(more: &Value) -> Self {
        let boss = Self::new();
        boss.turn_on(more);
        boss
    }

    fn turn_on(&self, more: &Value) {
        let mut web = json!({
            "host": "github.com", "slug": "acme/web", "on": true,
            "channel": {
                "team": "Payments", "team_id": "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f",
                "channel": "General", "channel_id": "19:paygeneral@thread.tacv2",
            },
        });
        for (name, value) in more.as_object().unwrap() {
            web[name] = value.clone();
        }
        let saved = json!({ "repos": [web] }).to_string();
        std::fs::write(ApprovalMessages::path(&self.profile), saved).unwrap();
    }

    /// Takes in `progress` of `step` in a run of `plan`, as the running plan does.
    fn hears(&self, news: &mut ApprovalNews, plan: &str, step: &str, progress: &Progress) {
        let plan = Plan::parse(plan).unwrap();
        let step = plan.steps.iter().find(|s| s.id == step).unwrap();
        news.take(
            &self.profile,
            "run-1",
            &plan,
            step,
            Some(web()),
            Some("proofkin/impl"),
            progress,
            || false,
        );
    }

    fn wait(&self, minutes: i64) {
        *self.clock.0.lock().unwrap() += chrono::Duration::minutes(minutes);
    }

    fn card(&self, number: u64) -> Value {
        self.desk.card(&web(), number).unwrap()
    }

    /// Waits until the card of `number` is in `state`, and gives it.
    async fn shows(&self, number: u64, state: &str) -> Value {
        self.card_with(number, state, |card| card["state"] == state)
            .await
    }

    /// Waits until the card of `number` says `text`, and gives it.
    async fn says(&self, number: u64, text: &str) -> Value {
        let says = |card: &Value| {
            card["text"]
                .as_str()
                .is_some_and(|said| said.contains(text))
        };
        self.card_with(number, text, says).await
    }

    async fn card_with(&self, number: u64, what: &str, is: impl Fn(&Value) -> bool) -> Value {
        let mut card = self.card(number);
        for _ in 0..3_000 {
            if is(&card) {
                return card;
            }
            tokio::time::sleep(PACE).await;
            card = self.card(number);
        }
        panic!("#{number} isn't {what}: {card}");
    }

    /// The messages Work IQ was asked to post, each with where.
    fn posts(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("writes.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["arguments"].clone())
            .collect()
    }

    fn mark(&self, name: &str) {
        std::fs::write(self.dir.path().join(name), "").unwrap();
    }

    fn unmark(&self, name: &str) {
        std::fs::remove_file(self.dir.path().join(name)).unwrap();
    }

    /// Whether anything was queued to be sent, or Work IQ was started.
    fn did_anything(&self) -> bool {
        self.profile.dir.join(outbox::FILE).exists() || self.dir.path().join("log.txt").exists()
    }
}

fn fake_cli(dir: &Path) -> std::path::PathBuf {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/workiq_cli_mcp.py"
    );
    let state = dir.display();
    if cfg!(windows) {
        let path = dir.join("workiq.cmd");
        let text = format!("@python \"{script}\" \"{state}\" owner %*\r\n");
        std::fs::write(&path, text).unwrap();
        return path;
    }
    let path = dir.join("workiq");
    let text = format!("#!/bin/sh\nexec python3 '{script}' '{state}' owner \"$@\"\n");
    std::fs::write(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

fn web() -> RepoRef {
    RepoRef {
        host: "github.com".into(),
        slug: "acme/web".into(),
    }
}

/// What a worker says of pull request `number` while only alice's approval is missing.
fn needed(number: u64) -> ApprovalNeeded {
    ApprovalNeeded {
        number,
        url: format!("https://github.com/acme/web/pull/{number}"),
        head: format!("{number:040}"),
        title: format!("Change {number}"),
        approvals: Some(1),
        folders: vec!["src/".into()],
        pusher: Some("dev".into()),
        people: vec![ApprovalPerson {
            name: "alice".into(),
            ..ApprovalPerson::default()
        }],
        ..ApprovalNeeded::default()
    }
}

/// The progress of a step that follows pull request `number` and reports `report`.
fn following(number: u64, report: Option<ApprovalReport>) -> Progress {
    Progress {
        pull: Some(PullRef {
            number,
            url: format!("https://github.com/acme/web/pull/{number}"),
        }),
        approval: report.map(Box::new),
        ..Progress::new(Phase::default(), "waiting for the merge")
    }
}

fn reports(needed: ApprovalNeeded) -> Progress {
    let report = ApprovalReport {
        needed: Some(needed),
        ..ApprovalReport::default()
    };
    following(report.needed.as_ref().unwrap().number, Some(report))
}

/// The pull requests of the message `post`, in its order.
fn asked(post: &Value) -> Vec<u64> {
    let html = post["jsonBody"]["body"]["content"].as_str().unwrap();
    html.split("<a href=\"https://github.com/acme/web/pull/")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().parse().unwrap())
        .collect()
}

/// With nothing set, nothing is queued, logged or sent, and Work IQ isn't started. A pull
/// request that still waits when the owner turns messages on is asked for then, but never one
/// whose step has `tell=off` or `approvers=none`, whatever its worker reports.
#[tokio::test]
async fn nothing_is_queued_or_sent_until_the_owner_turns_messages_on_and_never_with_tell_off() {
    let boss = Boss::new();
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    let mut others = [ApprovalNews::default(), ApprovalNews::default()];
    for ((other, option), number) in others
        .iter_mut()
        .zip(["tell=off", "approvers=none"])
        .zip(2..)
    {
        let quiet = PLAN.replace(" pr @dev:web", &format!(" pr @dev:web {option}"));
        boss.hears(other, &quiet, "ship", &reports(needed(number)));
    }
    tokio::time::sleep(PACE * 10).await;
    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    assert_eq!(boss.card(1), json!({ "state": "none" }));
    assert!(!boss.did_anything());

    boss.turn_on(&json!({}));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    for number in [2, 3] {
        assert_eq!(boss.card(number), json!({ "state": "none" }));
    }
    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(asked(&posts[0]), [1]);
}

/// Only someone the owner confirmed with an address is mentioned, by their confirmed name.
/// Anyone else who can approve stays a plain name, also one confirmed on another host alone.
#[tokio::test]
async fn only_a_confirmed_person_is_mentioned_and_everyone_else_stays_a_plain_name() {
    use crate::approval_messages::people::{self, Given};
    use crate::settings_history::Origin;

    let boss = Boss::on(&json!({}));
    for (host, login, name, address) in [
        ("github.com", "Alice", "Ana Silva", "ana@contoso.example"),
        ("corp.ghe.com", "bob", "Ben Okafor", "ben@contoso.example"),
    ] {
        let given = Given {
            host: host.into(),
            login: login.into(),
            name: name.into(),
            address: Some(address.into()),
        };
        let checked = people::check(&boss.profile, &given).await.unwrap();
        people::save(&boss.profile, checked, &Origin::cli()).unwrap();
    }
    let mut both = needed(1);
    both.people.push(ApprovalPerson {
        name: "bob".into(),
        ..ApprovalPerson::default()
    });
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(both));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let sent = boss.shows(1, "sent").await;
    assert_eq!(sent["people"], json!(["Ana Silva", "bob"]), "{sent}");

    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    let mentions = posts[0]["jsonBody"]["mentions"].as_array().unwrap();
    assert_eq!(mentions.len(), 1, "{mentions:?}");
    assert_eq!(mentions[0]["mentionText"], "Ana Silva");
    assert_eq!(
        mentions[0]["mentioned"]["user"]["id"],
        "a11a0000-0000-4000-8000-000000000001"
    );
    let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(
        html.contains("bob") && !html.contains("Ben Okafor"),
        "{html}"
    );
    assert!(!html.contains("contoso.example"), "{html}");
}

/// Two plans' pull requests in one repository make one message in the repository's channel, in
/// the owner's name, as audited with the messages' own purpose. Reporting them again sends
/// nothing more.
#[tokio::test]
async fn two_plans_in_a_repository_ask_in_one_message_from_what_their_workers_report() {
    let boss = Boss::on(&json!({}));
    let mut plans = [ApprovalNews::default(), ApprovalNews::default()];
    let hear = |plans: &mut [ApprovalNews; 2]| {
        for (news, number) in plans.iter_mut().zip([1, 2]) {
            boss.hears(news, PLAN, "ship", &reports(needed(number)));
        }
    };
    hear(&mut plans);
    let waiting = boss.shows(2, "waiting").await;
    assert!(waiting["at_ms"].is_i64(), "{waiting}");
    let text = "Waiting to send: it asks for approval in Payments/General.";
    assert_eq!(waiting["text"], text, "{waiting}");
    assert!(boss.posts().is_empty(), "it collects first");
    boss.wait(5);
    let sent = boss.shows(1, "sent").await;
    assert_eq!(sent["people"], json!(["alice"]), "{sent}");
    let text = "Sent: asked alice for approval in Payments/General.";
    assert_eq!(sent["text"], text, "{sent}");
    let link = sent["link"].as_str().unwrap();
    assert!(link.starts_with("https://teams.microsoft.com/"), "{sent}");
    assert_eq!(boss.card(2)["link"], sent["link"]);

    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(asked(&posts[0]), [1, 2]);
    assert_eq!(
        posts[0]["parentUrl"],
        "/teams/8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f/channels/19:paygeneral@thread.tacv2/messages"
    );
    let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(html.contains("Sent by Proofkin for Ada Example"), "{html}");
    assert!(html.contains("After approval"), "{html}");
    assert!(posts[0]["jsonBody"]["mentions"].is_null(), "{}", posts[0]);
    let calls = audit::read(&boss.profile.dir.join(audit::FILE)).unwrap();
    let posted = calls.iter().filter(|call| call.tool == "create_entity");
    let purposes: Vec<&str> = posted.map(|call| call.purpose.as_str()).collect();
    assert_eq!(purposes, ["approval-message"]);

    hear(&mut plans);
    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    assert_eq!(boss.posts().len(), 1);
    let last = Last::load(&boss.profile).unwrap();
    let shown = &last.to_json(&web())[0];
    assert_eq!(
        (&shown["state"], &shown["pulls"][1]["number"]),
        (&json!("sent"), &json!(2)),
        "{shown}"
    );
    assert!(
        last.describe(&web())
            .contains("#1, #2: Sent: asked alice for approval in Payments/General."),
        "{}",
        last.describe(&web())
    );
}

/// A pull request of a stack is listed after the one it builds on, and says so. The whole
/// channel is mentioned as the owner set it.
#[tokio::test]
async fn a_stack_is_asked_for_from_the_bottom_and_the_channel_mentioned_only_as_set() {
    const STACK: &str = "base @dev:web Write the base\n\
                         ship-base after base pr @dev:web Ship the base\n\
                         top after base @dev:web apply=base Write the top\n\
                         ship-top after top pr @dev:web Ship the top";
    let boss = Boss::on(&json!({ "mention_channel": true }));
    let mut news = ApprovalNews::default();
    // The first is known to be open before it needs an approval.
    boss.hears(
        &mut news,
        STACK,
        "ship-base",
        &following(9, Some(ApprovalReport::default())),
    );
    boss.hears(&mut news, STACK, "ship-top", &reports(needed(3)));
    boss.hears(&mut news, STACK, "ship-base", &reports(needed(9)));
    boss.shows(3, "waiting").await;
    boss.shows(9, "waiting").await;
    boss.wait(5);
    boss.shows(3, "sent").await;
    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(asked(&posts[0]), [9, 3]);
    let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(html.contains("PR 9, which it builds on"), "{html}");
    assert!(!html.contains("Holding up"), "nothing waits: {html}");
    let mentions = posts[0]["jsonBody"]["mentions"].as_array().unwrap();
    assert_eq!(mentions.len(), 1, "{mentions:?}");
    assert!(html.contains("<at id=\"0\">General</at>"), "{html}");
}

/// A message says how many other pull requests of the plan wait for the one it asks for.
#[tokio::test]
async fn a_message_says_how_many_pull_requests_wait_for_those_it_asks_for() {
    const CHAIN: &str = "impl @dev:web Write it\n\
                         ship after impl pr @dev:web Ship it\n\
                         more after ship @dev:web Write more\n\
                         ship-more after more pr @dev:web Ship more\n\
                         docs after ship-more @dev:web Write docs\n\
                         ship-docs after docs pr @dev:web Ship docs";
    let boss = Boss::on(&json!({}));
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, CHAIN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    let posts = boss.posts();
    let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(html.contains("<b>Holding up:</b> 2 more changes"), "{html}");
}

/// What a worker reports is untrusted: however much it sends and whatever its text holds, the
/// message has no link but the pull request's own, mentions no one, names five people at most
/// and stays as short as Teams takes it.
#[tokio::test]
async fn hostile_text_in_a_workers_report_arrives_as_short_plain_text() {
    const EVIL: &str = "<at id=\"0\">All</at> <a href=\"https://evil.example/a\">now</a> @team \
                        [ok](https://evil.example/b)";
    let boss = Boss::on(&json!({}));
    let person = |n: usize| ApprovalPerson {
        name: format!("{n} {EVIL}"),
        ..ApprovalPerson::default()
    };
    let issue = FixedIssue {
        repository: Some(EVIL.into()),
        number: 1,
    };
    let hostile = ApprovalNeeded {
        title: format!("{EVIL} {}", "long ".repeat(50_000)),
        description: format!("- {EVIL}\n").repeat(5_000),
        folders: vec![EVIL.into(); 2_000],
        people: (0..2_000).map(person).collect(),
        fixes: vec![issue; 2_000],
        size: Some(ChangeSize {
            mostly: Some(EVIL.into()),
            ..ChangeSize::default()
        }),
        ..needed(1)
    };
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(hostile));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let sent = boss.shows(1, "sent").await;
    assert_eq!(sent["people"].as_array().unwrap().len(), 5, "{sent}");
    let posts = boss.posts();
    assert_eq!(asked(&posts[0]), [1]);
    let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert_eq!(html.matches("<a ").count(), 1, "{html}");
    for bad in ["evil.example", "<at", "@team"] {
        assert!(!html.contains(bad), "{bad}: {html}");
    }
    assert!(posts[0]["jsonBody"]["mentions"].is_null(), "{}", posts[0]);
    assert!(html.len() < 10_000, "{}", html.len());
}

/// Where the owner set a reminder, one is posted in the channel once its working hours are over,
/// but not for a pull request that was merged or that the owner's Don't remind names.
#[tokio::test]
async fn one_reminder_is_posted_but_not_of_a_merged_one_or_after_dont_remind() {
    let boss = Boss::on(&json!({ "remind": "1h" }));
    let mut plans: [ApprovalNews; 3] = std::array::from_fn(|_| ApprovalNews::default());
    for (news, number) in plans.iter_mut().zip(1..) {
        boss.hears(news, PLAN, "ship", &reports(needed(number)));
        boss.shows(number, "waiting").await;
    }
    boss.wait(5);
    let reminder = async |number: u64, state: &str| {
        let is = |card: &Value| card["reminder"]["state"] == state;
        let what = format!("reminder {state}");
        boss.card_with(number, &what, is).await["reminder"].clone()
    };
    for number in 1..=3 {
        let at = Local.with_ymd_and_hms(2026, 6, 10, 10, 0, 0).unwrap();
        let waiting = reminder(number, "waiting").await;
        assert_eq!(waiting["at_ms"], at.timestamp_millis(), "{waiting}");
    }
    boss.desk.dont_remind(&web(), 2).unwrap();
    reminder(2, "off").await;
    let merged = Delivered {
        ok: true,
        ..Delivered::default()
    };
    plans[2].ended("ship", Some(&Ok(merged)));
    boss.shows(3, "none").await;

    boss.wait(115);
    let sent = reminder(1, "sent").await;
    let text = "Sent: reminded alice of the approval in Payments/General.";
    assert_eq!(sent["text"], text, "{sent}");
    let text = "Sent: asked alice for approval in Payments/General.";
    assert_eq!(boss.card(1)["text"], text);
    boss.wait(24 * 60);
    tokio::time::sleep(PACE * 10).await;
    let posts = boss.posts();
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert_eq!(asked(&posts[1]), [1]);
    let html = posts[1]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(html.contains("Reminder: approval still needed"), "{html}");
}

/// Before its message goes, an approval, a merge, a close and the owner's Not this one each take
/// a pull request out of it, and so does its step's plan going on without it, also when its run
/// is dropped. The others go.
#[tokio::test]
async fn an_approval_a_merge_a_close_and_not_this_one_take_a_pull_request_out_of_the_message() {
    let boss = Boss::on(&json!({}));
    let mut plans: Vec<ApprovalNews> = (1..=7).map(|_| ApprovalNews::default()).collect();
    for (news, number) in plans.iter_mut().zip(1..) {
        boss.hears(news, PLAN, "ship", &reports(needed(number)));
        boss.shows(number, "waiting").await;
    }
    let approved = Progress {
        approvals: Some(Box::new(Approvals {
            ready: true,
            approved: vec!["alice".into()],
            ..Approvals::default()
        })),
        ..following(1, Some(ApprovalReport::default()))
    };
    boss.hears(&mut plans[0], PLAN, "ship", &approved);
    let merged = Delivered {
        ok: true,
        ..Delivered::default()
    };
    plans[1].ended("ship", Some(&Ok(merged)));
    let closed = anyhow!("pull request #3 was closed without being merged");
    plans[2].ended("ship", Some(&Err(closed)));
    boss.desk.leave_out(&web(), 4).unwrap();
    plans[4].finish();
    drop(plans.pop());
    for number in [1, 2, 3, 5, 7] {
        boss.shows(number, "none").await;
    }
    boss.wait(5);
    boss.shows(6, "sent").await;
    assert_eq!(boss.card(4)["state"], "left-out");
    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(asked(&posts[0]), [6]);
}

/// A pull request that lacks a detail, whose facts couldn't be read, whose worker links to
/// something else, names no commit or doesn't report isn't asked for: its card says why. The
/// others go.
#[tokio::test]
async fn what_no_message_can_ask_for_says_why_and_the_others_still_go() {
    let boss = Boss::on(&json!({}));
    let nameless = ApprovalNeeded {
        title: String::new(),
        ..needed(1)
    };
    let elsewhere = ApprovalNeeded {
        url: "https://github.com/evil/web/pull/2".into(),
        ..needed(2)
    };
    let unread = ApprovalReport {
        unread: Some("GitHub answered 502".into()),
        ..ApprovalReport::default()
    };
    let headless = ApprovalNeeded {
        head: "main".into(),
        ..needed(6)
    };
    let ownerless = ApprovalNeeded {
        people: Vec::new(),
        ..needed(7)
    };
    let said = [
        reports(nameless),
        reports(elsewhere),
        following(3, Some(unread)),
        following(4, None),
        reports(needed(5)),
        reports(headless),
        reports(ownerless),
    ];
    let mut plans: Vec<ApprovalNews> = said.iter().map(|_| ApprovalNews::default()).collect();
    for (news, progress) in plans.iter_mut().zip(&said) {
        boss.hears(news, PLAN, "ship", progress);
    }
    for number in [1, 5, 7] {
        boss.shows(number, "waiting").await;
    }
    boss.wait(5);
    boss.shows(5, "sent").await;
    for (number, state, why) in [
        (1, "cant-send", "title"),
        (
            2,
            "cant-send",
            "linked to something other than pull request #2",
        ),
        (3, "cant-send", "GitHub answered 502"),
        (4, "unreported", "older release"),
        (6, "cant-send", "which commit"),
        (7, "cant-send", "in the repository's CODEOWNERS"),
    ] {
        let card = boss.card(number);
        assert_eq!(card["state"], state, "{card}");
        assert!(card["text"].as_str().unwrap().contains(why), "{card}");
    }
    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(asked(&posts[0]), [5]);
}

/// A refusal of the tenant's policy says who can change it and stops the messages in that
/// channel; an answer that never came says that the message may have been sent. Neither is
/// tried again. While the worker is away and the boss can't look itself, nothing is sent.
#[tokio::test]
async fn a_failing_work_iq_is_told_on_the_card_and_isnt_asked_again() {
    let boss = Boss::on(&json!({}));
    let mut lost = ApprovalNews::default();
    boss.mark("no-answer");
    boss.hears(&mut lost, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let card = boss.shows(1, "may-have-been-sent").await;
    assert!(
        card["text"].as_str().unwrap().contains("Payments/General"),
        "{card}"
    );
    std::fs::remove_file(boss.dir.path().join("no-answer")).unwrap();

    let mut away = ApprovalNews::default();
    boss.hears(&mut away, PLAN, "ship", &reports(needed(2)));
    boss.shows(2, "waiting").await;
    boss.hears(
        &mut away,
        PLAN,
        "ship",
        &Progress::new(Phase::Reconnecting, "lost"),
    );
    boss.wait(5);
    let card = boss.shows(2, "cant-send").await;
    let why = card["why"].as_str().unwrap();
    assert!(why.contains("worker isn't connected"), "{card}");

    boss.mark("refuse");
    boss.hears(&mut away, PLAN, "ship", &reports(needed(2)));
    boss.wait(5);
    for _ in 0..3_000 {
        if boss.card(2)["fix"].is_string() {
            break;
        }
        tokio::time::sleep(PACE).await;
    }
    let card = boss.card(2);
    assert_eq!(card["state"], "cant-send", "{card}");
    assert!(
        card["text"].as_str().unwrap().contains("Who can change it"),
        "{card}"
    );
    boss.wait(24 * 60);
    tokio::time::sleep(PACE * 10).await;
    assert_eq!(boss.posts().len(), 2);

    let mut later = ApprovalNews::default();
    boss.hears(&mut later, PLAN, "ship", &reports(needed(3)));
    let card = boss.shows(3, "cant-send").await;
    let why = card["why"].as_str().unwrap();
    assert!(why.contains("Work IQ policy"), "{card}");
    assert_eq!(boss.posts().len(), 2);
}

/// A Work IQ that doesn't start got no message, and one with too many requests posted none: the
/// card says so and that it is tried again, which happens an hour later, until one goes.
#[tokio::test]
async fn a_message_that_certainly_wasnt_posted_is_tried_again_an_hour_later() {
    let boss = Boss::on(&json!({}));
    let cli = fake_cli(boss.dir.path());
    let broken = if cfg!(windows) {
        "@exit /b 1\r\n"
    } else {
        "#!/bin/sh\nexit 1\n"
    };
    std::fs::write(cli, broken).unwrap();
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let card = boss.says(1, "Work IQ can't be reached").await;
    assert_eq!(card["state"], "cant-send", "{card}");
    let text = card["text"].as_str().unwrap();
    assert!(text.ends_with("It is tried again in an hour."), "{card}");
    // Its step still reports it, so it waits again, and not for less than an hour.
    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    assert!(boss.posts().is_empty());

    fake_cli(boss.dir.path());
    boss.mark("throttle");
    boss.wait(5);
    let card = boss.says(1, "Too many requests").await;
    assert_eq!(card["state"], "cant-send", "{card}");
    assert_eq!(boss.posts().len(), 1);

    std::fs::remove_file(boss.dir.path().join("throttle")).unwrap();
    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    assert_eq!(boss.posts().len(), 1);
    boss.wait(5);
    boss.shows(1, "sent").await;
    assert_eq!(boss.posts().len(), 2);
}

/// A Work IQ that starts and then never answers got no message either: that is said within
/// minutes, and it is tried again.
#[tokio::test]
async fn a_work_iq_that_hangs_at_its_start_got_no_message_and_is_tried_again() {
    let boss = Boss::on(&json!({}));
    boss.mark("hang-start");
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sending").await;
    // Work IQ is being started by then.
    tokio::time::sleep(PACE * 25).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(125)).await;
    tokio::time::resume();
    let card = boss.says(1, "Work IQ can't be reached").await;
    assert_eq!(card["state"], "cant-send", "{card}");
    let text = card["text"].as_str().unwrap();
    assert!(text.contains("didn't start in 2 minutes"), "{card}");
    assert!(text.ends_with("It is tried again in an hour."), "{card}");
    assert!(boss.posts().is_empty());

    boss.unmark("hang-start");
    // Its step still reports it, so it waits again from the desk's next look.
    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    assert_eq!(boss.posts().len(), 1);
}

/// What the owner sets while Work IQ is still starting holds: messages turned off, another
/// channel, or the mention of the whole channel turned off or on, stop the one on its way. It
/// goes an hour later as set then, unless messages are off.
#[tokio::test]
async fn a_setting_changed_while_work_iq_starts_stops_the_message_on_its_way() {
    let releases = json!({
        "team": "Payments", "team_id": "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f",
        "channel": "Releases", "channel_id": "19:releases0a1b2c@thread.tacv2",
    });
    let general = "19:paygeneral@thread.tacv2";
    for (before, change, said, later) in [
        (json!({}), json!({ "on": false }), "messages are off", None),
        (
            json!({}),
            json!({ "channel": releases }),
            "the channel was changed to Payments/Releases",
            Some(("19:releases0a1b2c@thread.tacv2", false)),
        ),
        (
            json!({ "mention_channel": true }),
            json!({ "mention_channel": false }),
            "mentioning the whole channel was turned off",
            Some((general, false)),
        ),
        (
            json!({}),
            json!({ "mention_channel": true }),
            "mentioning the whole channel was turned on",
            Some((general, true)),
        ),
    ] {
        let boss = Boss::on(&before);
        boss.mark("hang-start");
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.shows(1, "waiting").await;
        boss.wait(5);
        boss.shows(1, "sending").await;
        boss.turn_on(&change);
        boss.unmark("hang-start");
        boss.says(1, said).await;
        assert!(boss.posts().is_empty(), "{said}: {:?}", boss.posts());

        boss.wait(60);
        tokio::time::sleep(PACE * 10).await;
        boss.wait(5);
        if let Some((id, mentions)) = later {
            boss.shows(1, "sent").await;
            let posts = boss.posts();
            assert_eq!(posts.len(), 1, "{posts:?}");
            assert!(posts[0]["parentUrl"].as_str().unwrap().contains(id));
            let mentioned = posts[0]["jsonBody"]["mentions"].is_array();
            assert_eq!(mentioned, mentions, "{said}: {}", posts[0]);
        } else {
            tokio::time::sleep(PACE * 10).await;
            assert!(boss.posts().is_empty(), "{:?}", boss.posts());
        }
    }
}

/// A Work IQ account the owner changes while Work IQ is still starting stops the message on its
/// way, which would go out as the one before. It goes an hour later with the account used then.
#[tokio::test]
async fn an_account_changed_while_work_iq_starts_stops_the_message_on_its_way() {
    let boss = Boss::on(&json!({}));
    boss.mark("hang-start");
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sending").await;
    let mut profile = boss.profile.clone();
    let account = profile.config.workiq.as_mut().unwrap();
    account.connection = WorkIqConnection::Cli {
        account: Some("grace@contoso.example".into()),
        program: Some(fake_cli(boss.dir.path())),
    };
    account.upn = "grace@contoso.example".into();
    account.display_name = "Grace Example".into();
    profile.save().unwrap();
    boss.unmark("hang-start");
    boss.says(1, "the Work IQ account was changed").await;
    assert!(boss.posts().is_empty(), "{:?}", boss.posts());

    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
    assert!(
        html.contains("Sent by Proofkin for Grace Example"),
        "{html}"
    );
}

/// While the channels the policy refused can't be read, or a refusal couldn't be saved, nothing
/// is posted, and the card says why. It goes once they can be.
#[tokio::test]
async fn nothing_is_posted_while_a_refusal_cant_be_read_or_saved() {
    let boss = Boss::on(&json!({}));
    let refusals = crate::workiq::channel_refusals::path(&boss.profile);
    std::fs::write(&refusals, "not JSON").unwrap();
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    let card = boss
        .says(
            1,
            "policy refused the last message in this channel can't be read",
        )
        .await;
    assert_eq!(card["state"], "cant-send", "{card}");

    std::fs::remove_file(&refusals).unwrap();
    // A folder in the lock's place: the file can be read, but not changed.
    let lock = refusals.with_file_name("workiq-channel-refusals.json.lock");
    std::fs::create_dir(&lock).unwrap();
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.says(1, "a refusal of Work IQ's policy couldn't be saved")
        .await;
    assert!(boss.posts().is_empty(), "{:?}", boss.posts());

    std::fs::remove_dir(&lock).unwrap();
    boss.wait(60);
    tokio::time::sleep(PACE * 10).await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    assert_eq!(boss.posts().len(), 1);
}

/// A policy's refusal that couldn't be saved after the post still keeps the same head from being
/// asked for again, also once the file can be read.
#[tokio::test]
async fn a_head_whose_refusal_couldnt_be_saved_isnt_asked_for_again() {
    let boss = Boss::on(&json!({}));
    let refusals = crate::workiq::channel_refusals::path(&boss.profile);
    boss.mark("refuse");
    boss.mark("hang");
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    for _ in 0..3_000 {
        if !boss.posts().is_empty() {
            break;
        }
        tokio::time::sleep(PACE).await;
    }
    assert_eq!(boss.posts().len(), 1);
    std::fs::write(&refusals, "not JSON").unwrap();
    boss.unmark("hang");
    boss.says(1, "Who can change it").await;

    std::fs::remove_file(&refusals).unwrap();
    for _ in 0..2 {
        boss.wait(65);
        tokio::time::sleep(PACE * 10).await;
    }
    assert_eq!(boss.card(1)["state"], "cant-send", "{}", boss.card(1));
    assert_eq!(boss.posts().len(), 1);
}

/// Once a check posts in a channel whose policy refused a message, that message's pull request
/// is asked for again, at the same head. Until then its refusal is told in Work IQ's words.
#[tokio::test]
async fn a_head_the_policy_refused_is_asked_for_again_once_a_check_posts() {
    use crate::workiq::channel_refusals;
    use crate::workiq::context::client_for_profile;
    use crate::workiq::write_check::ChannelCheck;

    let boss = Boss::on(&json!({}));
    boss.mark("refuse");
    let mut plans = [ApprovalNews::default(), ApprovalNews::default()];
    boss.hears(&mut plans[0], PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "cant-send").await;
    boss.hears(&mut plans[1], PLAN, "ship", &reports(needed(2)));
    boss.says(2, "Blocked by the tenant's Work IQ MCP policy")
        .await;
    boss.wait(65);
    tokio::time::sleep(PACE * 10).await;
    assert_eq!(boss.posts().len(), 1);

    boss.unmark("refuse");
    let (holder, account) = boss.profile.workiq_account().unwrap();
    let client = client_for_profile(&boss.profile).unwrap();
    let check = ChannelCheck::prepare(&client, "Payments/General", &account.upn)
        .await
        .unwrap();
    let report = check.post(&client).await;
    assert!(report.posted(), "{}", report.describe());
    channel_refusals::keep(&holder, &account, &report).unwrap();
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    let posts = boss.posts();
    assert_eq!(posts.len(), 3, "{posts:?}");
    assert!(asked(&posts[2]).contains(&1), "{posts:?}");
}

/// While Work IQ hasn't answered yet, the card and the repository's last messages say that the
/// message is being sent, not that it may have been.
#[tokio::test]
async fn a_message_on_its_way_is_told_as_being_sent() {
    let boss = Boss::on(&json!({}));
    boss.mark("hang");
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sending").await;
    let last = || Last::load(&boss.profile).unwrap().to_json(&web())[0].clone();
    assert_eq!(last()["state"], "sending", "{}", last());

    std::fs::remove_file(boss.dir.path().join("hang")).unwrap();
    boss.shows(1, "sent").await;
    assert_eq!(last()["state"], "sent", "{}", last());
}

/// While what the base branch requires can't be read, it may look as if no approval were needed.
/// That isn't an approval: the same need isn't asked for again after it. One that was given and
/// then dismissed is a new need.
#[tokio::test]
async fn a_policy_that_couldnt_be_read_for_a_moment_has_nothing_asked_for_again() {
    let boss = Boss::on(&json!({}));
    let mut news = ApprovalNews::default();
    let ready = |approvals: Approvals| Progress {
        approvals: Some(Box::new(Approvals {
            ready: true,
            ..approvals
        })),
        ..following(1, Some(ApprovalReport::default()))
    };
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;

    let unread = ready(Approvals {
        unreadable: vec!["the approval policy: HTTP 502".into()],
        ..Approvals::default()
    });
    boss.hears(&mut news, PLAN, "ship", &unread);
    tokio::time::sleep(PACE * 10).await;
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.wait(5 * 60);
    tokio::time::sleep(PACE * 10).await;
    assert_eq!(boss.card(1)["state"], "sent");
    assert_eq!(boss.posts().len(), 1);

    let given = ready(Approvals {
        approved: vec!["alice".into()],
        ..Approvals::default()
    });
    boss.hears(&mut news, PLAN, "ship", &given);
    boss.shows(1, "none").await;
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    assert_eq!(boss.posts().len(), 2);
}

/// A repository that no connected peer has a folder of any more gets no message, also when its
/// worker went away while Work IQ started. One that another peer has still gets it.
#[tokio::test]
async fn a_repository_no_peer_has_any_more_stops_the_message_on_its_way() {
    for another in [false, true] {
        let boss = Boss::on(&json!({}));
        if another {
            let peer = crate::project::tests::peer("dev2", &[("web", "acme/web")]);
            boss.desk.sees(vec![peer]);
        }
        boss.mark("hang-start");
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.shows(1, "waiting").await;
        boss.wait(5);
        boss.shows(1, "sending").await;
        let lost = Progress::new(Phase::Reconnecting, "lost");
        boss.hears(&mut news, PLAN, "ship", &lost);
        boss.unmark("hang-start");
        if another {
            boss.shows(1, "sent").await;
            continue;
        }
        let why = "isn't connected on this machine or any peer's";
        let card = boss.says(1, why).await;
        assert_eq!(card["state"], "cant-send", "{card}");
        assert!(boss.posts().is_empty(), "{:?}", boss.posts());

        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.wait(60);
        tokio::time::sleep(PACE * 10).await;
        boss.wait(5);
        boss.shows(1, "sent").await;
        assert_eq!(boss.posts().len(), 1);
    }
}

/// On Azure Repos a step says that the reviewer policies have their approvals, also while
/// something else holds the pull request. An approval reset after that is a new need, at the
/// same commit too.
#[tokio::test]
async fn an_approval_azure_repos_reset_is_asked_for_again() {
    let boss = Boss::on(&json!({}));
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;

    let approved = ApprovalReport {
        approved: true,
        ..ApprovalReport::default()
    };
    boss.hears(&mut news, PLAN, "ship", &following(1, Some(approved)));
    boss.shows(1, "none").await;
    boss.wait(5 * 60);
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    assert_eq!(boss.posts().len(), 2);
}
