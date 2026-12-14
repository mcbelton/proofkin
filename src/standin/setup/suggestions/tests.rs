//! Tests of what setting up answering in a place suggests, with the fake Work IQ the chat
//! watcher's tests use (see [`crate::standin::chats`]): no test reaches Microsoft 365.

use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::Access;
use crate::standin::channels::Channel;
use crate::standin::chats::tests::{
    FakeWorkIq, GROUP, NoWait, OWNER, PRIVATE, adele, list, megan, message, next_page, ok, user,
    utc,
};
use crate::standin::listening::{ChatType, ListenedChat, ListenedTeam, PlaceTopics};
use crate::standin::tests::{profile, topic};
use crate::workiq::audit::{self, Audit};
use crate::workiq::client::FixedToken;

/// Lunch, another group chat Alice listed.
const LUNCH: &str = "19:lunch@thread.v2";
/// Standup, a group chat Alice listed whose messages take three pages.
const STANDUP: &str = "19:standup@thread.v2";
/// The team Payments, its channel General, and its channel Releases, which Alice listed on its
/// own too.
const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
const GENERAL: &str = "19:general0a1b2c@thread.tacv2";
const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
/// Lee Gu, in Alice's tenant.
const LEE: &str = "1ee00000-0000-4000-8000-000000001ee0";
/// When the flow suggests: 2026-12-15 09:00 UTC.
const NOW: &str = "2026-12-15 09:00";

/// The questions of Release planning, newest first, as the flow reads them.
const ASKED: [&str; 6] = [
    "When does the payments release ship?",
    "Alice Smith how do I get access to the payments sandbox?",
    "Who is the backup IC this week?",
    "When is the code freeze?",
    "When does the payments release ship?",
    "Is the Plex TSG up to date?",
];

fn lee() -> Value {
    user(LEE, "Lee Gu")
}

/// A bot, as Microsoft Graph gives a message's sender that is an app.
fn bot() -> Value {
    json!({ "application": { "id": "b07", "displayName": "Build bot" }, "user": null })
}

/// `from`'s message `id` at `at` saying `text`, in the chat `chat`.
fn in_chat(chat: &str, id: &str, from: Value, at: &str, text: &str) -> Value {
    let mut said = message(id, from, at, &format!("<p>{text}</p>"), &[]);
    said["chatId"] = json!(chat);
    said
}

/// `from`'s message `id` at `at` saying `text`, the first of a thread in the channel `channel`
/// of the team Payments.
fn in_channel(channel: &str, id: &str, from: Value, at: &str, text: &str) -> Value {
    let mut said = message(id, from, at, &format!("<p>{text}</p>"), &[]);
    said["channelIdentity"] = json!({ "teamId": PAYMENTS, "channelId": channel });
    said
}

/// The messages of the group chat Release planning, newest first, as Work IQ gives them: the
/// questions of [`ASKED`], with a message of Lunch, a bot's, Alice's own, another stand-in's
/// reply, chatter, and a question from before the last 30 days.
fn release_planning() -> Vec<Value> {
    let lunch = format!("{PRIVATE} where shall we have lunch?");
    let label = format!("Megan Bowen's stand-in (AI): Megan is out. Is it {PRIVATE} urgent?");
    vec![
        in_chat(GROUP, "m9", megan(), "2026-12-14 16:00", ASKED[0]),
        in_chat(LUNCH, "elsewhere", adele(), "2026-12-14 15:00", &lunch),
        in_chat(
            GROUP,
            "m8",
            bot(),
            "2026-12-14 14:00",
            "Build failed: retry?",
        ),
        in_chat(
            GROUP,
            "m7",
            user(OWNER, "Alice Smith"),
            "2026-12-14 13:00",
            &format!("Can someone check the {PRIVATE} notes?"),
        ),
        in_chat(GROUP, "m6", megan(), "2026-12-14 12:00", &label),
        in_chat(GROUP, "m5", adele(), "2026-12-13 10:00", ASKED[1]),
        in_chat(GROUP, "m4", adele(), "2026-12-12 10:00", "Thanks, all!"),
        in_chat(GROUP, "m3", lee(), "2026-12-11 10:00", ASKED[2]),
        in_chat(GROUP, "m2", megan(), "2026-12-10 10:00", ASKED[3]),
        in_chat(GROUP, "m1", adele(), "2026-12-09 10:00", ASKED[4]),
        in_chat(GROUP, "m0", adele(), "2026-12-08 10:00", ASKED[5]),
        in_chat(
            GROUP,
            "old",
            adele(),
            "2026-11-01 10:00",
            &format!("{PRIVATE} when is the offsite?"),
        ),
    ]
}

/// Alice, signed in to Work IQ as Alice Smith, whose stand-in has the topic payments-release
/// and listed the group chats Release planning, Lunch and Standup, the team Payments, and its
/// channel Releases on its own; with the fake Work IQ, serving who she is, the messages of
/// Release planning and Lunch, the team's channels and each channel's messages.
struct Alice {
    root: tempfile::TempDir,
    profile: Profile,
    work_iq: Arc<FakeWorkIq>,
}

impl Alice {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let profile = profile(root.path(), Some("Alice Smith"));
        let chat = |id: &str, name: &str| ListenedChat {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: ChatType::Group,
            ..ListenedChat::default()
        };
        let standin = StandIn {
            topics: vec![topic("payments-release")],
            chats: vec![
                chat(GROUP, "Release planning"),
                chat(LUNCH, "Lunch"),
                chat(STANDUP, "Standup"),
            ],
            teams: vec![ListenedTeam {
                id: PAYMENTS.to_owned(),
                name: "Payments".to_owned(),
                ..ListenedTeam::default()
            }],
            channels: vec![Channel {
                team: "Payments".to_owned(),
                team_id: Some(PAYMENTS.to_owned()),
                channel: "Releases".to_owned(),
                channel_id: Some(RELEASES.to_owned()),
                ..Channel::default()
            }],
            ..StandIn::default()
        };
        standin.save(&profile.standin_path()).unwrap();
        let work_iq = Arc::new(FakeWorkIq::new());
        let me = json!({ "id": OWNER, "displayName": "Alice Smith" });
        work_iq.serve(ME, ok(me));
        work_iq.serve(&chats::messages(GROUP), list(release_planning(), None));
        let lunch = vec![
            in_chat(
                LUNCH,
                "l2",
                adele(),
                "2026-12-14 11:00",
                &format!("{PRIVATE} where shall we have lunch today?"),
            ),
            in_chat(
                LUNCH,
                "l1",
                megan(),
                "2026-12-13 11:00",
                "Is the canteen open?",
            ),
        ];
        work_iq.serve(&chats::messages(LUNCH), list(lunch, None));
        let channels = vec![
            json!({ "id": GENERAL, "displayName": "General" }),
            json!({ "id": RELEASES, "displayName": "Releases" }),
        ];
        work_iq.serve(&channels::channels_of(PAYMENTS), list(channels, None));
        let general = vec![
            in_channel(
                GENERAL,
                "g2",
                adele(),
                "2026-12-14 09:00",
                "Where are the onboarding docs?",
            ),
            in_channel(
                RELEASES,
                "g1",
                megan(),
                "2026-12-13 09:00",
                &format!("{PRIVATE} is the release train late?"),
            ),
            in_channel(
                GENERAL,
                "g0",
                lee(),
                "2026-12-12 09:00",
                "How do I join the on-call rota?",
            ),
        ];
        work_iq.serve(&messages_of(&channel(GENERAL)), list(general, None));
        let releases = vec![in_channel(
            RELEASES,
            "r1",
            megan(),
            "2026-12-14 08:00",
            "Is the release train on time?",
        )];
        work_iq.serve(&messages_of(&channel(RELEASES)), list(releases, None));
        Self {
            root,
            profile,
            work_iq,
        }
    }

    /// Serves Standup's messages on three pages, each with a question.
    fn serve_standup(&self) {
        let page = |n: usize| format!("{}?$skiptoken={n}", chats::messages(STANDUP));
        let pages = [
            (chats::messages(STANDUP), "Who runs the retro?", Some(2)),
            (page(2), "Where is the Q1 roadmap?", Some(3)),
            (page(3), "When is the demo day?", None),
        ];
        for (at, (url, question, next)) in pages.into_iter().enumerate() {
            let day = format!("2026-12-1{} 10:00", 4 - at);
            let said = in_chat(STANDUP, &format!("s{at}"), adele(), &day, question);
            let next = next.map(|n| next_page(STANDUP, n));
            self.work_iq.serve(&url, list(vec![said], next.as_deref()));
        }
    }

    /// A Work IQ client for her stand-in, with a budget of `budget` calls a day.
    fn client(&self, budget: u32) -> Client {
        let audit = Audit::for_profile(&self.profile).with_standin_budget(budget);
        let tokens = Arc::new(FixedToken("token".to_owned()));
        Client::with_transport(self.work_iq.clone(), tokens)
            .with_audit(Arc::new(audit))
            .with_sleeper(Arc::new(NoWait))
    }

    fn standin(&self) -> StandIn {
        StandIn::load(&self.profile.standin_path()).unwrap()
    }

    /// Opens setting up answering in `listed`.
    fn open(&self, listed: &Listed) {
        StandIn::update(&self.profile.standin_path(), |standin| {
            standin.open_setup(listed, 1)?;
            Ok(())
        })
        .unwrap();
    }

    /// The recent questions of `listed`, read through `client`, at [`NOW`].
    async fn recent(&self, listed: &Listed, client: &Client) -> Result<Recent, Refused> {
        recent(&self.standin(), listed, client, utc(NOW)).await
    }

    /// The URLs of each fetch so far.
    fn fetched(&self) -> Vec<Vec<String>> {
        self.work_iq.batches()
    }

    /// The text of every file under Alice's folder, with its path.
    fn files(&self) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut folders = vec![self.root.path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let bytes = std::fs::read(&path).unwrap();
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    found.push((path.display().to_string(), text));
                }
            }
        }
        found
    }
}

/// The channel `channel` of the team Payments, as a place to read.
fn channel(channel: &str) -> Target {
    Target::Channel {
        team: PAYMENTS.to_owned(),
        channel: channel.to_owned(),
    }
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|&text| text.to_owned()).collect()
}

/// Everything suggested from `recent`, the subject and the questions to try, in one text.
fn suggested(recent: &Recent, owner: &[String]) -> String {
    let named = subject(&recent.name, &asked(&recent.questions, owner));
    let tried = try_questions(&recent.questions, owner);
    format!("{named:?} {tried:?}")
}

/// A flow opened from one place suggests from that place only. From the group chat Release
/// planning, Work IQ is asked for who Alice is and that chat's messages, nothing else, and the
/// message of Lunch it gives there is dropped: no subject or question comes from Lunch, nor
/// from Alice herself, a bot or another stand-in. From Lunch, only Lunch's. From the team
/// Payments, its channels but Releases, which she listed on its own, and the message of
/// Releases Work IQ gives in General's is dropped; from Releases, only Releases'. A place she
/// hasn't listed reads nothing.
#[tokio::test]
async fn suggestions_come_only_from_the_place_the_flow_was_opened_from() {
    let alice = Alice::new();
    let client = alice.client(600);
    let owner = owner_names(&alice.profile, &alice.standin());
    assert_eq!(owner, ["Alice Smith"]);

    let planning = Listed::Chat(GROUP.to_owned());
    alice.open(&planning);
    let read = alice.recent(&planning, &client).await.unwrap();
    assert_eq!(read.questions, ASKED);
    assert_eq!((read.read, read.dropped), (10, 1));
    assert_eq!(
        alice.fetched(),
        [vec![ME.to_owned(), chats::messages(GROUP)]]
    );
    let from_planning = suggested(&read, &owner);
    for elsewhere in ["lunch", "canteen", PRIVATE, "retry", "urgent"] {
        assert!(!from_planning.contains(elsewhere), "{from_planning}");
    }

    let lunch = Listed::Chat(LUNCH.to_owned());
    alice.open(&lunch);
    let read = alice.recent(&lunch, &client).await.unwrap();
    assert_eq!(read.name, "Lunch");
    let asked_there = [
        format!("{PRIVATE} where shall we have lunch today?"),
        "Is the canteen open?".to_owned(),
    ];
    assert_eq!(read.questions, asked_there);
    assert_eq!(alice.fetched()[1], [ME.to_owned(), chats::messages(LUNCH)]);
    let from_lunch = suggested(&read, &owner);
    for planning in ["payments", "sandbox", "backup", "freeze", "Plex"] {
        assert!(!from_lunch.contains(planning), "{from_lunch}");
    }

    let team = Listed::Team(PAYMENTS.to_owned());
    alice.open(&team);
    let read = alice.recent(&team, &client).await.unwrap();
    assert_eq!(read.place, "the team \"Payments\"");
    let in_general = [
        "Where are the onboarding docs?",
        "How do I join the on-call rota?",
    ];
    assert_eq!(read.questions, in_general);
    assert_eq!(read.dropped, 1, "the message of Releases in General's page");
    assert_eq!(
        alice.fetched()[2..],
        [
            vec![ME.to_owned(), channels::channels_of(PAYMENTS)],
            vec![messages_of(&channel(GENERAL))],
        ]
    );

    let releases = Listed::Channel {
        team: PAYMENTS.to_owned(),
        channel: RELEASES.to_owned(),
    };
    alice.open(&releases);
    let read = alice.recent(&releases, &client).await.unwrap();
    assert_eq!(read.name, "Payments / Releases");
    assert_eq!(read.questions, ["Is the release train on time?"]);
    assert_eq!(
        alice.fetched()[4..],
        [vec![ME.to_owned(), messages_of(&channel(RELEASES))]]
    );

    let unlisted = Listed::Chat("19:other@thread.v2".to_owned());
    let (field, why) = alice.recent(&unlisted, &client).await.unwrap_err();
    assert_eq!(field, "place");
    assert!(format!("{why:#}").starts_with("you haven't listed the chat"));
    assert_eq!(
        alice.fetched().len(),
        5,
        "nothing read for a place not listed"
    );
}

/// Each Work IQ read the flow makes is a call on the stand-in's daily budget, in the Work IQ
/// audit log as the stand-in's, and is made only while the stand-in keeps half of the budget
/// for answering: reading Standup's three pages on a budget of 4 calls a day stops after two,
/// suggesting from what it read, and a read after that is refused before Work IQ is asked.
/// Nothing it read is kept: standin.json is as it was, and no file holds a message or a
/// question it read.
#[tokio::test]
async fn each_read_counts_on_the_standins_budget_and_nothing_it_read_is_kept() {
    let alice = Alice::new();
    alice.serve_standup();
    let saved = std::fs::read_to_string(alice.profile.standin_path()).unwrap();
    let audited = || audit::read(&alice.profile.dir.join(audit::FILE)).unwrap();

    let client = alice.client(600);
    let planning = Listed::Chat(GROUP.to_owned());
    let read = alice.recent(&planning, &client).await.unwrap();
    assert_eq!(read.calls, 1);
    assert_eq!(
        read.describe(),
        "6 questions in the group chat \"Release planning\" in the last 30 days, read in 1 Work \
         IQ call on the stand-in's daily budget"
    );
    let entries = audited();
    assert_eq!(entries.len(), alice.fetched().len());
    assert!(
        entries
            .iter()
            .all(|entry| entry.purpose == "stand-in" && entry.outcome == "ok"),
        "{entries:?}"
    );
    assert_eq!(allowance(&client).unwrap().used, 1);

    // 4 calls a day, of which 2 are kept for answering.
    std::fs::remove_file(alice.profile.dir.join(audit::FILE)).unwrap();
    let small = alice.client(4);
    let standup = Listed::Chat(STANDUP.to_owned());
    let before = alice.fetched().len();
    let read = alice.recent(&standup, &small).await.unwrap();
    assert_eq!(read.calls, 2);
    assert_eq!(
        read.questions,
        ["Who runs the retro?", "Where is the Q1 roadmap?"]
    );
    let kept = "it stopped to keep 2 of the stand-in's Work IQ calls for answering today";
    assert_eq!(read.notes, [kept]);
    assert_eq!(alice.fetched().len(), before + 2);
    assert_eq!(audited().len(), 2);
    let calls = allowance(&small).unwrap();
    assert_eq!((calls.used, calls.may_use), (2, 0));
    let (field, why) = alice.recent(&standup, &small).await.unwrap_err();
    assert_eq!(field, "budget");
    assert_eq!(
        format!("{why:#}"),
        "Proofkin can't read the group chat \"Standup\" to suggest from today: the stand-in has \
         used 2 of its 4 Work IQ calls a day, and keeps 2 for answering"
    );
    assert_eq!(
        alice.fetched().len(),
        before + 2,
        "refused before Work IQ is asked"
    );

    assert_eq!(
        std::fs::read_to_string(alice.profile.standin_path()).unwrap(),
        saved
    );
    let read_there = [
        PRIVATE,
        "sandbox",
        "backup IC",
        "code freeze",
        "Plex",
        "retro",
        "roadmap",
        "Lee Gu",
        "Megan",
    ];
    for (path, text) in alice.files() {
        for marker in read_there {
            assert!(!text.contains(marker), "{marker} in {path}: {text}");
        }
    }
}

/// The subject suggested for a place is its name, then the subjects its recent questions ask
/// about most, each in a few of a question's own words: in Release planning, the payments
/// release, asked about twice, then the newest others, as many as [`MAX_SUBJECTS`]. Subjects
/// with the same words, whatever their case and plurals, are one, in the words of the newest
/// question; one that only adds words to another is left out; and Alice's name is never one.
/// Without questions, the subject is the place's name; without either, there is none.
#[tokio::test]
async fn the_subject_is_suggested_from_the_places_name_and_its_recent_questions() {
    let alice = Alice::new();
    let client = alice.client(600);
    let read = alice
        .recent(&Listed::Chat(GROUP.to_owned()), &client)
        .await
        .unwrap();
    let owner = owner_names(&alice.profile, &alice.standin());
    let found = asked(&read.questions, &owner);
    let subjects: Vec<(&str, usize)> = found
        .iter()
        .map(|asked| (asked.subject.as_str(), asked.questions))
        .collect();
    assert_eq!(
        subjects,
        [
            ("payments release ship", 2),
            ("access payments sandbox", 1),
            ("backup IC", 1),
        ]
    );
    assert_eq!(
        subject(&read.name, &found).as_deref(),
        Some(
            "Release planning: questions about payments release ship, access payments sandbox \
             and backup IC"
        )
    );

    let same = strings(&[
        "Where are the payments sandboxes?",
        "WHERE IS THE PAYMENTS SANDBOX?",
        "Where's the payments sandbox?",
        "When is the code freeze?",
        "When does the code freeze start?",
        "Alice, any news?",
    ]);
    let found = asked(&same, &owner);
    let subjects: Vec<(&str, usize)> = found
        .iter()
        .map(|asked| (asked.subject.as_str(), asked.questions))
        .collect();
    assert_eq!(
        subjects,
        [("payments sandboxes", 3), ("code freeze", 1), ("news", 1)]
    );
    assert_eq!(
        subject("", &found).as_deref(),
        Some("Questions about payments sandboxes, code freeze and news")
    );
    assert_eq!(
        subject("Release planning", &[]).as_deref(),
        Some("Release planning")
    );
    assert_eq!(subject("", &[]), None);
}

/// Five of the place's recent questions are suggested to try, newest first: the newest on each
/// subject first, each once whatever its case, then the newest others when fewer subjects
/// were asked about. None is Alice's own, a bot's or another stand-in's, nor from before the
/// last 30 days.
#[tokio::test]
async fn five_of_the_places_recent_questions_are_suggested_to_try() {
    let alice = Alice::new();
    let client = alice.client(600);
    let read = alice
        .recent(&Listed::Chat(GROUP.to_owned()), &client)
        .await
        .unwrap();
    let owner = owner_names(&alice.profile, &alice.standin());
    let tried = try_questions(&read.questions, &owner);
    assert_eq!(tried.len(), MAX_TRY_QUESTIONS);
    assert_eq!(
        tried,
        [ASKED[0], ASKED[1], ASKED[2], ASKED[3], ASKED[5]],
        "the payments release once"
    );

    let questions = strings(&[
        "Is the Plex TSG up to date?",
        "When does the payments release ship?",
        "Where is the Plex TSG?",
        "WHEN DOES THE PAYMENTS RELEASE SHIP?",
        "How do I get access to the payments sandbox?",
        "When is the code freeze?",
        "Who is the backup IC this week?",
        "Who owns the billing service?",
    ]);
    let picked = [0, 1, 4, 5, 6].map(|at| questions[at].clone());
    assert_eq!(try_questions(&questions, &owner), picked);
    assert_eq!(
        try_questions(&questions[..3], &owner),
        questions[..3],
        "the Plex TSG twice, when too few subjects were asked about"
    );
}

/// The skills and tools suggested for a subject share words with it, the most first, and a
/// tool is one its server says only reads and lets tasks call: never one that changes things,
/// may destroy them or says nothing of it, nor one the server doesn't let tasks call. A server
/// that didn't list its tools is named, with why. The servers asked are the profile's but Work
/// IQ and paused ones; and the flow's subject is the place's brief and its topic, without
/// which nothing is suggested.
#[tokio::test]
async fn skills_and_read_only_tools_are_suggested_for_the_subject_never_one_that_changes() {
    let alice = Alice::new();
    let folder = alice.root.path().join("app");
    std::fs::create_dir_all(&folder).unwrap();
    alice
        .profile
        .update_shares(|shares| {
            shares.add("app", &folder, Access::ReadOnly)?;
            let mut docs = McpServer::local("docs-mcp", Vec::new());
            docs.description = "The payments team's docs".to_owned();
            shares.add_mcp("app", "docs", docs)?;
            let mut tickets = McpServer::local("tickets-mcp", Vec::new());
            tickets.tools = strings(&["get_ticket"]);
            shares.add_mcp("app", "tickets", tickets)?;
            let mut wiki = McpServer::remote("https://wiki.contoso.com/mcp", false);
            wiki.paused = true;
            shares.add_mcp("app", "wiki", wiki)?;
            shares.add_mcp("app", "workiq", McpServer::workiq(Vec::new()))
        })
        .unwrap();
    let configured = servers(&alice.profile).unwrap();
    let names: Vec<&str> = configured
        .iter()
        .map(|(name, _, _)| name.as_str())
        .collect();
    assert_eq!(names, ["docs", "tickets"]);

    let tool = |name: &str, description: &str, annotations: Value| -> Tool {
        serde_json::from_value(json!({
            "name": name, "description": description, "inputSchema": { "type": "object" },
            "annotations": annotations,
        }))
        .unwrap()
    };
    let reads = json!({ "readOnlyHint": true });
    let docs = vec![
        tool("search_pages", "Search the docs' pages", reads.clone()),
        tool(
            "edit_page",
            "Edit a payments release page",
            json!({ "readOnlyHint": false, "destructiveHint": false }),
        ),
        tool(
            "delete_page",
            "Delete a payments release page",
            json!({ "destructiveHint": true }),
        ),
        tool("export_release", "Export the payments release", Value::Null),
        tool(
            "get_release",
            "Get a payments release's dates",
            reads.clone(),
        ),
    ];
    let tickets = vec![
        tool("get_ticket", "Get a payments ticket", reads.clone()),
        tool("search_tickets", "Search payments release tickets", reads),
    ];
    let offered = [
        Offered {
            name: "docs".to_owned(),
            server: configured[0].1.clone(),
            listed: Ok(docs),
        },
        Offered {
            name: "tickets".to_owned(),
            server: configured[1].1.clone(),
            listed: Ok(tickets),
        },
        Offered {
            name: "status".to_owned(),
            server: McpServer::local("status-mcp", Vec::new()),
            listed: Err("it didn't list its tools in time".to_owned()),
        },
    ];
    let skill = |name: &str, description: &str| SkillInfo {
        name: name.to_owned(),
        description: description.to_owned(),
        source: "profile",
        plugin: None,
        front_matter_error: None,
    };
    let skills = [
        skill("release-notes", "Write release notes"),
        skill(
            "payments-faq",
            "Answer payments release and shipping questions",
        ),
        skill("code-review", "Review a change for bugs"),
    ];
    let about = "Release managers ask when the payments release ships. payments-release The \
                 payments release";
    let fits = fitting(about, &skills, &offered);
    assert_eq!(fits.words, ["manager", "payment", "release", "ship"]);
    let skills: Vec<(&str, Vec<&str>)> = fits
        .skills
        .iter()
        .map(|fit| {
            let words = fit.words.iter().map(String::as_str).collect();
            (fit.name.as_str(), words)
        })
        .collect();
    assert_eq!(
        skills,
        [
            ("payments-faq", vec!["payment", "release"]),
            ("release-notes", vec!["release"]),
        ]
    );
    let picked: Vec<(&str, &str, Vec<&str>)> = fits
        .tools
        .iter()
        .map(|fit| {
            let words = fit.words.iter().map(String::as_str).collect();
            (fit.server.as_str(), fit.tool.as_str(), words)
        })
        .collect();
    assert_eq!(
        picked,
        [
            ("docs", "get_release", vec!["payment", "release"]),
            ("docs", "search_pages", vec!["payment"]),
            ("tickets", "get_ticket", vec!["payment"]),
        ]
    );
    assert_eq!(fits.tools[0].description, "Get a payments release's dates");
    let mut mcp = BTreeMap::new();
    mcp.insert("docs".to_owned(), strings(&["get_release", "search_pages"]));
    mcp.insert("tickets".to_owned(), strings(&["get_ticket"]));
    assert_eq!(fits.mcp(), mcp);
    let unlisted = Unlisted {
        server: "status".to_owned(),
        why: "it didn't list its tools in time".to_owned(),
    };
    assert_eq!(fits.unlisted, [unlisted]);

    // The flow's subject: the place's brief and its topic; without a topic, nothing.
    let lunch = Listed::Chat(LUNCH.to_owned());
    let mut standin = alice.standin();
    standin.chats[1].topics = Some(PlaceTopics::Picked(Vec::new()));
    let (field, why) = tools(&alice.profile, &standin, &lunch).await.unwrap_err();
    assert_eq!(field, "topic");
    assert!(format!("{why:#}").starts_with("pick or make the place's topic first"));
    standin.chats[1].brief = "Release managers ask when it ships.".to_owned();
    standin.chats[1].topics = Some(PlaceTopics::Picked(strings(&["payments-release"])));
    alice
        .profile
        .update_shares(|shares| {
            for name in ["docs", "tickets"] {
                shares.remove_mcp("app", name)?;
            }
            Ok(())
        })
        .unwrap();
    let fits = tools(&alice.profile, &standin, &lunch).await.unwrap();
    assert_eq!(fits.words, ["manager", "payment", "release", "ship"]);
    assert!(
        fits.skills.iter().any(|fit| fit.name == "release-notes"),
        "{fits:?}"
    );
    assert!(
        fits.tools.is_empty() && fits.unlisted.is_empty(),
        "{fits:?}"
    );
}
