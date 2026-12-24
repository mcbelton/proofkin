//! What the drafts of the owner's answers may use besides the thread and the question's topic
//! (#3799): the owner's memory, the knowledge base, each tool of the shared MCP servers and
//! each of the profile's skills, each on or off. The owner sets them for every draft; memory
//! and the knowledge base start on, tools and skills off. [`StandIn::draft_sources_for`] is
//! the one place that says what a draft may use, for the drafts and for **Context…**.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::drafting::RULE_AUDIENCE;
use super::log::Entry;
use super::topics::{check_mcp_via, names, or_none};
use super::{StandIn, Via, mcp_servers_of, trimmed_mcp};
use crate::draft_context::{Kind, Source};
use crate::mcp::McpServer;
use crate::profile::Profile;

/// The key of the owner's memory among a draft's sources.
pub const MEMORY: &str = "memory";
/// The key of the knowledge base among a draft's sources.
pub const KNOWLEDGE: &str = "knowledge";

/// The key of the tool `tool` of the MCP server `server` among a draft's sources.
pub fn tool_key(server: &str, tool: &str) -> String {
    format!("tool:{server}/{tool}")
}

/// The key of the skill `name` among a draft's sources.
pub fn skill_key(name: &str) -> String {
    format!("skill:{name}")
}

/// What drafts may use, as the owner set it (see the module's documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSources {
    /// Whether drafts may use the owner's memory; none: they may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<bool>,
    /// Whether drafts may use the knowledge base; none: they may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<bool>,
    /// The MCP tools that are on, by server; every other tool is off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, Vec<String>>,
    /// The skills that are on; every other skill is off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// A tool of an MCP server that is on, and why drafts can't use it now, if they can't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedTool {
    pub server: String,
    pub tool: String,
    pub why: Option<String>,
}

/// A skill that is on, and why drafts can't use it now, if they can't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedSkill {
    pub name: String,
    pub why: Option<String>,
}

impl DraftSources {
    /// Whether the owner set none of it.
    pub(super) fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Whether drafts may use the owner's memory: on unless the owner turned it off.
    pub fn uses_memory(&self) -> bool {
        self.memory.unwrap_or(true)
    }

    /// Whether drafts may use the knowledge base: on unless the owner turned it off.
    pub fn uses_knowledge(&self) -> bool {
        self.knowledge.unwrap_or(true)
    }

    /// Turns on the tools `mcp` names, by server, and every other tool off. Refused, changing
    /// nothing, when a tool that was off is of Work IQ, of a server `profile` doesn't have, or
    /// one the server doesn't let tasks call. A tool already on may stay though its server
    /// went, so another change isn't refused for it: drafts don't get it (see
    /// [`DraftSources::tools`]).
    pub fn set_mcp(&mut self, profile: &Profile, mcp: BTreeMap<String, Vec<String>>) -> Result<()> {
        let mut mcp = trimmed_mcp(mcp);
        mcp.retain(|_, tools| !tools.is_empty());
        let mut added = mcp.clone();
        for (server, tools) in &mut added {
            if let Some(on) = self.mcp.get(server) {
                tools.retain(|tool| !on.contains(tool));
            }
        }
        added.retain(|_, tools| !tools.is_empty());
        check_mcp_via(profile, &added, "draft", Via::Web)?;
        self.mcp = mcp;
        Ok(())
    }

    /// Turns on the skills `skills` names and every other skill off. Refused, changing
    /// nothing, when `profile` doesn't have one that was off.
    pub fn set_skills(&mut self, profile: &Profile, skills: &[String]) -> Result<()> {
        let skills = names(skills);
        let store = profile.skills();
        for name in skills.iter().filter(|name| !self.skills.contains(name)) {
            if !store.has(name)? {
                bail!("the profile has no skill '{name}'");
            }
        }
        self.skills = skills;
        Ok(())
    }

    /// Sets it to `to`, its tools and skills checked as [`DraftSources::set_mcp`] and
    /// [`DraftSources::set_skills`] check them. Refused, changing nothing, as they refuse.
    pub(super) fn set(&mut self, profile: &Profile, to: Self) -> Result<()> {
        let mut set = self.clone();
        set.set_mcp(profile, to.mcp)?;
        set.set_skills(profile, &to.skills)?;
        *self = Self {
            memory: to.memory,
            knowledge: to.knowledge,
            other: to.other,
            ..set
        };
        Ok(())
    }

    /// The MCP servers drafts may call now, each with only its tools that are on, and each
    /// tool that is on with why drafts can't use it, if they can't: its server isn't set up
    /// any more, is paused, or doesn't let tasks call it, or `profile`'s servers can't be read.
    pub fn tools(&self, profile: &Profile) -> (BTreeMap<String, McpServer>, Vec<PickedTool>) {
        if self.mcp.is_empty() {
            return (BTreeMap::new(), Vec::new());
        }
        let (servers, why) = match profile.shares() {
            Ok(shares) => (
                mcp_servers_of(&self.mcp, &shares),
                "its server isn't set up, is paused, or doesn't let tasks call it".to_owned(),
            ),
            Err(e) => (
                BTreeMap::new(),
                format!("the MCP settings couldn't be read: {e:#}"),
            ),
        };
        let mut picked = Vec::new();
        for (server, tools) in &self.mcp {
            for tool in tools {
                let usable = servers
                    .get(server)
                    .is_some_and(|server| server.tools.contains(tool));
                picked.push(PickedTool {
                    server: server.clone(),
                    tool: tool.clone(),
                    why: (!usable).then(|| why.clone()),
                });
            }
        }
        (servers, picked)
    }

    /// Each skill that is on, with why drafts can't use it, if they can't: `profile` doesn't
    /// have it any more, or it can't be read.
    pub fn picked_skills(&self, profile: &Profile) -> Vec<PickedSkill> {
        let store = profile.skills();
        self.skills
            .iter()
            .map(|name| PickedSkill {
                name: name.clone(),
                why: match store.has(name) {
                    Ok(true) => None,
                    Ok(false) => Some("the profile no longer has it".to_owned()),
                    Err(e) => Some(format!("it couldn't be read: {e:#}")),
                },
            })
            .collect()
    }

    /// It in words, as `proofkin standin show` prints it.
    pub fn describe(&self) -> String {
        let state = |on: bool| if on { "on" } else { "off" };
        let tools: Vec<String> = self
            .mcp
            .iter()
            .map(|(server, tools)| format!("{server} ({})", tools.join(", ")))
            .collect();
        format!(
            "may use memory: {}; knowledge base: {}; tools: {}; skills: {}",
            state(self.uses_memory()),
            state(self.uses_knowledge()),
            or_none(&tools),
            or_none(&self.skills)
        )
    }
}

/// What a draft of the answer to one question may use besides the thread and the question's
/// topic (see [`StandIn::draft_sources_for`]).
#[derive(Debug, Clone, Default)]
pub struct Allowed {
    /// Whether it may use the owner's memory.
    pub memory: bool,
    /// Whether it may use the knowledge base. Content whose sensitivity labels the askers may
    /// not get (see [`StandIn::labels`]) stays out all the same.
    pub knowledge: bool,
    /// The MCP servers it may call, each with only the tools that are on.
    pub mcp: BTreeMap<String, McpServer>,
    /// The skills it may follow.
    pub skills: Vec<String>,
    /// Each source that is on, for **Context…** to list, with why this draft goes without it,
    /// if it does. A source that is off isn't listed.
    pub sources: Vec<Source>,
}

/// Why a draft uses none of them where rule 6 took the message.
pub(super) const OUTSIDE: &str =
    "people outside the stand-in's audience asked the question or can read the answer";

impl StandIn {
    /// What a draft of the answer to the question of `entry` may use of `profile` besides the
    /// thread and the question's topic: the sources the owner turned on, that can still be
    /// used. None where people outside the stand-in's audience asked the question or can read
    /// the answer (rule 6), as with the topics.
    pub fn draft_sources_for(&self, profile: &Profile, entry: &Entry) -> Allowed {
        let set = &self.draft_sources;
        let outside = (entry.rule == RULE_AUDIENCE).then(|| OUTSIDE.to_owned());
        let mut sources = Vec::new();
        let mut list = |key: String, kind: Kind, label: String, why: Option<String>| {
            sources.push(Source {
                key,
                kind,
                label,
                on: true,
                default_on: true,
                why: outside.clone().or(why),
            });
        };
        if set.uses_memory() {
            list(MEMORY.into(), Kind::Memory, "Your memory".into(), None);
        }
        if set.uses_knowledge() {
            let label = "Your knowledge base".to_owned();
            list(KNOWLEDGE.into(), Kind::Knowledge, label, None);
        }
        let (mcp, tools) = set.tools(profile);
        for PickedTool { server, tool, why } in tools {
            let label = format!("Tool {tool} of {server}");
            list(tool_key(&server, &tool), Kind::Tool, label, why);
        }
        let mut skills = Vec::new();
        for PickedSkill { name, why } in set.picked_skills(profile) {
            if why.is_none() {
                skills.push(name.clone());
            }
            list(skill_key(&name), Kind::Skill, format!("Skill {name}"), why);
        }
        if outside.is_some() {
            return Allowed {
                sources,
                ..Allowed::default()
            };
        }
        Allowed {
            memory: set.uses_memory(),
            knowledge: set.uses_knowledge(),
            mcp,
            skills,
            sources,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::standin::tests::{mcp, profile_with_topics, strings};

    /// The log's entry of a question the rule `rule` decided.
    fn asked(rule: u8) -> Entry {
        serde_json::from_value(json!({
            "id": "a1a1a1a1", "at": 1, "asker": { "id": "megan@contoso.com", "name": "Megan" },
            "where": "19:a@thread.v2", "question": "When does it ship?",
            "decision": "take-message", "rule": rule, "reason": "no answer",
        }))
        .unwrap()
    }

    fn listed(allowed: &Allowed) -> Vec<(&str, bool)> {
        let sources = allowed.sources.iter();
        sources
            .map(|source| (source.key.as_str(), source.why.is_none()))
            .collect()
    }

    /// Unset, drafts may use the memory and the knowledge base, and no tool or skill, and the
    /// file keeps nothing of it.
    #[test]
    fn memory_and_the_knowledge_base_start_on_and_tools_and_skills_off() {
        let root = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(root.path());
        let standin = StandIn::default();

        let allowed = standin.draft_sources_for(&profile, &asked(8));

        assert!(allowed.memory && allowed.knowledge);
        assert!(allowed.mcp.is_empty() && allowed.skills.is_empty());
        assert_eq!(listed(&allowed), [(MEMORY, true), (KNOWLEDGE, true)]);
        let saved = serde_json::to_value(&standin).unwrap();
        assert_eq!(saved.get("draft_sources"), None);
    }

    /// Each source is turned on or off by itself and stays so in the file: a draft gets only
    /// the tools and skills that are on, and one that is off isn't listed.
    #[test]
    fn a_draft_may_use_only_the_sources_that_are_on() {
        let root = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(root.path());
        let path = profile.standin_path();
        StandIn::update(&path, |standin| {
            let set = &mut standin.draft_sources;
            set.memory = Some(false);
            set.set_mcp(&profile, mcp(&["tickets=get_ticket", "team-wiki=search"]))?;
            set.set_skills(&profile, &strings(&["release-notes"]))
        })
        .unwrap();

        let standin = StandIn::load(&path).unwrap();
        let allowed = standin.draft_sources_for(&profile, &asked(8));
        assert!(!allowed.memory && allowed.knowledge);
        assert_eq!(allowed.mcp["tickets"].tools, ["get_ticket"]);
        assert_eq!(allowed.mcp["team-wiki"].tools, ["search"]);
        assert_eq!(allowed.skills, ["release-notes"]);
        assert_eq!(
            listed(&allowed),
            [
                (KNOWLEDGE, true),
                ("tool:team-wiki/search", true),
                ("tool:tickets/get_ticket", true),
                ("skill:release-notes", true),
            ]
        );

        let mut off = standin.draft_sources.clone();
        off.knowledge = Some(false);
        off.set_mcp(&profile, [("tickets".to_owned(), Vec::new())].into())
            .unwrap();
        off.set_skills(&profile, &[]).unwrap();
        let standin = StandIn {
            draft_sources: off,
            ..standin
        };
        let allowed = standin.draft_sources_for(&profile, &asked(8));
        assert!(!allowed.memory && !allowed.knowledge);
        assert!(allowed.mcp.is_empty() && allowed.skills.is_empty());
        assert!(allowed.sources.is_empty());
    }

    /// Work IQ, a server or skill the profile doesn't have, all of a server's tools at once
    /// and a tool the server doesn't allow can't be turned on, and nothing changes.
    #[test]
    fn a_tool_or_skill_a_draft_may_not_use_cannot_be_turned_on() {
        let root = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(root.path());
        let mut set = DraftSources::default();
        for (tools, why) in [
            ("workiq=fetch", "it is Work IQ"),
            ("crm=search", "has no MCP server 'crm'"),
            ("team-wiki=*", "one by one"),
            ("tickets=delete_ticket", "doesn't let tasks call"),
        ] {
            let refused = set.set_mcp(&profile, mcp(&[tools])).unwrap_err();
            assert!(refused.to_string().contains(why), "{tools}: {refused:#}");
        }
        let refused = set.set_skills(&profile, &strings(&["no-such-skill"]));
        assert!(refused.unwrap_err().to_string().contains("no-such-skill"));
        assert_eq!(set, DraftSources::default());
    }

    /// A tool whose server was paused and a skill that was removed since they were turned on
    /// aren't among what a draft may use, and are listed with why. They don't keep the owner
    /// from turning on another tool.
    #[test]
    fn a_tool_or_skill_that_went_is_withheld_with_why() {
        let root = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(root.path());
        profile
            .skills()
            .add("team-notes", "Keep them short.")
            .unwrap();
        let mut standin = StandIn::default();
        let set = &mut standin.draft_sources;
        set.set_mcp(&profile, mcp(&["tickets=get_ticket"])).unwrap();
        set.set_skills(&profile, &strings(&["team-notes"])).unwrap();
        profile
            .update_shares(|shares| {
                for share in &mut shares.shares {
                    if let Some(tickets) = share.mcp.get_mut("tickets") {
                        tickets.paused = true;
                    }
                }
                Ok(())
            })
            .unwrap();
        assert!(profile.skills().remove("team-notes").unwrap());

        let allowed = standin.draft_sources_for(&profile, &asked(8));
        assert!(allowed.mcp.is_empty() && allowed.skills.is_empty());
        assert_eq!(
            listed(&allowed)[2..],
            [
                ("tool:tickets/get_ticket", false),
                ("skill:team-notes", false),
            ]
        );

        profile
            .update_shares(|shares| {
                for share in &mut shares.shares {
                    share.mcp.remove("tickets");
                }
                Ok(())
            })
            .unwrap();
        let both = mcp(&["tickets=get_ticket", "team-wiki=search"]);
        standin.draft_sources.set_mcp(&profile, both).unwrap();
        let allowed = standin.draft_sources_for(&profile, &asked(8));
        assert_eq!(allowed.mcp.keys().collect::<Vec<_>>(), ["team-wiki"]);
    }

    /// Where people outside the audience asked or can read the answer (rule 6), a draft may
    /// use none of them, each listed with why.
    #[test]
    fn a_draft_for_people_outside_the_audience_may_use_none_of_them() {
        let root = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(root.path());
        let mut standin = StandIn::default();
        let set = &mut standin.draft_sources;
        set.set_mcp(&profile, mcp(&["tickets=get_ticket"])).unwrap();
        set.set_skills(&profile, &strings(&["release-notes"]))
            .unwrap();

        let allowed = standin.draft_sources_for(&profile, &asked(RULE_AUDIENCE));

        assert!(!allowed.memory && !allowed.knowledge);
        assert!(allowed.mcp.is_empty() && allowed.skills.is_empty());
        assert_eq!(allowed.sources.len(), 4);
        for source in &allowed.sources {
            assert_eq!(source.why.as_deref(), Some(OUTSIDE), "{}", source.key);
        }
    }
}
