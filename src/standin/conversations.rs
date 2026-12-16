//! The stand-in's conversations while the owner is away (see docs/stand-in.md, "The answer or
//! the take-a-message reply"): each one hears the away line once an absence. A conversation
//! is a chat, a watched channel's thread, or the chat a peer or an agent asks in. Its first
//! take-a-message reply says "*Name* is out[ until *date*]. I've saved your question for
//! them.", or the owner's away message in its place (see [`StandIn::set_away_message`]), and
//! later ones only "I've saved your question for *Name*."; an answer ends "*Name* can confirm
//! when they're back." only as the conversation's first reply. The stand-in's log keeps what
//! each conversation heard, so a restart doesn't make it say the line again (see [`told`]),
//! and an absence starts once the owner was last back, as the digest's watcher notes it: the
//! next absence says the line again. Try it is a conversation of its own, which reads and
//! changes nothing of the others. Every reply keeps its label, which says it is from an AI.

use super::away::{Absence, Replies};
use super::channels::Thread;
use super::*;

/// The longest away message an owner may write (see [`StandIn::set_away_message`]), in
/// characters.
pub const MAX_AWAY_MESSAGE_CHARS: usize = 300;

/// What `{until}` says in the owner's away message when their absence has no known end.
pub const UNTIL_UNKNOWN: &str = "further notice";

/// A placeholder in an away message: `{name}`, `{until}`, or one it doesn't know.
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{([^{}]*)\}").expect("valid regex"));

/// What the stand-in told a conversation during the owner's absence in progress (see
/// [`told`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Told {
    /// It replied there: a later answer leaves out "*Name* can confirm when they're back.".
    pub replied: bool,
    /// One of its replies said the away line: a later take-a-message reply says only "I've
    /// saved your question for *Name*.".
    pub away_line: bool,
}

/// What the stand-in told the conversation in the chat `chat`, or in its thread `thread` for
/// a watched channel's question, during the owner's absence in progress at `now`, as
/// `profile`'s log keeps it: each reply it gave there while they were away, to a question
/// asked since that absence started (see [`absence_start`], with the away `setting`), a dry
/// run's included, but not one whose posting failed, which no one read.
pub fn told(
    profile: &Profile,
    setting: Away,
    chat: &str,
    thread: Option<&Thread>,
    now: i64,
) -> Result<Told> {
    let since = absence_start(profile, setting, now);
    let replies = log::conversation(profile, chat, thread, since)?;
    Ok(Told {
        replied: !replies.is_empty(),
        away_line: replies.iter().any(|entry| entry.away_line == Some(true)),
    })
}

/// When the owner's absence in progress at `now` started, as far as the stand-in can tell, in
/// seconds since the Unix epoch: once they were last back, as the digest's watcher noted it
/// (see [`digest::State::last_away`]), and with `away auto` (`setting`), not before their
/// automatic replies' schedule started. 0 when neither is known.
fn absence_start(profile: &Profile, setting: Away, now: i64) -> u64 {
    // A digest state that can't be read notes no return: the digest's watcher says so, and
    // starts it over.
    let back = digest::State::load(&digest::path(profile))
        .ok()
        .and_then(|state| state.last_away)
        .map(|span| span.to);
    let read = match setting {
        Away::Auto => away::State::load(&away::path(profile))
            .ok()
            .and_then(|state| state.read),
        Away::On | Away::Off => None,
    };
    let scheduled = read.and_then(|read| match read.replies {
        Replies::Scheduled { start, .. } if start <= now => Some(start),
        _ => None,
    });
    u64::try_from(back.max(scheduled).unwrap_or_default()).unwrap_or_default()
}

/// A placeholder an away message may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placeholder {
    /// `{name}`: the owner's name.
    Name,
    /// `{until}`: the day their absence ends.
    Until,
}

/// The placeholder `{word}` is, trimmed and in any case, if an away message may have it.
fn placeholder(word: &str) -> Option<Placeholder> {
    match word.trim().to_ascii_lowercase().as_str() {
        "name" => Some(Placeholder::Name),
        "until" => Some(Placeholder::Until),
        _ => None,
    }
}

impl StandIn {
    /// Sets the owner's away message, trimmed: the away line each conversation hears once
    /// while they are away, in place of "*Name* is out[ until *date*]. I've saved your
    /// question for them."; an empty one goes back to that. `{name}` stands for the owner's
    /// name and `{until}` for the day their absence ends (see [`StandIn::away_line`]). It is
    /// one line of at most [`MAX_AWAY_MESSAGE_CHARS`] characters, counted as characters, with
    /// no other placeholder: anything else is refused, saying why, and nothing changes.
    pub fn set_away_message(&mut self, text: &str) -> Result<()> {
        let text = text.trim();
        ensure!(
            !text.chars().any(char::is_control),
            "an away message is one line of text"
        );
        let chars = text.chars().count();
        ensure!(
            chars <= MAX_AWAY_MESSAGE_CHARS,
            "an away message has at most {MAX_AWAY_MESSAGE_CHARS} characters, not {chars}"
        );
        let unknown = PLACEHOLDER
            .captures_iter(text)
            .find(|found| placeholder(&found[1]).is_none());
        if let Some(found) = unknown {
            bail!(
                "an away message's placeholders are {{name}} and {{until}}, not {}",
                &found[0]
            );
        }
        self.away_message = (!text.is_empty()).then(|| text.to_owned());
        Ok(())
    }

    /// The away line for an owner called `owner` who is out until `until`, when their
    /// absence has an end: their away message, on one line, with `{name}` and `{until}`
    /// filled in (`{until}` is [`UNTIL_UNKNOWN`] without an end); without one, "*owner* is
    /// out[ until *until*]. I've saved your question for them.".
    pub fn away_line(&self, owner: &str, until: Option<&str>) -> String {
        let until = until.map(str::trim).filter(|until| !until.is_empty());
        let message = self.away_message.as_deref().map(one_line);
        let Some(message) = message.filter(|message| !message.is_empty()) else {
            return Self::default_away_line(owner, until);
        };
        let filled =
            PLACEHOLDER.replace_all(&message, |found: &regex::Captures| {
                match placeholder(&found[1]) {
                    Some(Placeholder::Name) => owner.to_owned(),
                    Some(Placeholder::Until) => until.unwrap_or(UNTIL_UNKNOWN).to_owned(),
                    None => found[0].to_owned(),
                }
            });
        filled.into_owned()
    }

    /// The away line without an away message, which one replaces, for an owner called
    /// `owner` who is out until `until`, when their absence has an end: "*owner* is out[ until
    /// *until*]. I've saved your question for them.".
    pub fn default_away_line(owner: &str, until: Option<&str>) -> String {
        let until = until.map(str::trim).filter(|until| !until.is_empty());
        let until = until.map(|day| format!(" until {day}")).unwrap_or_default();
        format!("{owner} is out{until}. I've saved your question for them.")
    }

    /// The away line in words, as `proofkin standin show` says it for an owner called
    /// `owner`: the owner's away message or the default, and that each conversation hears it
    /// once while they are away.
    pub fn describe_away_message(&self, owner: &str) -> String {
        let line = match &self.away_message {
            Some(message) => format!("{message:?}, yours"),
            None => format!(
                "\"{owner} is out[ until <date>]. I've saved your question for them.\", the \
                 default"
            ),
        };
        format!(
            "{line}: each conversation hears it once while you are away; later take-a-message \
             replies there say \"I've saved your question for {owner}.\""
        )
    }

    /// `judgment`, for an owner `owner` away as `absence` says, with its reply as the
    /// conversation it goes to hears it, after what the stand-in told it there in this absence
    /// (`told`, see [`told`]): a take-a-message reply says the away line, with the end of the
    /// absence when it is known (see [`StandIn::take_message_reply`]), unless the
    /// conversation heard it already, and then only "I've saved your question for *owner*."
    /// (see [`StandIn::saved_reply`]); an answer ends "*owner* can confirm when they're back."
    /// only as the conversation's first reply. Each carries the label, and its judgment says
    /// whether it said the away line, for the log (see [`Judgment::away_line`]). Any other
    /// judgment stays as it is, a clarifying question included: it says neither, so the
    /// conversation hasn't heard them yet.
    pub fn in_conversation(
        &self,
        owner: &Owner,
        mut judgment: Judgment,
        absence: &Absence,
        told: Told,
    ) -> Judgment {
        let name = &owner.name;
        match judgment.decision {
            Decision::TakeMessage => {
                let reply = if told.away_line {
                    self.saved_reply(name)
                } else {
                    self.take_message_reply(name, absence.until.as_deref())
                };
                judgment.reply = Some(reply);
                judgment.away_line = Some(!told.away_line);
            }
            Decision::Answer => {
                if let (Some(topic), Some(answer)) = (&judgment.topic, &judgment.answer) {
                    let confirm = format!("{name} can confirm when they're back.");
                    let confirm = (!told.replied).then_some(confirm.as_str());
                    let sources = &judgment.sources;
                    let rest = judgment.ask_for_rest.as_deref();
                    let scored = judgment.confidence.as_ref();
                    let reply = self
                        .answer_reply_ending(name, topic, answer, sources, rest, confirm, scored);
                    judgment.reply = Some(reply);
                }
                judgment.away_line = Some(false);
            }
            Decision::Skip | Decision::AnswerCandidate | Decision::Clarify => {}
        }
        judgment
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{NOW, alice, answering, asked, profile};
    use super::*;

    /// Alice away, with no known end to her absence.
    fn away() -> Absence {
        Absence {
            away: true,
            until: None,
            shown: String::new(),
        }
    }

    /// The model's answer from payments-release to "When does the payments release ship?",
    /// with one source, before it reaches a conversation.
    fn answered() -> Judgment {
        let why = "the answer: the model answered from the topic 'payments-release'".to_owned();
        Judgment {
            decision: Decision::Answer,
            rule: 8,
            reason: why.clone(),
            reasons: vec![why],
            topic: Some("payments-release".to_owned()),
            answer: Some("The payments release ships on 4 June.".to_owned()),
            sources: vec![Source {
                title: "Release plan".to_owned(),
                link: None,
                section: Some("Dates".to_owned()),
            }],
            reply: None,
            off_subject: None,
            ask_for_rest: None,
            model: None,
            model_use: ModelUse::default(),
            away_line: None,
            lacking: None,
            confidence: None,
            thresholds: None,
            draft: None,
            writing: None,
        }
    }

    /// The reply of `judgment`, or nothing.
    fn text_of(judgment: &Judgment) -> &str {
        judgment.reply.as_ref().map(Reply::text).unwrap_or_default()
    }

    /// The owner's away message replaces the away line, with `{name}` (in any case, spaces
    /// inside the braces trimmed) and `{until}` filled in: the day the absence ends, or
    /// "further notice" without one. The label and the escalation contact stay, and a later
    /// take-a-message reply in the conversation leaves the message out. An empty message goes
    /// back to the default line.
    #[test]
    fn the_owners_away_message_fills_in_their_name_and_the_end_of_their_absence() {
        let mut standin = answering();
        standin.set_escalation("Megan Bowen", None).unwrap();
        let message = "{name} is on parental leave until {until}. Ask { Name } again then.";
        standin.set_away_message(&format!("  {message}  ")).unwrap();
        assert_eq!(standin.away_message.as_deref(), Some(message));
        let dated = standin.take_message_reply("Alice Smith", Some("Dec 15"));
        assert_eq!(
            dated.text(),
            "Alice Smith's stand-in (AI): Alice Smith is on parental leave until Dec 15. Ask \
             Alice Smith again then. For urgent issues, contact Megan Bowen."
        );
        let open = standin.take_message_reply("Alice Smith", None);
        assert_eq!(
            open.text(),
            "Alice Smith's stand-in (AI): Alice Smith is on parental leave until further \
             notice. Ask Alice Smith again then. For urgent issues, contact Megan Bowen."
        );

        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let taken = standin.judge(&alice(), &asked("Is Alice's health okay?"), &[], &kb);
        let heard = Told {
            replied: true,
            away_line: true,
        };
        let later = standin.in_conversation(&alice(), taken, &away(), heard);
        assert_eq!(
            text_of(&later),
            "Alice Smith's stand-in (AI): I've saved your question for Alice Smith. For urgent \
             issues, contact Megan Bowen."
        );
        assert_eq!(later.away_line, Some(false));

        standin.set_away_message("  ").unwrap();
        assert_eq!(standin.away_message, None);
        assert_eq!(
            standin.away_line("Alice Smith", Some("Dec 15")),
            "Alice Smith is out until Dec 15. I've saved your question for them."
        );
    }

    /// An away message has at most 300 characters, counted as characters, not bytes, after
    /// trimming; a longer one is refused, saying how long it is, and so is one of more than
    /// one line or with a placeholder other than `{name}` and `{until}`. A refused one changes
    /// nothing.
    #[test]
    fn an_away_message_has_at_most_300_characters_on_one_line() {
        let mut standin = StandIn::default();
        let longest = "é".repeat(MAX_AWAY_MESSAGE_CHARS);
        standin.set_away_message(&format!(" {longest} ")).unwrap();
        assert_eq!(standin.away_message.as_deref(), Some(longest.as_str()));
        for (text, why) in [
            (
                format!("{longest}!"),
                "an away message has at most 300 characters, not 301",
            ),
            (
                "Out today.\nBack tomorrow.".to_owned(),
                "an away message is one line of text",
            ),
            (
                "{nmae} is out until {until}.".to_owned(),
                "an away message's placeholders are {name} and {until}, not {nmae}",
            ),
        ] {
            let error = standin.set_away_message(&text).unwrap_err();
            assert_eq!(format!("{error:#}"), why);
            assert_eq!(standin.away_message.as_deref(), Some(longest.as_str()));
        }
    }

    /// An answer ends "*Name* can confirm when they're back." only as a conversation's first
    /// reply while the owner is away: after any reply there, the log says so, and later
    /// answers leave it out. An answer doesn't say the away line, so a later take-a-message
    /// reply there still does, once. Another chat is another conversation.
    #[test]
    fn an_answer_ends_with_can_confirm_only_as_the_conversations_first_reply() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path(), Some("Alice Smith"));
        let standin = answering();
        let now = i64::try_from(NOW).unwrap();
        let told_in = |chat: &str| told(&profile, Away::On, chat, None, now).unwrap();
        let confirm = "\n\nAlice Smith can confirm when they're back.";

        assert_eq!(told_in("chat-1"), Told::default());
        let first = standin.in_conversation(&alice(), answered(), &away(), told_in("chat-1"));
        assert!(text_of(&first).ends_with(confirm), "{first:?}");
        let question = asked("When does the payments release ship?");
        log::record(&profile, &question, None, &first).unwrap();

        let replied = Told {
            replied: true,
            away_line: false,
        };
        assert_eq!(told_in("chat-1"), replied);
        let later = standin.in_conversation(&alice(), answered(), &away(), replied);
        assert_eq!(
            text_of(&later),
            "Alice Smith's stand-in (AI)\n\nThe payments release ships on 4 June.\n\nSources: \
             payments-release: \"Release plan\" (Dates)"
        );
        let kb = profile.knowledge();
        let taken = standin.judge(&alice(), &asked("Is Alice's health okay?"), &[], &kb);
        let taken = standin.in_conversation(&alice(), taken, &away(), told_in("chat-1"));
        assert_eq!(
            text_of(&taken),
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for them."
        );

        assert_eq!(told_in("chat-2"), Told::default());
        let other = standin.in_conversation(&alice(), answered(), &away(), told_in("chat-2"));
        assert!(text_of(&other).ends_with(confirm), "{other:?}");
    }

    /// Each thread of a watched channel is a conversation of its own, apart from the channel's
    /// other threads; and a reply whose posting failed, which no one read, tells its
    /// conversation nothing: the next take-a-message reply there still says the away line.
    #[test]
    fn each_channel_thread_is_a_conversation_and_a_failed_post_tells_it_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path(), Some("Alice Smith"));
        let standin = answering();
        let now = i64::try_from(NOW).unwrap();
        let releases = "19:releases0a1b2c@thread.tacv2";
        let thread = |root: &str| Thread {
            team: "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f".to_owned(),
            root: root.to_owned(),
        };
        let told_in = |root: &str| {
            let thread = thread(root);
            told(&profile, Away::On, releases, Some(&thread), now).unwrap()
        };
        // A question in the thread of `root` that the stand-in takes a message for, decided
        // as that conversation hears it, and logged.
        let taken = |id: &str, root: &str| {
            let question = Question {
                id: id.to_owned(),
                chat: releases.to_owned(),
                ..asked("Is Alice's health okay?")
            };
            let judged = standin.judge(&alice(), &question, &[], &profile.knowledge());
            let judged = standin.in_conversation(&alice(), judged, &away(), told_in(root));
            log::record(&profile, &question, Some(&thread(root)), &judged).unwrap()
        };
        let heard = Told {
            replied: true,
            away_line: true,
        };
        let away_line =
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for them.";

        let first = taken("1001", "1001");
        assert_eq!(first.reply.as_deref(), Some(away_line));
        assert_eq!(told_in("1001"), heard);
        assert_eq!(told_in("1002"), Told::default());

        let failed = taken("1002", "1002");
        assert_eq!(failed.away_line, Some(true));
        let posting = log::Posting::Failed {
            at: NOW,
            error: "not posted: you were back before the reply was posted".to_owned(),
        };
        log::record_posting(&profile, &failed.id, posting).unwrap();
        assert_eq!(told_in("1002"), Told::default());
        let again = taken("2001", "1002");
        assert_eq!(again.reply.as_deref(), Some(away_line));
        assert_eq!(told_in("1002"), heard);

        let later = taken("2002", "1001");
        assert_eq!(
            later.reply.as_deref(),
            Some("Alice Smith's stand-in (AI): I've saved your question for Alice Smith.")
        );
        assert_eq!(later.away_line, Some(false));
    }

    /// With `away auto`, an absence starts no earlier than the automatic replies' schedule,
    /// even when the agent never saw the owner back, as when it was off between two absences:
    /// a reply from before the schedule started is another absence's, so the conversation
    /// hears the away line again, once. With `away on` there is no schedule to go by.
    #[test]
    fn with_away_auto_a_new_schedule_is_a_new_absence_though_no_return_was_seen() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path(), Some("Alice Smith"));
        let standin = answering();
        let now = i64::try_from(NOW).unwrap();
        let kb = profile.knowledge();
        let told_in = |setting: Away| told(&profile, setting, "chat-1", None, now).unwrap();
        // A question in chat-1 asked `ago` seconds before now that the stand-in takes a
        // message for, decided as that conversation hears it with `away auto`, and logged.
        let taken = |id: &str, ago: u64| {
            let question = Question {
                id: id.to_owned(),
                at: NOW - ago,
                ..asked("Is Alice's health okay?")
            };
            let judged = standin.judge(&alice(), &question, &[], &kb);
            let judged = standin.in_conversation(&alice(), judged, &away(), told_in(Away::Auto));
            log::record(&profile, &question, None, &judged).unwrap()
        };
        let heard = Told {
            replied: true,
            away_line: true,
        };
        let away_line =
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for them.";

        assert_eq!(
            taken("last-week", 7 * 86_400).reply.as_deref(),
            Some(away_line)
        );
        assert_eq!(told_in(Away::Auto), heard);

        let scheduled = away::State {
            read: Some(away::LastRead {
                at: now - 60,
                replies: Replies::Scheduled {
                    start: now - 3_600,
                    end: now + 86_400,
                },
            }),
            failing: None,
        };
        scheduled.save(&away::path(&profile)).unwrap();
        assert_eq!(told_in(Away::Auto), Told::default());
        assert_eq!(told_in(Away::On), heard);
        assert_eq!(taken("today", 600).reply.as_deref(), Some(away_line));
        let later = taken("later", 60);
        assert_eq!(
            later.reply.as_deref(),
            Some("Alice Smith's stand-in (AI): I've saved your question for Alice Smith.")
        );
        assert_eq!(later.away_line, Some(false));
    }

    /// A peer's questions are a conversation of their own, as Teams chats are: after a reply
    /// that said the away line to bob, his next take-a-message reply says only that his
    /// question is saved, while carol's first one says the line.
    #[tokio::test]
    async fn a_peers_conversation_hears_the_away_line_once() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path(), Some("Alice Smith"));
        let standin = StandIn {
            enabled: true,
            away: Away::On,
            ..StandIn::default()
        };
        standin.save(&profile.standin_path()).unwrap();
        let peer = |name: &str| Asker::connected(name, None, Some("contoso.com".to_owned()));
        let now = crate::runs::unix_now();
        let earlier = Question {
            id: "peer:bob/earlier".to_owned(),
            text: "Who owns the build?".to_owned(),
            asker: peer("bob"),
            chat: "peer:bob".to_owned(),
            at: now - 1200,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        };
        let judged = standin.judge(&Owner::of(&profile), &earlier, &[], &profile.knowledge());
        log::record(&profile, &earlier, None, &judged).unwrap();

        let bridge = dir.path().join("no-bridge");
        let question = "And who owns the release?";
        let bob = peers::ask(
            &profile,
            peer("bob"),
            "peer:bob",
            question,
            None,
            bridge.clone(),
        );
        assert_eq!(
            bob.await.unwrap().reply.as_deref(),
            Some("Alice Smith's stand-in (AI): I've saved your question for Alice Smith.")
        );
        let carol = peers::ask(
            &profile,
            peer("carol"),
            "peer:carol",
            question,
            None,
            bridge,
        );
        assert_eq!(
            carol.await.unwrap().reply.as_deref(),
            Some(
                "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for \
                 them."
            )
        );
    }
}
