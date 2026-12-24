//! Setting up answering in a place (#1847): a guided flow for a group chat, meeting chat, team
//! or channel the owner listed where the stand-in listens, through its steps in order (see
//! [`Step`]): Subject, Sources, Skills and read-only tools, Rules, Try it, and Practice and go
//! live. Each step saves what it sets through the code of the Stand-in dialog's tab that sets
//! it, so a place set up in the flow is the same as one set up in the tabs: Subject sets the
//! place's brief and topics as Where it listens does (see [`StandIn::set_place_subject`]),
//! making a topic, when it makes one, as the Topics tab does; Rules sets how the stand-in
//! listens there as Where it listens does (see [`StandIn::set_place_listen`]). The web API's
//! routes are in the web UI's `standin_setup`.
//!
//! The flow keeps its progress with its place, as the place's `setup` in `standin.json` (see
//! [`Setup`]): the step it is at, each step saved or skipped, and the topic Subject picked or
//! made. It can be left at any step and resumed there, from the place's row in Where it
//! listens. **Skip** leaves what a step sets as it is, and the flow goes on to the next step.
//! The tabs keep a place's progress when they save the place, and removing the place forgets
//! it.
//!
//! Subject, Skills and read-only tools, and Try it suggest what they set, only from the place
//! the flow was opened from: a subject from the place's name and its recent questions, the
//! skills and the tools that only read for it, and five of its recent questions to try (see
//! [`suggestions`]). The recent questions are read through Work IQ, on the stand-in's daily
//! budget, and kept nowhere.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::channels::same_id;
use super::listening::{
    Listed, Listen, Mode, OffSubject, PlaceTopics, When, checked_brief, cut_id, still_removed,
};
use super::{StandIn, Topic};
use crate::chat_tools::Effect;
use crate::mcp::McpServer;
use crate::mcp_client::{LIST_WAIT, McpClient};
use crate::profile::Profile;

pub mod suggestions;

/// The most questions the Try it step tries in one batch.
pub const MAX_TRY_QUESTIONS: usize = 5;

/// A step of the flow, in the flow's order.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    /// The place's brief, and its topic, picked or made.
    Subject,
    /// The topic's sources: files, links, Microsoft 365 searches, or learning from the place.
    Sources,
    /// The skills and read-only MCP tools the topic may use.
    Skills,
    /// How the stand-in listens there and what it does off its subject, the escalation contact
    /// and the topic's expert.
    Rules,
    /// Questions tried and judged in a batch, as the Try it tab judges one.
    TryIt,
    /// Practicing there, then going live.
    GoLive,
}

impl Step {
    /// The steps, in the flow's order.
    pub const ALL: [Step; 6] = [
        Step::Subject,
        Step::Sources,
        Step::Skills,
        Step::Rules,
        Step::TryIt,
        Step::GoLive,
    ];

    /// The step's ID, as the web API names it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Sources => "sources",
            Self::Skills => "skills",
            Self::Rules => "rules",
            Self::TryIt => "try-it",
            Self::GoLive => "go-live",
        }
    }

    /// The step's name.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Subject => "Subject",
            Self::Sources => "Sources",
            Self::Skills => "Skills and read-only tools",
            Self::Rules => "Rules",
            Self::TryIt => "Try it",
            Self::GoLive => "Practice, then go live",
        }
    }

    /// The step after it, if it isn't the last.
    pub fn next(self) -> Option<Self> {
        let index = Self::ALL.iter().position(|step| *step == self)?;
        Self::ALL.get(index + 1).copied()
    }
}

/// What became of a step the flow went past.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Done {
    /// It saved what it sets.
    Saved,
    /// The owner skipped it, leaving what it sets as it was.
    Skipped,
}

/// The progress of the flow in a place, as the place keeps it in `standin.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    /// The step it is at: where it was left, and where it resumes.
    pub step: Step,
    /// Whether it went past its last step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finished: bool,
    /// What became of each step it went past, or saved and stayed at.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub done: BTreeMap<Step, Done>,
    /// The topic Subject picked or made, by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// When it last changed, in seconds since the Unix epoch.
    #[serde(default)]
    pub updated: i64,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Setup {
    /// A flow started at `now`, at its first step.
    pub fn new(now: i64) -> Self {
        Self {
            step: Step::Subject,
            finished: false,
            done: BTreeMap::new(),
            topic: None,
            updated: now,
            other: Map::new(),
        }
    }

    /// The flow `kept` opened again at `now` from its place: where it was left, or, once
    /// finished, started again at its first step, keeping its topic; a place without one
    /// starts it.
    pub fn opened(kept: Option<Self>, now: i64) -> Self {
        match kept {
            None => Self::new(now),
            Some(setup) if setup.finished => Self {
                topic: setup.topic,
                other: setup.other,
                ..Self::new(now)
            },
            Some(setup) => setup,
        }
    }

    /// Notes at `now` that `step` saved what it sets: the flow goes on to the step after it
    /// when `next`, else stays at it.
    pub fn saved(&mut self, step: Step, next: bool, now: i64) {
        self.done.insert(step, Done::Saved);
        self.updated = now;
        if next {
            self.go_past(step);
        } else {
            self.step = step;
            self.finished = false;
        }
    }

    /// Notes at `now` that the owner skipped `step`, leaving what it sets as it is, and goes
    /// on to the step after it. A step that saved before stays saved: what it saved stays.
    pub fn skipped(&mut self, step: Step, now: i64) {
        self.done.entry(step).or_insert(Done::Skipped);
        self.updated = now;
        self.go_past(step);
    }

    /// Moves to the step after `step`, or past the last.
    fn go_past(&mut self, step: Step) {
        match step.next() {
            Some(next) => {
                self.step = next;
                self.finished = false;
            }
            None => {
                self.step = step;
                self.finished = true;
            }
        }
    }

    /// What became of `step`, if the flow went past it or saved it.
    pub fn state(&self, step: Step) -> Option<Done> {
        self.done.get(&step).copied()
    }

    /// The flow in words: "at Sources (Subject saved)", or "finished (…)".
    pub fn describe(&self) -> String {
        let done: Vec<String> = self
            .done
            .iter()
            .map(|(step, done)| {
                let done = match done {
                    Done::Saved => "saved",
                    Done::Skipped => "skipped",
                };
                format!("{} {done}", step.describe())
            })
            .collect();
        let at = if self.finished {
            "finished".to_owned()
        } else {
            format!("at {}", self.step.describe())
        };
        if done.is_empty() {
            at
        } else {
            format!("{at} ({})", done.join(", "))
        }
    }
}

/// Where a listed place is in the stand-in's lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    Chat(usize),
    Team(usize),
    Channel(usize),
}

/// The settings of a listed place the flow changes.
struct PlaceMut<'a> {
    topics: &'a mut Option<PlaceTopics>,
    removed: &'a mut Vec<String>,
    brief: &'a mut String,
    mode: &'a mut Mode,
    when: &'a mut When,
    off_subject: &'a mut Option<OffSubject>,
    setup: &'a mut Option<Setup>,
}

impl StandIn {
    /// Where the place `listed` names is in the lists: refused when the owner hasn't listed it.
    fn at(&self, listed: &Listed) -> Result<At> {
        let found = match listed {
            Listed::Chat(id) => self
                .chats
                .iter()
                .position(|chat| same_id(&chat.id, id))
                .map(At::Chat),
            Listed::Team(id) => self
                .teams
                .iter()
                .position(|team| same_id(&team.id, id))
                .map(At::Team),
            Listed::Channel { team, channel } => self
                .channels
                .iter()
                .position(|listed| {
                    listed
                        .team_id
                        .as_deref()
                        .is_some_and(|id| same_id(id, team))
                        && listed
                            .channel_id
                            .as_deref()
                            .is_some_and(|id| same_id(id, channel))
                })
                .map(At::Channel),
        };
        found.ok_or_else(|| {
            let what = match listed {
                Listed::Chat(id) => format!("the chat {}", cut_id(id)),
                Listed::Team(id) => format!("the team {}", cut_id(id)),
                Listed::Channel { team, channel } => format!(
                    "the channel {} of the team {}",
                    cut_id(channel),
                    cut_id(team)
                ),
            };
            anyhow!("you haven't listed {what} where it listens: add it and save, then set it up")
        })
    }

    /// The settings of the place at `at` the flow changes.
    fn fields(&mut self, at: At) -> PlaceMut<'_> {
        match at {
            At::Chat(index) => {
                let chat = &mut self.chats[index];
                PlaceMut {
                    topics: &mut chat.topics,
                    removed: &mut chat.removed_topics,
                    brief: &mut chat.brief,
                    mode: &mut chat.mode,
                    when: &mut chat.when,
                    off_subject: &mut chat.off_subject,
                    setup: &mut chat.setup,
                }
            }
            At::Team(index) => {
                let team = &mut self.teams[index];
                PlaceMut {
                    topics: &mut team.topics,
                    removed: &mut team.removed_topics,
                    brief: &mut team.brief,
                    mode: &mut team.mode,
                    when: &mut team.when,
                    off_subject: &mut team.off_subject,
                    setup: &mut team.setup,
                }
            }
            At::Channel(index) => {
                let channel = &mut self.channels[index];
                PlaceMut {
                    topics: &mut channel.topics,
                    removed: &mut channel.removed_topics,
                    brief: &mut channel.brief,
                    mode: &mut channel.mode,
                    when: &mut channel.when,
                    off_subject: &mut channel.off_subject,
                    setup: &mut channel.setup,
                }
            }
        }
    }

    /// The flow's progress in the place `listed` names, if it was opened there: refused when
    /// the owner hasn't listed the place.
    pub fn setup_of(&self, listed: &Listed) -> Result<Option<&Setup>> {
        Ok(match self.at(listed)? {
            At::Chat(index) => self.chats[index].setup.as_ref(),
            At::Team(index) => self.teams[index].setup.as_ref(),
            At::Channel(index) => self.channels[index].setup.as_ref(),
        })
    }

    /// How the stand-in listens in the place `listed` names, and what it does there off its
    /// subject, as the owner set it (none: the default for its mode).
    pub fn listen_of(&self, listed: &Listed) -> Result<(Listen, Option<OffSubject>)> {
        Ok(match self.at(listed)? {
            At::Chat(index) => (self.chats[index].listen(), self.chats[index].off_subject),
            At::Team(index) => (self.teams[index].listen(), self.teams[index].off_subject),
            At::Channel(index) => (
                self.channels[index].listen(),
                self.channels[index].off_subject,
            ),
        })
    }

    /// Opens the flow at `now` in the place `listed` names (see [`Setup::opened`]): it starts
    /// at its first step, resumes where it was left, or, once finished, starts again. Refused
    /// when the owner hasn't listed the place.
    pub fn open_setup(&mut self, listed: &Listed, now: i64) -> Result<&Setup> {
        let at = self.at(listed)?;
        let setup = self.fields(at).setup;
        let opened = Setup::opened(setup.take(), now);
        Ok(setup.insert(opened))
    }

    /// Notes at `now` that the flow's step `step` saved what it sets in the place `listed`
    /// names, going on to the next step when `next` (see [`Setup::saved`]). A flow not
    /// opened there yet starts.
    pub fn setup_saved(&mut self, listed: &Listed, step: Step, next: bool, now: i64) -> Result<()> {
        let at = self.at(listed)?;
        let setup = self.fields(at).setup;
        setup
            .get_or_insert_with(|| Setup::new(now))
            .saved(step, next, now);
        Ok(())
    }

    /// Notes at `now` that the owner skipped the flow's step `step` in the place `listed`
    /// names, leaving what it sets as it is (see [`Setup::skipped`]).
    pub fn setup_skipped(&mut self, listed: &Listed, step: Step, now: i64) -> Result<()> {
        let at = self.at(listed)?;
        let setup = self.fields(at).setup;
        setup
            .get_or_insert_with(|| Setup::new(now))
            .skipped(step, now);
        Ok(())
    }

    /// The flow's topic in the place `listed` names: the one Subject picked or made, while
    /// the stand-in has it; else the place's own topic, when its pick of topics leaves exactly
    /// one. A place that answers from all topics has no one topic of its own, even while the
    /// stand-in has only one.
    pub fn setup_topic(&self, listed: &Listed) -> Option<&Topic> {
        let picked = self
            .setup_of(listed)
            .ok()
            .flatten()
            .and_then(|setup| setup.topic.as_deref())
            .and_then(|name| self.topic_named(name).ok());
        if picked.is_some() {
            return picked;
        }
        let place = self.listed_place(listed).ok()?;
        if place.topics == PlaceTopics::All {
            return None;
        }
        match self.topics_in(&place).as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// The flow's topic in the place `listed` names (see [`StandIn::setup_topic`]), cloned;
    /// refused, saying to pick or make it in Subject, when it has none.
    pub fn setup_topic_needed(&self, listed: &Listed) -> Result<Topic> {
        match self.setup_topic(listed) {
            Some(topic) => Ok(topic.clone()),
            None => bail!(
                "pick or make the place's topic first, in the Subject step: this step changes \
                 that topic"
            ),
        }
    }

    /// Subject: sets the brief of the place `listed` names to `brief`, unless none is given, and
    /// adds the topic
    /// `topic`, one the stand-in has, to the topics it answers from there, as Where it listens
    /// saves them (see [`checked_brief`] and [`StandIn::check_place_topics`]): a place that
    /// answered from all topics, or a channel from its team's, answers from that topic, and a
    /// place with its own pick from that topic too. It keeps the topic as the flow's. Refused,
    /// naming the field (`place`, `brief` or `topic`), changing nothing.
    pub fn set_place_subject(
        &mut self,
        listed: &Listed,
        brief: Option<&str>,
        topic: &str,
    ) -> std::result::Result<(), (&'static str, anyhow::Error)> {
        let at = self.at(listed).map_err(|e| ("place", e))?;
        let brief = brief
            .map(checked_brief)
            .transpose()
            .map_err(|e| ("brief", e))?;
        let name = self
            .topic_named(topic)
            .map_err(|e| ("topic", e))?
            .name
            .clone();
        let picked = match self.fields(at).topics.clone() {
            Some(PlaceTopics::Picked(mut names)) => {
                if !names
                    .iter()
                    .any(|old| old.trim().eq_ignore_ascii_case(&name))
                {
                    names.push(name.clone());
                }
                names
            }
            _ => vec![name.clone()],
        };
        let topics = self
            .check_place_topics(Some(PlaceTopics::Picked(picked)))
            .map_err(|e| ("topic", e))?;
        let place = self.fields(at);
        *place.removed = still_removed(place.removed, topics.as_ref());
        *place.topics = topics;
        if let Some(brief) = brief {
            *place.brief = brief;
        }
        let setup = place.setup.get_or_insert_with(|| Setup::new(0));
        setup.topic = Some(name);
        Ok(())
    }

    /// Rules: sets how the stand-in listens in the place `listed` names and what it does
    /// there with a question off its topics, as Where it listens saves them: each given
    /// changes, `off_subject` `Some(None)` going back to the default for its mode. Refused
    /// when the owner hasn't listed the place.
    pub fn set_place_listen(
        &mut self,
        listed: &Listed,
        mode: Option<Mode>,
        when: Option<When>,
        off_subject: Option<Option<OffSubject>>,
    ) -> Result<()> {
        let at = self.at(listed)?;
        let place = self.fields(at);
        if let Some(mode) = mode {
            *place.mode = mode;
        }
        if let Some(when) = when {
            *place.when = when;
        }
        if let Some(off_subject) = off_subject {
            *place.off_subject = off_subject;
        }
        Ok(())
    }
}

/// The MCP server called `name` in `profile`'s shared folders, as the first that configures
/// one defines it, with that folder, where a local server starts.
fn server_of(profile: &Profile, name: &str) -> Result<Option<(McpServer, PathBuf)>> {
    let shares = profile.shares()?;
    Ok(shares.shares.iter().find_map(|share| {
        share
            .mcp
            .get(name)
            .map(|server| (server.clone(), share.path.clone()))
    }))
}

/// The tools the MCP server `server`, started in `dir` when it is local, lists now.
async fn tools_of(
    server: &McpServer,
    dir: &std::path::Path,
) -> Result<Vec<crate::workiq::client::Tool>> {
    let listing = async {
        let mut client = McpClient::connect(server, Some(dir), LIST_WAIT).await?;
        client.tools(LIST_WAIT).await
    };
    match tokio::time::timeout(LIST_WAIT, listing).await {
        Ok(tools) => tools,
        Err(_) => bail!("it didn't list its tools in time"),
    }
}

/// Fails, saying which, unless each tool `mcp` names, under its server, only reads, as its
/// server lists it now: it says so (`readOnlyHint`, see [`Effect`]). A tool its server doesn't
/// say only reads might change something, and so does one it doesn't list, or a server that
/// can't be asked: each is refused. A server `profile` doesn't configure is left to the
/// topic's own checks (see [`Topic::check`]), which refuse it.
pub async fn check_reads_only(
    profile: &Profile,
    mcp: &BTreeMap<String, Vec<String>>,
) -> Result<()> {
    for (name, tools) in mcp {
        let Some((server, dir)) = server_of(profile, name)? else {
            continue;
        };
        let listed = tools_of(&server, &dir).await.map_err(|e| {
            anyhow!(
                "couldn't check that the tools of the MCP server '{name}' only read: {}",
                crate::redact::redact(&format!("{e:#}")).0
            )
        })?;
        for tool in tools {
            if let Some(why) = may_change(name, tool, &listed) {
                bail!("{why}");
            }
        }
    }
    Ok(())
}

/// Why the tool `tool` of the MCP server `name`, which lists `listed` now, may do more than
/// read (see [`check_reads_only`]); none for one that only reads.
fn may_change(name: &str, tool: &str, listed: &[crate::workiq::client::Tool]) -> Option<String> {
    let effect = listed
        .iter()
        .find(|listed| listed.name == *tool)
        .map(|listed| Effect::of(listed.annotations.as_ref()));
    match effect {
        Some(Effect::Reads) => None,
        None => Some(format!(
            "the MCP server '{name}' doesn't list a tool '{tool}' now, so it can't be checked to \
             only read"
        )),
        Some(_) => Some(format!(
            "'{tool}' of the MCP server '{name}' can change things: its server doesn't say it \
             only reads, and the stand-in uses only tools that only read"
        )),
    }
}

/// `servers`, `profile`'s, each with only those of its tools that only read, as it lists them
/// now (see [`check_reads_only`]), and why each other tool is left out, for the owner. A server
/// that can't be asked, or has none left, is left out whole. They are asked all at once.
pub(super) async fn only_reading(
    profile: &Profile,
    servers: BTreeMap<String, McpServer>,
) -> (BTreeMap<String, McpServer>, Vec<String>) {
    let asked = servers.into_iter().map(|(name, mut server)| async move {
        let listed = match server_of(profile, &name) {
            Ok(Some((_, dir))) => tools_of(&server, &dir).await,
            Ok(None) => Err(anyhow!("it isn't set up")),
            Err(e) => Err(e),
        };
        let listed = match listed {
            Ok(listed) => listed,
            Err(e) => {
                let why = crate::redact::redact(&super::brief_error(&e)).0;
                let line = format!(
                    "the tools of {name} ({}): couldn't check that they only read: {why}",
                    server.tools.join(", ")
                );
                return (None, vec![line]);
            }
        };
        let mut left_out = Vec::new();
        server.tools.retain(|tool| {
            let why = may_change(&name, tool, &listed);
            left_out.extend(
                why.iter()
                    .map(|why| format!("the tool {tool} of {name}: {why}")),
            );
            why.is_none()
        });
        let kept = (!server.tools.is_empty()).then_some((name, server));
        (kept, left_out)
    });
    let checked = futures_util::future::join_all(asked).await;
    let (kept, left_out): (Vec<_>, Vec<_>) = checked.into_iter().unzip();
    (
        kept.into_iter().flatten().collect(),
        left_out.into_iter().flatten().collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::channels::Channel;
    use super::super::listening::{ListenedChat, ListenedTeam};
    use super::super::tests::topic;
    use super::*;

    const TEAM: &str = "8f1c6e2a-0b7d-4c55-9f3e-2a4b6c8d0e1f";
    const RELEASES: &str = "19:releases0a1b2c@thread.tacv2";
    const DESIGN: &str = "19:design@thread.v2";

    /// A stand-in with the topics onboarding and payments-release, listening in the group
    /// chat Design review, the team Payments, and its channel Releases.
    fn listed() -> StandIn {
        let mut standin = StandIn {
            topics: vec![topic("onboarding"), topic("payments-release")],
            ..StandIn::default()
        };
        let chat = ListenedChat {
            id: DESIGN.into(),
            name: "Design review".into(),
            ..ListenedChat::default()
        };
        standin.set_listened_chats(vec![chat]).unwrap();
        let team = ListenedTeam {
            id: TEAM.into(),
            name: "Payments".into(),
            ..ListenedTeam::default()
        };
        standin.set_listened_teams(vec![team]).unwrap();
        let channel = Channel {
            team: "Payments".into(),
            team_id: Some(TEAM.into()),
            channel: "Releases".into(),
            channel_id: Some(RELEASES.into()),
            ..Channel::default()
        };
        standin.set_listened_channels(vec![channel]).unwrap();
        standin
    }

    fn places() -> [Listed; 3] {
        [
            Listed::Chat(DESIGN.into()),
            Listed::Team(TEAM.into()),
            Listed::Channel {
                team: TEAM.into(),
                channel: RELEASES.into(),
            },
        ]
    }

    /// The flow starts at Subject and moves to the next step as each is saved, in the order
    /// of the flow; saved with `next` false, it stays at the step. Past the last, it is
    /// finished. Each place keeps its own progress, and its topic.
    #[test]
    fn the_flow_starts_at_subject_and_goes_on_as_each_step_saves() {
        let mut standin = listed();
        for listed in places() {
            let opened = standin.open_setup(&listed, 10).unwrap();
            assert_eq!((opened.step, opened.finished), (Step::Subject, false));
            standin
                .set_place_subject(&listed, Some("Release questions"), "payments-release")
                .unwrap();
            standin
                .setup_saved(&listed, Step::Subject, true, 11)
                .unwrap();
            standin
                .setup_saved(&listed, Step::Sources, false, 12)
                .unwrap();
            let setup = standin.setup_of(&listed).unwrap().unwrap();
            assert_eq!(setup.step, Step::Sources, "it stays where next is false");
            for (at, step) in Step::ALL.into_iter().enumerate().skip(1) {
                standin
                    .setup_saved(&listed, step, true, 20 + at as i64)
                    .unwrap();
                let setup = standin.setup_of(&listed).unwrap().unwrap();
                match step.next() {
                    Some(next) => assert_eq!((setup.step, setup.finished), (next, false)),
                    None => assert_eq!((setup.step, setup.finished), (step, true)),
                }
            }
            let setup = standin.setup_of(&listed).unwrap().unwrap();
            assert!(
                Step::ALL
                    .iter()
                    .all(|step| setup.state(*step) == Some(Done::Saved))
            );
            assert_eq!(setup.topic.as_deref(), Some("payments-release"));
            assert_eq!(setup.updated, 25);
            assert_eq!(
                standin.setup_topic(&listed).map(|t| t.name.as_str()),
                Some("payments-release")
            );
        }
        let unlisted = Listed::Chat("19:other@thread.v2".into());
        let why = standin.open_setup(&unlisted, 1).unwrap_err().to_string();
        assert!(
            why.starts_with("you haven't listed the chat 19:other@thread.v2"),
            "{why}"
        );
    }

    /// The flow kept with its place, read back from standin.json, resumes at the step where it
    /// was left; once finished, opening it starts it again at Subject, keeping its topic.
    #[test]
    fn a_flow_left_at_a_step_resumes_there_when_its_place_opens_it() {
        let mut standin = listed();
        let chat = Listed::Chat(DESIGN.into());
        standin.open_setup(&chat, 1).unwrap();
        standin
            .set_place_subject(&chat, Some("Design questions"), "onboarding")
            .unwrap();
        standin.setup_saved(&chat, Step::Subject, true, 2).unwrap();
        standin.setup_skipped(&chat, Step::Sources, 3).unwrap();
        let text = serde_json::to_string(&standin).unwrap();
        let mut again: StandIn = serde_json::from_str(&text).unwrap();
        let resumed = again.open_setup(&chat, 4).unwrap().clone();
        assert_eq!((resumed.step, resumed.finished), (Step::Skills, false));
        assert_eq!(resumed.updated, 3, "opening it changes nothing");
        assert_eq!(resumed.state(Step::Subject), Some(Done::Saved));
        assert_eq!(resumed.state(Step::Sources), Some(Done::Skipped));
        assert_eq!(
            resumed.describe(),
            "at Skills and read-only tools (Subject saved, Sources skipped)"
        );
        let saved = serde_json::to_value(&again.chats[0]).unwrap();
        assert_eq!(saved["setup"]["step"], "skills");
        assert_eq!(saved["setup"]["done"]["sources"], "skipped");

        for step in [Step::Skills, Step::Rules, Step::TryIt, Step::GoLive] {
            again.setup_skipped(&chat, step, 5).unwrap();
        }
        assert!(again.setup_of(&chat).unwrap().unwrap().finished);
        let restarted = again.open_setup(&chat, 6).unwrap();
        assert_eq!((restarted.step, restarted.finished), (Step::Subject, false));
        assert!(restarted.done.is_empty());
        assert_eq!(restarted.topic.as_deref(), Some("onboarding"));
    }

    /// Skip leaves what a step sets as it is and goes on to the next step; a step that saved
    /// before stays saved. Skipping Subject leaves the place's brief and topics as they were,
    /// and the flow has no topic of its own then, but takes the place's when it picks one.
    #[test]
    fn skip_leaves_what_a_step_sets_and_the_flow_goes_on() {
        let mut standin = listed();
        let chat = Listed::Chat(DESIGN.into());
        standin.open_setup(&chat, 1).unwrap();
        let before = standin.chats[0].clone();
        standin.setup_skipped(&chat, Step::Subject, 2).unwrap();
        let setup = standin.setup_of(&chat).unwrap().unwrap().clone();
        assert_eq!(setup.step, Step::Sources);
        assert_eq!(setup.state(Step::Subject), Some(Done::Skipped));
        let after = &standin.chats[0];
        assert_eq!(
            (&after.brief, &after.topics, after.mode, after.when),
            (&before.brief, &before.topics, before.mode, before.when)
        );
        assert!(
            standin.setup_topic(&chat).is_none(),
            "all topics: no one topic"
        );
        let mut one = standin.clone();
        one.topics.truncate(1);
        assert!(
            one.setup_topic(&chat).is_none(),
            "all topics, though the stand-in has only one: no one topic of its own"
        );
        let why = standin.setup_topic_needed(&chat).unwrap_err().to_string();
        assert!(
            why.starts_with("pick or make the place's topic first"),
            "{why}"
        );

        standin.chats[0].topics = Some(PlaceTopics::Picked(vec!["onboarding".into()]));
        assert_eq!(standin.setup_topic(&chat).unwrap().name, "onboarding");

        standin.setup_saved(&chat, Step::Sources, true, 3).unwrap();
        standin.setup_skipped(&chat, Step::Sources, 4).unwrap();
        let setup = standin.setup_of(&chat).unwrap().unwrap();
        assert_eq!(setup.state(Step::Sources), Some(Done::Saved));
        assert_eq!(setup.step, Step::Skills);
    }

    /// Subject and Rules save a place as Where it listens saves it: the brief checked and
    /// trimmed, the topic picked by the stand-in's name for it, a pick that already names it
    /// kept, and mode, when and the off-subject setting set. A place listed through the tab
    /// with the same settings is the same. A brief over 1,000 characters, or a topic the
    /// stand-in doesn't have, is refused, naming the field, changing nothing.
    #[test]
    fn subject_and_rules_save_a_place_as_where_it_listens_would() {
        let mut flow = listed();
        let chat = Listed::Chat(DESIGN.into());
        flow.set_place_subject(
            &chat,
            Some("  Who ships what\r\nand when "),
            "PAYMENTS-release",
        )
        .unwrap();
        flow.set_place_listen(
            &chat,
            Some(Mode::AnyQuestion),
            Some(When::Always),
            Some(Some(OffSubject::TakeMessage)),
        )
        .unwrap();
        let mut tab = listed();
        let saved = ListenedChat {
            id: DESIGN.into(),
            name: "Design review".into(),
            brief: "Who ships what\nand when".into(),
            topics: Some(PlaceTopics::Picked(vec!["payments-release".into()])),
            mode: Mode::AnyQuestion,
            when: When::Always,
            off_subject: Some(OffSubject::TakeMessage),
            ..ListenedChat::default()
        };
        tab.set_listened_chats(vec![saved]).unwrap();
        let mut set_up = flow.chats[0].clone();
        assert_eq!(
            set_up.setup.take().and_then(|setup| setup.topic).as_deref(),
            Some("payments-release")
        );
        assert_eq!(set_up, tab.chats[0]);

        flow.set_place_subject(&chat, None, "onboarding").unwrap();
        assert_eq!(
            flow.chats[0].topics,
            Some(PlaceTopics::Picked(vec![
                "payments-release".into(),
                "onboarding".into()
            ]))
        );
        flow.set_place_subject(&chat, Some("Again"), "onboarding")
            .unwrap();
        let picked = flow.chats[0].topics.clone();
        let before = flow.clone();
        let long = "x".repeat(1001);
        let (field, why) = flow
            .set_place_subject(&chat, Some(&long), "onboarding")
            .unwrap_err();
        assert_eq!(field, "brief");
        assert_eq!(
            why.to_string(),
            "a brief has at most 1000 characters, not 1001"
        );
        let (field, why) = flow
            .set_place_subject(&chat, Some("Brief"), "nope")
            .unwrap_err();
        assert_eq!(field, "topic");
        assert!(why.to_string().contains("the stand-in has no topic 'nope'"));
        assert_eq!(flow, before);
        assert_eq!(flow.chats[0].topics, picked);
        flow.set_place_listen(&chat, None, None, Some(None))
            .unwrap();
        assert_eq!(flow.chats[0].off_subject, None);
        assert_eq!(flow.chats[0].mode, Mode::AnyQuestion);
    }

    /// The tabs keep a place's progress in the flow when they save the place again, as they
    /// keep its status: Where it listens for chats, teams and channels, and `channel add`.
    #[test]
    fn the_tabs_keep_a_places_progress_when_they_save_it() {
        let mut standin = listed();
        for listed in places() {
            standin.open_setup(&listed, 1).unwrap();
            standin.setup_skipped(&listed, Step::Subject, 2).unwrap();
        }
        let chats = vec![ListenedChat {
            brief: "Changed in the tab".into(),
            ..standin.chats[0].clone()
        }];
        let chats = chats
            .into_iter()
            .map(|chat| ListenedChat {
                setup: None,
                ..chat
            })
            .collect();
        standin.set_listened_chats(chats).unwrap();
        let teams = vec![ListenedTeam {
            setup: None,
            ..standin.teams[0].clone()
        }];
        standin.set_listened_teams(teams).unwrap();
        let channels = vec![Channel {
            setup: None,
            ..standin.channels[0].clone()
        }];
        standin.set_listened_channels(channels).unwrap();
        standin.add_channel(Channel {
            team: "Payments".into(),
            team_id: Some(TEAM.into()),
            channel: "Releases".into(),
            channel_id: Some(RELEASES.into()),
            ..Channel::default()
        });
        assert_eq!(standin.chats[0].brief, "Changed in the tab");
        for listed in places() {
            let setup = standin.setup_of(&listed).unwrap().unwrap();
            assert_eq!(setup.step, Step::Sources, "{listed:?}");
        }
    }
}
