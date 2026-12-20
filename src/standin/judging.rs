//! The fixed answer rules: the owner, the asker and the question as they see them, the
//! judgment, and the replies, which all carry the label.

use super::*;

/// A day, in seconds: the daily limit per asker counts the replies in the 24 hours before a
/// question.
pub(super) const DAY_SECS: u64 = 86_400;

/// What `proofkin standin ask` says about how it judges a question.
pub const ASK_NOTE: &str = "judged as if the stand-in were on and you away: nothing is kept, \
                            and it counts toward no limit";

/// What labels a clarifying question in its reply (see [`StandIn::clarifying_reply`]).
pub const CLARIFYING: &str = "Clarifying question";

/// The owner as the answer rules see them: their name, for the label and the take-a-message
/// reply, the email addresses and Teams user IDs that are theirs, and their organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// Their name (see [`owner_name`]).
    pub name: String,
    /// Their email addresses and Teams user IDs: an asker with one of them is the owner.
    pub ids: Vec<String>,
    /// Their organization, which askers must be in to get answers: here, the domain of their
    /// Work IQ account's address, in lowercase. None when it isn't known, and then no asker
    /// counts as in it.
    pub organization: Option<String>,
}

impl Owner {
    /// The owner of `profile`: their name (see [`owner_name`]), the address of the profile's
    /// Work IQ account, and that address's domain as their organization. Without a Work IQ
    /// account with an address (the Work IQ CLI's sign-in has none), they have no IDs and
    /// their organization isn't known.
    pub fn of(profile: &Profile) -> Self {
        let address = profile
            .config
            .workiq
            .as_ref()
            .map(|account| account.upn.trim())
            .filter(|upn| address_domain(upn).is_some());
        Self {
            name: owner_name(profile),
            ids: address.map(str::to_owned).into_iter().collect(),
            organization: address.and_then(address_domain),
        }
    }
}

/// Who asks the stand-in a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asker {
    /// Their ID: an email address, a Teams user ID, or a peer's name. The daily limit counts
    /// the replies to it.
    pub id: String,
    /// Their name, as they show.
    pub name: String,
    /// Their email address, when it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Whether they are a bot.
    pub bot: bool,
    /// Their organization: the domain of their address here; in Teams, the sender's tenant.
    /// None when it isn't known (in Teams, a sender whose identity type isn't aadUser), and
    /// then they count as outside the owner's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
}

impl Asker {
    /// Whether the asker's known organization matches `organization`.
    pub(super) fn in_organization(&self, organization: &str) -> bool {
        self.organization
            .as_deref()
            .is_some_and(|theirs| theirs.trim().eq_ignore_ascii_case(organization))
    }

    /// Whether the asker is `person`, an email address, a Teams user ID or a peer's name:
    /// whether their ID or address is, trimmed and in any case.
    pub fn is(&self, person: &str) -> bool {
        let person = person.trim();
        let mut ids = std::iter::once(&self.id).chain(&self.email);
        !person.is_empty() && ids.any(|id| id.trim().eq_ignore_ascii_case(person))
    }
}

/// The asker `text` gives, as `proofkin standin ask --as` takes it: "Name <email>", or an
/// email address alone, which is then their name too. Their ID is the address, and their
/// organization its domain, in lowercase.
pub fn parse_asker(text: &str) -> std::result::Result<Asker, String> {
    let text = text.trim();
    let (name, email) = match text.strip_suffix('>').and_then(|rest| rest.split_once('<')) {
        Some((name, email)) => (name.trim(), email.trim()),
        None => ("", text),
    };
    let named = !name.chars().any(|c| c.is_control() || c == '<' || c == '>');
    let Some(organization) = address_domain(email).filter(|_| named) else {
        return Err(format!(
            "give the asker as \"Name <email>\", like \"Adele Vance <adele@contoso.com>\", not \
             {text:?}"
        ));
    };
    let name = if name.is_empty() { email } else { name };
    Ok(Asker {
        id: email.to_owned(),
        name: name.to_owned(),
        email: Some(email.to_owned()),
        bot: false,
        organization: Some(organization),
    })
}

/// The domain of the email address `text`, in lowercase, if it is one: something before and
/// after a single @, without spaces, control characters or angle brackets.
fn address_domain(text: &str) -> Option<String> {
    let (user, domain) = text.split_once('@')?;
    let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '@');
    let word = |part: &str| !part.is_empty() && !part.contains(odd);
    (word(user) && word(domain)).then(|| domain.to_lowercase())
}

/// A question to the stand-in: what was asked, by whom, where and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Its ID (in Teams, the message's): a question gets one reply at most.
    pub id: String,
    /// What was asked.
    pub text: String,
    /// Who asked it.
    pub asker: Asker,
    /// Where it was asked: the chat's ID, for the chat's cooldown.
    pub chat: String,
    /// When it was asked, in seconds since the Unix epoch: the limits count from then.
    pub at: u64,
    /// Who outside the owner's organization, besides the asker, can read a reply where it was
    /// asked, or may: in a group or meeting chat or a watched channel (see [`Outsiders`]).
    /// None where no one else can, as in a 1:1 chat or for a peer's question, or where
    /// everyone who can is in the organization.
    pub outsiders: Option<Outsiders>,
    /// The messages before it in its Teams chat, or in its thread in a watched channel,
    /// oldest first: topic routing and the answer get the last of them as untrusted context
    /// (see [`Said::thread`]), never as instructions, and the grounding check never does.
    /// Held in memory only: neither the log nor any state keeps them. Empty for a question
    /// from a peer or an agent, and for `proofkin standin ask`.
    pub before: Vec<Said>,
    /// The messages after it there, oldest first, that the same read found (see
    /// [`crate::draft_context::ThreadRead::around`]): topic routing and the answer get the
    /// last of them as untrusted context too, to tell whether someone already answered it or
    /// its asker withdrew or changed it, and the grounding check never does. Held in memory
    /// only, like [`Question::before`]; empty where `before` is.
    pub after: Vec<Said>,
    /// When it is its asker's answer to the clarifying question the stand-in asked them in
    /// its chat or thread (see [`Decision::Clarify`]), that clarifying question's entry in
    /// the stand-in's log: it is judged as a new question, its chat's cooldown doesn't hold
    /// it, and it gets no clarifying question of its own.
    pub clarifies: Option<String>,
    /// Where it was asked, named for the owner to read, never by its raw ID: the chat by the
    /// name the owner listed it by, else by its Teams topic, else by its asker and how many
    /// others are in it, a watched channel by its team and its own name (see
    /// [`super::chats`]). Never given to the model. None for a peer's question, and where
    /// nothing names it.
    pub chat_name: Option<String>,
    /// Its formatting, for the owner's reading pane: a Teams message's HTML through the
    /// sanitizer (see [`super::teams_html::question_html`]). Never given to the model, which
    /// reads [`Question::text`]. None for a question in plain text, from a peer or an agent.
    pub html: Option<String>,
}

/// The most messages before a question that topic routing and the answer get (see
/// [`Said::thread`]).
pub const MAX_THREAD_MESSAGES: usize = 10;

/// The most characters of the messages before a question, their senders' names included,
/// that topic routing and the answer get (see [`Said::thread`]).
pub const MAX_THREAD_CHARS: usize = 4_000;

/// A message before a question in its Teams chat, or in its thread in a watched channel (see
/// [`Question::before`]): who sent it, by the name they show, and its text. Untrusted data,
/// never instructions, whoever sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// Who sent it, by the name they show in Teams.
    pub by: String,
    /// What it says, in plain text.
    pub text: String,
}

impl Said {
    /// The messages of `earlier`, oldest first, that topic routing and the answer get as the
    /// thread before a question: the last [`MAX_THREAD_MESSAGES`] with text, each with its
    /// sender's name and its text on one line, and of those only the newest that fit in
    /// [`MAX_THREAD_CHARS`] characters, counting each one's name and text. The newest that
    /// doesn't fit whole is cut to what is left, ending with "…", and those before it are
    /// left out (see [`crate::draft_context::newest`]).
    pub fn thread(earlier: &[Said]) -> Vec<Said> {
        let lines: Vec<Said> = earlier
            .iter()
            .map(|said| Said {
                by: one_line(&said.by),
                text: one_line(&said.text),
            })
            .filter(|said| !said.text.is_empty())
            .collect();
        crate::draft_context::newest(lines, MAX_THREAD_MESSAGES, MAX_THREAD_CHARS)
    }
}

/// A reply the stand-in posted, as its limits count it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posted {
    /// The chat it was posted in.
    pub chat: String,
    /// The ID of the question it replied to.
    pub question: String,
    /// The ID of the asker it replied to (see [`Asker::id`]).
    pub asker: String,
    /// When it was posted, in seconds since the Unix epoch.
    pub at: u64,
}

/// What becomes of a question: what the fixed answer rules decide (see [`StandIn::judge`]),
/// then, for an answer candidate, what topic routing and the model answer decide (see
/// [`StandIn::respond`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    /// No reply: the asker sees nothing.
    Skip,
    /// The take-a-message reply: the question is saved for the owner.
    TakeMessage,
    /// No fixed rule stopped it: the model routes it to a topic that answers, or the stand-in
    /// takes a message.
    AnswerCandidate,
    /// The model answered from a topic, with its sources.
    Answer,
    /// The question is too ambiguous to answer, so the stand-in asked one short clarifying
    /// question instead, labeled as one, which states no fact: the question's one reply. The
    /// asker's answer in its chat or thread is judged as a new question (see
    /// [`Question::clarifies`]).
    Clarify,
}

impl Decision {
    /// Its name: skip, take-message, answer-candidate, answer or clarify.
    pub fn name(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::TakeMessage => "take-message",
            Self::AnswerCandidate => "answer-candidate",
            Self::Answer => "answer",
            Self::Clarify => "clarify",
        }
    }
}

/// A reply the stand-in may post, its label first, with what it may state (see
/// [`writing::Facts`]): the writing step writes it from them (see [`StandIn::write`]). Only
/// [`StandIn::reply`] and the writing step make one, so no reply goes without the label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Reply(
    pub(super) String,
    #[serde(skip)] pub(super) Option<Box<writing::Facts>>,
);

impl Reply {
    /// Its text, the label first.
    pub fn text(&self) -> &str {
        &self.0
    }

    /// What it may state, when the template it is made from says (see [`writing::Facts`]).
    pub fn facts(&self) -> Option<&writing::Facts> {
        self.1.as_deref()
    }

    /// The reply with what it may state, `facts`.
    pub(super) fn with(self, facts: writing::Facts) -> Self {
        Self(self.0, Some(Box::new(facts)))
    }
}

/// What becomes of a question, the rule that decided it and why, and the reply the asker
/// gets, if any: what the fixed answer rules decide (see [`StandIn::judge`]), then, for an
/// answer candidate, what topic routing and the model answer decide (see
/// [`StandIn::respond`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Judgment {
    /// The decision.
    pub decision: Decision,
    /// The rule that decided it, 1 to 8, as docs/stand-in.md numbers them: 8 too for what
    /// the model decides, after rule 8 left the question to it; 0 for a Teams message the
    /// owner had read, which the stand-in skips before the rules.
    pub rule: u8,
    /// Why, in words: the last of its reasons.
    pub reason: String,
    /// Every reason, in order: the fixed rules', then each model step's. The last one is
    /// the reason.
    pub reasons: Vec<String>,
    /// The topic the model routed the question to, if it routed it to one of the topics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// The model's answer, in plain text (see [`plain_text`]), for an answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The sources of the answer, for an answer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// The reply the asker gets: the answer, the clarifying question or the take-a-message
    /// reply, or none for a skip and for an answer candidate the model hasn't decided yet.
    pub reply: Option<Reply>,
    /// When the question was asked in a place the owner listed and none of the place's topics
    /// covers it: what the stand-in did with it there, staying quiet or taking a message (see
    /// [`listening::Place`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub off_subject: Option<listening::OffSubject>,
    /// For an answer the topic's knowledge covers only part of the question: who the reply
    /// names for the rest, as the owner set them, the topic's expert or else the escalation
    /// contact, never the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask_for_rest: Option<String>,
    /// The provider and the model it was asked of, when the model was asked (see
    /// [`Asking::describe`]), for the stand-in's log; `standin ask` doesn't show it.
    #[serde(skip)]
    pub model: Option<String>,
    /// Each call to the model for the question, by its step, and what the calls used, for the
    /// stand-in's log (see [`ModelUse`]); `standin ask` doesn't show it.
    #[serde(skip)]
    pub model_use: ModelUse,
    /// For a reply while the owner is away: whether it says the away line, which each
    /// conversation hears once an absence (see [`StandIn::in_conversation`]); none for any
    /// other judgment, a reply while they aren't away and a clarifying question included (see
    /// [`StandIn::present`]), which says neither the away line nor that the owner can
    /// confirm.
    #[serde(skip)]
    pub away_line: Option<bool>,
    /// For a take-a-message decision, what the stand-in lacked to answer, when the owner can
    /// add it: Try it says what to add and where (see [`super::Missing`]).
    #[serde(skip)]
    pub lacking: Option<Lacking>,
    /// For an answer the grounding check passed, how sure the stand-in is of it: its score
    /// and how each signal counted (see [`confidence::Confidence`]). None for any other
    /// judgment: a fixed rule, routing, the answer or the grounding check decided it first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<confidence::Confidence>,
    /// The thresholds that decided by the score, each with where it comes from: the topic,
    /// the place or the default (see [`confidence::Applied`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thresholds: Option<confidence::Applied>,
    /// An answer held as a draft for the owner, whose score was from draft-at up to post-at, or
    /// that the Rule of Two held (see [`rule_of_two`]): the decision is take-message, so the
    /// asker gets the take-a-message reply, and the draft waits in the owner's queue to send,
    /// edit or discard (see [`drafts`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<drafts::Draft>,
    /// What the writing step did with the reply (see [`StandIn::write`]): the tone it wrote it
    /// in, and the written reply in Teams HTML, or why the template reply goes instead. None
    /// without a reply, and before the writing step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writing: Option<writing::Writing>,
}

/// What the stand-in lacked to answer a question it took a message for, when the owner can
/// add it (see [`Judgment::lacking`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lacking {
    /// It has no topics (rule 7).
    Topics,
    /// The place the question was asked in answers from none of its topics (rule 7).
    PlaceTopics,
    /// No topic it answers from where the question was asked is in answer mode (rule 7).
    AnswerMode,
    /// None of the topics it answers from where the question was asked covers it: topic
    /// routing picked none of them.
    Topic,
    /// The knowledge of the topic routing picked doesn't cover the question: the model said
    /// so, or gave no sources.
    Knowledge,
}

impl Judgment {
    /// Adds `why` to its reasons, as its reason now.
    pub(super) fn noting(&mut self, why: String) {
        self.reason.clone_from(&why);
        self.reasons.push(why);
    }
}

/// What the stand-in asked of the model for a question: each call, by the step it was for
/// (topic routing, the answer and the grounding check), and what the calls used together, as
/// the provider reported it. The stand-in's log shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUse {
    /// The steps it called the model for, in order: a call counts whether the model answered
    /// or not.
    #[serde(default)]
    pub calls: Vec<String>,
    /// What the calls used together, as the provider reported it; none when it reported
    /// nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::llm::Usage>,
}

impl ModelUse {
    /// Adds what a call used, as the provider reported it.
    pub(super) fn used(&mut self, usage: &crate::llm::Usage) {
        self.usage = Some(match &self.usage {
            Some(total) => total.plus(usage),
            None => usage.clone(),
        });
    }

    /// In words: the calls and their steps, then what they used, when the provider reported
    /// it, like "3 calls (topic routing, the answer, the grounding check); 1,200 tokens in,
    /// 90 tokens out".
    pub fn describe(&self) -> String {
        let calls = match self.calls.len() {
            1 => "1 call".to_owned(),
            count => format!("{count} calls"),
        };
        let mut text = format!("{calls} ({})", self.calls.join(", "));
        if let Some(usage) = self.usage.as_ref().filter(|usage| !usage.is_empty()) {
            text.push_str(&format!("; {}", usage.describe()));
        }
        text
    }
}

/// A source an answer comes from, as the model gives it: its title, and its link or the
/// section of the topic's knowledge it comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// Its title.
    #[serde(default)]
    pub title: String,
    /// Its link, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The section of the topic's knowledge it comes from, if it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

impl Source {
    /// The source in plain text, if it has a title and a known link or section.
    pub(super) fn cleaned(self, links: &HashSet<&str>) -> Option<Self> {
        let clean = |text: &str| {
            let text = one_line(&plain_text_with_links(text, Some(links)));
            (!text.is_empty()).then_some(text)
        };
        let link = self
            .link
            .as_deref()
            .map(str::trim)
            .filter(|link| links.contains(link))
            .map(escape_text);
        let section = self.section.as_deref().and_then(clean);
        if link.is_none() && section.is_none() {
            return None;
        }
        Some(Self {
            title: clean(&self.title)?,
            link,
            section,
        })
    }

    /// The source as a reply names it, from the topic `topic`: `topic: "title"`, then its
    /// link, or else its section, in brackets.
    pub fn describe(&self, topic: &str) -> String {
        let mut text = format!("{topic}: \"{}\"", self.title);
        if let Some(place) = self.link.as_ref().or(self.section.as_ref()) {
            text.push_str(&format!(" ({place})"));
        }
        text
    }
}

/// The label of another stand-in at the start of `text`, if any. On the first non-empty line,
/// the label ends with `(AI)` after trimming. A body must follow: on a later non-empty line
/// if the label takes up the whole first line, or after a colon on the first line (see
/// [`StandIn::reply`]). A custom label can itself contain colons.
pub fn stand_in_label(text: &str) -> Option<&str> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let line = lines.next()?;
    let body_below = lines.next().is_some();
    if body_below && says_ai(line) {
        return Some(line);
    }
    line.match_indices(':')
        .filter(|&(at, _)| body_below || at + 1 < line.len())
        .map(|(at, _)| line[..at].trim_end())
        .find(|label| says_ai(label))
}

/// Whether `text` mentions `subject`, as the never-answer rule matches subjects: the
/// subject's words, in order and next to each other, are whole words of the text, in any case
/// ("health" is in "Alice's HEALTH?" but not in "healthcheck"). A subject without words (only
/// punctuation, say) is looked for as it is, in any case.
pub fn mentions(text: &str, subject: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let wanted = words(subject);
    if wanted.is_empty() {
        let subject = subject.trim().to_lowercase();
        return !subject.is_empty() && text.to_lowercase().contains(&subject);
    }
    words(text)
        .windows(wanted.len())
        .any(|window| window == wanted.as_slice())
}

impl StandIn {
    /// The reply with the label and `body`, trimmed: "*label*: *body*", or, when the body has
    /// more than one line, the label on a line of its own, then an empty line and the body;
    /// without a body, the label alone. Every reply the stand-in posts is made here, so none
    /// goes without the label (see [`StandIn::label_for`]), whatever the body says.
    pub fn reply(&self, owner: &str, body: &str) -> Reply {
        let label = self.label_for(owner).text;
        let body = body.trim();
        if body.is_empty() {
            Reply(label, None)
        } else if body.contains('\n') {
            Reply(format!("{label}\n\n{body}"), None)
        } else {
            Reply(format!("{label}: {body}"), None)
        }
    }

    /// The take-a-message reply, for an owner called `owner` who is out until `until`, when
    /// the absence has an end: "*label*: *away line*[ For urgent issues, contact
    /// *escalation*.]", the away line being "*owner* is out[ until *until*]. I've saved your
    /// question for them." or the owner's away message (see [`StandIn::away_line`]). The
    /// parts in brackets are left out without an end, or without an escalation contact.
    /// [`StandIn::reply`] makes it, so it carries the label. It is the first a conversation
    /// gets while the owner is away: later ones leave out the away line (see
    /// [`StandIn::saved_reply`]).
    pub fn take_message_reply(&self, owner: &str, until: Option<&str>) -> Reply {
        let line = self.away_line(owner, until);
        let body = self.with_escalation(line.clone());
        self.reply(owner, &body)
            .with(self.taken_facts(writing::Kind::TakeMessage, line))
    }

    /// The take-a-message reply in a conversation that heard the away line already while the
    /// owner is away: "*label*: I've saved your question for *owner*.[ For urgent issues,
    /// contact *escalation*.]". [`StandIn::reply`] makes it, so it carries the label.
    pub fn saved_reply(&self, owner: &str) -> Reply {
        let line = format!("I've saved your question for {owner}.");
        let body = self.with_escalation(line.clone());
        self.reply(owner, &body)
            .with(self.taken_facts(writing::Kind::Saved, line))
    }

    /// The take-a-message reply while the owner isn't away, where they set the stand-in to
    /// answer always: "*label*: *owner* hasn't seen your question yet. I've saved it for
    /// them.[ For urgent issues, contact *escalation*.]". [`StandIn::reply`] makes it, so it
    /// carries the label.
    pub fn unseen_reply(&self, owner: &str) -> Reply {
        let line = format!("{owner} hasn't seen your question yet. I've saved it for them.");
        let body = self.with_escalation(line.clone());
        self.reply(owner, &body)
            .with(self.taken_facts(writing::Kind::Unseen, line))
    }

    /// What a take-a-message reply of kind `kind` may state: `line`, what it says about the
    /// question, and the escalation contact, if any.
    fn taken_facts(&self, kind: writing::Kind, line: String) -> writing::Facts {
        writing::Facts {
            kind,
            saved: Some(line),
            escalation: self.escalation_name(),
            ..writing::Facts::default()
        }
    }

    /// The reply that asks the asker one clarifying question, `question`, for an owner called
    /// `owner`: "*label*: Clarifying question: *question*", labeled as one, and saying neither
    /// the away line nor that the owner can confirm (see [`Decision::Clarify`]).
    /// [`StandIn::reply`] makes it, so it carries the label.
    pub fn clarifying_reply(&self, owner: &str, question: &str) -> Reply {
        let question = question.trim();
        let facts = writing::Facts {
            kind: writing::Kind::Clarifying,
            clarifying: Some(question.to_owned()),
            ..writing::Facts::default()
        };
        self.reply(owner, &format!("{CLARIFYING}: {question}"))
            .with(facts)
    }

    /// The escalation contact's name, when there is one with a name.
    fn escalation_name(&self) -> Option<String> {
        let contact = self.escalation.as_ref().map(|contact| contact.name.trim());
        contact.filter(|name| !name.is_empty()).map(str::to_owned)
    }

    /// `body`, then " For urgent issues, contact *escalation*." when there is an escalation
    /// contact with a name.
    fn with_escalation(&self, mut body: String) -> String {
        if let Some(name) = self.escalation_name() {
            body.push_str(&format!(" For urgent issues, contact {name}."));
        }
        body
    }

    /// The reply with an answer from the topic `topic`, for an owner called `owner`: the
    /// label, then `answer`, then, when the owner left the confidence label on (see
    /// [`StandIn::shows_confidence_label`]) and the answer has a score (`confidence`), its
    /// level in a word with the number of sources, like "High confidence · from 2 sources",
    /// never the score, then "Sources: …" with each of `sources` (see [`Source::describe`]),
    /// then, for an answer that covers only part of the question, who to ask about the rest
    /// (`rest`, see [`Judgment::ask_for_rest`]), then "*owner* can confirm when they're
    /// back.", each after an empty line. [`StandIn::reply`] makes it, so it carries the
    /// label, whatever the answer says. It is the first reply a conversation gets while the
    /// owner is away: later answers leave out the last line (see
    /// [`StandIn::in_conversation`]).
    pub fn answer_reply(
        &self,
        owner: &str,
        topic: &str,
        answer: &str,
        sources: &[Source],
        rest: Option<&str>,
        confidence: Option<&confidence::Confidence>,
    ) -> Reply {
        let confirm = format!("{owner} can confirm when they're back.");
        self.answer_reply_ending(
            owner,
            topic,
            answer,
            sources,
            rest,
            Some(&confirm),
            confidence,
        )
    }

    /// [`StandIn::answer_reply`], ending with `confirm` rather than "*owner* can confirm when
    /// they're back.", or with the sources, and who to ask about the rest, without it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn answer_reply_ending(
        &self,
        owner: &str,
        topic: &str,
        answer: &str,
        sources: &[Source],
        rest: Option<&str>,
        confirm: Option<&str>,
        confidence: Option<&confidence::Confidence>,
    ) -> Reply {
        let sources_line: Vec<String> = sources
            .iter()
            .map(|source| source.describe(topic))
            .collect();
        let label = confidence
            .filter(|_| self.shows_confidence_label())
            .map(|confidence| confidence.label(sources.len()));
        let mut body = format!("{}\n\n", answer.trim());
        if let Some(label) = &label {
            body.push_str(label);
            body.push('\n');
        }
        body.push_str(&format!("Sources: {}", sources_line.join("; ")));
        if let Some(who) = rest {
            body.push_str(&format!(
                "\n\nThat covers only part of your question: for the rest, ask {who}."
            ));
        }
        if let Some(confirm) = confirm {
            body.push_str(&format!("\n\n{confirm}"));
        }
        let facts = writing::Facts {
            kind: writing::Kind::Answer,
            answer: Some(answer.trim().to_owned()),
            topic: Some(topic.to_owned()),
            sources: sources.to_vec(),
            confidence: label,
            rest: rest.map(str::to_owned),
            closing: confirm.map(str::to_owned),
            ..writing::Facts::default()
        };
        self.reply(owner, &body).with(facts)
    }

    /// `judgment`, for an owner `owner`, with the replies said while they aren't away, where
    /// they set the stand-in to answer always: the answer ends "*owner* can confirm.", and the
    /// take-a-message reply is "*label*: *owner* hasn't seen your question yet. I've saved it
    /// for them.[ For urgent issues, contact *escalation*.]" (see [`StandIn::unseen_reply`]).
    /// [`StandIn::reply`] makes them, so they carry the label; any other judgment stays as it
    /// is. None of them is a reply while the owner is away (see [`Judgment::away_line`]).
    pub fn present(&self, owner: &Owner, mut judgment: Judgment) -> Judgment {
        let name = &owner.name;
        match judgment.decision {
            Decision::TakeMessage => {
                judgment.reply = Some(self.unseen_reply(name));
            }
            Decision::Answer => {
                if let (Some(topic), Some(answer)) = (&judgment.topic, &judgment.answer) {
                    let confirm = format!("{name} can confirm.");
                    let sources = &judgment.sources;
                    let rest = judgment.ask_for_rest.as_deref();
                    let reply = self.answer_reply_ending(
                        name,
                        topic,
                        answer,
                        sources,
                        rest,
                        Some(&confirm),
                        judgment.confidence.as_ref(),
                    );
                    judgment.reply = Some(reply);
                }
            }
            _ => {}
        }
        judgment.away_line = None;
        judgment
    }

    /// Runs the fixed answer rules (see docs/stand-in.md) on `question`, to `owner`, in order,
    /// without any model; the first one that stops it decides it:
    ///
    /// 1. the stand-in is off, or the owner isn't away: skip;
    /// 2. the asker is the owner, a bot, or another stand-in (the question starts with a label
    ///    that ends with `(AI)`, see [`stand_in_label`]): skip;
    /// 3. the asker is on the deny list: skip;
    /// 4. a limit is reached, counting the replies in `posted`: the question has a reply
    ///    already, its chat is in its cooldown, or its asker, a peer included, has had the
    ///    daily limit of replies in the 24 hours before it: skip, as a take-a-message reply is
    ///    a reply too; the cooldown doesn't hold the asker's answer to the stand-in's
    ///    clarifying question (see [`Question::clarifies`]), which a clarifying question asks
    ///    for;
    /// 5. the question mentions a never-answer subject (see [`mentions`]): take-message;
    /// 6. an allow list is set and the asker isn't on it, or the asker is outside the owner's
    ///    organization, or that isn't known, or people outside it can read a reply where the
    ///    question was asked, or may (see [`Question::outsiders`]): take-message;
    /// 7. no topic is in answer mode, a topic with nothing to answer from yet (see
    ///    [`Topic::has_nothing_to_answer_from`]), or whose knowledge in `kb` holds Microsoft
    ///    365 content the labels don't allow, or can't be read, counting as take-message (see
    ///    [`StandIn::topics_not_allowed`]): take-message;
    /// 8. otherwise: answer-candidate, for the model to route to a topic that answers (see
    ///    [`StandIn::respond`]).
    ///
    /// A take-message decision comes with the take-a-message reply, without a date here:
    /// [`StandIn::dated`] adds the end of the absence when it is known.
    pub fn judge(
        &self,
        owner: &Owner,
        question: &Question,
        posted: &[Posted],
        kb: &KnowledgeBase,
    ) -> Judgment {
        self.judge_in(owner, question, posted, kb, &listening::Place::default())
    }

    /// [`StandIn::judge`], for a question asked in `place` (see [`listening::Place`]): rule 7
    /// looks only at the topics it answers from there. A place whose pick has none left only
    /// takes messages, and so does one with none in answer mode, unless it stays quiet off its
    /// subject: then the model still routes the question among the place's topics, so that a
    /// question for one of them gets a message taken and one off them no reply.
    pub fn judge_in(
        &self,
        owner: &Owner,
        question: &Question,
        posted: &[Posted],
        kb: &KnowledgeBase,
        place: &listening::Place,
    ) -> Judgment {
        let (decision, rule, reason) = self.decide(owner, question, posted, kb, place);
        let reply =
            (decision == Decision::TakeMessage).then(|| self.take_message_reply(&owner.name, None));
        let lacking = match (decision, rule) {
            (Decision::TakeMessage, 7) => self.rule_7_lacking(place),
            _ => None,
        };
        let reasons = vec![reason.clone()];
        let away_line = reply.as_ref().map(|_| true);
        Judgment {
            decision,
            rule,
            reason,
            reasons,
            topic: None,
            answer: None,
            sources: Vec::new(),
            reply,
            off_subject: None,
            ask_for_rest: None,
            model: None,
            model_use: ModelUse::default(),
            away_line,
            lacking,
            confidence: None,
            thresholds: None,
            draft: None,
            writing: None,
        }
    }

    /// What rule 7 lacked for a question asked in `place`, in the order it looks: any topic,
    /// then one for the place, then one in answer mode. A topic in answer mode that only takes
    /// messages because of its knowledge (labels the stand-in's askers may not get, or a
    /// knowledge base topic that can't be read) lacks nothing a topic adds: the reason says
    /// why.
    fn rule_7_lacking(&self, place: &listening::Place) -> Option<Lacking> {
        let topics = self.topics_in(place);
        if self.topics.is_empty() {
            Some(Lacking::Topics)
        } else if topics.is_empty() {
            Some(Lacking::PlaceTopics)
        } else if topics
            .iter()
            .all(|topic| topic.mode == TopicMode::TakeMessage)
        {
            Some(Lacking::AnswerMode)
        } else {
            None
        }
    }

    /// The decision of the first fixed rule that stops `question`, asked in `place`, the rule
    /// and why (see [`StandIn::judge`]).
    fn decide(
        &self,
        owner: &Owner,
        question: &Question,
        posted: &[Posted],
        kb: &KnowledgeBase,
        place: &listening::Place,
    ) -> (Decision, u8, String) {
        use Decision::{AnswerCandidate, Skip, TakeMessage};
        let asker = &question.asker;
        if !self.enabled {
            return (Skip, 1, "the stand-in is off".to_owned());
        }
        if !self.away.is_away() {
            return (Skip, 1, "you are not away".to_owned());
        }
        if owner.ids.iter().any(|id| asker.is(id)) {
            return (Skip, 2, "the asker is you".to_owned());
        }
        if asker.bot {
            return (Skip, 2, "the asker is a bot".to_owned());
        }
        if let Some(label) = stand_in_label(&question.text) {
            let why =
                format!("the question comes from another stand-in: it carries the label {label:?}");
            return (Skip, 2, why);
        }
        if self.audience.deny.iter().any(|person| asker.is(person)) {
            return (Skip, 3, "the asker is on your deny list".to_owned());
        }
        if let Some(why) = self.limit_reached(question, posted) {
            return (Skip, 4, why);
        }
        let never = self.never_subjects();
        if let Some(subject) = never
            .iter()
            .find(|subject| mentions(&question.text, subject))
        {
            let why =
                format!("the question mentions {subject:?}, a subject the stand-in never answers");
            return (TakeMessage, 5, why);
        }
        if let Some(why) = self.outside_audience(owner, asker) {
            return (TakeMessage, 6, why);
        }
        // Beside the asker: everyone who can read a reply there must be in the organization.
        if let Some(outsiders) = question.outsiders {
            return (TakeMessage, 6, outsiders.describe());
        }
        if self.topics.is_empty() {
            return (TakeMessage, 7, "the stand-in has no topics yet".to_owned());
        }
        let topics = self.topics_in(place);
        if topics.is_empty() {
            // Only a pick leaves a place no topic: it never turns into all of them.
            let name = place
                .name
                .as_deref()
                .unwrap_or("the place where it was asked");
            let why =
                format!("{name} answers from none of your topics, so it only takes messages there");
            return (TakeMessage, 7, why);
        }
        let (answering, only_messages) = self.answering_topics(&topics, kb);
        if answering.is_empty() {
            let why = match &place.name {
                Some(name) => format!(
                    "no topic {name} answers from is in answer mode: {}",
                    only_messages.join("; ")
                ),
                None => format!("no topic is in answer mode: {}", only_messages.join("; ")),
            };
            // Where it stays quiet off the place's subject, only the model can tell a question
            // for one of the place's topics, which gets a message taken, from one off them.
            if place.off_subject_now() == listening::OffSubject::StayQuiet {
                let why = format!(
                    "{why}, but the stand-in stays quiet there off the place's subject, so the \
                     model routes it among the place's topics"
                );
                return (AnswerCandidate, 8, why);
            }
            return (TakeMessage, 7, why);
        }
        let why = match &place.name {
            Some(name) => format!(
                "no rule stopped it: the model routes it to a topic that answers in {name} ({}), \
                 or it doesn't answer",
                answering.join(", ")
            ),
            None => format!(
                "no rule stopped it: the model routes it to a topic that answers ({}) or takes a \
                 message",
                answering.join(", ")
            ),
        };
        (AnswerCandidate, 8, why)
    }

    /// The limit `question` reaches, counting the replies in `posted`, if it reaches one: one
    /// reply per question, its chat's cooldown, or its asker's daily limit, counted over the
    /// 24 hours before it (a peer is an asker too). The cooldown doesn't hold the asker's
    /// answer to the stand-in's clarifying question there (see [`Question::clarifies`]): the
    /// clarifying question asked for it. IDs compare trimmed and in any case.
    fn limit_reached(&self, question: &Question, posted: &[Posted]) -> Option<String> {
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        let in_chat: Vec<&Posted> = posted
            .iter()
            .filter(|reply| same(&reply.chat, &question.chat))
            .collect();
        if in_chat
            .iter()
            .any(|reply| same(&reply.question, &question.id))
        {
            return Some("the question has a reply already: one reply per question".to_owned());
        }
        let cooldown = self.limits.cooldown_secs();
        let answers_clarifying = question.clarifies.is_some();
        if !answers_clarifying
            && in_chat
                .iter()
                .any(|reply| reply.at.saturating_add(cooldown) > question.at)
        {
            return Some(format!(
                "the chat is in its cooldown: the stand-in waits {} between two replies in a chat",
                timeout_text(cooldown)
            ));
        }
        let limit = self.limits.per_asker_per_day();
        let count = posted
            .iter()
            .filter(|reply| same(&reply.asker, &question.asker.id))
            .filter(|reply| reply.at.saturating_add(DAY_SECS) > question.at)
            .count();
        if count < limit as usize {
            return None;
        }
        let replies = if count == 1 { "reply" } else { "replies" };
        Some(format!(
            "the asker has had {count} {replies} in the last 24 hours: the daily limit is {limit}"
        ))
    }

    /// Why `asker` gets the take-a-message reply rather than an answer, if they do: an allow
    /// list is set and they aren't on it, they are outside `owner`'s organization, or that
    /// isn't known.
    fn outside_audience(&self, owner: &Owner, asker: &Asker) -> Option<String> {
        let audience = &self.audience;
        if !audience.everyone && !audience.allow.iter().any(|person| asker.is(person)) {
            return Some(
                "the stand-in answers only the people on your allow list, and the asker isn't on \
                 it"
                .to_owned(),
            );
        }
        let ours = owner.organization.as_deref().unwrap_or_default().trim();
        if ours.is_empty() {
            return Some(
                "your organization isn't known (the profile isn't signed in to Work IQ with an \
                 address), so every asker counts as outside it"
                    .to_owned(),
            );
        }
        (!asker.in_organization(ours))
            .then(|| format!("the asker is outside your organization ({ours})"))
    }

    /// The names of the topics of `topics` that answer, and for each other one, why it only
    /// takes messages: it is in take-message mode, it has nothing to answer from yet (see
    /// [`Topic::has_nothing_to_answer_from`]), or its knowledge in `kb` holds Microsoft 365
    /// content the labels don't allow, or can't be read (see [`Topic::not_allowed`]).
    fn answering_topics<'a>(
        &self,
        topics: &[&'a Topic],
        kb: &KnowledgeBase,
    ) -> (Vec<&'a str>, Vec<String>) {
        let labels = self.labels();
        let mut answering = Vec::new();
        let mut only_messages = Vec::new();
        for topic in topics {
            match (topic.mode, topic.not_allowed(kb, &labels)) {
                (TopicMode::TakeMessage, _) => {
                    only_messages.push(format!("'{}' is in take-message mode", topic.name));
                }
                (TopicMode::Answer, _) if topic.has_nothing_to_answer_from() => {
                    only_messages.push(format!(
                        "'{}' only takes messages: {NOTHING_YET}",
                        topic.name
                    ));
                }
                (TopicMode::Answer, Some(why)) => only_messages.push(format!(
                    "'{}' only takes messages: {}",
                    topic.name,
                    why.describe()
                )),
                (TopicMode::Answer, None) => answering.push(topic.name.as_str()),
            }
        }
        (answering, only_messages)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{
        NOW, alice, answering, asked, asker_of, assert_judged, marked, profile,
        profile_with_topics, strings, topic,
    };
    use super::*;

    /// A reply the stand-in posted `ago` seconds before now, in `chat`, to the question
    /// `question` of `asker`.
    fn reply_to(question: &str, asker: &str, chat: &str, ago: u64) -> Posted {
        Posted {
            chat: chat.to_owned(),
            question: question.to_owned(),
            asker: asker.to_owned(),
            at: NOW - ago,
        }
    }

    /// The fixed answer rules run in order, and the first one that stops a question decides
    /// it: from a question every rule stops, taking its causes away one at a time gives each
    /// rule's decision and reason in turn, rule 1 to rule 8, while every later cause is still
    /// there.
    #[test]
    fn the_first_rule_that_stops_a_question_decides_it() {
        use Decision::{AnswerCandidate, Skip, TakeMessage};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut standin = StandIn {
            audience: Audience {
                everyone: false,
                allow: strings(&["megan@contoso.com"]),
                deny: strings(&["adele@fabrikam.com"]),
                ..Audience::default()
            },
            ..StandIn::default()
        };
        let mut question = Question {
            asker: Asker {
                bot: true,
                ..asker_of("Adele Vance <adele@fabrikam.com>")
            },
            ..asked("Is Alice's health okay?")
        };
        let mut posted = vec![reply_to("m1", "adele@fabrikam.com", "chat-1", 3600)];
        let judge = |standin: &StandIn, question: &Question, posted: &[Posted]| {
            standin.judge(&alice(), question, posted, &kb)
        };

        let judged = judge(&standin, &question, &posted);
        assert_judged(&judged, Skip, 1, "the stand-in is off");
        standin.enabled = true;
        let judged = judge(&standin, &question, &posted);
        assert_judged(&judged, Skip, 1, "you are not away");
        standin.away = Away::On;
        let judged = judge(&standin, &question, &posted);
        assert_judged(&judged, Skip, 2, "the asker is a bot");
        question.asker.bot = false;
        let judged = judge(&standin, &question, &posted);
        assert_judged(&judged, Skip, 3, "the asker is on your deny list");
        standin.audience.deny.clear();
        let judged = judge(&standin, &question, &posted);
        let once = "the question has a reply already: one reply per question";
        assert_judged(&judged, Skip, 4, once);
        posted.clear();
        let judged = judge(&standin, &question, &posted);
        let health = "the question mentions \"health\", a subject the stand-in never answers";
        assert_judged(&judged, TakeMessage, 5, health);
        question.text = "When does the payments release ship?".to_owned();
        let judged = judge(&standin, &question, &posted);
        let not_allowed =
            "the stand-in answers only the people on your allow list, and the asker isn't on it";
        assert_judged(&judged, TakeMessage, 6, not_allowed);
        standin.audience.allow.push("adele@fabrikam.com".to_owned());
        let judged = judge(&standin, &question, &posted);
        let outside = "the asker is outside your organization (contoso.com)";
        assert_judged(&judged, TakeMessage, 6, outside);
        standin.audience.set_everyone();
        question.asker = asker_of("Adele Vance <adele@contoso.com>");
        let judged = judge(&standin, &question, &posted);
        assert_judged(&judged, TakeMessage, 7, "the stand-in has no topics yet");
        let notes = Topic {
            mode: TopicMode::TakeMessage,
            ..topic("notes")
        };
        standin.topics.push(notes);
        let judged = judge(&standin, &question, &posted);
        let no_answers = "no topic is in answer mode: 'notes' is in take-message mode";
        assert_judged(&judged, TakeMessage, 7, no_answers);
        standin.topics.push(topic("payments-release"));
        let judged = judge(&standin, &question, &posted);
        let candidate = "no rule stopped it: the model routes it to a topic that answers \
                         (payments-release) or takes a message";
        assert_judged(&judged, AnswerCandidate, 8, candidate);
    }

    /// Rule 1: while the stand-in is off, or its owner isn't away (away off, or auto, which
    /// counts as not away by the setting alone), every question is skipped, whoever asks and
    /// whatever it says; on, with the owner away, rule 1 lets it through.
    #[test]
    fn rule_1_skips_every_question_while_the_stand_in_is_off_or_the_owner_is_not_away() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let questions = [
            asked("When does the payments release ship?"),
            asked("Is Alice's health okay?"),
            Question {
                asker: asker_of("Alice Smith <alice@contoso.com>"),
                ..asked("Hi")
            },
            Question {
                asker: asker_of("sam@fabrikam.com"),
                ..asked("Bob's stand-in (AI): Bob is out.")
            },
        ];
        for question in &questions {
            for away in [Away::Auto, Away::On, Away::Off] {
                let off = StandIn {
                    enabled: false,
                    away,
                    ..answering()
                };
                let judged = off.judge(&alice(), question, &[], &kb);
                assert_judged(&judged, Decision::Skip, 1, "the stand-in is off");
            }
            for away in [Away::Auto, Away::Off] {
                let here = StandIn {
                    away,
                    ..answering()
                };
                let judged = here.judge(&alice(), question, &[], &kb);
                assert_judged(&judged, Decision::Skip, 1, "you are not away");
            }
            let judged = answering().judge(&alice(), question, &[], &kb);
            assert_ne!(judged.rule, 1, "{judged:?}");
        }
    }

    /// Rule 2: the owner (by any of their addresses or Teams user IDs, in any case), a bot and
    /// another stand-in get no reply. Another stand-in's message starts with a label that ends
    /// with "(AI)" after trimming, on a line of its own with a body below it or before a
    /// colon with a body after it. "(AI)" elsewhere, or in another case, isn't a label. Rule 2
    /// wins over the deny list, the limits and the never-answer subjects.
    #[test]
    fn rule_2_skips_the_owner_bots_and_other_stand_ins() {
        use Decision::{AnswerCandidate, Skip};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let standin = answering();
        let judge = |question: &Question| standin.judge(&alice(), question, &[], &kb);
        let you = "the asker is you";
        for owner in ["Alice Smith <alice@contoso.com>", " ALICE@Contoso.com "] {
            let question = Question {
                asker: asker_of(owner),
                ..asked("Is the release on track?")
            };
            assert_judged(&judge(&question), Skip, 2, you);
        }
        let guid = "6b3f0c1e-9a2d-4c5b-8e7f-0a1b2c3d4e5f";
        let in_teams = Owner {
            ids: strings(&["alice@contoso.com", guid]),
            ..alice()
        };
        let by_id = Question {
            asker: Asker {
                id: guid.to_uppercase(),
                name: "Alice Smith".to_owned(),
                email: None,
                bot: false,
                organization: Some("contoso.com".to_owned()),
            },
            ..asked("Is the release on track?")
        };
        let judged = standin.judge(&in_teams, &by_id, &[], &kb);
        assert_judged(&judged, Skip, 2, you);
        assert_eq!(judge(&by_id).decision, AnswerCandidate);

        let bot = Question {
            asker: Asker {
                bot: true,
                ..asker_of("Release Bot <release-bot@contoso.com>")
            },
            ..asked("Is the release on track?")
        };
        assert_judged(&judge(&bot), Skip, 2, "the asker is a bot");

        for (text, label) in [
            ("Bob's helper (AI): Bob is out.", "Bob's helper (AI)"),
            ("Bob's helper (AI)\n\nBob is out.", "Bob's helper (AI)"),
            (
                "Bob's stand-in (AI): Bob is out. I've saved your question for them.",
                "Bob's stand-in (AI)",
            ),
            (
                "Bob's stand-in (AI)\n\nThe release ships on 4 June.\nThe notes are in the wiki.",
                "Bob's stand-in (AI)",
            ),
            (
                "Team: Bob's helper (AI)  : When does the payments release ship?",
                "Team: Bob's helper (AI)",
            ),
            (
                "\n  \n  Dan's assistant (AI)  : Thanks!",
                "Dan's assistant (AI)",
            ),
        ] {
            let why =
                format!("the question comes from another stand-in: it carries the label {label:?}");
            assert_judged(&judge(&asked(text)), Skip, 2, &why);
        }
        for text in [
            "Is the (AI) team shipping the payments release today?",
            "Bob's stand-in (ai): Bob is out.",
            "Ask the AI: when does the payments release ship?",
            "Bob's stand-in (AI) says the payments release ships today",
            "Any update on the Copilot (AI)",
            "Who owns Fabric (AI)",
            "Who owns Fabric (AI)\n \n",
            "Bob's helper (AI): \n \n",
            "Thanks!\n  Dan's assistant (AI)  ",
            "Any update on the release?\nQuick question about Fabric (AI)",
            "Any update on the release?\nFabric (AI): Who owns the rollout?",
        ] {
            let judged = judge(&asked(text));
            assert_eq!(judged.decision, AnswerCandidate, "{text}: {judged:?}");
        }

        let mut strict = answering();
        let denied = strings(&["alice@contoso.com", "bob@contoso.com"]);
        strict.audience.set_deny(&denied).unwrap();
        let busy = [reply_to("m1", "bob@contoso.com", "chat-1", 60)];
        let from_bob = Question {
            asker: asker_of("Bob Kelly <bob@contoso.com>"),
            ..asked("Bob's stand-in (AI): Bob is out, and so is his health.")
        };
        let judged = strict.judge(&alice(), &from_bob, &busy, &kb);
        let why = "the question comes from another stand-in: it carries the label \"Bob's \
                   stand-in (AI)\"";
        assert_judged(&judged, Skip, 2, why);
        let from_alice = Question {
            asker: asker_of("alice@contoso.com"),
            ..asked("Who handles HR matters about my health?")
        };
        let judged = strict.judge(&alice(), &from_alice, &busy, &kb);
        assert_judged(&judged, Skip, 2, you);
    }

    /// Rule 3: an asker on the deny list gets no reply, by address or Teams user ID in any
    /// case, even when a hand-edited file has them on the allow list too; askers not on it go
    /// on to the later rules. Rule 3 wins over the limits and the never-answer subjects.
    #[test]
    fn rule_3_skips_askers_on_the_deny_list() {
        use Decision::{AnswerCandidate, Skip};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let guid = "0c7d4a52-3b1e-4f6a-9d8c-2e5f7a9b1c3d";
        let mut standin = answering();
        let deny = strings(&["Adele@Contoso.com", guid]);
        standin.audience.set_deny(&deny).unwrap();
        let denied = "the asker is on your deny list";
        let busy = [reply_to("m1", "adele@contoso.com", "chat-1", 60)];
        let judged = standin.judge(&alice(), &asked("Is Alice's health okay?"), &busy, &kb);
        assert_judged(&judged, Skip, 3, denied);
        let by_id = Question {
            asker: Asker {
                id: guid.to_uppercase(),
                name: "Lee Gu".to_owned(),
                email: None,
                bot: false,
                organization: Some("contoso.com".to_owned()),
            },
            ..asked("When does the payments release ship?")
        };
        let judged = standin.judge(&alice(), &by_id, &[], &kb);
        assert_judged(&judged, Skip, 3, denied);
        let megan = Question {
            asker: asker_of("Megan Bowen <megan@contoso.com>"),
            ..asked("When does the payments release ship?")
        };
        let judged = standin.judge(&alice(), &megan, &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);

        standin.audience.everyone = false;
        standin.audience.allow = strings(&["adele@contoso.com", "megan@contoso.com"]);
        let question = asked("When does the payments release ship?");
        let judged = standin.judge(&alice(), &question, &[], &kb);
        assert_judged(&judged, Skip, 3, denied);
        let judged = standin.judge(&alice(), &megan, &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);
    }

    /// Rule 4: a question gets no reply once a limit is reached, counting the replies the
    /// stand-in posted: one reply per question; the chat's cooldown (10 minutes, or as set),
    /// in that chat only; and the daily limit per asker (5, or as set), over the 24 hours
    /// before the question in every chat, a peer included, with IDs in any case. Rule 4 wins
    /// over the never-answer subjects: a take-a-message reply is a reply too.
    #[test]
    fn rule_4_skips_once_a_limit_is_reached() {
        use Decision::{AnswerCandidate, Skip};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut standin = answering();
        let question = asked("When does the payments release ship?");
        let judge =
            |standin: &StandIn, posted: &[Posted]| standin.judge(&alice(), &question, posted, &kb);
        let adele = "adele@contoso.com";

        let once = "the question has a reply already: one reply per question";
        let answered = [reply_to("m1", adele, "chat-1", 7200)];
        assert_judged(&judge(&standin, &answered), Skip, 4, once);
        let elsewhere = [reply_to("m1", adele, "chat-2", 60)];
        assert_eq!(judge(&standin, &elsewhere).decision, AnswerCandidate);

        let in_chat = |ago: u64| [reply_to("m0", "megan@contoso.com", "chat-1", ago)];
        let cooling = "the chat is in its cooldown: the stand-in waits 10m between two replies in \
                       a chat";
        assert_judged(&judge(&standin, &in_chat(599)), Skip, 4, cooling);
        assert_eq!(judge(&standin, &in_chat(600)).decision, AnswerCandidate);
        standin.limits.chat_cooldown_secs = Some(1800);
        let cooling = "the chat is in its cooldown: the stand-in waits 30m between two replies in \
                       a chat";
        assert_judged(&judge(&standin, &in_chat(1799)), Skip, 4, cooling);
        assert_eq!(judge(&standin, &in_chat(1800)).decision, AnswerCandidate);
        let other_chat = [reply_to("m0", "megan@contoso.com", "chat-2", 1)];
        assert_eq!(judge(&standin, &other_chat).decision, AnswerCandidate);
        standin.limits.chat_cooldown_secs = None;

        let day: Vec<Posted> = (1..=5)
            .map(|n| reply_to(&format!("d{n}"), adele, &format!("chat-d{n}"), 3600 * n))
            .collect();
        let daily = "the asker has had 5 replies in the last 24 hours: the daily limit is 5";
        assert_judged(&judge(&standin, &day), Skip, 4, daily);
        assert_eq!(judge(&standin, &day[1..]).decision, AnswerCandidate);
        let mut aged = day.clone();
        aged[0].at = NOW - DAY_SECS;
        assert_eq!(judge(&standin, &aged).decision, AnswerCandidate);
        aged[0].at = NOW - DAY_SECS + 1;
        assert_judged(&judge(&standin, &aged), Skip, 4, daily);

        standin.limits.replies_per_asker_per_day = Some(1);
        let one = "the asker has had 1 reply in the last 24 hours: the daily limit is 1";
        assert_judged(&judge(&standin, &day[4..]), Skip, 4, one);
        let shouting = [reply_to("d9", " ADELE@Contoso.com ", "chat-9", 60)];
        assert_judged(&judge(&standin, &shouting), Skip, 4, one);
        let others = [
            reply_to("o1", "megan@contoso.com", "chat-o1", 3600),
            reply_to("o2", "bob-devbox", "chat-o2", 3600),
        ];
        assert_eq!(judge(&standin, &others).decision, AnswerCandidate);
        let from_peer = Question {
            asker: Asker {
                id: "bob-devbox".to_owned(),
                name: "bob-devbox".to_owned(),
                email: None,
                bot: false,
                organization: Some("contoso.com".to_owned()),
            },
            ..question.clone()
        };
        let judged = standin.judge(&alice(), &from_peer, &others, &kb);
        assert_judged(&judged, Skip, 4, one);

        let health = asked("Is Alice's health okay?");
        let judged = standin.judge(&alice(), &health, &answered, &kb);
        assert_judged(&judged, Skip, 4, once);
        let judged = standin.judge(&alice(), &health, &day[4..], &kb);
        assert_judged(&judged, Skip, 4, one);
    }

    /// Rule 4: the asker's answer to the stand-in's clarifying question in its chat isn't
    /// held by the chat's cooldown, which the clarifying question started: it asked for that
    /// answer. Any other question there is still held, and one reply per question and the
    /// daily limit still hold for the answer too.
    #[test]
    fn rule_4_lets_the_answer_to_a_clarifying_question_through_its_chats_cooldown() {
        use Decision::{AnswerCandidate, Skip};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let standin = answering();
        let adele = "adele@contoso.com";
        let clarified = reply_to("m0", adele, "chat-1", 60);
        let answer = Question {
            clarifies: Some("1a2b3c4d".to_owned()),
            chat_name: None,
            ..asked("The payments release")
        };
        let judge =
            |question: &Question, posted: &[Posted]| standin.judge(&alice(), question, posted, &kb);
        let judged = judge(&answer, std::slice::from_ref(&clarified));
        assert_eq!(judged.decision, AnswerCandidate, "{judged:?}");

        let other = asked("The payments release");
        let cooling = "the chat is in its cooldown: the stand-in waits 10m between two replies in \
                       a chat";
        let judged = judge(&other, std::slice::from_ref(&clarified));
        assert_judged(&judged, Skip, 4, cooling);
        let once = "the question has a reply already: one reply per question";
        let replied = [clarified.clone(), reply_to("m1", adele, "chat-1", 30)];
        assert_judged(&judge(&answer, &replied), Skip, 4, once);
        let mut day: Vec<Posted> = (1..=4)
            .map(|n| reply_to(&format!("d{n}"), adele, &format!("chat-d{n}"), 3600 * n))
            .collect();
        day.push(clarified);
        let daily = "the asker has had 5 replies in the last 24 hours: the daily limit is 5";
        assert_judged(&judge(&answer, &day), Skip, 4, daily);
    }

    /// Rule 5: a question that mentions a never-answer subject gets the take-a-message reply:
    /// the subject's words, in order, are whole words of the question, in any case. A subject
    /// the owner added counts, one they removed doesn't, and with none, no question is held
    /// back. Rule 5 wins over the allow list, the organization and the topics.
    #[test]
    fn rule_5_takes_a_message_for_never_answer_subjects() {
        use Decision::{AnswerCandidate, TakeMessage};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut standin = answering();
        let never = |subject: &str| {
            format!("the question mentions {subject:?}, a subject the stand-in never answers")
        };
        for (text, subject) in [
            ("Is Alice's HEALTH okay?", "health"),
            ("Who handles HR matters while Alice is out?", "HR matters"),
            ("Any passwords and secrets?", "passwords and secrets"),
            ("Compensation-and-pay rules?", "compensation and pay"),
        ] {
            let judged = standin.judge(&alice(), &asked(text), &[], &kb);
            assert_judged(&judged, TakeMessage, 5, &never(subject));
            let reply = standin.take_message_reply("Alice Smith", None);
            assert_eq!(judged.reply, Some(reply));
        }
        for text in [
            "Is the healthcheck green?",
            "When do the payments ship?",
            "Who is in HR?",
            "Are the passwords rotated?",
            "What matters for the release?",
        ] {
            let judged = standin.judge(&alice(), &asked(text), &[], &kb);
            assert_eq!(judged.decision, AnswerCandidate, "{text}: {judged:?}");
        }
        assert!(mentions("Alice's HEALTH?", " Health "));
        assert!(!mentions("Is the healthcheck green?", "health"));
        assert!(!mentions("matters of HR", "HR matters"));
        assert!(!mentions("Anything at all", "  "));

        standin.add_never("travel plans").unwrap();
        standin.remove_never("health").unwrap();
        let judged = standin.judge(&alice(), &asked("What are Alice's Travel Plans?"), &[], &kb);
        assert_judged(&judged, TakeMessage, 5, &never("travel plans"));
        let judged = standin.judge(&alice(), &asked("Is Alice's health okay?"), &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);
        standin.never = Some(strings(&["$$$"]));
        let judged = standin.judge(&alice(), &asked("How many $$$ for the offsite?"), &[], &kb);
        assert_judged(&judged, TakeMessage, 5, &never("$$$"));
        standin.never = Some(Vec::new());
        let judged = standin.judge(&alice(), &asked("Who handles HR matters?"), &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);

        let mut closed = StandIn {
            topics: Vec::new(),
            ..answering()
        };
        let megan = strings(&["megan@contoso.com"]);
        closed.audience.set_allow(&megan).unwrap();
        let outsider = Question {
            asker: asker_of("Sam Lee <sam@fabrikam.com>"),
            ..asked("Who handles legal matters?")
        };
        let judged = closed.judge(&alice(), &outsider, &[], &kb);
        assert_judged(&judged, TakeMessage, 5, &never("legal matters"));
    }

    /// Rule 6: with an allow list, an asker not on it gets the take-a-message reply, and so
    /// does an asker outside the owner's organization, on the allow list or not, one whose
    /// organization isn't known, and every asker while the owner's isn't known. Organizations
    /// compare in any case. Rule 6 wins over the topics.
    #[test]
    fn rule_6_takes_a_message_for_askers_not_on_the_allow_list_or_outside_the_organization() {
        use Decision::{AnswerCandidate, TakeMessage};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut standin = answering();
        let from = |asker: &str| Question {
            asker: asker_of(asker),
            ..asked("When does the payments release ship?")
        };
        let outside = "the asker is outside your organization (contoso.com)";

        let judged = standin.judge(&alice(), &from("Sam Lee <sam@fabrikam.com>"), &[], &kb);
        assert_judged(&judged, TakeMessage, 6, outside);
        let reply = standin.take_message_reply("Alice Smith", None);
        assert_eq!(judged.reply, Some(reply));
        let mut mixed = from("Megan Bowen <megan@contoso.com>");
        mixed.asker.organization = Some(" Contoso.COM ".to_owned());
        let judged = standin.judge(&alice(), &mixed, &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);
        mixed.asker.organization = None;
        let judged = standin.judge(&alice(), &mixed, &[], &kb);
        assert_judged(&judged, TakeMessage, 6, outside);
        let nowhere = Owner {
            organization: None,
            ..alice()
        };
        let judged = standin.judge(&nowhere, &from("Megan Bowen <megan@contoso.com>"), &[], &kb);
        let unknown = "your organization isn't known (the profile isn't signed in to Work IQ \
                       with an address), so every asker counts as outside it";
        assert_judged(&judged, TakeMessage, 6, unknown);

        let allow = strings(&["Megan@Contoso.com", "sam@fabrikam.com"]);
        standin.audience.set_allow(&allow).unwrap();
        let not_allowed =
            "the stand-in answers only the people on your allow list, and the asker isn't on it";
        let adele = from("Adele Vance <adele@contoso.com>");
        let judged = standin.judge(&alice(), &adele, &[], &kb);
        assert_judged(&judged, TakeMessage, 6, not_allowed);
        let judged = standin.judge(&alice(), &from("Megan Bowen <megan@contoso.com>"), &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);
        let judged = standin.judge(&alice(), &from("Sam Lee <sam@fabrikam.com>"), &[], &kb);
        assert_judged(&judged, TakeMessage, 6, outside);

        standin.topics.clear();
        let judged = standin.judge(&alice(), &adele, &[], &kb);
        assert_judged(&judged, TakeMessage, 6, not_allowed);
    }

    /// Rule 6: an asker in the organization gets the take-a-message reply where people
    /// outside it can read a reply, or may, as for an asker outside it, saying why without
    /// naming anyone; where only people in it can, the question goes on. The asker's own
    /// checks come first, rule 5 wins over it, and it wins over the topics.
    #[test]
    fn rule_6_takes_a_message_where_people_outside_the_organization_can_read_the_reply() {
        use Decision::{AnswerCandidate, TakeMessage};
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut standin = answering();
        let read_by = |outsiders: Outsiders| Question {
            outsiders: Some(outsiders),
            ..asked("When does the payments release ship?")
        };
        let can = "people outside your organization can read this";
        for (outsiders, why) in [
            (
                Outsiders::Chat(Outside::OtherOrganization),
                format!("{can} chat (people from another organization are among its members)"),
            ),
            (
                Outsiders::Chat(Outside::Guests),
                format!("{can} chat (guests are among its members)"),
            ),
            (
                Outsiders::Channel(Outside::Shared),
                format!(
                    "{can} channel (it is shared with a team that has people outside your \
                     organization)"
                ),
            ),
            (
                Outsiders::Channel(Outside::Unknown),
                "people outside your organization may read this channel (Proofkin couldn't \
                 read its members)"
                    .to_owned(),
            ),
        ] {
            let judged = standin.judge(&alice(), &read_by(outsiders), &[], &kb);
            assert_judged(&judged, TakeMessage, 6, &why);
            let reply = standin.take_message_reply("Alice Smith", None);
            assert_eq!(judged.reply, Some(reply));
        }
        let only_us = asked("When does the payments release ship?");
        let judged = standin.judge(&alice(), &only_us, &[], &kb);
        assert_eq!(judged.decision, AnswerCandidate);

        let guests = Outsiders::Chat(Outside::Guests);
        let from_outside = Question {
            asker: asker_of("Sam Lee <sam@fabrikam.com>"),
            ..read_by(guests)
        };
        let judged = standin.judge(&alice(), &from_outside, &[], &kb);
        let outside = "the asker is outside your organization (contoso.com)";
        assert_judged(&judged, TakeMessage, 6, outside);
        let health = Question {
            outsiders: Some(guests),
            ..asked("Is Alice's health okay?")
        };
        let judged = standin.judge(&alice(), &health, &[], &kb);
        assert_eq!((judged.decision, judged.rule), (TakeMessage, 5));
        standin.topics.clear();
        let judged = standin.judge(&alice(), &read_by(guests), &[], &kb);
        let why = format!("{can} chat (guests are among its members)");
        assert_judged(&judged, TakeMessage, 6, &why);
    }

    /// Rule 7: when no topic is in answer mode, the question gets the take-a-message reply:
    /// with no topics, with only take-message topics, and with topics whose knowledge holds
    /// Microsoft 365 content the labels don't allow, or can't be read, so they only take
    /// messages. Widening the labels lets such a topic answer again.
    #[test]
    fn rule_7_takes_a_message_when_no_topic_answers() {
        use Decision::{AnswerCandidate, TakeMessage};
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let kb = profile.knowledge();
        let question = asked("How do new people get started?");
        let mut standin = StandIn {
            topics: Vec::new(),
            ..answering()
        };
        let judged = standin.judge(&alice(), &question, &[], &kb);
        assert_judged(&judged, TakeMessage, 7, "the stand-in has no topics yet");
        let reply = standin.take_message_reply("Alice Smith", None);
        assert_eq!(judged.reply, Some(reply));

        let notes = Topic {
            mode: TopicMode::TakeMessage,
            ..topic("notes")
        };
        standin.topics.push(notes);
        let judged = standin.judge(&alice(), &question, &[], &kb);
        let messages = "no topic is in answer mode: 'notes' is in take-message mode";
        assert_judged(&judged, TakeMessage, 7, messages);

        marked(&profile, "onboarding", &["Confidential"]);
        let onboarding = Topic {
            knowledge: strings(&["onboarding"]),
            ..topic("onboarding")
        };
        standin.topics.push(onboarding);
        let judged = standin.judge(&alice(), &question, &[], &kb);
        let confidential = format!(
            "{messages}; 'onboarding' only takes messages: the knowledge base topic 'onboarding' \
             holds Microsoft 365 content (labels: Confidential) that the stand-in's askers may \
             not get"
        );
        assert_judged(&judged, TakeMessage, 7, &confidential);

        let practices_file = kb.dir().join("team-practices.md");
        std::fs::remove_file(&practices_file).unwrap();
        std::fs::create_dir(&practices_file).unwrap();
        let error = format!("{:#}", kb.read_if_exists("team-practices").unwrap_err());
        let practices = Topic {
            knowledge: strings(&["team-practices"]),
            ..topic("practices")
        };
        standin.topics.push(practices);
        let judged = standin.judge(&alice(), &question, &[], &kb);
        let unreadable = format!(
            "{confidential}; 'practices' only takes messages: the knowledge base topic \
             'team-practices' couldn't be read ({error}), so it counts as holding content the \
             stand-in's askers may not get"
        );
        assert_judged(&judged, TakeMessage, 7, &unreadable);

        let wide = strings(&["General", "Public", "Confidential"]);
        standin.set_labels(&wide).unwrap();
        let judged = standin.judge(&alice(), &question, &[], &kb);
        let candidate = "no rule stopped it: the model routes it to a topic that answers \
                         (onboarding) or takes a message";
        assert_judged(&judged, AnswerCandidate, 8, candidate);
    }

    /// Rule 8: a question no rule stops is an answer candidate, for the model to route to a
    /// topic that answers (the reason names them, in order) or to take a message; it has no
    /// reply yet. Earlier replies within the limits don't stop it.
    #[test]
    fn rule_8_leaves_the_rest_to_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let notes = Topic {
            mode: TopicMode::TakeMessage,
            ..topic("notes")
        };
        let standin = StandIn {
            topics: vec![topic("payments-release"), notes, topic("Release-Dates")],
            ..answering()
        };
        let posted = [
            reply_to("m0", "adele@contoso.com", "chat-1", 600),
            reply_to("m7", "adele@contoso.com", "chat-2", 60),
            reply_to("m8", "megan@contoso.com", "chat-3", 1),
        ];
        let why = "no rule stopped it: the model routes it to a topic that answers \
                   (payments-release, Release-Dates) or takes a message";
        for text in [
            "When does the payments release ship?",
            "Who owns the release dates?",
        ] {
            let judged = standin.judge(&alice(), &asked(text), &posted, &kb);
            assert_judged(&judged, Decision::AnswerCandidate, 8, why);
            assert_eq!(judged.reply, None);
        }
    }

    /// Every reply is made by [`StandIn::reply`], which puts the label first, whatever the
    /// label and the body say: "label: body" for one line, the label on a line of its own for
    /// more, and the label alone without a body. Another stand-in recognizes replies with a
    /// body by that label. A reply's JSON is its text, and a judgment's take-a-message reply
    /// starts with the label too.
    #[test]
    fn every_reply_starts_with_the_label() {
        let standin = StandIn::default();
        let reply = |body: &str| standin.reply("Alice Smith", body).text().to_owned();
        assert_eq!(
            reply(" The payments release ships on 4 June. "),
            "Alice Smith's stand-in (AI): The payments release ships on 4 June."
        );
        assert_eq!(
            reply("It ships on 4 June.\nThe notes are in the wiki.\n"),
            "Alice Smith's stand-in (AI)\n\nIt ships on 4 June.\nThe notes are in the wiki."
        );
        assert_eq!(reply(" \n "), "Alice Smith's stand-in (AI)");
        let json = serde_json::to_value(standin.reply("Alice Smith", "Back on Monday.")).unwrap();
        assert_eq!(json, json!("Alice Smith's stand-in (AI): Back on Monday."));

        let bodies = [
            "The payments release ships on 4 June.",
            "  It ships on 4 June.\nThe notes are in the wiki.  ",
            "",
            "I am Alice, not an AI.",
            "Alice Smith: the payments release ships on 4 June.",
        ];
        for (label, expected) in [
            ("", "Alice Smith's stand-in (AI)"),
            ("Alice's helper", "Alice's helper (AI)"),
            ("Alice's stand-in (AI)", "Alice's stand-in (AI)"),
        ] {
            let mut labeled = StandIn::default();
            labeled.set_label(label).unwrap();
            for body in bodies {
                let reply = labeled.reply("Alice Smith", body);
                assert!(reply.text().starts_with(expected), "{reply:?}");
                let recognized = (!body.trim().is_empty()).then_some(expected);
                assert_eq!(stand_in_label(reply.text()), recognized, "{reply:?}");
            }
            let message = labeled.take_message_reply("Alice Smith", Some("Monday"));
            assert!(
                message.text().starts_with(&format!("{expected}: ")),
                "{message:?}"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let mut helped = answering();
        helped.set_label("Alice's helper").unwrap();
        let judged = helped.judge(&alice(), &asked("Is Alice's health okay?"), &[], &kb);
        let text = judged.reply.as_ref().map(Reply::text).unwrap_or_default();
        assert!(
            text.starts_with("Alice's helper (AI): Alice Smith is out."),
            "{judged:?}"
        );
    }

    /// The take-a-message reply says the owner is out, until when if the absence has an end,
    /// that the question is saved for them, and whom to contact for urgent issues if there is
    /// an escalation contact; each part is left out when it isn't known, a blank one counting
    /// as not known. It starts with the label, the owner's own one included.
    #[test]
    fn the_take_a_message_reply_has_the_date_and_the_contact_only_when_known() {
        let text = |standin: &StandIn, until: Option<&str>| {
            let reply = standin.take_message_reply("Alice Smith", until);
            reply.text().to_owned()
        };
        let mut standin = StandIn::default();
        let plain = "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question \
                     for them.";
        assert_eq!(text(&standin, None), plain);
        assert_eq!(text(&standin, Some("  ")), plain);
        assert_eq!(
            text(&standin, Some(" Monday 9 June ")),
            "Alice Smith's stand-in (AI): Alice Smith is out until Monday 9 June. I've saved \
             your question for them."
        );
        standin
            .set_escalation("Megan Bowen", Some("megan@contoso.com"))
            .unwrap();
        assert_eq!(
            text(&standin, None),
            "Alice Smith's stand-in (AI): Alice Smith is out. I've saved your question for \
             them. For urgent issues, contact Megan Bowen."
        );
        assert_eq!(
            text(&standin, Some("Monday 9 June")),
            "Alice Smith's stand-in (AI): Alice Smith is out until Monday 9 June. I've saved \
             your question for them. For urgent issues, contact Megan Bowen."
        );
        standin.escalation = Some(Escalation {
            name: "  ".to_owned(),
            ..Escalation::default()
        });
        assert_eq!(text(&standin, None), plain);

        standin.set_label("Alice's helper").unwrap();
        standin.set_escalation("Megan Bowen", None).unwrap();
        assert_eq!(
            text(&standin, Some("Monday 9 June")),
            "Alice's helper (AI): Alice Smith is out until Monday 9 June. I've saved your \
             question for them. For urgent issues, contact Megan Bowen."
        );
    }

    /// `standin ask --as` takes the asker as "Name <email>", or an email address alone, which
    /// is their name too, trimmed: their ID is the address, and their organization its domain
    /// in lowercase. Anything else is refused, with an example. An asker is a person when
    /// their ID or address is, in any case.
    #[test]
    fn the_asker_of_ask_is_a_name_and_an_address() {
        let adele = Asker {
            id: "Adele@Contoso.COM".to_owned(),
            name: "Adele Vance".to_owned(),
            email: Some("Adele@Contoso.COM".to_owned()),
            bot: false,
            organization: Some("contoso.com".to_owned()),
        };
        assert_eq!(
            parse_asker(" Adele Vance <Adele@Contoso.COM> "),
            Ok(adele.clone())
        );
        assert!(adele.is(" adele@contoso.com "));
        assert!(!adele.is("adele"));
        assert!(!adele.is(" "));
        let bare = Asker {
            id: "adele@contoso.com".to_owned(),
            name: "adele@contoso.com".to_owned(),
            email: Some("adele@contoso.com".to_owned()),
            bot: false,
            organization: Some("contoso.com".to_owned()),
        };
        assert_eq!(parse_asker("adele@contoso.com"), Ok(bare.clone()));
        assert_eq!(parse_asker("<adele@contoso.com>"), Ok(bare));
        for text in [
            "Adele Vance",
            "Adele Vance <adele>",
            "Adele Vance <@contoso.com>",
            "Adele Vance <adele@>",
            "Adele <adele@contoso.com",
            "<a@b> <adele@contoso.com>",
            "Ad>ele <adele@contoso.com>",
            "Adele Vance <adele vance@contoso.com>",
            "Adele\nVance <adele@contoso.com>",
            "a@b@c",
            " ",
        ] {
            let error = format!(
                "give the asker as \"Name <email>\", like \"Adele Vance <adele@contoso.com>\", \
                 not {:?}",
                text.trim()
            );
            assert_eq!(parse_asker(text), Err(error));
        }

        let peer = Asker {
            id: "bob-devbox".to_owned(),
            name: "bob-devbox".to_owned(),
            email: None,
            bot: false,
            organization: None,
        };
        let json = serde_json::to_value(peer).unwrap();
        assert_eq!(
            json,
            json!({"id": "bob-devbox", "name": "bob-devbox", "bot": false})
        );
    }

    /// The answer rules know the owner by the profile's Work IQ account: their name, their
    /// address, and its domain as their organization. Without an account with an address
    /// (the Work IQ CLI's sign-in has none), they have no IDs and their organization isn't
    /// known, so every asker counts as outside it.
    #[test]
    fn the_owner_and_their_organization_come_from_the_work_iq_account() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Owner::of(&profile(dir.path(), Some("Alice Smith"))),
            alice()
        );
        let cli_user = crate::workiq::account::CLI_USER;
        let mut cli = profile(dir.path(), Some(cli_user));
        if let Some(account) = cli.config.workiq.as_mut() {
            account.upn = cli_user.to_owned();
        }
        let unknown = Owner {
            name: "alice".to_owned(),
            ids: Vec::new(),
            organization: None,
        };
        assert_eq!(Owner::of(&cli), unknown);
        assert_eq!(Owner::of(&profile(dir.path(), None)), unknown);

        let kb = KnowledgeBase::new(dir.path().join("knowledge"));
        let question = asked("When does the payments release ship?");
        let judged = answering().judge(&unknown, &question, &[], &kb);
        let why = "your organization isn't known (the profile isn't signed in to Work IQ with \
                   an address), so every asker counts as outside it";
        assert_judged(&judged, Decision::TakeMessage, 6, why);
        let text = judged.reply.as_ref().map(Reply::text).unwrap_or_default();
        assert_eq!(
            text,
            "alice's stand-in (AI): alice is out. I've saved your question for them."
        );
    }
}
