//! Tests, with the fake Work IQ: who can read the stand-in's replies in group chats, meeting
//! chats and watched channels (see [`super::super::audience`]). An asker in the organization
//! gets what an asker outside it gets where people outside it can read the reply, or may.

use chrono::FixedOffset;
use serde_json::{Value, json};

use super::tests::{
    Alice, GROUP, MEETING, ONE, OWNER, PRIVATE, QUESTION, TENANT, adele, chat, colleagues, list,
    megan, member, message, ms, ok, utc,
};
use super::*;
use crate::standin::places;

/// The team Payments, and its standard channel Releases.
const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
/// The team Platform, and its shared channel Launch.
const PLATFORM: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
const LAUNCH: &str = "19:launch5d6e7f@thread.tacv2";
/// A partner's team, in another organization: Fabrikam's tenant.
const PARTNER: &str = "2c3d4e5f-6071-4829-93a4-b5c6d7e8f9a0";
const FABRIKAM: &str = "f00d0000-0000-4000-8000-00000000f00d";
/// Sam, of Fabrikam, and a guest in Alice's tenant.
const SAM: &str = "5a3e0000-0000-4000-8000-000000005a3e";
const GUEST: &str = "9e570000-0000-4000-8000-000000009e57";
/// What the stand-in posts where it takes a message while Alice is away.
const TAKEN: &str = "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question \
                     for them.";
/// Why a reply to someone outside the organization is held.
const NOT_CONFIRMED: &str = "your Outlook automatic replies aren't confirmed to allow replies \
                             to everyone outside your organization";

/// Megan's message `id` at `at`, @mentioning Alice with a question.
fn mention(id: &str, at: &str) -> Value {
    let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} Is the launch on track?</p>");
    message(id, megan(), at, &ask, &[OWNER])
}

/// `chat`, a chat of the chat list, without its members.
fn without_members(mut chat: Value) -> Value {
    chat.as_object_mut().unwrap().remove("members");
    chat
}

/// Alice watches `watched`, each a team's ID and a channel's, looked up.
fn watch(alice: &Alice<FixedOffset>, watched: &[(&str, &str)]) {
    alice.change(|standin| {
        standin.channels = watched
            .iter()
            .map(|&(team, channel)| channels::Channel {
                team: "Team".to_owned(),
                team_id: Some(team.to_owned()),
                channel: "Channel".to_owned(),
                channel_id: Some(channel.to_owned()),
                ..channels::Channel::default()
            })
            .collect();
        Ok(())
    });
}

/// The channel `channel` of the team `team`, as Work IQ gives it: `standard`, `private` or
/// `shared`, as `kind` says.
fn serve_channel(alice: &Alice<FixedOffset>, team: &str, channel: &str, kind: &str) {
    let info = json!({
        "id": channel,
        "displayName": format!("{PRIVATE} channel"),
        "membershipType": kind,
    });
    alice.serve(&audience::channel_info(team, channel), ok(info));
}

/// A team a shared channel is shared with: its ID, its tenant, and whether it is the
/// channel's own.
fn shared_team(id: &str, tenant: &str, host: bool) -> Value {
    json!({
        "@odata.type": "#microsoft.graph.sharedWithChannelTeamInfo",
        "id": id,
        "tenantId": tenant,
        "displayName": format!("{PRIVATE} team"),
        "isHostTeam": host,
    })
}

/// Megan's new thread `id` at `at` in the channel `channel` of the team `team`, @mentioning
/// Alice: what the channel's changes since `since` give, with no replies yet.
fn thread_in(
    alice: &Alice<FixedOffset>,
    team: &str,
    channel: &str,
    id: &str,
    since: &str,
    at: &str,
) {
    let delta = channels::first_delta(team, channel, ms(since));
    alice.serve(&delta, ok(json!({ "value": [mention(id, at)] })));
    alice.serve(
        &channels::replies(team, channel, id),
        list(Vec::new(), None),
    );
}

/// Each question in the stand-in's log: its ID, the decision and the rule.
fn decided(alice: &Alice<FixedOffset>) -> Vec<(String, Decision, u8)> {
    let entries = alice.entries();
    let decided = |entry: Entry| {
        (
            entry.question_id.unwrap_or_default(),
            entry.decision,
            entry.rule,
        )
    };
    entries.into_iter().map(decided).collect()
}

/// How many times Work IQ was asked for `url`.
fn reads(alice: &Alice<FixedOffset>, url: &str) -> usize {
    alice
        .batches()
        .concat()
        .iter()
        .filter(|read| *read == url)
        .count()
}

/// The reasons and postings of the stand-in's log, in order.
fn reasons(alice: &Alice<FixedOffset>) -> Vec<(String, Option<Posting>)> {
    let entries = alice.entries().into_iter();
    entries.map(|entry| (entry.reason, entry.posting)).collect()
}

/// In a group chat with a member from another tenant and in a meeting chat with a guest, an
/// asker in the organization gets the take-a-message reply, not an answer, exactly as an
/// asker outside it would: the log and the queue say why without naming anyone, and while
/// Outlook automatic replies don't allow everyone outside the organization the reply is held,
/// then it is posted. The members come with the chat list: nothing more is read, and no file
/// or log keeps them.
#[tokio::test]
async fn chats_people_outside_the_organization_can_read_get_only_take_a_message_replies() {
    let mut alice = Alice::new();
    alice.with_agent(true);
    alice.at("2026-12-15 09:00").await;
    let chats = |at: &str| {
        let mut group = chat(GROUP, "group", at, None);
        let sam = member(SAM, FABRIKAM, &["owner"]);
        group["members"] = json!([colleagues(), vec![sam]].concat());
        let mut meeting = chat(MEETING, "meeting", at, None);
        let guest = member(GUEST, TENANT, &["guest"]);
        meeting["members"] = json!([colleagues(), vec![guest]].concat());
        list(vec![group, meeting], None)
    };
    alice.serve(CHATS, chats("2026-12-15 09:01:30"));
    let group = vec![mention("group-1", "2026-12-15 09:01")];
    alice.serve(&newest_sent(GROUP), list(group, None));
    let meeting = vec![mention("meeting-1", "2026-12-15 09:01:30")];
    alice.serve(&newest_sent(MEETING), list(meeting, None));
    alice.at("2026-12-15 09:02").await;

    let found = alice.found().concat();
    let outsiders: Vec<Option<Outsiders>> = found.iter().map(|asked| asked.outsiders).collect();
    let other = Outsiders::Chat(Outside::OtherOrganization);
    assert_eq!(
        outsiders,
        [Some(other), Some(Outsiders::Chat(Outside::Guests))]
    );
    let taken = |id: &str| (id.to_owned(), Decision::TakeMessage, 6);
    assert_eq!(decided(&alice), [taken("group-1"), taken("meeting-1")]);
    // The rules decided: the model only wrote each reply.
    assert_eq!(alice.asked(), 2);
    assert!(alice.posts().is_empty());
    let can = "people outside your organization can read this chat";
    let other = format!("{can} (people from another organization are among its members)");
    let guests = format!("{can} (guests are among its members)");
    let at = utc("2026-12-15 09:02") as u64;
    let held = |why: &str| Posting::Failed {
        at,
        error: format!("not posted: {why}, and {NOT_CONFIRMED}"),
    };
    assert_eq!(
        reasons(&alice),
        [
            (other.clone(), Some(held(&other))),
            (guests.clone(), Some(held(&guests))),
        ]
    );
    let entries = alice.entries();
    assert!(
        entries
            .iter()
            .all(|entry| entry.reply.as_deref() == Some(TAKEN))
    );
    let queue = log::queue(&alice.profile, at).unwrap();
    assert_eq!(queue.len(), 2);
    let shown = log::describe_queue("alice", &queue);
    assert!(shown.contains(&other) && shown.contains(&guests), "{shown}");
    let read = alice.batches().concat();
    assert!(
        read.iter().all(|url| !url.ends_with("/members")),
        "{read:?}"
    );

    // Once Outlook automatic replies allow everyone outside the organization, as read again
    // after 15 minutes, the take-a-message reply is posted, as to an asker outside it.
    alice.external_audience(Some("all"));
    alice.serve(CHATS, chats("2026-12-15 09:19:10"));
    let group = vec![mention("group-2", "2026-12-15 09:19")];
    alice.serve(&newest_sent(GROUP), list(group, None));
    let meeting = vec![mention("meeting-2", "2026-12-15 09:19:10")];
    alice.serve(&newest_sent(MEETING), list(meeting, None));
    alice.at("2026-12-15 09:20").await;
    let posts = alice.posts();
    assert_eq!(posts.len(), 2);
    for (post, (chat, id)) in posts
        .iter()
        .zip([(GROUP, "group-2"), (MEETING, "meeting-2")])
    {
        let url = format!("/chats/{chat}/messages/replyWithQuote");
        assert_eq!(post["actionUrl"], json!(url));
        assert_eq!(post["jsonBody"]["messageIds"], json!([id]));
        let text = &post["jsonBody"]["replyMessage"]["body"]["content"];
        let html = crate::standin::teams_html::template_html(TAKEN);
        assert_eq!(text.as_str(), Some(html.as_str()));
    }
    let decisions = decided(&alice);
    assert_eq!(decisions[2..], [taken("group-2"), taken("meeting-2")]);
    let entries = alice.entries();
    let posted = |entry: &Entry| matches!(entry.posting, Some(Posting::Posted { .. }));
    assert!(entries[2..].iter().all(posted), "{entries:?}");
    assert_eq!(alice.asked(), 4);

    // Only the result is kept, in memory: no file or log keeps a member.
    let log = std::fs::read_to_string(alice.profile.standin_log_path()).unwrap();
    let kept = alice.kept().unwrap().to_string();
    let lines = [alice.logged(), alice.decided()].concat().join("\n");
    let audit = alice.audit();
    for text in [&log, &kept, &lines, &audit] {
        for marker in [PRIVATE, SAM, GUEST, FABRIKAM] {
            assert!(!text.contains(marker), "{marker} in {text}");
        }
    }
}

/// In a watched shared channel, shared with a team of another organization, and in a standard
/// channel whose team has a guest, an asker in the organization gets the take-a-message reply,
/// not an answer, held as for an asker outside it while Outlook automatic replies don't allow
/// everyone outside the organization. The other organization's team's members aren't read.
#[tokio::test]
async fn a_shared_channel_and_one_whose_team_has_a_guest_get_only_take_a_message_replies() {
    let mut alice = Alice::new();
    alice.with_agent(true);
    watch(&alice, &[(PAYMENTS, RELEASES), (PLATFORM, LAUNCH)]);
    serve_channel(&alice, PAYMENTS, RELEASES, "standard");
    let team = [colleagues(), vec![member(GUEST, TENANT, &["guest"])]].concat();
    alice.serve(&audience::team_members(PAYMENTS), list(team, None));
    serve_channel(&alice, PLATFORM, LAUNCH, "shared");
    let members = audience::channel_members(PLATFORM, LAUNCH);
    alice.serve(&members, list(colleagues(), None));
    let teams = vec![
        shared_team(PLATFORM, TENANT, true),
        shared_team(PARTNER, FABRIKAM, false),
    ];
    alice.serve(&audience::shared_with(PLATFORM, LAUNCH), list(teams, None));
    alice.at("2026-12-15 09:00").await;
    let since = "2026-12-15 09:00";
    thread_in(
        &alice,
        PAYMENTS,
        RELEASES,
        "1001",
        since,
        "2026-12-15 09:01",
    );
    thread_in(
        &alice,
        PLATFORM,
        LAUNCH,
        "2001",
        since,
        "2026-12-15 09:01:30",
    );
    alice.at("2026-12-15 09:02").await;

    let found = alice.found().concat();
    let outsiders: Vec<Option<Outsiders>> = found.iter().map(|asked| asked.outsiders).collect();
    let guests = Some(Outsiders::Channel(Outside::Guests));
    assert_eq!(
        outsiders,
        [guests, Some(Outsiders::Channel(Outside::Shared))]
    );
    let taken = |id: &str| (id.to_owned(), Decision::TakeMessage, 6);
    assert_eq!(decided(&alice), [taken("1001"), taken("2001")]);
    // The rules decided: the model only wrote each reply.
    assert_eq!(alice.asked(), 2);
    assert!(alice.posts().is_empty());
    let can = "people outside your organization can read this channel";
    let guests = format!("{can} (guests are among its members)");
    let shared =
        format!("{can} (it is shared with a team that has people outside your organization)");
    let at = utc("2026-12-15 09:02") as u64;
    let held = |why: &str| Posting::Failed {
        at,
        error: format!("not posted: {why}, and {NOT_CONFIRMED}"),
    };
    assert_eq!(
        reasons(&alice),
        [
            (guests.clone(), Some(held(&guests))),
            (shared.clone(), Some(held(&shared))),
        ]
    );
    let queue = log::queue(&alice.profile, at).unwrap();
    let shown = log::describe_queue("alice", &queue);
    assert!(
        shown.contains(&guests) && shown.contains(&shared),
        "{shown}"
    );
    let read = alice.batches().concat();
    assert!(
        read.contains(&audience::shared_with(PLATFORM, LAUNCH)),
        "{read:?}"
    );
    assert!(
        read.iter().all(|url| !url.contains("allowedMembers")),
        "{read:?}"
    );
}

/// Where everyone who can read a reply is in the organization, an asker in it gets an answer,
/// posted as before: in a group chat whose members are, a standard channel whose team's are,
/// and a shared channel shared only with teams of the organization whose members who can read
/// it are. A 1:1 chat isn't checked, even when the chat list doesn't give its members.
#[tokio::test]
async fn chats_and_channels_only_the_organization_can_read_answer_as_before() {
    let mut alice = Alice::new();
    alice.with_agent(true);
    watch(&alice, &[(PAYMENTS, RELEASES), (PLATFORM, LAUNCH)]);
    serve_channel(&alice, PAYMENTS, RELEASES, "standard");
    alice.serve(&audience::team_members(PAYMENTS), list(colleagues(), None));
    serve_channel(&alice, PLATFORM, LAUNCH, "shared");
    let members = audience::channel_members(PLATFORM, LAUNCH);
    alice.serve(&members, list(colleagues(), None));
    let teams = vec![
        shared_team(PLATFORM, TENANT, true),
        shared_team(PAYMENTS, TENANT, false),
    ];
    alice.serve(&audience::shared_with(PLATFORM, LAUNCH), list(teams, None));
    for team in [PLATFORM, PAYMENTS] {
        let allowed = audience::allowed_members(PLATFORM, LAUNCH, team);
        alice.serve(&allowed, list(colleagues(), None));
    }
    alice.at("2026-12-15 09:00").await;
    let one = without_members(chat(ONE, "oneOnOne", "2026-12-15 09:01:10", None));
    let group = chat(GROUP, "group", "2026-12-15 09:01", None);
    alice.serve(CHATS, list(vec![group, one], None));
    let group = vec![mention("group-1", "2026-12-15 09:01")];
    alice.serve(&newest_sent(GROUP), list(group, None));
    let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
    let one = vec![message("one-1", adele(), "2026-12-15 09:01:10", &ask, &[])];
    alice.serve(&newest_sent(ONE), list(one, None));
    let since = "2026-12-15 09:00";
    thread_in(
        &alice,
        PAYMENTS,
        RELEASES,
        "1001",
        since,
        "2026-12-15 09:01:20",
    );
    thread_in(
        &alice,
        PLATFORM,
        LAUNCH,
        "2001",
        since,
        "2026-12-15 09:01:30",
    );
    alice.at("2026-12-15 09:02").await;

    let found = alice.found().concat();
    assert_eq!(found.len(), 4);
    assert!(
        found.iter().all(|asked| asked.outsiders.is_none()),
        "{found:?}"
    );
    let answered = |id: &str| (id.to_owned(), Decision::Answer, 8);
    assert_eq!(
        decided(&alice),
        [
            answered("group-1"),
            answered("one-1"),
            answered("1001"),
            answered("2001"),
        ]
    );
    let entries = alice.entries();
    let posted = |entry: &Entry| matches!(entry.posting, Some(Posting::Posted { .. }));
    assert!(entries.iter().all(posted), "{entries:?}");
    assert_eq!(alice.posts().len(), 4);
    let read = alice.batches().concat();
    for chat in [ONE, GROUP] {
        assert!(!read.contains(&audience::chat_members(chat)), "{read:?}");
    }
    let allowed = audience::allowed_members(PLATFORM, LAUNCH, PAYMENTS);
    for url in [audience::team_members(PAYMENTS), allowed] {
        assert!(read.contains(&url), "{url}: {read:?}");
    }
}

/// Who can read a chat or channel counts as people outside the organization when it isn't
/// known: Work IQ refuses the chat list with its members (from then on the watcher reads the
/// list without them, and each chat's members on their own), refuses a chat's members or
/// doesn't give them, or doesn't give a channel. Throttling skips the whole poll instead,
/// deciding nothing, as for messages; a 1:1 chat goes on as before.
#[tokio::test]
async fn members_that_cannot_be_read_count_as_people_outside_the_organization() {
    let mut alice = Alice::new();
    let refused = json!({ "statusCode": 400, "data": { "error": { "message": PRIVATE } } });
    alice.serve(CHATS, refused);
    alice.serve(CHATS_WITHOUT_MEMBERS, list(Vec::new(), None));
    watch(&alice, &[(PAYMENTS, RELEASES)]);
    alice.at("2026-12-15 09:00").await;
    let fallback = "stand-in: Work IQ didn't give your chats with their members (it answered \
                    400), so the agent reads the members of a group or meeting chat with a \
                    question on their own";
    let logged = alice.logged();
    assert!(logged.contains(&fallback.to_owned()), "{logged:?}");

    let chats = vec![
        without_members(chat(GROUP, "group", "2026-12-15 09:01", None)),
        without_members(chat(MEETING, "meeting", "2026-12-15 09:01:05", None)),
        without_members(chat(ONE, "oneOnOne", "2026-12-15 09:01:10", None)),
    ];
    alice.serve(CHATS_WITHOUT_MEMBERS, list(chats, None));
    let group = vec![mention("group-1", "2026-12-15 09:01")];
    alice.serve(&newest_sent(GROUP), list(group, None));
    let meeting = vec![mention("meeting-1", "2026-12-15 09:01:05")];
    alice.serve(&newest_sent(MEETING), list(meeting, None));
    let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
    let one = vec![message("one-1", adele(), "2026-12-15 09:01:10", &ask, &[])];
    alice.serve(&newest_sent(ONE), list(one, None));
    let since = "2026-12-15 09:00";
    thread_in(
        &alice,
        PAYMENTS,
        RELEASES,
        "1001",
        since,
        "2026-12-15 09:01:20",
    );
    let throttled = json!({ "statusCode": 429, "data": { "error": { "message": PRIVATE } } });
    alice.serve(&audience::chat_members(GROUP), throttled);
    alice.at("2026-12-15 09:02").await;
    assert!(alice.entries().is_empty());
    assert_eq!(
        alice.logged(),
        [
            "stand-in: skipped polling your Teams chats: Work IQ is throttling calls; the next \
             poll is at Tue 2026-12-15 10:06"
        ]
    );

    let denied = json!({ "statusCode": 403, "data": { "error": { "message": PRIVATE } } });
    alice.serve(&audience::chat_members(GROUP), denied);
    alice.at("2026-12-15 09:06").await;
    let taken = |id: &str| (id.to_owned(), Decision::TakeMessage, 6);
    assert_eq!(
        decided(&alice),
        [
            taken("group-1"),
            taken("meeting-1"),
            ("one-1".to_owned(), Decision::Answer, 8),
            taken("1001"),
        ]
    );
    let may = |place: &str| {
        format!(
            "people outside your organization may read this {place} (Proofkin couldn't read \
             its members)"
        )
    };
    let entries = alice.entries();
    let why: Vec<&str> = entries.iter().map(|entry| entry.reason.as_str()).collect();
    assert_eq!(
        [why[0], why[1], why[3]],
        [may("chat"), may("chat"), may("channel")]
    );
    let queue = log::queue(&alice.profile, utc("2026-12-15 09:06") as u64).unwrap();
    assert_eq!(queue.len(), 3);
    assert_eq!(reads(&alice, CHATS), 1);
    for url in [
        audience::chat_members(MEETING),
        audience::channel_info(PAYMENTS, RELEASES),
    ] {
        assert_eq!(reads(&alice, &url), 1, "{url}");
    }
}

/// Who can read a chat or a channel is read at most once in 15 minutes, however many questions
/// are asked there, then again; and the reads count toward the stand-in's own daily Work IQ
/// budget.
#[tokio::test]
async fn members_are_read_at_most_once_per_chat_or_channel_in_15_minutes() {
    let mut alice = Alice::new();
    let refused = json!({ "statusCode": 403, "data": { "error": { "message": PRIVATE } } });
    alice.serve(CHATS, refused);
    alice.serve(CHATS_WITHOUT_MEMBERS, list(Vec::new(), None));
    alice.serve(&audience::chat_members(GROUP), list(colleagues(), None));
    watch(&alice, &[(PAYMENTS, RELEASES)]);
    serve_channel(&alice, PAYMENTS, RELEASES, "standard");
    alice.serve(&audience::team_members(PAYMENTS), list(colleagues(), None));
    alice.at("2026-12-15 09:00").await;

    let urls = [
        audience::chat_members(GROUP),
        audience::channel_info(PAYMENTS, RELEASES),
        audience::team_members(PAYMENTS),
    ];
    let mut since = "2026-12-15 09:00".to_owned();
    let polls = [
        ("09:01", "09:02", 1),
        ("09:03", "09:04", 1),
        ("09:15", "09:16", 1),
        ("09:17", "09:18", 2),
    ];
    for (n, (asked, polled, times)) in polls.into_iter().enumerate() {
        let asked = format!("2026-12-15 {asked}");
        let chats = vec![without_members(chat(GROUP, "group", &asked, None))];
        alice.serve(CHATS_WITHOUT_MEMBERS, list(chats, None));
        let group = vec![mention(&format!("group-{n}"), &asked)];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let root = format!("100{n}");
        thread_in(&alice, PAYMENTS, RELEASES, &root, &since, &asked);
        alice.at(&format!("2026-12-15 {polled}")).await;
        assert_eq!(alice.found().concat().len(), 2, "at {polled}");
        for url in &urls {
            assert_eq!(reads(&alice, url), times, "{url} at {polled}");
        }
        since = asked;
    }
    let audit = alice.profile.dir.join(crate::workiq::audit::FILE);
    let calls = crate::workiq::audit::read(&audit).unwrap();
    assert_eq!(calls.len(), alice.fetches() + alice.functions().len());
    assert!(calls.iter().all(|call| call.purpose == "stand-in"));
}

/// The Where it listens tab lists a team's channels, each saying who can read it from the
/// same check the stand-in makes before answering there, read for them all together: the
/// channels' kinds in one fetch, then their members (the team's once for all its standard
/// channels) with the teams a shared one is shared with, then the members those teams allow
/// in. Listing a team costs a few calls on the stand-in's budget, not a few for each channel.
#[tokio::test]
async fn a_teams_channels_are_checked_together_reading_its_members_once() {
    const GENERAL: &str = "19:general3c4d@thread.tacv2";
    const DESIGN: &str = "19:design7e8f@thread.tacv2";
    const SECRET: &str = "19:secret1a2b@thread.tacv2";
    const OPS: &str = "19:ops9a8b@thread.tacv2";
    let alice = Alice::new();
    let payments = json!({ "id": PAYMENTS, "displayName": "Payments" });
    alice.serve(channels::JOINED_TEAMS, list(vec![payments], None));
    let names = [
        (GENERAL, "General"),
        (RELEASES, "Releases"),
        (DESIGN, "Design"),
        (SECRET, "Secret"),
        (LAUNCH, "Launch"),
        (OPS, "Ops"),
    ];
    let listed = names
        .iter()
        .map(|(id, name)| json!({ "id": id, "displayName": name }))
        .collect();
    alice.serve(&channels::channels_of(PAYMENTS), list(listed, None));
    // Three standard channels, whose team is all in Alice's organization; a private one with
    // a guest; a shared one, shared only with Platform, whose members allowed in are all in
    // it; and Ops, which Work IQ doesn't give.
    for channel in [GENERAL, RELEASES, DESIGN] {
        serve_channel(&alice, PAYMENTS, channel, "standard");
    }
    alice.serve(&audience::team_members(PAYMENTS), list(colleagues(), None));
    serve_channel(&alice, PAYMENTS, SECRET, "private");
    let guest = [colleagues(), vec![member(GUEST, TENANT, &["guest"])]].concat();
    let secret = audience::channel_members(PAYMENTS, SECRET);
    alice.serve(&secret, list(guest, None));
    serve_channel(&alice, PAYMENTS, LAUNCH, "shared");
    let members = audience::channel_members(PAYMENTS, LAUNCH);
    alice.serve(&members, list(colleagues(), None));
    let teams = vec![
        shared_team(PAYMENTS, TENANT, true),
        shared_team(PLATFORM, TENANT, false),
    ];
    alice.serve(&audience::shared_with(PAYMENTS, LAUNCH), list(teams, None));
    for team in [PAYMENTS, PLATFORM] {
        let allowed = audience::allowed_members(PAYMENTS, LAUNCH, team);
        alice.serve(&allowed, list(colleagues(), None));
    }

    let tokens = Arc::new(crate::workiq::client::FixedToken("token".to_owned()));
    let audit = Arc::new(crate::workiq::audit::Audit::for_profile(&alice.profile));
    let client = Client::with_transport(alice.work_iq.clone(), tokens).with_audit(audit);
    let listing = places::channels(&client, &alice.profile, PAYMENTS, "")
        .await
        .unwrap();
    let said: Vec<(&str, Option<Outside>)> = listing
        .items
        .iter()
        .map(|found| (found.channel.channel.as_str(), found.outside))
        .collect();
    assert_eq!(
        said,
        [
            ("General", None),
            ("Releases", None),
            ("Design", None),
            ("Secret", Some(Outside::Guests)),
            ("Launch", None),
            ("Ops", Some(Outside::Unknown)),
        ]
    );
    // The teams, the channels, their kinds, their members with the shared one's teams, and
    // the members those teams allow in: one fetch each.
    let batches = alice.batches();
    assert_eq!(batches.len(), 5, "{batches:?}");
    assert_eq!(batches[2].len(), names.len(), "{batches:?}");
    assert_eq!(reads(&alice, &audience::team_members(PAYMENTS)), 1);
}
