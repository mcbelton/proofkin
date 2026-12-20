//! Answers the stand-in held as drafts for the owner (see docs/stand-in.md): an answer whose
//! confidence score was from draft-at up to post-at (see [`super::confidence`]), or that the
//! Rule of Two held (see [`super::rule_of_two`]), isn't posted.
//! The asker gets the take-a-message reply, and the question waits in the owner's queue,
//! Waiting for you, with the draft, which the owner sends, edits or discards there
//! (`proofkin standin queue send|edit|discard <id>`, or the queue's Send, Edit and Discard in
//! the web UI).
//!
//! - Send posts the draft as the stand-in's answer where the question was asked, quoting the
//!   question in a Teams chat, or in its thread in a watched channel, as the owner's answers
//!   from the queue are posted (see [`answers::send_to`]), on the owner's command and Work IQ
//!   budget. It carries the stand-in's label, as the stand-in wrote it, and says the owner
//!   reviewed it. It goes as sanitized Teams HTML (#2825): the draft's answer as the draft
//!   keeps it, its lists, bold and links included, and the reply's other lines as simple
//!   HTML. With a text, it is edited first. It marks the question done. A send that
//!   fails is logged and the question still waits.
//! - Edit changes the draft's answer before it is sent.
//! - Discard drops the draft: the message stays taken, and the question still waits for the
//!   owner, as a taken message does.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::answers::{self, MAX_ANSWER, Refused};
use super::chats;
use super::log::{self, Entry, Posting};
use super::rule_of_two::Held;
use super::teams_html::{self, Node};
use super::{Source, StandIn, owner_name};
use crate::profile::Profile;
use crate::workiq::client::Client;

/// An answer held as a draft for the owner, as the stand-in wrote it, and what the owner did
/// with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// The topic it answers from.
    pub topic: String,
    /// The answer, in plain text: the stand-in's, or the owner's edit of it.
    pub answer: String,
    /// The answer as sanitized Teams HTML (#2825), which Send posts while the answer is as it
    /// was: read from the answer's Markdown (see [`teams_html::from_markdown`]), and again
    /// from each edit. None in a draft saved before, or when the sanitizer left nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    /// Its sources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// For an answer to only part of the question, who its reply names for the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask_for_rest: Option<String>,
    /// When the owner last edited it, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited: Option<u64>,
    /// Whether the owner's send posted it, or failed to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<Posting>,
    /// When the owner discarded it, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded: Option<u64>,
    /// For an answer that would have posted but a rule held, what held it (see
    /// [`super::rule_of_two`]); none for an answer held by its confidence score.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<Held>,
}

impl Draft {
    /// The draft of `answer` from the topic `topic`, with its `sources` and who its reply
    /// names for the rest (`rest`), before the owner does anything with it.
    pub fn of(topic: &str, answer: String, sources: Vec<Source>, rest: Option<String>) -> Self {
        Self {
            topic: topic.to_owned(),
            html: markdown_html(&answer),
            answer,
            sources,
            ask_for_rest: rest,
            edited: None,
            sent: None,
            discarded: None,
            held_by: None,
        }
    }

    /// The draft, held by what `held` says.
    pub fn with_held_by(self, held: Held) -> Self {
        Self {
            held_by: Some(held),
            ..self
        }
    }

    /// Whether the owner's send posted it.
    pub fn was_sent(&self) -> bool {
        matches!(self.sent, Some(Posting::Posted { .. }))
    }

    /// Whether it still waits for the owner: neither posted nor discarded.
    pub fn held(&self) -> bool {
        !self.was_sent() && self.discarded.is_none()
    }

    /// The draft as the log and the queue show it: its answer, the topic and its sources,
    /// then whether it was edited, sent or discarded.
    pub fn describe(&self) -> String {
        let sources = match self.sources.len() {
            1 => "1 source".to_owned(),
            count => format!("{count} sources"),
        };
        let mut text = format!(
            "{:?}\nfrom the topic {}, with {sources}",
            self.answer, self.topic
        );
        if let Some(who) = &self.ask_for_rest {
            text.push_str(&format!("; for the rest, it names {who}"));
        }
        if let Some(at) = self.edited {
            text.push_str(&format!("\nedited by you {}", log::time(at)));
        }
        match &self.sent {
            Some(Posting::Posted { at, id }) => {
                text.push_str(&format!("\nsent {} (message {id})", log::time(*at)));
            }
            Some(Posting::Failed { at, error }) => {
                text.push_str(&format!("\nnot sent {}: {error}", log::time(*at)));
            }
            Some(Posting::DryRun | Posting::Practice) | None => {}
        }
        if let Some(at) = self.discarded {
            text.push_str(&format!(
                "\ndiscarded by you {}: the message stays taken",
                log::time(at)
            ));
        }
        text
    }
}

/// The question `id` waiting in `profile`'s queue at `now`, and its draft, while the draft
/// still waits for the owner. Refused, naming the field `id`, otherwise.
fn held(profile: &Profile, id: &str, now: u64) -> Result<(Entry, Draft)> {
    let entry =
        log::waiting(profile, id, now).map_err(|e| Refused::error("id", format!("{e:#}")))?;
    let Some(draft) = entry.draft.clone() else {
        return Err(Refused::error(
            "id",
            format!(
                "the question {} has no draft: the stand-in took a message for it, so answer \
                 it yourself",
                entry.id
            ),
        ));
    };
    if draft.discarded.is_some() {
        return Err(Refused::error(
            "id",
            format!(
                "you discarded the draft of the question {}: answer it yourself",
                entry.id
            ),
        ));
    }
    Ok((entry, draft))
}

/// `text`, the owner's edit of a draft's answer, trimmed, unless it is empty or longer than
/// [`MAX_ANSWER`] characters: then refused, naming the field `text`.
fn edited_text(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Refused::error("text", "write the answer first"));
    }
    if text.chars().count() > MAX_ANSWER {
        return Err(Refused::error(
            "text",
            format!("the answer is longer than {MAX_ANSWER} characters: shorten it"),
        ));
    }
    Ok(text.to_owned())
}

/// Sends the draft of the question `id` waiting in `profile`'s queue at `now`, edited first to
/// `text` when given, connecting to Work IQ with `connect` (see the module's documentation),
/// and marks the question done. Fails with a [`Refused`] for a question without a draft that
/// still waits, an empty or too long text, and a question that can't be sent to (naming the
/// field), changing nothing; and for a send that failed, which is logged, the question still
/// waiting. Returns the question's entry as changed.
pub async fn send(
    profile: &Profile,
    id: &str,
    text: Option<&str>,
    connect: impl FnOnce() -> Result<Client>,
    now: u64,
) -> Result<Entry> {
    let (entry, draft) = held(profile, id, now)?;
    let answer = match text {
        Some(text) => edited_text(text)?,
        None => draft.answer.clone(),
    };
    let edited = answer != draft.answer;
    let to = answers::send_to(&entry).map_err(|why| Refused::error("send", why))?;
    let standin = StandIn::load(&profile.standin_path())?;
    let owner = owner_name(profile);
    let reviewed = format!("{owner} reviewed this answer before it was sent.");
    let reply = standin.answer_reply_ending(
        &owner,
        &draft.topic,
        &answer,
        &draft.sources,
        draft.ask_for_rest.as_deref(),
        Some(&reviewed),
        entry.confidence.as_ref(),
    );
    let client = connect();
    // An answer the sanitizer leaves nothing of goes as its text, escaped.
    let answer_nodes = match (&draft.html, edited) {
        (Some(html), false) => Some(teams_html::parts(html)),
        _ => teams_html::from_markdown(&answer),
    }
    .unwrap_or_else(|| teams_html::template_nodes(&answer));
    let answer_html = teams_html::html(&answer_nodes);
    let html = reply_html(reply.text(), &answer, answer_nodes);
    let posted =
        chats::post_owner_answer(client.as_ref().ok(), &to, reply.text(), Some(&html)).await;
    let (sent, failed) = match posted {
        Ok(message) => (
            Posting::Posted {
                at: now,
                id: message,
            },
            None,
        ),
        Err(not_posted) => {
            let error = answers::not_sent(not_posted);
            let failed = Posting::Failed {
                at: now,
                error: error.clone(),
            };
            (failed, Some(error))
        }
    };
    let changed = log::change_draft(profile, &entry.id, |draft, done| {
        if edited {
            draft.answer = answer;
            draft.html = Some(answer_html);
            draft.edited = Some(now);
        }
        if failed.is_none() {
            done.get_or_insert(now);
        }
        draft.sent = Some(sent);
        Ok(())
    })?;
    match failed {
        None => Ok(changed),
        Some(error) => Err(anyhow::Error::new(Refused {
            field: "send",
            reason: format!("the draft wasn't sent: {error}. The question still waits for you"),
            sent: true,
        })),
    }
}

/// Changes the answer of the draft of the question `id` waiting in `profile`'s queue at `now`
/// to `text`, before it is sent. Refused, naming the field, for a question without a draft
/// that still waits, and for an empty or too long text, changing nothing. Returns the
/// question's entry as changed.
pub fn edit(profile: &Profile, id: &str, text: &str, now: u64) -> Result<Entry> {
    let (entry, _) = held(profile, id, now)?;
    let answer = edited_text(text)?;
    log::change_draft(profile, &entry.id, |draft, _| {
        draft.html = markdown_html(&answer);
        draft.answer = answer;
        draft.edited = Some(now);
        Ok(())
    })
}

/// `answer`, a draft's in Markdown, as sanitized Teams HTML (see
/// [`teams_html::from_markdown`]): none when the sanitizer leaves nothing of it.
fn markdown_html(answer: &str) -> Option<String> {
    teams_html::from_markdown(answer).map(|nodes| teams_html::html(&nodes))
}

/// `text`, the reply a draft's send posts, as Teams HTML: its own lines as simple HTML (see
/// [`teams_html::template_nodes`]) around `answer`, which goes as `nodes`; all of it as simple
/// HTML when it doesn't hold `answer`.
fn reply_html(text: &str, answer: &str, nodes: Vec<Node>) -> String {
    let answer = answer.trim();
    let Some(at) = text.find(answer).filter(|_| !answer.is_empty()) else {
        return teams_html::template_html(text);
    };
    let mut all = teams_html::template_nodes(&text[..at]);
    all.extend(nodes);
    all.extend(teams_html::template_nodes(&text[at + answer.len()..]));
    teams_html::html(&all)
}

/// Discards the draft of the question `id` waiting in `profile`'s queue at `now`: the message
/// stays taken, and the question still waits for the owner. Refused, naming the field `id`,
/// for a question without a draft that still waits. Returns the question's entry as changed.
pub fn discard(profile: &Profile, id: &str, now: u64) -> Result<Entry> {
    let (entry, _) = held(profile, id, now)?;
    log::change_draft(profile, &entry.id, |draft, _| {
        draft.discarded = Some(now);
        Ok(())
    })
}

/// What `proofkin standin queue send|edit|discard` prints once the owner's change to the
/// draft of `entry` was taken.
pub fn describe_done(entry: &Entry) -> String {
    let Some(draft) = &entry.draft else {
        return String::new();
    };
    let id = &entry.id;
    if let Some(Posting::Posted { id: message, .. }) = &draft.sent {
        let place = answers::send_to(entry).map_or_else(|_| entry.chat_shown(), |to| to.describe());
        return format!(
            "Sent the stand-in's answer to {} in {place} (message {message}).\nThe question \
             {id} is done: it no longer waits for you.\n",
            entry.asker.name
        );
    }
    if draft.discarded.is_some() {
        return format!(
            "Discarded the draft: the message stays taken, and the question {id} still waits \
             for you.\n"
        );
    }
    format!(
        "Edited the draft of the question {id}: {:?}\nSend it with proofkin standin queue send \
         {id}.\n",
        draft.answer
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::answers::tests::{CHAT, FakeWorkIq, MESSAGE, NOW, alice, no_connection};
    use super::super::confidence::{self, Applied, Confidence, Thresholds};
    use super::*;
    use crate::standin::{Asker, Decision, Judgment, Question, Reply};

    /// The draft's answer, as the stand-in wrote it.
    const DRAFTED: &str = "The payments release ships on Friday.";

    /// Logs "When does the payments release ship?", asked by Megan Bowen an hour before
    /// [`NOW`] in [`CHAT`] as its message [`MESSAGE`], and held as a draft scoring 65: its
    /// entry.
    fn drafted(profile: &Profile) -> Entry {
        let question = Question {
            id: MESSAGE.to_owned(),
            text: "When does the payments release ship?".to_owned(),
            asker: Asker {
                id: "megan@contoso.com".to_owned(),
                name: "Megan Bowen".to_owned(),
                email: Some("megan@contoso.com".to_owned()),
                bot: false,
                organization: Some("contoso.com".to_owned()),
            },
            chat: CHAT.to_owned(),
            at: NOW - 3600,
            outsiders: None,
            before: Vec::new(),
            after: Vec::new(),
            clarifies: None,
            chat_name: None,
            html: None,
        };
        let reason = "the confidence score 65 is below post-at 80".to_owned();
        let source = Source {
            title: "Release plan".to_owned(),
            link: None,
            section: Some("payments-release".to_owned()),
        };
        let judged = Judgment {
            decision: Decision::TakeMessage,
            rule: 8,
            reason: reason.clone(),
            reasons: vec![reason],
            topic: Some("payments-release".to_owned()),
            answer: None,
            sources: Vec::new(),
            reply: Some(Reply(
                "Alice Smith's stand-in (AI): Alice Smith is out.".into(),
                None,
            )),
            off_subject: None,
            ask_for_rest: None,
            model: None,
            model_use: Default::default(),
            away_line: None,
            lacking: None,
            confidence: Some(Confidence::of(vec![
                confidence::grounding(1, 1),
                confidence::coverage(true),
                confidence::history(&confidence::History::default()),
            ])),
            thresholds: Some(Applied::of(Thresholds::default(), Thresholds::default())),
            draft: Some(Draft::of(
                "payments-release",
                DRAFTED.to_owned(),
                vec![source],
                None,
            )),
            writing: None,
        };
        log::record(profile, &question, None, &judged).unwrap()
    }

    /// The Refused `error` is, as its field and reason.
    #[track_caller]
    fn refusal(error: &anyhow::Error) -> (&'static str, String) {
        let refused = error.downcast_ref::<Refused>().expect("a refusal");
        (refused.field, refused.reason.clone())
    }

    /// A draft waits in the queue with the take-a-message entry, and Send posts it as the
    /// stand-in's answer in the question's chat, quoting the question: with the label, the
    /// confidence label, its sources and that the owner reviewed it. The question is done, and
    /// the log keeps the posted message; the answer is counted as sent for the topic's
    /// history and can be marked.
    #[tokio::test]
    async fn send_posts_a_held_draft_as_the_answer_quoting_the_question() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = drafted(&profile);
        let queue = log::queue(&profile, NOW).unwrap();
        assert_eq!(queue.len(), 1, "the draft waits for the owner");
        let shown = log::describe_queue("alice", &queue);
        assert!(shown.contains("proofkin standin queue send"), "{shown}");
        let work_iq = FakeWorkIq::posting();

        let sent = send(&profile, &entry.id, None, work_iq.connect(), NOW)
            .await
            .unwrap();

        let reply = format!(
            "<p>Alice Smith's stand-in (AI)</p><p>{DRAFTED}</p><p>Medium confidence · from 1 \
             source<br>Sources: payments-release: &quot;Release plan&quot; \
             (payments-release)</p><p>Alice Smith reviewed this answer before it was sent.</p>"
        );
        assert_eq!(
            work_iq.posts(),
            [json!({
                "actionUrl": format!("/chats/{CHAT}/messages/replyWithQuote"),
                "jsonBody": {
                    "messageIds": [MESSAGE],
                    "replyMessage": { "body": { "contentType": "html", "content": reply } },
                },
            })]
        );
        assert_eq!(sent.done, Some(NOW));
        let draft = sent.draft.as_ref().unwrap();
        assert!(draft.was_sent());
        assert_eq!(draft.edited, None);
        assert!(log::queue(&profile, NOW).unwrap().is_empty());
        assert!(describe_done(&sent).starts_with("Sent the stand-in's answer to Megan Bowen"));
        let marked = log::mark(&profile, &entry.id, Some(log::Mark::Right)).unwrap();
        assert_eq!(marked.mark, Some(log::Mark::Right));
        let again = send(&profile, &entry.id, None, no_connection, NOW)
            .await
            .unwrap_err();
        assert_eq!(refusal(&again).0, "id");
    }

    /// Send posts the held draft's own sanitized Teams HTML, its list, bold and link kept,
    /// between the reply's label and its other lines as simple HTML (#2825); what the draft
    /// keeps goes through the sanitizer again, so a script, an event handler or a remote image
    /// in it never reaches Teams.
    #[tokio::test]
    async fn send_posts_the_held_drafts_sanitized_html() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = drafted(&profile);
        let stored = "<ul><li><b>Friday</b>, after <a href=\"https://wiki.contoso.com/review\" \
                      onclick=\"steal()\">the review</a></li></ul><script>alert(1)</script>\
                      <img src=\"https://tracker.example/t.png\">";
        log::change_draft(&profile, &entry.id, |draft, _| {
            draft.html = Some(stored.to_owned());
            Ok(())
        })
        .unwrap();
        let work_iq = FakeWorkIq::posting();

        send(&profile, &entry.id, None, work_iq.connect(), NOW)
            .await
            .unwrap();

        let body = &work_iq.posts()[0]["jsonBody"]["replyMessage"]["body"];
        assert_eq!(body["contentType"], "html");
        let posted = body["content"].as_str().unwrap();
        let answer = "<ul><li><b>Friday</b>, after <a href=\"https://wiki.contoso.com/review\">\
                      the review</a></li></ul>";
        assert!(
            posted.starts_with(&format!(
                "<p>Alice Smith's stand-in (AI)</p>{answer}<p>Medium"
            )),
            "{posted}"
        );
        for gone in [
            "script",
            "alert",
            "onclick",
            "steal",
            "img",
            "tracker.example",
        ] {
            assert!(!posted.contains(gone), "{gone}: {posted}");
        }
        assert!(
            !posted.contains(DRAFTED),
            "the draft's HTML, not its text: {posted}"
        );
    }

    /// Edit changes the draft's answer before it is sent, and Send with a text edits it
    /// first: what is posted is the owner's edit, and the log says it was edited. An empty
    /// edit is refused, changing nothing.
    #[tokio::test]
    async fn edit_changes_a_draft_before_it_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = drafted(&profile);
        let edit_text = "The payments release ships on Friday, after the review.";

        let error = edit(&profile, &entry.id, "  ", NOW).unwrap_err();
        assert_eq!(
            refusal(&error),
            ("text", "write the answer first".to_owned())
        );
        let edited = edit(&profile, &entry.id, edit_text, NOW).unwrap();
        let draft = edited.draft.as_ref().unwrap();
        assert_eq!(draft.answer, edit_text);
        assert_eq!(draft.html, Some(format!("<p>{edit_text}</p>")));
        assert_eq!(draft.edited, Some(NOW));
        assert!(draft.held(), "an edit sends nothing");
        assert_eq!(edited.done, None);
        assert!(describe_done(&edited).contains(edit_text));

        let work_iq = FakeWorkIq::posting();
        let final_text = "It ships on Friday.";
        let sent = send(
            &profile,
            &entry.id,
            Some(final_text),
            work_iq.connect(),
            NOW + 60,
        )
        .await
        .unwrap();
        let posted = work_iq.posts()[0]["jsonBody"]["replyMessage"]["body"]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            posted.contains(&format!("</p><p>{final_text}</p><p>")),
            "{posted}"
        );
        assert!(!posted.contains(DRAFTED), "{posted}");
        let draft = sent.draft.as_ref().unwrap();
        assert_eq!(draft.answer, final_text);
        assert_eq!(draft.html.as_deref(), Some("<p>It ships on Friday.</p>"));
        assert_eq!(draft.edited, Some(NOW + 60));
        assert!(draft.was_sent());
    }

    /// Discard drops the draft: the message stays taken and still waits for the owner, who
    /// may answer it themselves, and the draft can no longer be sent or edited.
    #[tokio::test]
    async fn discard_keeps_the_message_taken() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = drafted(&profile);

        let discarded = discard(&profile, &entry.id, NOW).unwrap();

        let draft = discarded.draft.as_ref().unwrap();
        assert_eq!(draft.discarded, Some(NOW));
        assert_eq!(discarded.decision, Decision::TakeMessage);
        assert_eq!(discarded.done, None);
        let queue = log::queue(&profile, NOW).unwrap();
        assert_eq!(queue.len(), 1, "the taken message still waits");
        assert!(!log::describe_queue("alice", &queue).contains("queue send"));
        assert!(describe_done(&discarded).starts_with("Discarded the draft"));
        let sending = send(&profile, &entry.id, None, no_connection, NOW).await;
        assert_eq!(refusal(&sending.unwrap_err()).0, "id");
        assert_eq!(
            refusal(&edit(&profile, &entry.id, "x", NOW).unwrap_err()).0,
            "id"
        );
        let error = log::mark(&profile, &entry.id, Some(log::Mark::Wrong)).unwrap_err();
        assert!(format!("{error}").contains("wasn't answered"), "{error}");
    }

    /// A send that fails is logged with why and the draft still waits, unsent, to send again.
    #[tokio::test]
    async fn a_failed_send_of_a_draft_is_logged_and_it_still_waits() {
        let dir = tempfile::tempdir().unwrap();
        let profile = alice(&dir);
        let entry = drafted(&profile);
        let refused = json!({ "results": [{ "statusCode": 403, "data": {} }] });
        let work_iq = FakeWorkIq::answering(refused);

        let error = send(&profile, &entry.id, None, work_iq.connect(), NOW)
            .await
            .unwrap_err();

        let refused = error.downcast_ref::<Refused>().unwrap();
        assert!(refused.sent);
        assert_eq!(refused.field, "send");
        let waiting = log::waiting(&profile, &entry.id, NOW).unwrap();
        let draft = waiting.draft.as_ref().unwrap();
        assert!(draft.held());
        assert!(matches!(draft.sent, Some(Posting::Failed { .. })));
    }
}
