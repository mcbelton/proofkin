//! Which messages in a chat or channel the stand-in answers, as the owner set it to listen
//! there (see [`super::super::listening`]): in a 1:1 chat, every message; where it listens when
//! the owner is mentioned, a Teams @mention of them or, once they added mention names, a
//! message that names them; where it listens to any question to the group, also a question
//! that @mentions no one else; and anywhere but where it is off, the answer its clarifying
//! question awaits there from its asker, mention or not.

use super::*;
use crate::standin::mentions;

/// How the stand-in hears the messages of one chat or channel: the owner's Teams user ID, the
/// names that mention them, the mode it listens in there, and the clarifying questions whose
/// answers it awaits.
pub(in crate::standin) struct Listener<'a> {
    /// The owner's Teams user ID.
    pub owner: &'a str,
    /// The names that mention the owner besides a Teams @mention: their display name and the
    /// mention names they added, once they added any; none before, as before mention names.
    pub names: &'a [String],
    pub mode: Mode,
    /// The clarifying questions that await their askers' answers (see [`log::awaiting`]).
    pub awaited: &'a [log::Awaited],
}

/// The words a question may start with, without a question mark; words that often start
/// statements too ("when", "do", "have", "will") aren't among them.
const ASKING: [&str; 14] = [
    "who", "what", "where", "why", "how", "which", "can", "could", "would", "is", "are", "does",
    "anyone", "anybody",
];

impl Listener<'_> {
    /// Whether the message `message`, of plain text `text`, in a chat of kind `kind`, is one
    /// the stand-in answers: never where it is off; in a 1:1 chat, every message; elsewhere,
    /// one that @mentions the owner or names them (see [`Listener::names`]), and where it
    /// listens to any question to the group, a question (see [`is_question`]) that
    /// @mentions no one else.
    pub(in crate::standin) fn hears(&self, kind: ChatKind, message: &Value, text: &str) -> bool {
        if self.mode == Mode::Off {
            return false;
        }
        if kind == ChatKind::OneOnOne {
            return true;
        }
        if self.mentioned(message, text) {
            return true;
        }
        self.mode == Mode::AnyQuestion
            && !mentions_someone_else(message, self.owner)
            && is_question(text)
    }

    /// Whether the message `message`, of plain text `text`, mentions the owner: a Teams
    /// @mention of them, or a name that mentions them (see [`Listener::names`]), as where the
    /// stand-in listens when they are mentioned.
    pub(in crate::standin) fn mentioned(&self, message: &Value, text: &str) -> bool {
        mentions_owner(message, self.owner) || self.names(text)
    }

    /// Whether a message from `sender` (their Teams user ID), sent at `at`, in milliseconds
    /// since the Unix epoch, in the chat `chat`, in the thread of the message `root` for a
    /// reply in a channel's thread, may be the answer a clarifying question of the stand-in
    /// awaits there from its asker (see [`log::Awaited::awaits`]): never where it is off.
    pub(in crate::standin) fn awaits(
        &self,
        chat: &str,
        root: Option<&str>,
        sender: &str,
        at: i64,
    ) -> bool {
        let at = u64::try_from(at / 1000).unwrap_or_default();
        self.mode != Mode::Off
            && self
                .awaited
                .iter()
                .any(|awaited| awaited.awaits(chat, root, sender, at))
    }

    /// Whether `text` names the owner: one of [`Listener::names`], its words whole and in
    /// order, in any case (see [`mentions`]).
    fn names(&self, text: &str) -> bool {
        self.names.iter().any(|name| mentions(text, name))
    }
}

/// The names that mention the owner, `display_name` (their name in Teams, if known) and the
/// mention names `added`, once they added any; else none, so only Teams @mentions count, as
/// before mention names.
pub(in crate::standin) fn mention_names(
    display_name: Option<&str>,
    added: &[String],
) -> Vec<String> {
    if added.is_empty() {
        return Vec::new();
    }
    let display_name = display_name.map(str::trim).filter(|name| !name.is_empty());
    display_name
        .map(str::to_owned)
        .into_iter()
        .chain(added.iter().cloned())
        .collect()
}

/// Whether `message` @mentions a user other than `owner`: a question to them isn't to the
/// group.
fn mentions_someone_else(message: &Value, owner: &str) -> bool {
    message
        .get("mentions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|mention| mention.pointer("/mentioned/user/id")?.as_str())
        .any(|id| !id.trim().eq_ignore_ascii_case(owner))
}

/// Whether `text` asks something: it has a question mark, or starts with a word questions
/// start with, like "how" or "can" (see [`ASKING`]).
pub(in crate::standin) fn is_question(text: &str) -> bool {
    if text.contains(['?', '？', '¿', '؟']) {
        return true;
    }
    let first = text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    ASKING.contains(&first.as_str())
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use serde_json::json;

    use super::super::tests::{
        ADELE, Alice, GROUP, MEETING, ONE, OWNER, PRIVATE, QUESTION, adele, chat, list, megan,
        message, utc,
    };
    use super::*;
    use crate::standin::listening::{ChatType, ListenedChat, PlaceStatus};
    use crate::standin::{Decision, Owner, StandIn};

    /// The group chat `id`, listed as "Release chat", listening in `mode`, `when`, and live
    /// there: it posts its replies while Teams replies are on.
    fn listed(id: &str, mode: Mode, when: When) -> ListenedChat {
        ListenedChat {
            id: id.to_owned(),
            name: "Release chat".to_owned(),
            mode,
            when,
            status: Some(PlaceStatus::Live),
            ..ListenedChat::default()
        }
    }

    /// The IDs of the questions handed on since the last call.
    fn found(alice: &Alice<FixedOffset>) -> Vec<String> {
        let found = alice.found().concat();
        found.into_iter().map(|asked| asked.id).collect()
    }

    /// Whether the fake Work IQ was ever asked for the messages of the chat `chat`.
    fn read(alice: &Alice<FixedOffset>, chat: &str) -> bool {
        alice.batches().concat().contains(&newest_sent(chat))
    }

    /// Each question in the stand-in's log: its ID, the decision and the reply.
    fn decided(alice: &Alice<FixedOffset>) -> Vec<(String, Decision, String)> {
        let entries = alice.entries();
        entries
            .into_iter()
            .map(|entry| {
                let id = entry.question_id.unwrap_or_default();
                (id, entry.decision, entry.reply.unwrap_or_default())
            })
            .collect()
    }

    /// In a group chat set to any question to the group, a question with no mention is
    /// answered, labeled as an AI; chatter that asks nothing, and a question to someone else,
    /// aren't questions to the group.
    #[tokio::test]
    async fn a_chat_set_to_any_question_gets_an_answer_to_a_question_with_no_mention() {
        let mut alice = Alice::new();
        alice.change(|standin| {
            standin.set_listened_chats(vec![listed(GROUP, Mode::AnyQuestion, When::Away)])
        });
        alice.at("2026-12-15 09:00").await;
        let chats = vec![chat(GROUP, "group", "2026-12-15 09:01:50", None)];
        alice.serve(CHATS, list(chats, None));
        let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
        let how = format!("<p>How do we roll back, {QUESTION}</p>");
        let chatter = format!("<p>{PRIVATE} Thanks, all.</p>");
        let to_adele = format!("<p><at id=\"0\">Adele</at> {PRIVATE} could you look?</p>");
        let group = vec![
            message(
                "group-4",
                megan(),
                "2026-12-15 09:01:50",
                &to_adele,
                &[ADELE],
            ),
            message("group-3", megan(), "2026-12-15 09:01:40", &chatter, &[]),
            message("group-2", megan(), "2026-12-15 09:01:30", &how, &[]),
            message("group-1", megan(), "2026-12-15 09:01", &ask, &[]),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        alice.at("2026-12-15 09:02").await;

        assert_eq!(found(&alice), ["group-1", "group-2"]);
        let decided = decided(&alice);
        assert_eq!(decided.len(), 2);
        let (id, decision, reply) = &decided[0];
        assert_eq!((id.as_str(), *decision), ("group-1", Decision::Answer));
        assert!(reply.starts_with("Alice Smith's stand-in (AI)"), "{reply}");
        assert!(reply.contains("4 June"), "{reply}");
        // The second is in the chat's cooldown: the limits hold wherever it listens.
        assert_eq!(decided[1].1, Decision::Skip);
    }

    /// A chat set to off is never read: Work IQ is never asked for its messages, whatever
    /// they say, while the other chats are; with the unlisted chats off too, not even the
    /// chat list is read.
    #[tokio::test]
    async fn a_chat_set_to_off_is_never_read() {
        let mut alice = Alice::new();
        alice.change(|standin| {
            standin.set_listened_chats(vec![listed(GROUP, Mode::Off, When::Always)])
        });
        alice.at("2026-12-15 09:00").await;
        let chats = vec![
            chat(GROUP, "group", "2026-12-15 09:01:50", None),
            chat(ONE, "oneOnOne", "2026-12-15 09:01:40", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let ask = format!("<p><at id=\"0\">Alice</at> {QUESTION} Is it green?</p>");
        let group = vec![message(
            "group-1",
            megan(),
            "2026-12-15 09:01",
            &ask,
            &[OWNER],
        )];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let one = vec![message("one-1", adele(), "2026-12-15 09:01:40", &ask, &[])];
        alice.serve(&newest_sent(ONE), list(one, None));
        alice.at("2026-12-15 09:02").await;

        assert!(!read(&alice, GROUP), "{:?}", alice.batches());
        assert!(read(&alice, ONE), "{:?}", alice.batches());
        assert_eq!(found(&alice), ["one-1"]);
        assert_eq!(alice.kept().unwrap()["chats"].get(GROUP), None);

        alice.change(|standin| {
            standin.unlisted_chats = UnlistedChats::Off;
            Ok(())
        });
        let fetches = alice.fetches();
        alice.at("2026-12-15 09:04").await;
        assert_eq!(alice.fetches(), fetches);
        assert!(!read(&alice, GROUP));
        assert!(found(&alice).is_empty());
    }

    /// In a chat where it listens when the owner is mentioned, a message that names a mention
    /// name the owner added, or their display name, as whole words in any case, is answered
    /// like a Teams @mention; a word that only starts with one, or a question that names no
    /// one, isn't.
    #[tokio::test]
    async fn a_message_naming_a_mention_name_in_a_mentioned_chat_is_answered() {
        let mut alice = Alice::new();
        alice.change(|standin| {
            standin.set_listened_chats(vec![listed(GROUP, Mode::Mentioned, When::Away)])?;
            standin.set_mention_names(&["Belton".to_owned()])
        });
        alice.at("2026-12-15 09:00").await;
        let chats = vec![chat(GROUP, "group", "2026-12-15 09:01:30", None)];
        alice.serve(CHATS, list(chats, None));
        let far = format!("<p>{PRIVATE} Beltonville is far?</p>");
        let display = format!("<p>Alice Smith, {QUESTION} is the build green?</p>");
        let added = format!("<p>{QUESTION} belton, can you check the deck?</p>");
        let anyone = format!("<p>{PRIVATE} anyone around?</p>");
        let group = vec![
            message("group-4", megan(), "2026-12-15 09:01:30", &far, &[]),
            message("group-3", megan(), "2026-12-15 09:01:20", &display, &[]),
            message("group-2", megan(), "2026-12-15 09:01:10", &added, &[]),
            message("group-1", megan(), "2026-12-15 09:01", &anyone, &[]),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        alice.at("2026-12-15 09:02").await;

        assert_eq!(found(&alice), ["group-2", "group-3"]);
        let decided = decided(&alice);
        assert_eq!(
            (decided[0].0.as_str(), decided[0].1),
            ("group-2", Decision::Answer)
        );
        assert!(decided[0].2.starts_with("Alice Smith's stand-in (AI)"));
    }

    /// A chat with no setting follows the unlisted chats' setting: by default, as before, a
    /// 1:1 chat's every message, and in a group or meeting chat only a Teams @mention (not
    /// the owner's name, without mention names, nor a question to the group); with 1:1 chats
    /// only, a group chat's messages aren't read.
    #[tokio::test]
    async fn a_chat_with_no_setting_follows_the_default() {
        let mut alice = Alice::new();
        alice.at("2026-12-15 09:00").await;
        let chats = vec![
            chat(ONE, "oneOnOne", "2026-12-15 09:01:40", None),
            chat(GROUP, "group", "2026-12-15 09:01:30", None),
            chat(MEETING, "meeting", "2026-12-15 09:01:30", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let plain = format!("<p>{QUESTION} the payments release</p>");
        let one = vec![message(
            "one-1",
            adele(),
            "2026-12-15 09:01:40",
            &plain,
            &[],
        )];
        alice.serve(&newest_sent(ONE), list(one, None));
        let mention = format!("<p><at id=\"0\">Alice</at> {QUESTION} Is it green?</p>");
        let named = format!("<p>Alice Smith, {QUESTION} is the build green?</p>");
        let asked = format!("<p>{QUESTION} When does it ship?</p>");
        let group = vec![
            message("group-3", megan(), "2026-12-15 09:01:30", &named, &[]),
            message(
                "group-2",
                megan(),
                "2026-12-15 09:01:20",
                &mention,
                &[OWNER],
            ),
            message("group-1", megan(), "2026-12-15 09:01:10", &asked, &[]),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let meeting = vec![message(
            "meeting-1",
            megan(),
            "2026-12-15 09:01:30",
            &asked,
            &[],
        )];
        alice.serve(&newest_sent(MEETING), list(meeting, None));
        alice.at("2026-12-15 09:02").await;
        assert_eq!(found(&alice), ["group-2", "one-1"]);

        alice.change(|standin| {
            standin.unlisted_chats = UnlistedChats::OneOnOne;
            Ok(())
        });
        let chats = vec![
            chat(ONE, "oneOnOne", "2026-12-15 09:03", None),
            chat(GROUP, "group", "2026-12-15 09:03", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let one = vec![message("one-2", adele(), "2026-12-15 09:03", &plain, &[])];
        alice.serve(&newest_sent(ONE), list(one, None));
        let reads = alice.batches().concat();
        let group_reads = reads
            .iter()
            .filter(|url| **url == newest_sent(GROUP))
            .count();
        alice.at("2026-12-15 09:04").await;
        let reads = alice.batches().concat();
        let now = reads
            .iter()
            .filter(|url| **url == newest_sent(GROUP))
            .count();
        assert_eq!(now, group_reads);
        assert_eq!(found(&alice), ["one-2"]);
    }

    /// In a chat set to answer always, the stand-in answers while the owner isn't away too,
    /// reading only such chats then: its reply is posted labeled as an AI, without saying the
    /// owner is out, and the limits still hold. Last poll says which chats it read and when.
    /// Once the owner is away, the other chats are read again, but only from then.
    #[tokio::test]
    async fn a_chat_set_to_always_answers_while_you_are_not_away_labeled_ai() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        alice.change(|standin| {
            standin.away = Away::Off;
            standin.set_listened_chats(vec![listed(GROUP, Mode::AnyQuestion, When::Always)])
        });
        alice.at("2026-12-15 09:00").await;
        assert_eq!(
            alice.logged(),
            [
                "stand-in: you aren't away, so the agent polls only the Teams chats and channels \
                 you set to answer always: every 2 minutes in your working hours and every 15 \
                 minutes outside them (Teams replies are on: it posts its replies)"
            ]
        );
        let chats = vec![
            chat(GROUP, "group", "2026-12-15 09:01:30", None),
            chat(ONE, "oneOnOne", "2026-12-15 09:01:40", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let ask = format!("<p>{QUESTION} When does the payments release ship?</p>");
        let again = format!("<p>{QUESTION} And the one after?</p>");
        let group = vec![
            message("group-2", megan(), "2026-12-15 09:01:30", &again, &[]),
            message("group-1", megan(), "2026-12-15 09:01", &ask, &[]),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let one = vec![message("one-1", adele(), "2026-12-15 09:01:40", &ask, &[])];
        alice.serve(&newest_sent(ONE), list(one, None));
        alice.at("2026-12-15 09:02").await;

        assert!(read(&alice, GROUP));
        assert!(!read(&alice, ONE), "{:?}", alice.batches());
        assert_eq!(found(&alice), ["group-1", "group-2"]);
        let posts = alice.posts();
        assert_eq!(posts.len(), 1);
        let url = format!("/chats/{GROUP}/messages/replyWithQuote");
        assert_eq!(posts[0]["actionUrl"], json!(url));
        assert_eq!(posts[0]["jsonBody"]["messageIds"], json!(["group-1"]));
        let text = posts[0]["jsonBody"]["replyMessage"]["body"]["content"].as_str();
        let text = text.unwrap();
        assert!(text.starts_with("<p>Alice Smith's stand-in (AI)"), "{text}");
        assert!(text.contains("4 June"), "{text}");
        assert!(text.ends_with("Alice Smith can confirm.</p>"), "{text}");
        let decided = decided(&alice);
        assert_eq!(decided[1].1, Decision::Skip, "the chat's cooldown holds");

        let polls = Polls::load(&polls::path(&alice.profile)).unwrap();
        let group_read = polls::Read {
            id: GROUP.to_owned(),
            team: None,
            kind: polls::Place::Group,
            at: utc("2026-12-15 09:02"),
        };
        assert_eq!(polls.read, [group_read]);
        let standin = StandIn::load(&alice.profile.standin_path()).unwrap();
        let tz = FixedOffset::east_opt(3_600).unwrap();
        assert_eq!(
            polls.describe_read(&standin, &tz),
            "\n    read, last first:\n      Release chat, Tue 2026-12-15 10:02"
        );

        // A take-a-message reply doesn't say the owner is out either.
        let owner = Owner {
            name: "Alice Smith".to_owned(),
            ids: Vec::new(),
            organization: None,
        };
        let kb = alice.profile.knowledge();
        let answering = StandIn {
            away: Away::On,
            ..standin.clone()
        };
        let taken = answering.judge(&owner, &question(&ask), &[], &kb);
        assert_eq!(taken.decision, Decision::TakeMessage);
        let taken = standin.present(&owner, taken);
        let reply = taken.reply.unwrap();
        assert_eq!(
            reply.text(),
            "Alice Smith's stand-in (AI): Alice Smith hasn't seen your question yet. I've saved \
             it for them."
        );

        // Away from 09:04: the 1:1 chat is read again, from then only.
        alice.change(|standin| {
            standin.away = Away::On;
            Ok(())
        });
        alice.at("2026-12-15 09:04").await;
        let chats = vec![chat(ONE, "oneOnOne", "2026-12-15 09:05", None)];
        alice.serve(CHATS, list(chats, None));
        let one = vec![
            message("one-2", adele(), "2026-12-15 09:05", &again, &[]),
            message("one-1", adele(), "2026-12-15 09:01:40", &ask, &[]),
        ];
        alice.serve(&newest_sent(ONE), list(one, None));
        alice.at("2026-12-15 09:06").await;
        assert_eq!(found(&alice), ["one-2"]);
    }

    /// Off the subject of a chat set to any question to the group, a question that mentions no
    /// one gets no reply and isn't queued, though the log keeps it; one that @mentions the
    /// owner there is taken as a message all the same, and so is one in a chat set to when the
    /// owner is mentioned, which takes a message by default. Each of those replies is posted
    /// once, labeled, and the model is asked only to route.
    #[tokio::test]
    async fn an_off_subject_question_stays_quiet_in_an_any_question_chat_unless_it_mentions_you() {
        let mut alice = Alice::new();
        alice.with_agent(true);
        let standup = ListenedChat {
            name: "Standup".to_owned(),
            kind: ChatType::Meeting,
            ..listed(MEETING, Mode::Mentioned, When::Away)
        };
        alice.change(|standin| {
            let group = listed(GROUP, Mode::AnyQuestion, When::Away);
            standin.set_listened_chats(vec![group, standup])
        });
        alice.at("2026-12-15 09:00").await;
        let chats = vec![
            chat(GROUP, "group", "2026-12-15 09:01:30", None),
            chat(MEETING, "meeting", "2026-12-15 09:01:40", None),
        ];
        alice.serve(CHATS, list(chats, None));
        let lunch = format!("<p>{QUESTION} Anyone up for lunch?</p>");
        let to_alice = format!("<p><at id=\"0\">Alice</at> {QUESTION} lunch on Friday?</p>");
        let group = vec![
            message(
                "group-2",
                megan(),
                "2026-12-15 09:01:30",
                &to_alice,
                &[OWNER],
            ),
            message("group-1", megan(), "2026-12-15 09:01", &lunch, &[]),
        ];
        alice.serve(&newest_sent(GROUP), list(group, None));
        let meeting = vec![message(
            "meeting-1",
            adele(),
            "2026-12-15 09:01:40",
            &to_alice,
            &[OWNER],
        )];
        alice.serve(&newest_sent(MEETING), list(meeting, None));
        alice.at("2026-12-15 09:02").await;

        assert_eq!(found(&alice), ["group-1", "group-2", "meeting-1"]);
        assert_eq!(
            alice.asked(),
            5,
            "the model routes each, and writes each reply"
        );
        let taken =
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for them.";
        let entries = alice.entries();
        let decisions: Vec<_> = entries
            .iter()
            .map(|entry| {
                let id = entry.question_id.as_deref().unwrap_or_default();
                (id, entry.decision, entry.rule, entry.reply.as_deref())
            })
            .collect();
        assert_eq!(
            decisions,
            [
                ("group-1", Decision::Skip, 8, None),
                ("group-2", Decision::TakeMessage, 8, Some(taken)),
                ("meeting-1", Decision::TakeMessage, 8, Some(taken)),
            ]
        );
        let quiet = "it is off the subject of the group chat \"Release chat\", where the stand-in \
                     stays quiet: no reply, and it isn't queued";
        assert_eq!(
            (entries[0].reason.as_str(), &entries[0].posting),
            (quiet, &None)
        );
        let mentions = "it is off the subject of the group chat \"Release chat\", where the \
                        stand-in stays quiet, but it mentions you, so it takes a message: a \
                        question that mentions you is never dropped silently";
        assert_eq!(entries[1].reason, mentions);
        let standup =
            "it is off the subject of the meeting chat \"Standup\", so it takes a message";
        assert_eq!(entries[2].reason, standup);

        let posts = alice.posts();
        let quoted: Vec<&Value> = posts
            .iter()
            .map(|post| &post["jsonBody"]["messageIds"])
            .collect();
        assert_eq!(quoted, [&json!(["group-2"]), &json!(["meeting-1"])]);
        let now = u64::try_from(utc("2026-12-15 09:02")).unwrap();
        let queue = log::queue(&alice.profile, now).unwrap();
        let queued: Vec<&str> = queue
            .iter()
            .map(|entry| entry.question_id.as_deref().unwrap_or_default())
            .collect();
        assert_eq!(queued, ["group-2", "meeting-1"]);
    }

    /// A question asked in the 1:1 chat, with the text `text`, from a person outside the
    /// owner's organization: the rules take a message.
    fn question(text: &str) -> crate::standin::Question {
        crate::standin::Question {
            id: "q-1".to_owned(),
            text: text.to_owned(),
            asker: crate::standin::Asker {
                id: "guest".to_owned(),
                name: "Guest".to_owned(),
                email: None,
                bot: false,
                organization: None,
            },
            chat: ONE.to_owned(),
            at: 0,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        }
    }
}
