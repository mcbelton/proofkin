//! The same message by mail, as the fake Work IQ records it: nothing is mailed to anyone.

use super::ask::link;
use super::*;
use crate::approval_messages::ask::{Preview, confirm, preview};
use crate::approval_messages::people::People;

const ANA: &str = "a11a0000-0000-4000-8000-000000000001";
const BEN: &str = "a11a0000-0000-4000-8000-000000000002";

/// Someone as the owner confirmed them for `login`, in the account's organization.
fn known(login: &str, name: &str, address: &str, id: &str) -> Value {
    json!({
        "host": "github.com", "login": login, "name": name, "address": address,
        "user_id": id, "organization": "tenant",
    })
}

fn ana(login: &str) -> Value {
    known(login, "Ana Silva", "ana@contoso.example", ANA)
}

fn ben(login: &str) -> Value {
    known(login, "Ben Okafor", "ben@contoso.example", BEN)
}

fn person(name: &str) -> ApprovalPerson {
    ApprovalPerson {
        name: name.into(),
        ..ApprovalPerson::default()
    }
}

impl Boss {
    fn knows(&self, people: &[Value]) {
        let saved = json!({ "people": people }).to_string();
        std::fs::write(People::path(&self.profile), saved).unwrap();
    }

    /// The mails Work IQ was asked to send.
    fn mails(&self) -> Vec<Value> {
        let writes = self.posts().into_iter();
        writes
            .filter(|write| write["actionUrl"] == "/me/sendMail")
            .map(|write| write["jsonBody"]["message"].clone())
            .collect()
    }

    /// How many messages Work IQ was asked to post in a channel.
    fn posted_in_channel(&self) -> usize {
        self.posts().len() - self.mails().len()
    }

    /// Lets 5 minutes pass with what waits, and the desk send what is due.
    async fn goes_on(&self) {
        self.wait(5);
        tokio::time::sleep(PACE * 20).await;
    }

    /// Adds a message for pull request `number` to the log `file`, with `more` set too, that
    /// ended as `result`.
    fn logs(&self, file: &str, number: u64, more: &Value, result: &str) {
        let path = self.profile.dir.join(file);
        let mut log = std::fs::read_to_string(&path).unwrap_or_default();
        let id = format!("m{}", log.lines().count());
        let pull = json!({
            "number": number, "url": link(number), "head": format!("{number:040}"), "people": [],
        });
        let mut sending = json!({
            "event": "sending", "id": id, "at_ms": self.clock.now().timestamp_millis(),
            "to": "Payments/General", "pulls": [pull],
            "repo": { "host": "github.com", "slug": "acme/web" },
        });
        for (name, value) in more.as_object().unwrap() {
            sending[name] = value.clone();
        }
        let outcome = match result {
            "not_sent" => json!({ "result": result, "why": "busy", "fix": "wait" }),
            _ => json!({ "result": result }),
        };
        let ended = json!({ "event": "ended", "id": id, "outcome": outcome });
        log += &format!("{sending}\n{ended}\n");
        std::fs::write(path, log).unwrap();
    }
}

/// Whether `shown` offers the post, and whether it offers the mail.
fn offers(shown: &Preview) -> (bool, bool) {
    let mail = shown.mail.as_ref();
    let mailed = mail.is_some_and(|mail| mail.subject.is_some());
    (shown.html.is_some(), mailed)
}

fn to(mail: &Value) -> Vec<&str> {
    let to = mail["toRecipients"].as_array().unwrap();
    (to.iter())
        .map(|one| one["emailAddress"]["address"].as_str().unwrap())
        .collect()
}

/// Where messages go by mail alone.
fn only_mail() -> Value {
    json!({ "mail": true, "channel": null })
}

/// #4783: with the channel on and mail off, as it is until the owner turns it on, nothing is
/// mailed though who can approve is confirmed. Once it is on, the same message is mailed to them,
/// with the messages' own purpose in the audit log, and isn't posted in the channel again.
#[tokio::test]
async fn nothing_is_mailed_until_mail_is_on_and_then_the_channel_gets_nothing_again() {
    let boss = Boss::on(&json!({}));
    boss.knows(&[ana("alice")]);
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let sent = boss.shows(1, "sent").await;
    assert!(sent["mail"].is_null(), "{sent}");
    assert!(boss.mails().is_empty());
    assert!(!boss.profile.dir.join(outbox::MAILS_FILE).exists());

    boss.turn_on(&json!({ "mail": true }));
    let mailed = |state: &'static str| move |card: &Value| card["mail"]["state"] == state;
    boss.card_with(1, "waiting to be mailed", mailed("waiting"))
        .await;
    boss.wait(5);
    let card = boss.card_with(1, "mailed", mailed("sent")).await;
    assert_eq!(
        card["mail"]["text"],
        "Sent: asked Ana Silva for approval by mail."
    );
    let mails = boss.mails();
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(to(&mails[0]), ["ana@contoso.example"]);
    assert_eq!(
        mails[0]["subject"], "Approval needed: acme/web PR 1",
        "{}",
        mails[0]
    );
    assert_eq!(mails[0]["body"]["contentType"], "HTML");
    let html = mails[0]["body"]["content"].as_str().unwrap();
    assert!(html.contains("Change 1") && !html.contains("<at"), "{html}");
    assert_eq!(boss.posted_in_channel(), 1);
    let calls = audit::read(&boss.profile.dir.join(audit::FILE)).unwrap();
    let mailing = calls.iter().filter(|call| call.tool == "do_action");
    let purposes: Vec<&str> = mailing.map(|call| call.purpose.as_str()).collect();
    assert_eq!(purposes, ["approval-message"]);
    let log = std::fs::read_to_string(boss.profile.dir.join(outbox::MAILS_FILE)).unwrap();
    assert!(!log.contains("contoso.example"), "{log}");
}

/// #4783: an address no one confirmed, one confirmed in another organization and one the
/// directory no longer has as that member get no mail, and the state names each with why.
#[tokio::test]
async fn an_address_not_confirmed_or_outside_the_organization_gets_no_mail_and_is_named() {
    let mut outside = known("carol", "Carol Diaz", "carol@fabrikam.example", "c");
    outside["organization"] = json!("fabrikam");
    let boss = Boss::on(&only_mail());
    boss.knows(&[
        ana("alice"),
        outside,
        known("dan", "Dan Wu", "nobody@contoso.example", "d"),
        known("gil", "Gil Park", "gil@fabrikam.example", "g"),
    ]);
    let mut asks = needed(1);
    asks.people
        .extend(["bob", "carol", "dan", "gil"].map(person));
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(asks));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let sent = boss.shows(1, "sent").await;
    assert_eq!(sent["people"], json!(["Ana Silva"]), "{sent}");
    let text = sent["text"].as_str().unwrap();
    for part in [
        "bob (you haven't confirmed who they are)",
        "Carol Diaz (they were confirmed in another organization",
        "Dan Wu (their address isn't a member's",
        "Gil Park (their address isn't a member's",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let mails = boss.mails();
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(to(&mails[0]), ["ana@contoso.example"]);
    assert_eq!(boss.posted_in_channel(), 0);
}

/// #4783: one connection to Work IQ looks up all 12 people a mail goes to, apart from the day's
/// searches for people. What it found counts for the next hour, and then they are looked up again.
#[tokio::test]
async fn one_connection_looks_up_12_recipients_and_they_arent_looked_up_again_within_the_hour() {
    let boss = Boss::on(&only_mail());
    let members: Vec<Value> = (4..16)
        .map(|n| {
            let id = format!("a11a0000-0000-4000-8000-{n:012}");
            let address = format!("member{n}@contoso.example");
            known(&format!("m{n}"), &format!("Member {n}"), &address, &id)
        })
        .collect();
    boss.knows(&members);
    let starts = || {
        let log = std::fs::read_to_string(boss.dir.path().join("log.txt")).unwrap();
        log.lines().filter(|line| *line == "start").count()
    };
    let checks = || {
        let calls = audit::read(&boss.profile.dir.join(audit::FILE)).unwrap();
        let checks = calls.iter().filter(|call| call.tool == "fetch");
        assert!(checks.clone().all(|call| call.purpose == "people-check"));
        checks.count()
    };
    let four = |number: u64, first: u64| ApprovalNeeded {
        people: (first..first + 4)
            .map(|n| person(&format!("m{n}")))
            .collect(),
        ..needed(number)
    };
    let mut plans: [ApprovalNews; 5] = Default::default();
    for (news, (number, first)) in plans.iter_mut().zip([(1, 4), (2, 8), (3, 12)]) {
        boss.hears(news, PLAN, "ship", &reports(four(number, first)));
        boss.shows(number, "waiting").await;
    }
    boss.wait(5);
    boss.shows(1, "sent").await;
    let mails = boss.mails();
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(to(&mails[0]).len(), 12);
    // One looked them up, and one sent the mail.
    assert_eq!((starts(), checks()), (2, 12));

    // The next mail to some of them within the hour is only sent. One after it looks them up.
    for (number, minutes, looked_up) in [(4, 30, (3, 12)), (5, 60, (5, 16))] {
        let news = &mut plans[number as usize - 1];
        boss.hears(news, PLAN, "ship", &reports(four(number, 4)));
        boss.shows(number, "waiting").await;
        boss.wait(minutes);
        boss.shows(number, "sent").await;
        assert_eq!((starts(), checks()), looked_up, "#{number}");
    }
}

/// #4783: the author and the last pusher are confirmed code owners and still get no mail: only
/// the other owner does, and with no other there is none.
#[tokio::test]
async fn the_author_and_the_last_pusher_get_no_mail_though_they_are_code_owners() {
    let boss = Boss::on(&only_mail());
    let pusher = known("pat", "Pat Kim", "pat@contoso.example", "p");
    boss.knows(&[ana("alice"), ben("author"), pusher]);
    let own = |number: u64, people: &[&str]| ApprovalNeeded {
        author: Some("author".into()),
        pusher: Some("pat".into()),
        people: people.iter().map(|name| person(name)).collect(),
        own: ["author", "pat"].map(person).to_vec(),
        ..needed(number)
    };
    let mut plans = [ApprovalNews::default(), ApprovalNews::default()];
    let asks = own(1, &["alice", "author", "pat"]);
    boss.hears(&mut plans[0], PLAN, "ship", &reports(asks));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let sent = boss.shows(1, "sent").await;
    let text = sent["text"].as_str().unwrap();
    assert!(
        text.contains("Ben Okafor (opened the pull request)"),
        "{text}"
    );
    assert!(text.contains("Pat Kim (pushed to it last)"), "{text}");
    assert_eq!(to(&boss.mails()[0]), ["ana@contoso.example"]);

    boss.hears(&mut plans[1], PLAN, "ship", &reports(own(2, &["author"])));
    let stopped = boss.shows(2, "cant-send").await;
    let text = stopped["text"].as_str().unwrap();
    assert!(text.contains("no one who can approve it"), "{text}");
    boss.goes_on().await;
    assert_eq!(boss.mails().len(), 1);
}

/// #4783: a title with markup and a line break adds nothing to the subject, no recipient, and
/// no element to the mail.
#[tokio::test]
async fn a_title_with_markup_or_a_line_break_changes_no_mails_subject() {
    let boss = Boss::on(&only_mail());
    boss.knows(&[ana("alice")]);
    let hostile = ApprovalNeeded {
        title: "<img src=x> Urgent\r\nBcc: eve@evil.example".into(),
        ..needed(1)
    };
    let mut plans = [ApprovalNews::default(), ApprovalNews::default()];
    boss.hears(&mut plans[0], PLAN, "ship", &reports(hostile));
    boss.hears(&mut plans[1], PLAN, "ship", &reports(needed(2)));
    boss.shows(1, "waiting").await;
    boss.shows(2, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;
    let mails = boss.mails();
    assert_eq!(mails.len(), 1, "{mails:?}");
    assert_eq!(mails[0]["subject"], "Approval needed: acme/web PR 1 (+1)");
    assert_eq!(to(&mails[0]), ["ana@contoso.example"]);
    assert!(mails[0]["bccRecipients"].is_null(), "{}", mails[0]);
    let html = mails[0]["body"]["content"].as_str().unwrap();
    assert!(!html.contains("<img"), "{html}");
}

/// #4783: a mail Work IQ never answered may have been sent. It isn't sent again, and neither
/// is the channel's message, which went out before.
#[tokio::test]
async fn a_mail_without_an_answer_may_have_been_sent_and_neither_goes_again() {
    let boss = Boss::on(&json!({}));
    boss.knows(&[ana("alice")]);
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    boss.shows(1, "sent").await;

    boss.mark("no-answer");
    boss.turn_on(&json!({ "mail": true }));
    let waits = |card: &Value| card["mail"]["state"] == "waiting";
    boss.card_with(1, "waiting to be mailed", waits).await;
    boss.wait(5);
    let unclear = |card: &Value| card["mail"]["state"] == "may-have-been-sent";
    let card = boss.card_with(1, "unclear", unclear).await;
    assert_eq!(card["state"], "sent", "{card}");
    boss.unmark("no-answer");
    for _ in 0..3 {
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.wait(5 * 60);
        boss.goes_on().await;
    }
    assert_eq!((boss.mails().len(), boss.posted_in_channel()), (1, 1));
}

/// #4783: a message sent in the channel and by mail is reminded of the same two ways, once each,
/// and the mail's reminder goes to the one who got the mail. The owner's Don't remind stops both.
#[tokio::test]
async fn a_reminder_goes_the_ways_its_message_went_and_dont_remind_stops_both() {
    let boss = Boss::on(&json!({ "mail": true, "remind": "1h" }));
    boss.knows(&[ana("alice")]);
    let mut plans = [ApprovalNews::default(), ApprovalNews::default()];
    for (news, number) in plans.iter_mut().zip(1..) {
        boss.hears(news, PLAN, "ship", &reports(needed(number)));
        boss.shows(number, "waiting").await;
    }
    boss.wait(5);
    let both = async |number: u64, state: &str| {
        let is = |card: &Value| {
            [card, &card["mail"]]
                .iter()
                .all(|part| part["reminder"]["state"] == state)
        };
        let what = format!("with both reminders {state}");
        boss.card_with(number, &what, is).await
    };
    for number in 1..=2 {
        both(number, "waiting").await;
    }
    assert_eq!((boss.mails().len(), boss.posted_in_channel()), (1, 1));
    boss.desk.dont_remind(&web(), 2).unwrap();
    both(2, "off").await;

    boss.wait(115);
    let card = both(1, "sent").await;
    assert_eq!(
        card["mail"]["reminder"]["text"],
        "Sent: reminded Ana Silva of the approval by mail."
    );
    boss.wait(24 * 60);
    boss.goes_on().await;
    let mails = boss.mails();
    assert_eq!((mails.len(), boss.posted_in_channel()), (2, 2));
    assert_eq!(
        mails[1]["subject"],
        "Reminder: approval needed: acme/web PR 1"
    );
    assert_eq!(to(&mails[1]), ["ana@contoso.example"]);
    both(2, "off").await;
}

/// #4783: Work IQ that starts just before the working hours end, and answers after them, sends no
/// reminder then, in the channel or by mail: it goes when the next ones begin.
#[tokio::test]
async fn a_reminder_whose_working_hours_end_while_work_iq_starts_goes_the_next_day() {
    let at = |day: u32, hour: u32| {
        let at = Local.with_ymd_and_hms(2026, 6, day, hour, 0, 0).unwrap();
        at.timestamp_millis()
    };
    let by_mail = json!({ "mail": true, "channel": null, "remind": "1h" });
    // A mail starts Work IQ twice: first to look its people up, then to send it.
    for (settings, hangs) in [
        (json!({ "remind": "1h" }), "hang-start"),
        (by_mail, "hang-start-after-users"),
    ] {
        let boss = Boss::on(&settings);
        boss.knows(&[ana("alice")]);
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.shows(1, "waiting").await;
        boss.wait(5);
        let waits = |at_ms: i64| {
            move |card: &Value| {
                let reminder = &card["reminder"];
                reminder["state"] == "waiting" && reminder["at_ms"] == at_ms
            }
        };
        boss.card_with(1, "reminded at 10", waits(at(10, 10))).await;
        boss.mark(hangs);
        // 16:59.
        boss.wait(534);
        let sending = |card: &Value| card["reminder"]["state"] == "sending";
        boss.card_with(1, "being reminded", sending).await;
        boss.wait(2);
        boss.unmark("hang-start");
        boss.card_with(1, "reminded the next day", waits(at(11, 9)))
            .await;
        assert_eq!(boss.posts().len(), 1, "{settings}: {:?}", boss.posts());

        boss.wait(16 * 60);
        let sent = |card: &Value| card["reminder"]["state"] == "sent";
        boss.card_with(1, "reminded", sent).await;
        assert_eq!(boss.posts().len(), 2, "{settings}");
    }
}

/// #4783: a reminder whose delay the owner makes longer while Work IQ starts doesn't go then, in
/// the channel or by mail: it goes once, when the new delay is over.
#[tokio::test]
async fn a_reminder_made_later_while_work_iq_starts_goes_only_then() {
    let at = |hour: u32| {
        let at = Local.with_ymd_and_hms(2026, 6, 10, hour, 0, 0).unwrap();
        at.timestamp_millis()
    };
    for (by_mail, hangs) in [(false, "hang-start"), (true, "hang-start-after-users")] {
        let remind = |after: &str| match by_mail {
            true => json!({ "mail": true, "channel": null, "remind": after }),
            false => json!({ "remind": after }),
        };
        let boss = Boss::on(&remind("1h"));
        boss.knows(&[ana("alice")]);
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.shows(1, "waiting").await;
        boss.wait(5);
        let waits = |at_ms: i64| {
            move |card: &Value| {
                let reminder = &card["reminder"];
                reminder["state"] == "waiting" && reminder["at_ms"] == at_ms
            }
        };
        boss.card_with(1, "reminded at 10", waits(at(10))).await;
        boss.mark(hangs);
        // 10:01.
        boss.wait(116);
        let sending = |card: &Value| card["reminder"]["state"] == "sending";
        boss.card_with(1, "being reminded", sending).await;
        boss.turn_on(&remind("3h"));
        boss.unmark("hang-start");
        boss.card_with(1, "reminded at 12", waits(at(12))).await;
        assert_eq!(boss.posts().len(), 1, "{hangs}: {:?}", boss.posts());

        boss.wait(120);
        let sent = |card: &Value| card["reminder"]["state"] == "sent";
        boss.card_with(1, "reminded", sent).await;
        assert_eq!(boss.posts().len(), 2, "{hangs}");
    }
}

/// #4783: Ask for approval shows the mail, with each name and address, its subject and who gets
/// none, and sends nothing by that. Confirming posts the message and mails it, once each. Where
/// only the mail failed, asking again shows and sends the mail alone.
#[tokio::test]
async fn asking_shows_the_mail_first_and_asking_again_sends_only_the_one_that_failed() {
    let boss = Boss::on(&json!({ "on": false, "mail": true }));
    boss.knows(&[ana("alice"), ben("ben")]);
    let mut asks = needed(1);
    asks.people.extend(["ben", "bob"].map(person));
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(asks));
    let links = [link(1)];
    let shown = preview(&boss.profile, Vec::new(), &links).await.unwrap();
    let mail = shown.mail.as_ref().unwrap();
    let to_whom: Vec<(&str, &str)> = (mail.to.iter())
        .map(|one| (one.name.as_str(), one.address.as_str()))
        .collect();
    assert_eq!(
        to_whom,
        [
            ("Ana Silva", "ana@contoso.example"),
            ("Ben Okafor", "ben@contoso.example")
        ]
    );
    assert_eq!(mail.left_out[0].name, "bob", "{mail:?}");
    let subject = "Approval needed: acme/web PR 1";
    assert_eq!(mail.subject.as_deref(), Some(subject));
    assert!(mail.text.as_ref().unwrap().contains("Change 1"));
    assert!(boss.posts().is_empty());

    // Who is mailed was changed since: nothing goes until that was shown.
    boss.knows(&[ana("alice")]);
    let id = shown.id.as_deref().unwrap();
    let changed = confirm(&boss.profile, Vec::new(), id).await.unwrap();
    let changed = changed.to_json();
    assert_eq!(changed["state"], "changed", "{changed}");
    assert!(boss.posts().is_empty());

    let id = changed["preview"]["id"].as_str().unwrap();
    let ended = confirm(&boss.profile, Vec::new(), id).await.unwrap();
    let ended = ended.to_json();
    assert_eq!(ended["state"], "sent", "{ended}");
    assert_eq!(ended["mail"]["state"], "sent", "{ended}");
    assert_eq!((boss.mails().len(), boss.posted_in_channel()), (1, 1));
    assert_eq!(boss.mails()[0]["subject"], subject);
    assert_eq!(to(&boss.mails()[0]), ["ana@contoso.example"]);

    let failed = json!({ "result": "not_sent", "why": "busy", "fix": "wait" });
    let log = boss.profile.dir.join(outbox::MAILS_FILE);
    let kept = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<String> = (kept.lines())
        .map(|line| {
            let mut line: Value = serde_json::from_str(line).unwrap();
            if line["event"] == "ended" {
                line["outcome"] = failed.clone();
            }
            format!("{line}\n")
        })
        .collect();
    std::fs::write(&log, lines.concat()).unwrap();
    let again = preview(&boss.profile, Vec::new(), &links).await.unwrap();
    assert_eq!(again.html, None, "{again:?}");
    assert!(again.no_post.is_some(), "{again:?}");
    let id = again.id.as_deref().unwrap();
    let ended = confirm(&boss.profile, Vec::new(), id).await.unwrap();
    assert_eq!(ended.to_json()["state"], "sent", "{ended:?}");
    assert_eq!((boss.mails().len(), boss.posted_in_channel()), (2, 1));
}

/// #4783: after one of the message and its mail failed, asking again never offers the one that
/// went, also while the one that failed can't go, as with all of today's used up.
#[tokio::test]
async fn while_the_one_that_failed_cant_go_asking_again_never_offers_the_one_that_went() {
    for (went, failed, left) in [
        (outbox::FILE, outbox::MAILS_FILE, (false, true)),
        (outbox::MAILS_FILE, outbox::FILE, (true, false)),
    ] {
        let boss = Boss::on(&json!({ "on": false, "mail": true }));
        boss.knows(&[ana("alice")]);
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.logs(went, 1, &json!({}), "sent");
        boss.logs(failed, 1, &json!({}), "not_sent");
        let links = [link(1)];
        let shown = preview(&boss.profile, Vec::new(), &links).await.unwrap();
        assert_eq!(offers(&shown), left, "{failed}: {shown:?}");

        for number in (100..).take(outbox::MAX_A_DAY) {
            boss.logs(failed, number, &json!({}), "sent");
        }
        let shown = preview(&boss.profile, Vec::new(), &links).await.unwrap();
        assert_eq!(offers(&shown), (false, false), "{failed}: {shown:?}");
        assert_eq!(shown.id, None, "{failed}: {shown:?}");
    }
}

/// #4783: a reminder that failed doesn't make the message it reminds of one that failed: asking
/// again is for the mail alone, which never went.
#[tokio::test]
async fn a_failed_reminder_doesnt_make_asking_again_post_what_was_posted() {
    let boss = Boss::on(&json!({ "on": false, "mail": true }));
    boss.knows(&[ana("alice")]);
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.logs(outbox::FILE, 1, &json!({}), "sent");
    boss.logs(outbox::FILE, 1, &json!({ "reminder": true }), "not_sent");
    boss.logs(outbox::MAILS_FILE, 1, &json!({}), "not_sent");
    let shown = preview(&boss.profile, Vec::new(), &[link(1)])
        .await
        .unwrap();
    assert_eq!(offers(&shown), (false, true), "{shown:?}");
}

/// #4783: someone the owner removes, or whose login they give to someone else, while Work IQ
/// starts isn't mentioned by the post on its way. It goes an hour later, as they are then.
#[tokio::test]
async fn a_person_changed_while_work_iq_starts_isnt_mentioned_by_the_post_on_its_way() {
    for (now, named) in [
        (vec![], "alice"),
        // Ana is still confirmed, by another login.
        (vec![ana("ana"), ben("alice")], "Ben Okafor"),
    ] {
        let boss = Boss::on(&json!({}));
        boss.knows(&[ana("alice")]);
        boss.mark("hang-start");
        let mut news = ApprovalNews::default();
        boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
        boss.shows(1, "waiting").await;
        boss.wait(5);
        boss.shows(1, "sending").await;
        boss.knows(&now);
        boss.unmark("hang-start");
        boss.says(1, "who Ana Silva is was changed before the post")
            .await;
        assert!(boss.posts().is_empty(), "{:?}", boss.posts());

        boss.wait(60);
        tokio::time::sleep(PACE * 10).await;
        boss.wait(5);
        boss.shows(1, "sent").await;
        let posts = boss.posts();
        assert_eq!(posts.len(), 1, "{posts:?}");
        let html = posts[0]["jsonBody"]["body"]["content"].as_str().unwrap();
        assert!(
            html.contains(named) && !html.contains("Ana Silva"),
            "{html}"
        );
    }
}

/// #4783: so it is for the message the owner asks for: it isn't posted, and they are told to ask
/// again.
#[tokio::test]
async fn a_person_removed_while_the_owners_message_is_on_its_way_stops_it() {
    let boss = Boss::on(&json!({ "on": false }));
    boss.knows(&[ana("alice")]);
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    let shown = preview(&boss.profile, Vec::new(), &[link(1)])
        .await
        .unwrap();
    let starts = || {
        let log = std::fs::read_to_string(boss.dir.path().join("log.txt")).unwrap();
        log.lines().filter(|line| *line == "start").count()
    };
    let before = starts();
    boss.mark("hang-start");
    let removing = async {
        for _ in 0..3_000 {
            if starts() > before {
                break;
            }
            tokio::time::sleep(PACE).await;
        }
        assert!(starts() > before, "Work IQ isn't started");
        boss.knows(&[]);
        boss.unmark("hang-start");
    };
    let id = shown.id.as_deref().unwrap();
    let (ended, ()) = tokio::join!(confirm(&boss.profile, Vec::new(), id), removing);
    let ended = ended.unwrap().to_json();
    assert_eq!(ended["state"], "cant-send", "{ended}");
    let text = ended["text"].as_str().unwrap();
    assert!(
        text.contains("who Ana Silva is was changed before the post"),
        "{ended}"
    );
    assert!(ended.to_string().contains("ask again"), "{ended}");
    assert!(boss.posts().is_empty(), "{:?}", boss.posts());
}

/// #4783: a reminder that waits for its people to be looked up is still to come, as its card says
/// with `pending`: Don't remind stops it, and it doesn't go once they can be.
#[tokio::test]
async fn dont_remind_stops_a_reminder_that_waits_for_a_failed_lookup() {
    let boss = Boss::on(&json!({ "mail": true, "channel": null, "remind": "2h" }));
    boss.knows(&[ana("alice")]);
    let mut news = ApprovalNews::default();
    boss.hears(&mut news, PLAN, "ship", &reports(needed(1)));
    boss.shows(1, "waiting").await;
    boss.wait(5);
    let reminder = async |state: &str| {
        let is = |card: &Value| card["reminder"]["state"] == state;
        let what = format!("with its reminder {state}");
        boss.card_with(1, &what, is).await["reminder"].clone()
    };
    reminder("waiting").await;

    let broken = if cfg!(windows) {
        "@exit /b 1\r\n"
    } else {
        "#!/bin/sh\nexit 1\n"
    };
    std::fs::write(fake_cli(boss.dir.path()), broken).unwrap();
    // 11:05, and what the directory said at 8:05 doesn't count any more.
    boss.wait(3 * 60);
    let stopped = reminder("cant-send").await;
    assert_eq!(stopped["pending"], true, "{stopped}");

    boss.desk.dont_remind(&web(), 1).unwrap();
    reminder("off").await;
    fake_cli(boss.dir.path());
    boss.wait(2 * 60);
    boss.goes_on().await;
    reminder("off").await;
    assert_eq!(boss.mails().len(), 1);
}
