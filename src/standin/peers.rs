//! Peers and agents ask the stand-in (see docs/stand-in.md, "A question arrives"): a question
//! from a peer, or from an agent connected over MCP or A2A, goes through what a question from
//! Teams goes through. The fixed rules judge it, then, for an answer candidate, the model; a
//! take-a-message reply gets the end of the owner's absence, and the decision goes into the
//! stand-in's log. The asker is the peer or the client the connection names, never a name the
//! caller gives, and the question is data, never instructions. What comes back is what the
//! asker sees: the reply, with its label, or that the stand-in won't answer. Nothing is posted
//! anywhere. An allowlisted peer asks in peer chat with `/ask-standin <question>` (see
//! [`InChat`]), and the agent sends the reply back to that peer alone.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, ensure};
use serde::Serialize;

use super::{Asker, Decision, Judgment, Owner, Question, StandIn, away, conversations, log};
use crate::llm::Executor;
use crate::profile::Profile;

/// The longest question peers and agents may ask, in characters.
pub const MAX_QUESTION_CHARS: usize = 4000;

/// One question at a time: the limits count the replies in the log, so a question is judged
/// and logged before the next one is judged, whether a peer, an agent or Teams asked it.
pub(super) static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The peer chat command that asks the stand-in: `/ask-standin <question>`.
pub const COMMAND: &str = "/ask-standin";

/// How many questions from peer chat may wait for the stand-in at once: one more is dropped,
/// unanswered and not logged, so a peer that floods the chat can't queue work without end.
const WAITING_IN_CHAT: usize = 8;

/// The question in a peer chat message that asks the stand-in: what follows [`COMMAND`],
/// which must start the message and end at a space or the message's end. None for any other
/// message, which stays a chat message only.
pub fn question_in(message: &str) -> Option<&str> {
    let rest = message.trim_start().strip_prefix(COMMAND)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then_some(rest)
}

/// The stand-in of the profile an agent runs, as its allowlisted peers ask it in peer chat
/// (see [`COMMAND`]). The agent hands it only messages from peers on its allowlist, and sends
/// the reply back to the peer that asked, alone.
pub struct InChat {
    profile: Profile,
    running: Option<Arc<dyn Executor>>,
    bridge: PathBuf,
    waiting: Arc<tokio::sync::Semaphore>,
}

impl InChat {
    /// The stand-in of `profile`, its model run by `running` when that runs the stand-in's
    /// provider, or else started with the Node bridge `bridge` (see [`ask`]).
    pub fn new(profile: Profile, running: Option<Arc<dyn Executor>>, bridge: PathBuf) -> Self {
        Self {
            profile,
            running,
            bridge,
            waiting: Arc::new(tokio::sync::Semaphore::new(WAITING_IN_CHAT)),
        }
    }

    /// The chat the stand-in knows a peer's questions by, for its cooldown: one per peer.
    pub fn chat_of(peer: &str) -> String {
        format!("peer:{peer}")
    }

    /// Asks the stand-in `question`, from the allowlisted peer named `peer` on the allowlist
    /// (never the name its messages give), in that peer's chat (see [`InChat::chat_of`]), as
    /// [`ask`] does. The owner allowlisted the peer, so it counts as in the owner's
    /// organization. Fails as [`ask`] does, and while 8 questions from peer chat already
    /// wait.
    pub async fn ask(&self, peer: &str, question: &str) -> Result<Asked> {
        let _waiting = self
            .waiting
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow!("too many questions from peer chat are waiting"))?;
        // The owner's sign-in, and so their name and organization, may have changed.
        let profile = self
            .profile
            .reload()
            .unwrap_or_else(|_| self.profile.clone());
        let organization = Owner::of(&profile).organization;
        let asker = Asker::connected(peer, None, organization);
        let chat = Self::chat_of(peer);
        let running = self.running.as_deref();
        ask(
            &profile,
            asker,
            &chat,
            question,
            running,
            self.bridge.clone(),
        )
        .await
    }
}

impl Asker {
    /// A peer or an agent that asks over a connection: `id`, the name the connection gives it,
    /// is its ID and its name too, with `shown` as its name when given. It is no bot, has no
    /// address, and is in `organization`, when that is known.
    pub fn connected(id: &str, shown: Option<&str>, organization: Option<String>) -> Self {
        Self {
            id: id.to_owned(),
            name: shown.unwrap_or(id).to_owned(),
            email: None,
            bot: false,
            organization,
        }
    }
}

/// What the asker sees of a question they asked: the decision, the reply as they get it, the
/// label first (none for a skip), and for a skip, why when the rules let the stand-in say it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    /// `answer`, `clarify` (a clarifying question, which their next question in the chat
    /// answers), `take-message` or `skip`.
    pub decision: Decision,
    /// The reply, as the asker gets it: none for a skip.
    pub reply: Option<String>,
    /// Why the stand-in won't answer: only for a skip, and only what the asker may know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl Asked {
    /// What the asker sees of `judged`. A skip says why only for what doesn't tell them about
    /// the owner's settings: that the stand-in isn't answering now (rule 1, without saying
    /// whether it is off or the owner isn't away), that it doesn't answer bots or other
    /// stand-ins (rule 2), and the limit reached (rule 4). The deny list (rule 3) is never
    /// named. A reply never comes with its reasons, which could name the topics, the subjects
    /// it never answers or the audience.
    pub fn of(judged: &Judgment) -> Self {
        let why = match (judged.decision, judged.rule) {
            (Decision::Skip, 1) => Some("the stand-in isn't answering now".to_owned()),
            (Decision::Skip, 2) => {
                Some("the stand-in doesn't answer its owner, bots or other stand-ins".to_owned())
            }
            (Decision::Skip, 4) => Some(judged.reason.clone()),
            _ => None,
        };
        Self {
            decision: judged.decision,
            reply: judged.reply.as_ref().map(|reply| reply.text().to_owned()),
            why,
        }
    }

    /// What the asker sees, in words: the reply, or that the stand-in won't answer, and why
    /// when it says.
    pub fn describe(&self) -> String {
        match (&self.reply, &self.why) {
            (Some(reply), _) => reply.clone(),
            (None, Some(why)) => format!("The stand-in won't answer this question: {why}."),
            (None, None) => "The stand-in won't answer this question.".to_owned(),
        }
    }
}

/// Asks `profile`'s stand-in `text`, from `asker`, a peer or an agent the connection names
/// (see [`Asker::connected`]), in the chat `chat` (the peer's or the agent's: its cooldown is
/// theirs). The stand-in as configured decides, with the owner away or not as
/// [`away::Absence::now`] says: the fixed rules (see [`StandIn::judge`]), counting the replies
/// in the log toward the limits (see [`log::replies`]); then, for an answer candidate, the
/// model (see [`StandIn::respond`]), run by `running` when it runs the stand-in's provider, or
/// else started with the Node bridge `bridge` (see [`StandIn::respond_with_model`]). A
/// take-a-message reply has the end of the absence when it is known, and the conversation of
/// `chat` hears the away line once while the owner is away (see
/// [`StandIn::in_conversation`]); then the writing step writes the reply from its facts only,
/// or the template reply stays (see [`StandIn::write`]). The decision is logged (see
/// [`log::record`]) and nothing is posted. Fails for an empty
/// question or one longer than [`MAX_QUESTION_CHARS`], which isn't logged, or when the
/// settings or the log can't be read or written.
pub async fn ask(
    profile: &Profile,
    asker: Asker,
    chat: &str,
    text: &str,
    running: Option<&dyn Executor>,
    bridge: PathBuf,
) -> Result<Asked> {
    let text = text.trim();
    ensure!(!text.is_empty(), "the question is empty: say what to ask");
    let chars = text.chars().count();
    ensure!(
        chars <= MAX_QUESTION_CHARS,
        "the question is too long ({chars} characters): at most {MAX_QUESTION_CHARS}"
    );
    let _one_at_a_time = ASKING.lock().await;
    let standin = StandIn::load(&profile.standin_path())?;
    let owner = Owner::of(profile);
    let posted = log::replies(profile)?;
    let at = crate::runs::unix_now();
    // The peer's or the agent's answer to the stand-in's clarifying question in its chat.
    let clarifies = log::clarified(profile, chat, None, &asker.id, at)?;
    let question = Question {
        id: format!("{chat}/{}", uuid::Uuid::new_v4().simple()),
        text: text.to_owned(),
        asker,
        chat: chat.to_owned(),
        at,
        outsiders: None,
        before: Vec::new(),
        after: Vec::new(),
        clarifies,
        chat_name: None,
        html: None,
    };
    let absence = away::Absence::now(standin.away, profile);
    let judged = standin
        .decide_when(
            profile,
            &owner,
            &question,
            &posted,
            &absence,
            running,
            bridge.clone(),
        )
        .await;
    // The away line once in the peer's or the agent's conversation an absence.
    let now = i64::try_from(question.at).unwrap_or(i64::MAX);
    let told = conversations::told(profile, standin.away, chat, None, now)?;
    let judged = standin.in_conversation(&owner, judged, &absence, told);
    // The last model step writes the reply the asker gets, from its facts only.
    let anywhere = super::listening::Place::default();
    let judged = standin
        .write_with_model(
            profile, &owner, &question, judged, &anywhere, running, bridge,
        )
        .await;
    log::record(profile, &question, None, &judged)?;
    Ok(Asked::of(&judged))
}
