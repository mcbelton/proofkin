//! Tests of Learn from this place, with the fake Work IQ the chat watcher's tests use (see
//! [`super::super::chats`]) and a fake model.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};

use super::super::chats::tests::{
    FakeWorkIq, GROUP, MEGAN, NoWait, OWNER, PRIVATE, TENANT, adele, colleagues, list, megan,
    member, message, next_page, ok, user, utc,
};
use super::super::listening::{ChatType, ListenedChat, ListenedTeam};
use super::super::sources::Origin;
use super::super::tests::{profile, topic};
use super::super::{INSTRUCTIONS, MODEL_TIMEOUT};
use super::*;
use crate::knowledge::parse_mark;
use crate::llm::{LlmTask, Provider, Ran, TaskContext};
use crate::workiq::audit::Audit;
use crate::workiq::client::FixedToken;

/// Lee Gu, in Alice's tenant: a person whose answers count once Alice names him.
const LEE: &str = "1ee00000-0000-4000-8000-000000001ee0";
/// A guest in Alice's tenant, and Fabrikam's tenant, another organization.
const GUEST: &str = "9e570000-0000-4000-8000-000000009e57";
const FABRIKAM: &str = "f00d0000-0000-4000-8000-00000000f00d";
/// Another chat of Alice's, which a run never reads.
const OTHER: &str = "19:other@thread.v2";
/// The team Payments, and its channel Releases.
const PAYMENTS: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
/// When the runs start: 2026-12-15 09:00 UTC.
const NOW: &str = "2026-12-15 09:00";
/// Megan's address, as Alice names her.
const MEGAN_MAIL: &str = "megan@contoso.com";

/// A link to the message `id` in Teams.
fn link(id: &str) -> String {
    format!("https://teams.microsoft.com/l/message/{id}")
}

/// `from`'s message `id` at `at` saying `text`, with a link to it.
fn said(id: &str, from: Value, at: &str, text: &str) -> Value {
    let mut said = message(id, from, at, &format!("<p>{text}</p>"), &[]);
    said["webUrl"] = json!(link(id));
    said
}

/// `said`, quoting the message `quoted`, as Teams' reply with a quote does.
fn quoting(mut said: Value, quoted: &str) -> Value {
    said["attachments"] = json!([{ "id": quoted, "contentType": "messageReference" }]);
    said
}

fn alice_said() -> Value {
    user(OWNER, "Alice Smith")
}

fn lee() -> Value {
    user(LEE, "Lee Gu")
}

/// The messages of the group chat Release planning, newest first, as Work IQ gives them: three
/// questions answered by Alice, by Lee and by Megan (one about lunch, not for an FAQ), one the
/// stand-in replied to, chatter, a message of another chat, and a question answered before the
/// window.
fn release_planning() -> Vec<Value> {
    let mut elsewhere = said(
        "other-1",
        adele(),
        "2026-12-08 08:02",
        &format!("{PRIVATE} where is the budget sheet?"),
    );
    elsewhere["chatId"] = json!(OTHER);
    let label = format!("Alice Smith's stand-in (AI): {PRIVATE} Alice Smith is out.");
    vec![
        elsewhere,
        said("q4-reply", alice_said(), "2026-12-08 08:01", &label),
        said(
            "q4",
            adele(),
            "2026-12-08 08:00",
            &format!("{PRIVATE} is the build green?"),
        ),
        said(
            "a3",
            megan(),
            "2026-12-07 12:01",
            &format!("{PRIVATE} yes, noon at the usual place"),
        ),
        said(
            "q3",
            adele(),
            "2026-12-07 12:00",
            &format!("{PRIVATE} anyone up for lunch today?"),
        ),
        said(
            "a2",
            lee(),
            "2026-12-06 09:30",
            "Request it in the access portal; it takes a day.",
        ),
        said(
            "chatter",
            adele(),
            "2026-12-06 09:01",
            &format!("{PRIVATE} thanks in advance"),
        ),
        said(
            "q2",
            adele(),
            "2026-12-06 09:00",
            "How do I get access to the payments sandbox?",
        ),
        quoting(
            said(
                "a1",
                alice_said(),
                "2026-12-05 10:05",
                "It ships on 4 June, after the code freeze.",
            ),
            "q1",
        ),
        said(
            "q1",
            adele(),
            "2026-12-05 10:00",
            "Hi Alice, when does the payments release ship?",
        ),
        said(
            "old-a",
            alice_said(),
            "2026-11-01 10:05",
            &format!("{PRIVATE} in March"),
        ),
        said(
            "old-q",
            adele(),
            "2026-11-01 10:00",
            &format!("{PRIVATE} when is the offsite?"),
        ),
    ]
}

/// The text of the envelope `source` in `prompt`.
fn envelope<'a>(prompt: &'a str, source: &str) -> &'a str {
    let start = format!("<external_content source=\"{source}\">\n");
    prompt
        .split_once(&start)
        .and_then(|(_, rest)| rest.split_once("\n</external_content>"))
        .map_or("", |(text, _)| text)
}

/// The stand-in's model: it drafts each question in general words and keeps its answer, but
/// says a question about lunch isn't for an FAQ, keeping each prompt.
#[derive(Default)]
struct Model {
    prompts: Mutex<Vec<String>>,
}

impl Model {
    fn asking(&self) -> Asking<'_> {
        Asking {
            executor: self,
            provider: Provider::Copilot,
            model: None,
            effort: None,
            instructions: &INSTRUCTIONS,
            agent: None,
            timeout: MODEL_TIMEOUT,
            images: &[],
        }
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl Executor for Model {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _: &TaskContext) -> Result<Ran> {
        self.prompts.lock().unwrap().push(task.prompt.clone());
        let (question, answer) = (
            envelope(&task.prompt, "question"),
            envelope(&task.prompt, "answer"),
        );
        let drafted = if question.contains("lunch") {
            json!({ "faq": false })
        } else {
            let general = if question.contains("payments release ship") {
                "When does the payments release ship?"
            } else if question.contains("sandbox") {
                "How do I get access to the payments sandbox?"
            } else {
                question
            };
            json!({ "faq": true, "question": general, "answer": answer })
        };
        Ok(Ran::new(format!("```json\n{drafted}\n```"), None))
    }
}

/// Alice, signed in to Work IQ in [`TENANT`], whose stand-in has the topic payments-release
/// and allows General and unlabeled content, and who listed the group chat Release planning,
/// the team Payments and its channel Releases; with the fake Work IQ, serving who she is and
/// Megan's address, and a fake model.
struct Alice {
    root: tempfile::TempDir,
    profile: Profile,
    work_iq: Arc<FakeWorkIq>,
    model: Model,
}

impl Alice {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut profile = profile(root.path(), Some("Alice Smith"));
        if let Some(account) = profile.config.workiq.as_mut() {
            account.tenant_id = TENANT.to_owned();
        }
        let knows = "What the team knows about payments-release.";
        profile
            .knowledge()
            .write("payments-release", knows, "")
            .unwrap();
        let standin = StandIn {
            topics: vec![topic("payments-release")],
            labels: Some(vec!["General".to_owned(), UNLABELED.to_owned()]),
            chats: vec![ListenedChat {
                id: GROUP.to_owned(),
                name: "Release planning".to_owned(),
                kind: ChatType::Group,
                ..ListenedChat::default()
            }],
            teams: vec![ListenedTeam {
                id: PAYMENTS.to_owned(),
                name: "Payments".to_owned(),
                ..ListenedTeam::default()
            }],
            channels: vec![channels::Channel {
                team: "Payments".to_owned(),
                team_id: Some(PAYMENTS.to_owned()),
                channel: "Releases".to_owned(),
                channel_id: Some(RELEASES.to_owned()),
                ..channels::Channel::default()
            }],
            ..StandIn::default()
        };
        standin.save(&profile.standin_path()).unwrap();
        let work_iq = Arc::new(FakeWorkIq::new());
        let me = json!({ "id": OWNER, "displayName": "Alice Smith" });
        work_iq.serve(chats::ME, ok(me));
        let megan_user = json!({ "id": MEGAN, "displayName": "Megan Bowen" });
        work_iq.serve(&format!("/users/{MEGAN_MAIL}"), ok(megan_user));
        Self {
            root,
            profile,
            work_iq,
            model: Model::default(),
        }
    }

    /// Serves the group chat Release planning: its members, all in Alice's tenant, and its
    /// messages on one page.
    fn serve_chat(&self) {
        let members = audience::chat_members(GROUP);
        self.work_iq.serve(&members, list(colleagues(), None));
        let messages = list(release_planning(), None);
        self.work_iq.serve(&chats::messages(GROUP), messages);
    }

    /// A Work IQ client for her stand-in, with a budget of `budget` calls a day.
    fn client(&self, budget: u32) -> Client {
        let audit = Audit::for_profile(&self.profile).with_standin_budget(budget);
        let tokens = Arc::new(FixedToken("token".to_owned()));
        Client::with_transport(self.work_iq.clone(), tokens)
            .with_audit(Arc::new(audit))
            .with_sleeper(Arc::new(NoWait))
    }

    /// Starts Learn from this place on `place` for the last 30 days, with `experts`.
    async fn prepare(
        &self,
        place: Listed,
        experts: &[&str],
        client: &Client,
    ) -> Result<Prepared, Refused> {
        let start = Start {
            place,
            days: DEFAULT_DAYS,
            experts: experts.iter().map(|&expert| expert.to_owned()).collect(),
        };
        prepare(&self.profile, start, client, utc(NOW)).await
    }

    /// Reads and drafts for `prepared` through `client`.
    async fn learn_from(&self, prepared: Prepared, client: &Client) -> Run {
        let asking = self.model.asking();
        learn_from(&self.profile, prepared, client, &asking, utc(NOW)).await
    }

    /// Starts Learn from this place on `place` with `experts`, then reads and drafts.
    async fn learn(&self, place: Listed, experts: &[&str]) -> Run {
        let client = self.client(600);
        let prepared = self.prepare(place, experts, &client).await.unwrap();
        self.learn_from(prepared, &client).await
    }

    fn learning(&self) -> Learning {
        Learning::load(&self.profile).unwrap()
    }

    fn fetched(&self) -> Vec<Vec<String>> {
        self.work_iq.batches()
    }

    fn standin(&self) -> StandIn {
        StandIn::load(&self.profile.standin_path()).unwrap()
    }

    /// The text of every file in Alice's profiles, with its path.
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

/// The drafts' questions, answers, who answered and links.
fn drafted_by(learning: &Learning) -> Vec<(String, String, String, Option<String>)> {
    let row = |draft: &Draft| {
        (
            draft.question.clone(),
            draft.answer.clone(),
            draft.by.clone(),
            draft.link.clone(),
        )
    };
    learning.drafts.iter().map(row).collect()
}

/// `text` as an owned string, for comparing rows.
fn s(text: &str) -> String {
    text.to_owned()
}

/// In a group chat Alice listed, each question that she answered (quoting it), or that a
/// person she named answered, by Teams user ID or by email address, becomes a draft: the
/// question in general words, the answer, who answered and when, a link to the answer and the
/// chat's label (unlabeled: Teams chats have none). The model gets each pair as data in
/// envelopes of their own, and a question it says isn't for an FAQ is skipped. A question no
/// one answered, or that only the stand-in replied to, a message of another chat that Work IQ
/// gave, and messages before the window are left out. Work IQ is asked only who can read the
/// chat, who Alice and Megan are, and the chat's messages: nothing of other chats, her mail or
/// her files.
#[tokio::test]
async fn question_and_answer_pairs_become_drafts() {
    let alice = Alice::new();
    alice.serve_chat();

    let run = alice
        .learn(Listed::Chat(GROUP.to_owned()), &[LEE, MEGAN_MAIL])
        .await;

    assert_eq!(run.state, State::Done, "{}", run.describe());
    assert_eq!(run.stopped_by, None);
    assert_eq!(run.name, "the group chat \"Release planning\"");
    assert_eq!((run.read, run.found, run.drafted), (9, 3, 2));
    assert_eq!((run.skipped, run.dropped), (1, 1));
    let learning = alice.learning();
    assert_eq!(
        drafted_by(&learning),
        [
            (
                s("When does the payments release ship?"),
                s("It ships on 4 June, after the code freeze."),
                s("Alice Smith"),
                Some(link("a1")),
            ),
            (
                s("How do I get access to the payments sandbox?"),
                s("Request it in the access portal; it takes a day."),
                s("Lee Gu"),
                Some(link("a2")),
            ),
        ]
    );
    let first = &learning.drafts[0];
    assert_eq!(first.id, 1);
    assert_eq!(first.place, Listed::Chat(GROUP.to_owned()));
    assert_eq!(first.label, UNLABELED);
    assert_eq!(first.answered_at, utc("2026-12-05 10:05"));
    let shown = learning.describe("alice", wall());
    assert!(shown.contains("2 drafts wait for review"), "{shown}");

    let prompts = alice.model.prompts();
    assert_eq!(prompts.len(), 3);
    for prompt in &prompts {
        assert!(prompt.starts_with(crate::boundary::DIRECTIVE), "{prompt}");
        assert!(!envelope(prompt, "question").is_empty(), "{prompt}");
        assert!(!envelope(prompt, "answer").is_empty(), "{prompt}");
    }
    assert!(envelope(&prompts[0], "question").contains("Hi Alice, when does"));
    assert!(prompts.iter().all(|prompt| !prompt.contains("build green")));

    let asked = [
        vec![audience::chat_members(GROUP)],
        vec![s(chats::ME), format!("/users/{MEGAN_MAIL}")],
        vec![chats::messages(GROUP)],
    ];
    assert_eq!(alice.fetched(), asked);
}

/// Of the drafts from a channel Alice listed, whose label is its team's (General), only those
/// she approves join the topic she picks, an edited one as edited: as FAQ entries in one
/// source of the topic for that place, a knowledge base topic of its own the topic answers
/// from, marked with the label. A rejected draft joins nothing, and can't be approved after.
/// A topic the stand-in doesn't have, or a label its askers may no longer get, is refused, and
/// the draft still waits.
#[tokio::test]
async fn only_approved_entries_join_the_topic() {
    let alice = Alice::new();
    let info = json!({ "id": RELEASES, "membershipType": "standard" });
    let channel_info = audience::channel_info(PAYMENTS, RELEASES);
    alice.work_iq.serve(&channel_info, ok(info));
    let team_members = audience::team_members(PAYMENTS);
    alice.work_iq.serve(&team_members, list(colleagues(), None));
    let labels = json!({ "assignedLabels": [{ "labelId": "1", "displayName": "General" }] });
    alice.work_iq.serve(&team_labels(PAYMENTS), ok(labels));
    let roots = vec![
        said(
            "root3",
            adele(),
            "2026-12-07 10:00",
            "Where are the release notes kept?",
        ),
        said(
            "root2",
            megan(),
            "2026-12-06 09:00",
            "How do I get access to the payments sandbox?",
        ),
        said(
            "root1",
            adele(),
            "2026-12-05 10:00",
            "Hi Alice, when does the payments release ship?",
        ),
    ];
    let path = format!("/teams/{PAYMENTS}/channels/{RELEASES}/messages");
    alice.work_iq.serve(&path, list(roots, None));
    let replies = [
        ("root1", alice_said(), "It ships on 4 June."),
        ("root2", lee(), "Request it in the access portal."),
        (
            "root3",
            alice_said(),
            "In the Payments wiki, under Releases.",
        ),
    ];
    for (root, from, text) in replies {
        let reply = said(&format!("{root}-reply"), from, "2026-12-08 10:00", text);
        let url = channels::replies(PAYMENTS, RELEASES, root);
        alice.work_iq.serve(&url, list(vec![reply], None));
    }
    let releases = Listed::Channel {
        team: PAYMENTS.to_owned(),
        channel: RELEASES.to_owned(),
    };

    let run = alice.learn(releases.clone(), &[LEE]).await;
    assert_eq!(run.state, State::Done, "{}", run.describe());
    assert_eq!(run.drafted, 3);
    let learning = alice.learning();
    assert!(learning.drafts.iter().all(|draft| draft.label == "General"));
    let ids: Vec<u32> = learning.drafts.iter().map(|draft| draft.id).collect();
    assert_eq!(ids, [1, 2, 3]);
    assert_eq!(learning.drafts[0].by, "Alice Smith");
    assert_eq!(learning.drafts[1].by, "Lee Gu");

    let (field, _) = approve(&alice.profile, 1, "onboarding", utc(NOW)).unwrap_err();
    assert_eq!(field, "topic");
    let narrow = |labels: &[&str]| {
        let labels: Vec<String> = labels.iter().map(|&label| s(label)).collect();
        StandIn::update(&alice.profile.standin_path(), |standin| {
            standin.set_labels(&labels)
        })
        .unwrap();
    };
    narrow(&["Public"]);
    let (field, error) = approve(&alice.profile, 1, "payments-release", utc(NOW)).unwrap_err();
    assert_eq!(field, "topic");
    assert!(format!("{error:#}").contains("label General"), "{error:#}");
    assert_eq!(alice.learning().drafts.len(), 3);
    narrow(&["General"]);

    let edited = "It ships on 4 June, after the code freeze.";
    edit(&alice.profile, 1, None, Some(edited)).unwrap();
    let (approved, source) = approve(&alice.profile, 1, "payments-release", utc(NOW)).unwrap();
    assert!(approved.edited);
    let rejected = reject(&alice.profile, 2).unwrap();
    assert_eq!(
        rejected.question,
        "How do I get access to the payments sandbox?"
    );
    let (_, again) = approve(&alice.profile, 3, "payments-release", utc(NOW)).unwrap();
    assert_eq!(again.id, source.id);
    let (field, _) = approve(&alice.profile, 2, "payments-release", utc(NOW)).unwrap_err();
    assert_eq!(field, "draft");
    assert!(alice.learning().drafts.is_empty());

    let standin = alice.standin();
    let topic = standin.topic_named("payments-release").unwrap();
    assert_eq!(topic.sources.len(), 1);
    let source = &topic.sources[0];
    let place = s("the channel \"Payments / Releases\"");
    let learned = Origin::Learned {
        place: place.clone(),
        listed: releases,
    };
    assert_eq!(source.origin, learned);
    assert_eq!(source.labels, ["General"]);
    assert!(!source.origin.reads_again());
    assert!(topic.knowledge.contains(&source.knowledge));
    let knows = alice.profile.knowledge().read(&source.knowledge).unwrap();
    assert_eq!(parse_mark(&knows), Some(vec![s("General")]));
    let entry = format!(
        "## FAQ: When does the payments release ship?\n\n{edited}\n\nAnswered by Alice Smith on \
         2026-12-08.\nLearned from {place}: {}\n",
        link("root1-reply")
    );
    assert!(knows.contains(&entry), "{knows}");
    let second = "## FAQ: Where are the release notes kept?";
    assert!(knows.contains(second), "{knows}");
    let rejected = ["sandbox", "access portal"];
    assert!(rejected.iter().all(|text| !knows.contains(text)), "{knows}");
}

/// Nothing is kept of the messages a run read, but in the drafts it made: no file in Alice's
/// profiles holds a message that wasn't drafted, nor a question as it was asked. Once she
/// rejects the drafts, no file holds anything of them either.
#[tokio::test]
async fn nothing_is_kept_from_rejected_drafts_or_the_messages_read() {
    let alice = Alice::new();
    alice.serve_chat();
    let run = alice
        .learn(Listed::Chat(GROUP.to_owned()), &[LEE, MEGAN_MAIL])
        .await;
    assert_eq!(run.drafted, 2);

    let read = [PRIVATE, "Hi Alice", "noon", "lunch"];
    for (path, text) in alice.files() {
        for marker in read {
            assert!(!text.contains(marker), "{marker} in {path}: {text}");
        }
    }

    for id in [1, 2] {
        reject(&alice.profile, id).unwrap();
    }
    assert!(alice.learning().drafts.is_empty());
    let drafted = [
        "payments release ship",
        "4 June",
        "sandbox",
        "access portal",
    ];
    for (path, text) in alice.files() {
        for marker in read.iter().chain(&drafted) {
            assert!(!text.contains(marker), "{marker} in {path}: {text}");
        }
    }
    let standin = alice.standin();
    assert!(standin.topics[0].sources.is_empty());
}

/// A run keeps half the stand-in's daily Work IQ budget for answering: it stops reading before
/// a fetch would leave the stand-in fewer calls that day, saying so, and drafts from what it
/// read; it makes no call past that, and no run starts again that day, refused before Work IQ
/// is asked. When Alice stops a run, it reads nothing more and drafts nothing.
#[tokio::test]
async fn the_budget_or_the_owner_stops_it() {
    let alice = Alice::new();
    let members = audience::chat_members(GROUP);
    alice.work_iq.serve(&members, list(colleagues(), None));
    let first = vec![
        said(
            "a1",
            alice_said(),
            "2026-12-05 10:05",
            "It ships on 4 June.",
        ),
        said(
            "q1",
            adele(),
            "2026-12-05 10:00",
            "When does the payments release ship?",
        ),
    ];
    let page = |n: usize| format!("{}?$skiptoken={n}", chats::messages(GROUP));
    let first = list(first, Some(&next_page(GROUP, 2)));
    alice.work_iq.serve(&chats::messages(GROUP), first);
    let second = vec![said(
        "q0",
        adele(),
        "2026-12-04 10:00",
        "How do I get access to the payments sandbox?",
    )];
    let second = list(second, Some(&next_page(GROUP, 3)));
    alice.work_iq.serve(&page(2), second);
    alice.work_iq.serve(&page(3), list(Vec::new(), None));

    // Who can read the chat, who Alice is, then two pages: a third would leave her stand-in
    // fewer than the 4 calls of its 8 a day that a run keeps for answering.
    let client = alice.client(8);
    let chat = Listed::Chat(GROUP.to_owned());
    let calls = allowance(&client).unwrap();
    assert_eq!((calls.per_day, calls.kept, calls.may_use), (8, 4, 4));
    let prepared = alice.prepare(chat.clone(), &[], &client).await.unwrap();
    let run = alice.learn_from(prepared, &client).await;
    assert_eq!(run.state, State::Stopped);
    let kept = "stopped to keep 4 Work IQ calls for answering today";
    assert_eq!(run.why.as_deref(), Some(kept));
    assert_eq!(run.stopped_by, Some(StoppedBy::Budget));
    assert_eq!(run.read, 3);
    let read: Vec<String> = alice.fetched().concat();
    assert_eq!(read.len(), 4, "{read:?}");
    assert!(!read.contains(&page(3)), "{read:?}");
    assert_eq!(alice.learning().drafts.len(), 1);
    let calls = allowance(&client).unwrap();
    assert_eq!((calls.used, calls.may_use), (4, 0));

    // No run starts again today: refused before Work IQ is asked, saying why.
    let (field, why) = alice.prepare(chat.clone(), &[], &client).await.unwrap_err();
    assert_eq!(field, "budget");
    assert_eq!(
        format!("{why:#}"),
        "Learn from this place may use no more Work IQ calls today: the stand-in has used 4 of \
         its 8 a day, and 4 are kept for answering; start it again tomorrow"
    );
    assert_eq!(alice.fetched().concat().len(), 4);
    assert_eq!(alice.learning().run.unwrap().why.as_deref(), Some(kept));

    // Alice stops the next run before it reads a message; another can't start meanwhile.
    let fetched = alice.fetched().len();
    let client = alice.client(600);
    let prepared = alice.prepare(chat.clone(), &[], &client).await.unwrap();
    let (field, why) = alice.prepare(chat, &[], &client).await.unwrap_err();
    assert_eq!(field, "place");
    assert!(format!("{why:#}").contains("already"), "{why:#}");
    assert!(stop(&alice.profile).unwrap().stop);
    let run = alice.learn_from(prepared, &client).await;
    assert_eq!(run.state, State::Stopped);
    assert_eq!(run.why.as_deref(), Some("you stopped it"));
    assert_eq!(run.stopped_by, Some(StoppedBy::Owner));
    let after: Vec<String> = alice.fetched()[fetched..].concat();
    assert!(!after.contains(&chats::messages(GROUP)), "{after:?}");
    assert_eq!(alice.learning().drafts.len(), 1);
    assert!(stop(&alice.profile).is_err());
}

/// A group chat with a guest among its members, one whose members Work IQ doesn't give, and a
/// channel whose team has someone from another organization are refused before a message is
/// read, saying why without naming anyone; nothing is recorded.
#[tokio::test]
async fn a_place_readable_outside_the_organization_is_refused() {
    let alice = Alice::new();
    let client = alice.client(600);
    let members = audience::chat_members(GROUP);
    let with_guest = [colleagues(), vec![member(GUEST, TENANT, &["guest"])]].concat();
    alice.work_iq.serve(&members, list(with_guest, None));
    let messages = list(release_planning(), None);
    alice.work_iq.serve(&chats::messages(GROUP), messages);
    let chat = Listed::Chat(GROUP.to_owned());
    let refused = |refused: Result<Prepared, Refused>| {
        let (field, why) = refused.unwrap_err();
        assert_eq!(field, "place");
        format!("{why:#}")
    };

    let why = refused(alice.prepare(chat.clone(), &[], &client).await);
    let guests = "people outside your organization can read this chat (guests are among its \
                  members)";
    assert!(why.contains(guests), "{why}");
    assert!(!why.contains(PRIVATE), "{why}");

    let missing = json!({ "statusCode": 404, "data": {} });
    alice.work_iq.serve(&members, missing);
    let why = refused(alice.prepare(chat, &[], &client).await);
    let may = "people outside your organization may read this chat";
    assert!(why.contains(may), "{why}");

    let info = json!({ "id": RELEASES, "membershipType": "standard" });
    let channel_info = audience::channel_info(PAYMENTS, RELEASES);
    alice.work_iq.serve(&channel_info, ok(info));
    let team = [colleagues(), vec![member(GUEST, FABRIKAM, &["owner"])]].concat();
    let team_members = audience::team_members(PAYMENTS);
    alice.work_iq.serve(&team_members, list(team, None));
    let releases = Listed::Channel {
        team: PAYMENTS.to_owned(),
        channel: RELEASES.to_owned(),
    };
    let why = refused(alice.prepare(releases, &[], &client).await);
    let other = "people from another organization are among its members";
    assert!(why.contains(other), "{why}");

    let read = alice.fetched().concat();
    let messages = |url: &String| url.contains("/messages") || url == chats::ME;
    assert!(!read.iter().any(messages), "{read:?}");
    assert!(!path(&alice.profile).exists());
}
