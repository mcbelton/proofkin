//! The owner's Ask for approval, while messages are off for the repository. The boss has no
//! account that reads acme/web here, so what it finds of a pull request is what its step says.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::approval_messages::ask::{Confirmed, Preview, confirm, preview};
use crate::inbox::repos::Invalid;

pub(super) fn link(number: u64) -> String {
    format!("https://github.com/acme/web/pull/{number}")
}

/// A boss whose owner chose acme/web's channel and keeps its messages off, with a step that says
/// that #1 waits only for alice's approval.
fn quiet() -> (Boss, ApprovalNews) {
    let boss = Boss::on(&json!({ "on": false }));
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    (boss, news)
}

impl Boss {
    async fn asks(&self, links: &[String]) -> anyhow::Result<Preview> {
        preview(&self.profile, Vec::new(), links).await
    }

    async fn asks_for(&self, number: u64) -> Preview {
        self.asks(&[link(number)]).await.unwrap()
    }

    async fn confirms(&self, shown: &Preview) -> anyhow::Result<Confirmed> {
        confirm(&self.profile, Vec::new(), shown.id.as_deref().unwrap()).await
    }

    async fn ends(&self, shown: &Preview) -> Value {
        self.confirms(shown).await.unwrap().to_json()
    }

    /// The HTML of each message Work IQ was asked to post.
    fn posted(&self) -> Vec<Value> {
        let posts = self.posts().into_iter();
        posts
            .map(|post| post["jsonBody"]["body"]["content"].clone())
            .collect()
    }
}

/// The owner sees the exact text, the channel and the people first, and nothing is sent or
/// logged by that. Confirming posts that text there, once, also when confirmed twice at once,
/// although the repository's own messages are off.
#[tokio::test]
async fn what_the_owner_was_shown_is_posted_once_and_only_when_confirmed() {
    let (boss, _news) = quiet();
    let shown = boss.asks(&[link(1), link(1) + "/files"]).await.unwrap();
    assert_eq!(
        (shown.repo.as_str(), shown.to.as_str()),
        ("github.com/acme/web", "Payments/General")
    );
    assert!(shown.posts_as.contains("ada@contoso.example"), "{shown:?}");
    assert_eq!(shown.pulls.len(), 1, "{shown:?}");
    assert_eq!(shown.pulls[0].people, ["alice"]);
    assert!(shown.text.as_ref().unwrap().contains("Change 1"));
    assert!(shown.not_ready.is_empty(), "{shown:?}");
    assert!(shown.earlier.is_empty(), "{shown:?}");
    boss.wait(50);
    tokio::time::sleep(PACE * 10).await;
    assert!(boss.posts().is_empty());
    assert!(!boss.profile.dir.join(outbox::FILE).exists());

    let (one, other) = tokio::join!(boss.confirms(&shown), boss.confirms(&shown));
    let (sent, refused) = if one.is_ok() {
        (one, other)
    } else {
        (other, one)
    };
    let sent = sent.unwrap();
    assert!(sent.sent(), "{sent:?}");
    let text = "Sent: asked alice for approval in Payments/General.";
    assert_eq!(sent.line(), text);
    let refused = refused.unwrap_err().to_string();
    assert!(refused.starts_with("nothing was sent"), "{refused}");
    assert_eq!(boss.posted(), [json!(shown.html)]);
    assert_eq!(
        boss.posts()[0]["parentUrl"],
        "/teams/8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f/channels/19:paygeneral@thread.tacv2/messages"
    );
    assert_eq!(boss.card(1)["state"], "sent");
}

/// When a pull request, its message or the channel's mention is another one by the time the
/// owner confirms, nothing is sent: they get the message as it is now, and that one goes.
#[tokio::test]
async fn a_pull_request_that_changed_since_it_was_shown_is_shown_again_instead_of_sent() {
    let pushed = ApprovalNeeded {
        head: "f".repeat(40),
        ..needed(1)
    };
    let renamed = ApprovalNeeded {
        title: "Another title".into(),
        ..needed(1)
    };
    for (said, mention) in [(pushed, false), (renamed, false), (needed(1), true)] {
        let (boss, mut news) = quiet();
        let shown = boss.asks_for(1).await;
        boss.hears(&mut news, PLAN, "ship", &reports(said.clone()));
        boss.turn_on(&json!({ "on": false, "mention_channel": mention }));
        let Confirmed::Changed(now) = boss.confirms(&shown).await.unwrap() else {
            panic!("{said:?} was sent");
        };
        assert!(boss.posts().is_empty(), "{said:?}");
        assert!(now.id.is_some() && now.id != shown.id, "{now:?}");
        assert!(now.text.as_ref().unwrap().contains(&said.title), "{now:?}");
        assert_eq!(now.mentions_channel, mention);
        assert!(boss.confirms(&shown).await.is_err(), "the old one is gone");

        assert_eq!(boss.ends(&now).await["state"], "sent");
        assert_eq!(boss.posted(), [json!(now.html)]);
    }

    let (boss, mut news) = quiet();
    let shown = boss.asks_for(1).await;
    let approved = following(1, Some(ApprovalReport::default()));
    boss.hears(&mut news, PLAN, "ship", &approved);
    let changed = boss.ends(&shown).await;
    assert_eq!(changed["state"], "changed", "{changed}");
    let none_left = "Nothing was sent: none of its pull requests can be asked for any more.";
    assert_eq!(changed["text"], none_left, "{changed}");
    assert_eq!(changed["preview"]["id"], Value::Null, "{changed}");
    assert_eq!(changed["preview"]["not_ready"][0]["number"], 1, "{changed}");
    assert!(boss.posts().is_empty());
}

/// The boss's clock, which runs `then` once it was read `left` more times; never while that is 0.
struct Trips<F> {
    clock: Arc<TestClock>,
    left: AtomicUsize,
    then: F,
}

impl<F: Fn() + Send + Sync> Clock for Trips<F> {
    fn now(&self) -> DateTime<Local> {
        let left = self.left.load(Ordering::SeqCst);
        self.left.store(left.saturating_sub(1), Ordering::SeqCst);
        if left == 1 {
            (self.then)();
        }
        self.clock.now()
    }
}

/// When the owner's Work IQ account changes during the last look, or after it while the message
/// is saved as about to be sent, it isn't posted as another account than the one they were shown.
#[tokio::test]
async fn an_account_changed_from_the_last_look_on_never_posts_what_was_shown_for_another() {
    // The clock is read as the preview is taken, in the last look once it read the account, and
    // as the message is saved.
    for reads in [2, 3] {
        let mut boss = Boss::on(&json!({ "on": false }));
        let mut other = boss.profile.clone();
        let account = other.config.workiq.as_mut().unwrap();
        account.connection = WorkIqConnection::Cli {
            account: Some("grace@contoso.example".into()),
            program: Some(fake_cli(boss.dir.path())),
        };
        account.upn = "grace@contoso.example".into();
        account.display_name = "Grace Example".into();
        let clock = Arc::new(Trips {
            clock: boss.clock.clone(),
            left: AtomicUsize::new(0),
            then: move || other.save().unwrap(),
        });
        boss.desk = Desk::for_tests(&boss.profile, clock.clone(), PACE);
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        let shown = boss.asks_for(1).await;
        assert!(shown.posts_as.contains("ada@contoso.example"), "{shown:?}");

        clock.left.store(reads, Ordering::SeqCst);
        let ended = boss.ends(&shown).await;
        assert_eq!(clock.left.load(Ordering::SeqCst), 0);
        assert_eq!(ended["state"], "cant-send", "{reads}: {ended}");
        let text = ended["text"].as_str().unwrap();
        assert!(text.contains("the Work IQ account was changed"), "{ended}");
        assert!(text.contains("ask again, which shows"), "{ended}");
        assert!(boss.posts().is_empty(), "{reads}: {:?}", boss.posts());

        let now = boss.asks_for(1).await;
        assert!(now.posts_as.contains("grace@contoso.example"), "{now:?}");
        assert_eq!(boss.ends(&now).await["state"], "sent");
    }
}

/// When the repository's channel is another one by the time the owner confirms, nothing is sent
/// to either: they are shown the message for the new one, and it goes there.
#[tokio::test]
async fn a_channel_changed_since_it_was_shown_is_shown_again_instead_of_sent() {
    let (boss, _news) = quiet();
    let shown = boss.asks_for(1).await;
    assert_eq!(shown.to, "Payments/General");
    let releases = json!({
        "team": "Payments", "team_id": "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f",
        "channel": "Releases", "channel_id": "19:releases0a1b2c@thread.tacv2",
    });
    boss.turn_on(&json!({ "on": false, "channel": releases }));
    let Confirmed::Changed(now) = boss.confirms(&shown).await.unwrap() else {
        panic!("it was sent unseen");
    };
    assert!(boss.posts().is_empty(), "{:?}", boss.posts());
    assert_eq!(now.to, "Payments/Releases");

    assert_eq!(boss.ends(&now).await["state"], "sent");
    let posts = boss.posts();
    assert_eq!(posts.len(), 1, "{posts:?}");
    let parent = posts[0]["parentUrl"].as_str().unwrap();
    assert!(
        parent.contains("19:releases0a1b2c@thread.tacv2"),
        "{parent}"
    );
}

/// A message that asked for the same pull request is named before another one goes, also to an
/// owner who was shown theirs before that one went.
#[tokio::test]
async fn an_earlier_message_for_the_same_pull_request_is_named_before_asking_again() {
    let (boss, _news) = quiet();
    let (first, second) = (boss.asks_for(1).await, boss.asks_for(1).await);
    assert_eq!(boss.ends(&first).await["state"], "sent");

    let Confirmed::Changed(now) = boss.confirms(&second).await.unwrap() else {
        panic!("a second message was sent unseen");
    };
    assert_eq!(boss.posts().len(), 1);
    assert_eq!(now.earlier.len(), 1, "{now:?}");
    let earlier = &now.earlier[0];
    assert_eq!(
        (&earlier["state"], &earlier["pulls"]),
        (&json!("sent"), &json!([1])),
        "{earlier}"
    );
    assert!(earlier["at_ms"].is_i64(), "{earlier}");
    assert_eq!(boss.ends(&now).await["state"], "sent");
    assert_eq!(boss.posts().len(), 2);
}

/// One that an earlier message asked for and that isn't ready any more is left out, and doesn't
/// keep the others from being asked for: its earlier message is named, and the new one goes.
#[tokio::test]
async fn one_asked_for_before_that_isnt_ready_now_doesnt_stop_the_others() {
    let (boss, mut news) = quiet();
    let first = boss.asks_for(1).await;
    assert_eq!(boss.ends(&first).await["state"], "sent");
    let approved = following(1, Some(ApprovalReport::default()));
    boss.hears(&mut news, PLAN, "ship", &approved);
    let mut other = ApprovalNews::default();
    boss.hears(&mut other, PLAN, "ship", &reports(needed(2)));

    let shown = boss.asks(&[link(1), link(2)]).await.unwrap();
    assert_eq!(shown.not_ready[0].number, 1, "{shown:?}");
    assert_eq!(shown.pulls[0].number, 2, "{shown:?}");
    assert_eq!(shown.earlier[0]["pulls"], json!([1]), "{shown:?}");
    let ended = boss.ends(&shown).await;
    assert_eq!(ended["state"], "sent", "{ended}");
    assert_eq!(asked(&boss.posts()[1]), [2]);
}

/// A message shown over an hour ago isn't sent any more: the owner asks again to see it as it is.
#[tokio::test]
async fn a_message_shown_over_an_hour_ago_isnt_sent() {
    let (boss, _news) = quiet();
    let shown = boss.asks_for(1).await;
    boss.wait(61);
    let refused = boss.confirms(&shown).await.unwrap_err().to_string();
    assert!(refused.contains("Ask again to see it"), "{refused}");
    assert!(boss.posts().is_empty());
}

/// Only what waits for its approval alone goes in the message. The others are left out of it,
/// and the preview says why: one whose step says of no missing approval, one no step follows
/// where the boss can't read, and one the owner left out.
#[tokio::test]
async fn pull_requests_that_arent_ready_are_left_out_and_say_why() {
    let (boss, _news) = quiet();
    let mut others = [ApprovalNews::default(), ApprovalNews::default()];
    let nothing_missing = following(2, Some(ApprovalReport::default()));
    boss.hears(&mut others[0], PLAN, "ship", &nothing_missing);
    boss.hears(&mut others[1], PLAN, "ship", &reports(needed(3)));
    boss.desk.leave_out(&web(), 3).unwrap();

    let links: Vec<String> = (1..=4).map(link).collect();
    let shown = boss.asks(&links).await.unwrap();
    assert_eq!(shown.pulls.len(), 1, "{shown:?}");
    let expected = [
        (2, "can't read it"),
        (3, "Not this one"),
        (4, "can't read it"),
    ];
    assert_eq!(shown.not_ready.len(), expected.len(), "{shown:?}");
    for (left, (number, why)) in shown.not_ready.iter().zip(expected) {
        assert_eq!(left.number, number, "{shown:?}");
        assert!(left.why.contains(why), "{left:?}");
    }
    boss.ends(&shown).await;
    assert_eq!(asked(&boss.posts()[0]), [1]);

    let none = boss.asks_for(4).await;
    assert_eq!((none.id, none.html, none.text), (None, None, None));
}

/// What can't be asked for is refused in words that say what to change, and nothing is sent or
/// logged: no channel, no account, a digital worker, and links that aren't one repository's
/// pull requests.
#[tokio::test]
async fn what_cant_be_asked_for_is_refused_saying_what_to_change() {
    let (boss, _news) = quiet();
    let eleven: Vec<String> = (1..=11).map(link).collect();
    let shop = "https://github.com/acme/shop/pull/2".to_owned();
    let issue = "https://github.com/acme/web/issues/1".to_owned();
    for (links, why) in [
        (vec![], "give the link of an open pull request"),
        (vec![issue], "isn't a pull request's link"),
        (vec![link(1), shop], "one repository"),
        (eleven, "11"),
    ] {
        let refused = boss.asks(&links).await.unwrap_err();
        assert_eq!(refused.downcast_ref::<Invalid>().unwrap().field, "links");
        assert!(refused.to_string().contains(why), "{refused}");
    }

    let shown = boss.asks_for(1).await;
    let mut worker = boss.profile.clone();
    worker.config.owner = Some("ada".into());
    assert!(preview(&worker, Vec::new(), &[link(1)]).await.is_err());
    let id = shown.id.as_deref().unwrap();
    assert!(confirm(&worker, Vec::new(), id).await.is_err());

    boss.turn_on(&json!({ "on": false, "channel": null }));
    let refused = boss.asks(&[link(1)]).await.unwrap_err();
    assert_eq!(refused.downcast_ref::<Invalid>().unwrap().field, "channel");
    let said = refused.to_string();
    assert!(said.contains("no Teams channel is set"), "{said}");
    assert!(said.contains("choose one in its settings"), "{said}");
    let refused = format!("{:#}", boss.confirms(&shown).await.unwrap_err());
    assert!(
        refused.starts_with("nothing was sent: no Teams"),
        "{refused}"
    );

    boss.turn_on(&json!({ "on": false }));
    let mut signed_out = boss.profile.clone();
    signed_out.config.workiq = None;
    signed_out.save().unwrap();
    let refused = boss.asks(&[link(1)]).await.unwrap_err().to_string();
    assert!(refused.contains("nothing can be sent for"), "{refused}");
    assert!(boss.posts().is_empty());
    assert!(!boss.profile.dir.join(outbox::FILE).exists());
}

/// The owner's messages count in the repository's daily limit with the queue's, and it stops
/// them too: also one shown before the last of the day went.
#[tokio::test]
async fn the_daily_limit_holds_for_the_owners_messages_too() {
    let (boss, _news) = quiet();
    let shown = boss.asks_for(1).await;
    let at_ms = boss.clock.now().timestamp_millis();
    let mut log = String::new();
    for n in 1..outbox::MAX_A_DAY {
        let id = format!("m{n}");
        let pull = json!({ "number": 100 + n, "url": link(100), "head": "a", "people": [] });
        let sending = json!({ "event": "sending", "id": id, "at_ms": at_ms,
            "to": "Payments/General", "pulls": [pull],
            "repo": { "host": "github.com", "slug": "acme/web" } });
        let ended = json!({ "event": "ended", "id": id, "outcome": { "result": "sent" } });
        log += &format!("{sending}\n{ended}\n");
    }
    std::fs::write(boss.profile.dir.join(outbox::FILE), log).unwrap();
    let late = boss.asks_for(1).await;
    assert_eq!(boss.ends(&shown).await["state"], "sent");

    let refused = format!("{:#}", boss.confirms(&late).await.unwrap_err());
    assert!(refused.starts_with("nothing was sent"), "{refused}");
    assert!(refused.contains("all of today's messages, 20"), "{refused}");
    assert!(boss.asks(&[link(1)]).await.is_err());
    assert_eq!(boss.posts().len(), 1);

    boss.wait(24 * 60);
    assert!(boss.asks_for(1).await.id.is_some());
}

/// A message Work IQ never answered may have been sent: that is said, and named before asking
/// again, and neither a second confirm nor the queue, once it is on, sends it again. One that
/// certainly wasn't posted says that it isn't tried again.
#[tokio::test]
async fn a_message_that_may_have_been_sent_isnt_sent_again() {
    let (boss, mut news) = quiet();
    boss.mark("throttle");
    let shown = boss.asks_for(1).await;
    let ended = boss.ends(&shown).await;
    assert_eq!(ended["state"], "cant-send", "{ended}");
    let text = ended["text"].as_str().unwrap();
    assert!(text.contains("It isn't tried again"), "{ended}");
    boss.unmark("throttle");

    let shown = boss.asks_for(1).await;
    assert!(shown.earlier.is_empty(), "{shown:?}");
    boss.mark("no-answer");
    let ended = boss.ends(&shown).await;
    assert_eq!(ended["state"], "may-have-been-sent", "{ended}");
    boss.unmark("no-answer");
    assert!(boss.confirms(&shown).await.is_err());
    let again = boss.asks_for(1).await;
    assert_eq!(again.earlier[0]["state"], "may-have-been-sent");

    boss.turn_on(&json!({}));
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    for _ in 0..2 {
        boss.wait(5);
        tokio::time::sleep(PACE * 10).await;
    }
    assert_eq!(boss.posts().len(), 2);
}
