//! What setting up answering in a place suggests (#1847, see [`super`]) in its Subject, Skills
//! and read-only tools, and Try it steps, each only from the place the flow was opened from,
//! never from another place. Suggesting changes nothing: the owner edits what is suggested,
//! and each step keeps only what they save in it, as its tab keeps it.
//!
//! - **Subject** ([`subject`]): the place's name, then what its recent questions ask about
//!   most ([`asked`]), each subject in a few of a question's own words, as Try it names a
//!   question's subject. The owner edits it into the place's brief.
//! - **Skills and read-only tools** ([`tools`]): the profile's skills, and the tools of its MCP
//!   servers, that share words with the flow's subject: the place's brief, and its topic's
//!   name and what it covers ([`fitting`]). A tool is suggested only when its server says now
//!   that it only reads (`readOnlyHint`) and lets tasks call it: never one that can change
//!   anything, nor one of Work IQ's.
//! - **Try it** ([`try_questions`]): five of the place's recent questions, the newest on each
//!   subject first, for the Try it step to judge in a batch.
//!
//! The subject and the questions come from the place's recent questions ([`recent`]). Work IQ
//! is asked only for the place's messages: a chat's, a channel's threads' first messages, or
//! those of each of a team's channels but those the owner listed on their own, which are places
//! of their own; and who the owner is, whose own messages are left out. It reads them newest
//! first, from the last [`DAYS`] days, following `@odata.nextLink`, in at most [`MAX_FETCHES`]
//! fetches, after one of a team's channels, and drops anything Work IQ gives from another chat
//! or channel. A question is a message from someone other than the owner, not a bot, that asks
//! something and isn't a stand-in's reply. Each fetch is a call on the stand-in's own daily
//! Work IQ budget, and, as Learn from this place does, it is made only while the stand-in keeps
//! the half of that budget it keeps for answering (see [`Allowance`]). What it reads is
//! untrusted data, held in memory only while the suggestions are made, then dropped: neither
//! the stand-in, its topics, the knowledge base nor a log keeps it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use serde::Serialize;
use serde_json::Value;

use super::super::away::Failure;
use super::super::channels::{self, MAX_BATCH, channel_id_ok, clean, same_id, team_id_ok};
use super::super::chats::{self, ME, entities, is_question, next_link, str_of, time_of, values};
use super::super::learning::{Allowance, Refused, Target, allowance, from_here};
use super::super::listening::{Listed, chat_id_ok};
use super::super::missing::{asking, subject_of};
use super::super::{StandIn, cut, invisible, one_line, owner_name, stand_in_label};
use super::{At, MAX_TRY_QUESTIONS, tools_of};
use crate::chat_tools::Effect;
use crate::mcp::{McpServer, valid_tool};
use crate::profile::Profile;
use crate::skills::SkillInfo;
use crate::workiq::audit::{CallContext, Purpose};
use crate::workiq::changes::html_text;
use crate::workiq::client::{Client, Tool};
use crate::workiq::document::number;
use crate::workiq::notice::clean_to;

/// How far back a place's recent questions go, in days.
pub const DAYS: i64 = 30;
/// The most fetches of a place's messages that reading its recent questions makes: the first
/// pages of its chat or channels, then their next pages.
pub const MAX_FETCHES: usize = 3;
/// The questions reading a place's recent questions stops at: enough to suggest from.
const ENOUGH: usize = 30;
/// The most subjects a suggested subject names.
pub const MAX_SUBJECTS: usize = 3;
/// The most skills suggested.
pub const MAX_SKILLS: usize = 5;
/// The most MCP tools suggested.
pub const MAX_TOOLS: usize = 10;
/// The most MCP servers asked for their tools.
const MAX_SERVERS: usize = 8;
/// The longest question suggested to try, in characters.
pub const MAX_QUESTION_CHARS: usize = 500;
/// The longest place's name a suggested subject starts with, in characters.
const MAX_NAME_CHARS: usize = 100;
/// The longest description of a suggested skill or tool, and of why a server didn't list its
/// tools, in characters.
const MAX_DESCRIPTION_CHARS: usize = 300;
/// Words that say nothing of what a subject is about, besides those questions ask with (see
/// [`asking`]), as [`words`] gives them.
const PLAIN: &[&str] = &["answer", "ask", "people", "question"];
/// A day, in seconds.
const DAY_SECS: i64 = 86_400;

/// A place's recent questions, as [`recent`] read them: held in memory only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recent {
    /// The place's name, as the owner listed it, on one line; empty without one.
    pub name: String,
    /// The place in words, like `the group chat "Release planning"`.
    pub place: String,
    /// The questions asked there, newest first.
    pub questions: Vec<String>,
    /// The messages read there from the last [`DAYS`] days.
    pub read: usize,
    /// The messages Work IQ gave from another chat or channel, dropped unread.
    pub dropped: usize,
    /// The Work IQ calls it made, each on the stand-in's daily budget.
    pub calls: u32,
    /// What it left unread, and why.
    pub notes: Vec<String>,
}

impl Recent {
    /// What was read, in words: `6 questions in the group chat "Release planning" in the last
    /// 30 days, read in 1 Work IQ call on the stand-in's daily budget`, then what it left
    /// unread.
    pub fn describe(&self) -> String {
        let questions = match self.questions.len() {
            1 => "1 question".to_owned(),
            n => format!("{n} questions"),
        };
        let calls = match self.calls {
            1 => "1 Work IQ call".to_owned(),
            n => format!("{n} Work IQ calls"),
        };
        let mut text = format!(
            "{questions} in {} in the last {DAYS} days, read in {calls} on the stand-in's daily \
             budget",
            self.place
        );
        for note in &self.notes {
            text.push_str("; ");
            text.push_str(note);
        }
        text
    }
}

/// Why reading a place's recent questions stopped.
#[derive(Debug)]
enum Halt {
    /// A fetch would have left the stand-in fewer Work IQ calls today than it keeps for
    /// answering (see [`Allowance`]).
    Kept(Allowance),
    /// Work IQ stopped it: the budget, throttling, a sign-in, a failure.
    Work(Failure),
    /// Work IQ didn't give what it read: why.
    Unreadable(&'static str),
}

impl Halt {
    /// Why, in words.
    fn describe(&self) -> String {
        match self {
            Self::Kept(calls) => format!(
                "it stopped to keep {} of the stand-in's Work IQ calls for answering today",
                calls.kept
            ),
            Self::Work(failure) => failure.describe(),
            Self::Unreadable(why) => (*why).to_owned(),
        }
    }

    /// The refusal of a read that stopped before it read anything of the place `recent` reads:
    /// `budget`, saying what the stand-in's budget leaves, or `place`, saying why.
    fn refusal(self, recent: &Recent) -> Refused {
        match self {
            Self::Kept(calls) => (
                "budget",
                anyhow!(
                    "Proofkin can't read {} to suggest from today: the stand-in has used {} of \
                     its {} Work IQ calls a day, and keeps {} for answering",
                    recent.place,
                    calls.used,
                    calls.per_day,
                    calls.kept
                ),
            ),
            halt => (
                "place",
                anyhow!(
                    "couldn't read the recent questions of {}: {}",
                    recent.place,
                    halt.describe()
                ),
            ),
        }
    }
}

/// What Work IQ's `fetch` gave for each of `urls` through `client`, each one's data, or none
/// when it gave none: in a call on the stand-in's own daily budget, counted in `recent`, made
/// only while the stand-in keeps the half of it it keeps for answering (see [`Allowance`]).
async fn fetch(
    client: &Client,
    urls: &[&str],
    recent: &mut Recent,
) -> Result<Vec<Option<Value>>, Halt> {
    if let Some(calls) = allowance(client).filter(|calls| calls.may_use == 0) {
        return Err(Halt::Kept(calls));
    }
    let context = CallContext::local(Purpose::StandIn);
    let result = client
        .fetch_in(&context, urls)
        .await
        .map_err(|e| Halt::Work(Failure::of(&e)));
    // A call the budget refused wasn't sent, so it isn't counted.
    if !matches!(result, Err(Halt::Work(Failure::Budget))) {
        recent.calls += 1;
    }
    let result = result?;
    let (answer, _) = result.answer_with_status();
    let found = entities(&answer, urls)
        .ok_or(Halt::Unreadable("Proofkin couldn't read Work IQ's answer"))?;
    found
        .into_iter()
        .map(|entity| match number(entity.get("statusCode")) {
            Some(200) => Ok(entity.get("data").cloned()),
            Some(429) => Err(Halt::Work(Failure::Throttled)),
            _ => Ok(None),
        })
        .collect()
}

/// The messages of `target`: a chat's, or the first messages of a channel's threads.
fn messages_of(target: &Target) -> String {
    match target {
        Target::Chat(chat) => chats::messages(chat),
        Target::Channel { team, channel } => format!("/teams/{team}/channels/{channel}/messages"),
    }
}

/// The Teams user ID, in lower case, in `me`, what Work IQ gave for [`ME`].
fn owner_of(me: Option<Value>) -> Option<String> {
    let me = me?;
    str_of(&me, "id")
        .filter(|id| !id.is_empty())
        .map(str::to_lowercase)
}

/// The question `message` asks, with when it was sent, in milliseconds since the Unix epoch,
/// if it asks one: a message (not a system event), not deleted, from a person other than the
/// owner (`owner`, their Teams user ID in lower case, when known), not a bot, with text that
/// asks something (see [`is_question`]) and isn't a stand-in's reply (see
/// [`stand_in_label`]). Its text is on one line, without control or invisible characters, cut
/// to [`MAX_QUESTION_CHARS`].
fn asked_of(message: &Value, owner: Option<&str>) -> Option<(i64, String)> {
    if str_of(message, "messageType") != Some("message") {
        return None;
    }
    if message.get("deletedDateTime").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let from = message.get("from").filter(|from| !from.is_null())?;
    if from.get("application").is_some_and(|app| !app.is_null()) {
        return None;
    }
    let user = from.get("user").filter(|user| !user.is_null())?;
    let sender = str_of(user, "id").filter(|id| !id.is_empty())?;
    if owner.is_some_and(|owner| sender.eq_ignore_ascii_case(owner)) {
        return None;
    }
    let at = time_of(message.get("createdDateTime"))?;
    let body = message.get("body")?;
    let content = body.get("content")?.as_str()?;
    let html = str_of(body, "contentType").is_some_and(|t| t.eq_ignore_ascii_case("html"));
    let text = if html {
        html_text(content)
    } else {
        content.to_owned()
    };
    let text: String = text
        .chars()
        .filter(|&c| !invisible(c))
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    if stand_in_label(&text).is_some() {
        return None;
    }
    let text = one_line(&text);
    (!text.is_empty() && is_question(&text)).then(|| (at, cut(&text, MAX_QUESTION_CHARS)))
}

impl StandIn {
    /// The name of the place `listed` names, as the owner listed it, on one line (empty
    /// without one), and the place in words, like `the group chat "Release planning"`:
    /// refused when they haven't listed it.
    fn place_names(&self, listed: &Listed) -> Result<(String, String)> {
        let name = match self.at(listed)? {
            At::Chat(index) => clean(&self.chats[index].name),
            At::Team(index) => clean(&self.teams[index].name),
            At::Channel(index) => self.channels[index].name(),
        };
        let place = self.listed_place(listed)?.name.unwrap_or_default();
        Ok((name, place))
    }

    /// Whether the owner listed the channel `channel` of the team `team` on its own: a place
    /// of its own, not its team's.
    fn listed_alone(&self, team: &str, channel: &str) -> bool {
        self.channels.iter().any(|listed| {
            listed
                .team_id
                .as_deref()
                .is_some_and(|id| same_id(id, team))
                && listed
                    .channel_id
                    .as_deref()
                    .is_some_and(|id| same_id(id, channel))
        })
    }
}

/// Reads the recent questions of the place `listed`, one the owner of `standin` listed,
/// through `client` at `now`, in seconds since the Unix epoch, as the module's doc says. A
/// read that stops after it read some of the place keeps what it read, and its notes say why.
/// Refused, naming the field, reading nothing more: a place the owner hasn't listed, or whose
/// IDs aren't Teams IDs, a read Work IQ refuses, or a place whose messages it doesn't give
/// (`place`); and a read the stand-in's budget leaves no room for (`budget`).
pub async fn recent(
    standin: &StandIn,
    listed: &Listed,
    client: &Client,
    now: i64,
) -> Result<Recent, Refused> {
    let (name, place) = standin.place_names(listed).map_err(|e| ("place", e))?;
    let mut recent = Recent {
        name,
        place,
        ..Recent::default()
    };
    let since = now.saturating_sub(DAYS * DAY_SECS).saturating_mul(1000);
    // The first fetch asks who the owner is too.
    let mut asks_owner = true;
    let mut owner = None;
    let targets = match listed {
        Listed::Chat(chat) => {
            if !chat_id_ok(chat) {
                return Err(("place", anyhow!("{chat:?} isn't a Teams chat's ID")));
            }
            vec![Target::Chat(chat.clone())]
        }
        Listed::Channel { team, channel } => {
            if !team_id_ok(team) || !channel_id_ok(channel) {
                return Err(("place", anyhow!("that isn't a Teams channel's ID")));
            }
            vec![Target::Channel {
                team: team.clone(),
                channel: channel.clone(),
            }]
        }
        Listed::Team(team) => {
            if !team_id_ok(team) {
                return Err(("place", anyhow!("{team:?} isn't a team's ID")));
            }
            let path = channels::channels_of(team);
            let given = fetch(client, &[ME, path.as_str()], &mut recent)
                .await
                .map_err(|halt| halt.refusal(&recent))?;
            let mut given = given.into_iter();
            owner = owner_of(given.next().flatten());
            asks_owner = false;
            let listed = given.next().flatten();
            let Some(Ok(items)) = listed.as_ref().map(values) else {
                let why = anyhow!("Work IQ didn't give the channels of {}", recent.place);
                return Err(("place", why));
            };
            let ids: Vec<&str> = items
                .iter()
                .filter_map(|item| str_of(item, "id"))
                .filter(|id| channel_id_ok(id))
                .collect();
            let own: Vec<Target> = ids
                .iter()
                .filter(|id| !standin.listed_alone(team, id))
                .map(|id| Target::Channel {
                    team: team.clone(),
                    channel: (*id).to_owned(),
                })
                .collect();
            if own.is_empty() {
                let why = if ids.is_empty() {
                    "has no channels to read"
                } else {
                    "has no channels but those you listed on their own, which are places of \
                     their own"
                };
                return Err(("place", anyhow!("{} {why}", recent.place)));
            }
            own
        }
    };
    // Each chat or channel to read, by its place in `targets`, its messages' path, and the
    // page of them to fetch next.
    let mut queue: Vec<(usize, String, String)> = targets
        .iter()
        .enumerate()
        .map(|(at, target)| (at, messages_of(target), messages_of(target)))
        .collect();
    let mut asked_for = vec![false; targets.len()];
    let mut given_for = vec![false; targets.len()];
    let mut asked: Vec<(i64, String)> = Vec::new();
    for _ in 0..MAX_FETCHES {
        if queue.is_empty() || asked.len() >= ENOUGH {
            break;
        }
        let room = MAX_BATCH - usize::from(asks_owner);
        let batch: Vec<(usize, String, String)> = queue.drain(..queue.len().min(room)).collect();
        let mut urls: Vec<&str> = Vec::with_capacity(batch.len() + 1);
        if asks_owner {
            urls.push(ME);
        }
        urls.extend(batch.iter().map(|(_, _, url)| url.as_str()));
        let given = match fetch(client, &urls, &mut recent).await {
            Ok(given) => given,
            Err(halt) if given_for.contains(&true) => {
                recent.notes.push(halt.describe());
                break;
            }
            Err(halt) => return Err(halt.refusal(&recent)),
        };
        let mut given = given.into_iter();
        if asks_owner {
            owner = owner_of(given.next().flatten());
            asks_owner = false;
        }
        for ((at, path, _), data) in batch.into_iter().zip(given) {
            asked_for[at] = true;
            let Some(page) = data.as_ref().and_then(|data| values(data).ok()) else {
                continue;
            };
            given_for[at] = true;
            let mut older = false;
            for message in page {
                if !from_here(message, &targets[at]) {
                    recent.dropped += 1;
                    continue;
                }
                let changed = time_of(message.get("lastModifiedDateTime"))
                    .or_else(|| time_of(message.get("createdDateTime")));
                if changed.is_none_or(|changed| changed < since) {
                    older = true;
                    continue;
                }
                recent.read += 1;
                let question = asked_of(message, owner.as_deref());
                if let Some(question) = question.filter(|(when, _)| *when >= since) {
                    asked.push(question);
                }
            }
            match data.as_ref().and_then(|data| next_link(data, &path)) {
                Some(next) if !older => queue.push((at, path, next)),
                _ => {}
            }
        }
    }
    if !given_for.contains(&true) {
        let why = anyhow!("Work IQ didn't give the messages of {}", recent.place);
        return Err(("place", why));
    }
    if targets.len() > 1 {
        let count = targets.len();
        let missing = (0..count)
            .filter(|&at| asked_for[at] && !given_for[at])
            .count();
        if missing > 0 {
            recent.notes.push(format!(
                "Work IQ didn't give the messages of {missing} of its {count} channels"
            ));
        }
        let read = asked_for.iter().filter(|asked| **asked).count();
        if read < count {
            recent
                .notes
                .push(format!("it read {read} of its {count} channels"));
        }
    }
    // Stable: questions sent at the same time stay in the order read.
    asked.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    recent.questions = asked.into_iter().map(|(_, question)| question).collect();
    Ok(recent)
}

/// The owner's names, which a question's subject never is (see [`subject_of`]): their name
/// and the names that mention them.
pub fn owner_names(profile: &Profile, standin: &StandIn) -> Vec<String> {
    let mut names = vec![owner_name(profile)];
    names.extend(standin.mention_names.iter().cloned());
    names
}

/// The words of `text` that say what it is about, as suggestions compare them: its words, in
/// lower case, without their apostrophes and a plural's last `s` (see [`singular`]); but
/// single letters, words questions ask with (see [`asking`]) and [`PLAIN`] ones.
pub fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '\'' | '’')))
        .map(|word| {
            word.chars()
                .filter(|c| !matches!(c, '\'' | '’'))
                .collect::<String>()
        })
        .filter(|word| word.chars().count() > 1 && !asking(word))
        .map(|word| singular(&word.to_lowercase()))
        .filter(|word| !PLAIN.contains(&word.as_str()))
        .collect()
}

/// `word` without a plural's ending: `releases` is `release`, `queries` is `query`,
/// `sandboxes` is `sandbox` and `searches` is `search`, but `access`, `status` and `analysis`
/// stay as they are.
fn singular(word: &str) -> String {
    if word.chars().count() <= 3 {
        return word.to_owned();
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    // Each of these ends in "es", which the plural added.
    if ["sses", "shes", "ches", "xes"]
        .iter()
        .any(|end| word.ends_with(end))
    {
        return word[..word.len() - 2].to_owned();
    }
    if ["ss", "us", "is"].iter().any(|end| word.ends_with(end)) {
        return word.to_owned();
    }
    word.strip_suffix('s').unwrap_or(word).to_owned()
}

/// A subject people ask about in a place, in a few of a question's own words (see
/// [`subject_of`]), and how many of its recent questions ask about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asked {
    pub subject: String,
    pub questions: usize,
}

/// The subjects `questions`, a place's recent questions, newest first, ask about most: each
/// question's subject in a few of its own words (see [`subject_of`]), never one of the owner's
/// names (`owner`), and one with no word that says what it is about (see [`words`]) left out.
/// Subjects with the same words, whatever their case and plurals, are one, in the words of its
/// newest question. The most asked come first, then the newest; one whose words all are in a
/// subject before it, or that has all of that one's, is left out; at most [`MAX_SUBJECTS`].
pub fn asked(questions: &[String], owner: &[String]) -> Vec<Asked> {
    let mut found: Vec<(BTreeSet<String>, Asked)> = Vec::new();
    for question in questions {
        let subject = subject_of(question, owner);
        let key = words(&subject);
        if key.is_empty() {
            continue;
        }
        match found.iter_mut().find(|(known, _)| *known == key) {
            Some((_, asked)) => asked.questions += 1,
            None => found.push((
                key,
                Asked {
                    subject,
                    questions: 1,
                },
            )),
        }
    }
    // Stable: subjects asked as often stay newest first.
    found.sort_by_key(|(_, asked)| std::cmp::Reverse(asked.questions));
    let mut picked: Vec<(BTreeSet<String>, Asked)> = Vec::new();
    for (key, asked) in found {
        if picked.len() == MAX_SUBJECTS {
            break;
        }
        let overlaps = picked
            .iter()
            .any(|(known, _)| known.is_subset(&key) || key.is_subset(known));
        if !overlaps {
            picked.push((key, asked));
        }
    }
    picked.into_iter().map(|(_, asked)| asked).collect()
}

/// The subject suggested for a place called `name` (empty without one) whose recent questions
/// ask about `asked` (see [`asked`]): its name, then what they ask about, like `Release
/// planning: questions about payments release ship, access payments sandbox and backup IC`;
/// its name alone without them, and none without either. On one line.
pub fn subject(name: &str, asked: &[Asked]) -> Option<String> {
    let name = cut(&one_line(name), MAX_NAME_CHARS);
    let subjects: Vec<&str> = asked.iter().map(|asked| asked.subject.as_str()).collect();
    let about = match subjects.as_slice() {
        [] => None,
        [only] => Some((*only).to_owned()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    };
    match (name.is_empty(), about) {
        (true, None) => None,
        (false, None) => Some(name),
        (true, Some(about)) => Some(format!("Questions about {about}")),
        (false, Some(about)) => Some(format!("{name}: questions about {about}")),
    }
}

/// Up to [`MAX_TRY_QUESTIONS`] of `questions`, a place's recent questions, newest first, for
/// the Try it step to judge in a batch: the newest on each subject (see [`asked`]; never one
/// of the owner's names, `owner`) first, then the newest others, each once, whatever its case;
/// newest first.
pub fn try_questions(questions: &[String], owner: &[String]) -> Vec<String> {
    let mut texts = HashSet::new();
    let mut subjects = HashSet::new();
    let (mut first, mut then) = (Vec::new(), Vec::new());
    for (at, question) in questions.iter().enumerate() {
        if !texts.insert(question.to_lowercase()) {
            continue;
        }
        if subjects.insert(words(&subject_of(question, owner))) {
            first.push(at);
        } else {
            then.push(at);
        }
    }
    let mut picked: Vec<usize> = first
        .into_iter()
        .chain(then)
        .take(MAX_TRY_QUESTIONS)
        .collect();
    picked.sort_unstable();
    picked.into_iter().map(|at| questions[at].clone()).collect()
}

/// A skill suggested for a subject: its name, what it is for, on one line, and the subject's
/// words it has (see [`words`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillFit {
    pub name: String,
    pub description: String,
    pub words: Vec<String>,
}

/// A tool suggested for a subject, one its server says only reads: its server, its name, what
/// the server says it does, on one line with its secrets redacted, and the subject's words it
/// or its server has (see [`words`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolFit {
    pub server: String,
    pub tool: String,
    pub description: String,
    pub words: Vec<String>,
}

/// An MCP server that didn't list its tools, and why: none of its tools is suggested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unlisted {
    pub server: String,
    pub why: String,
}

/// An MCP server of the profile, as a suggestion asked it for its tools: its name, how the
/// profile configures it, and the tools it listed, or why it didn't.
#[derive(Debug, Clone)]
pub struct Offered {
    pub name: String,
    pub server: McpServer,
    pub listed: std::result::Result<Vec<Tool>, String>,
}

/// The skills and the read-only tools suggested for a subject (see [`fitting`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Tools {
    /// The subject's words they were matched on (see [`words`]).
    pub words: Vec<String>,
    pub skills: Vec<SkillFit>,
    pub tools: Vec<ToolFit>,
    /// The MCP servers that didn't list their tools.
    pub unlisted: Vec<Unlisted>,
}

impl Tools {
    /// The tools as the Skills and read-only tools step takes them: each server with its
    /// tools.
    pub fn mcp(&self) -> BTreeMap<String, Vec<String>> {
        let mut mcp: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for fit in &self.tools {
            mcp.entry(fit.server.clone())
                .or_default()
                .push(fit.tool.clone());
        }
        mcp
    }
}

/// The skills of `skills` and the tools of `offered` suggested for `subject`: those that share
/// words with it (see [`words`]), a skill by its name and what it is for, a tool by its name
/// and what its server says it does, and its server's name and description. The most words
/// shared come first, then by name; at most [`MAX_SKILLS`] skills and [`MAX_TOOLS`] tools. A
/// tool is suggested only when its server says it only reads (`readOnlyHint`, see
/// [`Effect`]), lets tasks call it, and its name can be a tool's: never one that can change
/// anything. A server that didn't list its tools is named, with why.
pub fn fitting(subject: &str, skills: &[SkillInfo], offered: &[Offered]) -> Tools {
    let wanted = words(subject);
    let shared =
        |text: &str| -> Vec<String> { words(text).intersection(&wanted).cloned().collect() };
    let mut skill_fits: Vec<SkillFit> = skills
        .iter()
        .filter_map(|skill| {
            let words = shared(&format!("{} {}", skill.name, skill.description));
            (!words.is_empty()).then(|| SkillFit {
                name: skill.name.clone(),
                description: clean_to(&skill.description, MAX_DESCRIPTION_CHARS),
                words,
            })
        })
        .collect();
    skill_fits.sort_by(|a, b| {
        b.words
            .len()
            .cmp(&a.words.len())
            .then_with(|| a.name.cmp(&b.name))
    });
    skill_fits.truncate(MAX_SKILLS);
    let mut tool_fits: Vec<ToolFit> = Vec::new();
    let mut unlisted = Vec::new();
    for offered in offered {
        let tools = match &offered.listed {
            Ok(tools) => tools,
            Err(why) => {
                unlisted.push(Unlisted {
                    server: offered.name.clone(),
                    why: why.clone(),
                });
                continue;
            }
        };
        let server = format!("{} {}", offered.name, offered.server.description);
        for tool in tools {
            let reads = Effect::of(tool.annotations.as_ref()) == Effect::Reads;
            if !reads || !valid_tool(&tool.name) || !offered.server.allows_tool(&tool.name) {
                continue;
            }
            let said = tool.description.as_deref().unwrap_or_default();
            let words = shared(&format!("{} {said} {server}", tool.name));
            if words.is_empty() {
                continue;
            }
            tool_fits.push(ToolFit {
                server: offered.name.clone(),
                tool: tool.name.clone(),
                description: clean_to(said, MAX_DESCRIPTION_CHARS),
                words,
            });
        }
    }
    tool_fits.sort_by(|a, b| {
        b.words
            .len()
            .cmp(&a.words.len())
            .then_with(|| (&a.server, &a.tool).cmp(&(&b.server, &b.tool)))
    });
    tool_fits.truncate(MAX_TOOLS);
    Tools {
        words: wanted.into_iter().collect(),
        skills: skill_fits,
        tools: tool_fits,
        unlisted,
    }
}

/// The MCP servers of `profile`'s shared folders that a suggestion asks for their tools, each
/// as the first folder that configures one of its name defines it, with that folder, where a
/// local one starts: never Work IQ, nor one paused or whose plugin is off; at most
/// [`MAX_SERVERS`].
fn servers(profile: &Profile) -> Result<Vec<(String, McpServer, PathBuf)>> {
    let shares = profile.shares()?;
    let mut found: Vec<(String, McpServer, PathBuf)> = Vec::new();
    for share in &shares.shares {
        for (name, server) in &share.mcp {
            if !found.iter().any(|(known, _, _)| known == name) {
                found.push((name.clone(), server.clone(), share.path.clone()));
            }
        }
    }
    found.retain(|(name, server, _)| {
        let workiq = server.workiq || name.eq_ignore_ascii_case(crate::workiq::gateway::SERVER);
        !workiq && !server.paused && !server.plugin_off
    });
    found.truncate(MAX_SERVERS);
    Ok(found)
}

/// What each of `servers` lists now, asked all at once, each within
/// [`crate::mcp_client::LIST_WAIT`] (see [`tools_of`]); for one that doesn't, why, on one line
/// with its secrets redacted.
async fn offered(servers: Vec<(String, McpServer, PathBuf)>) -> Vec<Offered> {
    let asked = servers.into_iter().map(|(name, server, dir)| async move {
        let listed = tools_of(&server, &dir)
            .await
            .map_err(|e| clean_to(&format!("{e:#}"), MAX_DESCRIPTION_CHARS));
        Offered {
            name,
            server,
            listed,
        }
    });
    futures_util::future::join_all(asked).await
}

/// The skills and the read-only tools suggested for the flow's subject in the place `listed`
/// of `standin`, `profile`'s stand-in (see [`fitting`]): the place's brief, and the name of
/// the flow's topic and what it covers; from the profile's skills, and the tools its MCP
/// servers list now (see [`servers`]). Refused, naming the field, for a place the owner
/// hasn't listed (`place`), without the flow's topic, which the step changes (`topic`), and
/// when the profile's MCP servers can't be read (`mcp`).
pub async fn tools(
    profile: &Profile,
    standin: &StandIn,
    listed: &Listed,
) -> Result<Tools, Refused> {
    let place = standin.listed_place(listed).map_err(|e| ("place", e))?;
    let topic = standin
        .setup_topic_needed(listed)
        .map_err(|e| ("topic", e))?;
    let subject = format!("{} {} {}", place.brief, topic.name, topic.description);
    let servers = servers(profile).map_err(|e| ("mcp", e))?;
    let offered = offered(servers).await;
    Ok(fitting(&subject, &profile.skills().list(), &offered))
}

#[cfg(test)]
mod tests;
