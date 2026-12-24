//! The topics the stand-in answers from: what each covers, its knowledge, skills and MCP
//! tools, who knows it, how they are checked against the profile, and whether the sensitivity
//! labels allow their knowledge.

use super::*;

/// A topic the stand-in answers from: what it covers, the topics of the profile's knowledge
/// base it answers from, the skills and the MCP tools it may use, whether it answers or only
/// takes messages, and who knows it. [`StandIn::add_topic`] adds one after checking it
/// against the profile (see [`Topic::check`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Topic {
    /// Its name.
    pub name: String,
    /// What it covers, in the owner's words (`--about`): topic routing reads it.
    pub description: String,
    /// The topics of the profile's knowledge base it answers from, named one by one.
    pub knowledge: Vec<String>,
    /// The skills it may use.
    #[serde(default)]
    pub skills: Vec<String>,
    /// The MCP tools it may use: servers the profile configured, each with the tools named
    /// one by one. It offers nothing else from these servers (see [`Topic::mcp_servers`]).
    #[serde(default)]
    pub mcp: BTreeMap<String, Vec<String>>,
    /// Whether it answers or only takes messages.
    #[serde(default)]
    pub mode: TopicMode,
    /// Who knows the topic: the person an answer that covers only part of a question names
    /// for the rest, as askers see their name (see [`Topic::with_expert`]); none: the
    /// escalation contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expert: Option<String>,
    /// The score from which an answer from the topic is posted (see
    /// [`confidence::Applied`]); none: the default, unless the place sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_at: Option<u8>,
    /// The score from which an answer from the topic waits as a draft for the owner, below
    /// post-at; none: the default, unless the place sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_at: Option<u8>,
    /// How long its knowledge counts as fresh, in days, for the confidence score's sources
    /// signal; none: [`confidence::DEFAULT_FRESH_DAYS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_days: Option<u32>,
    /// The tone the writing step writes its replies in, where the place sets none (see
    /// [`writing::AppliedTone`]); none: professional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<writing::Tone>,
    /// The owner's style note for its replies, one line of at most
    /// [`writing::MAX_STYLE_CHARS`] characters; none without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Its sources (see [`sources`]): files, links and Microsoft 365 searches the owner
    /// added to it, each kept as a knowledge base topic it answers from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<sources::Source>,
    /// Fields this version doesn't know, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// The most characters a topic's expert's name has.
pub const MAX_EXPERT_CHARS: usize = 100;

/// Why a topic with no knowledge and no sources only takes messages (see
/// [`Topic::has_nothing_to_answer_from`]).
pub const NOTHING_YET: &str = "it has no knowledge or sources yet";

/// Where a topic is added or changed from, which decides how its checks word a refusal and
/// whether it may have no knowledge yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The command line: refusals name its options and commands, like `--knowledge`, and a
    /// topic names the knowledge base topics it answers from.
    Cli,
    /// The web UI's Topics tab: refusals name no option or command, and a topic may have no
    /// knowledge and no sources yet, so that it can be added before its sources (see
    /// [`Topic::has_nothing_to_answer_from`]).
    Web,
}

/// Whether a topic answers or only takes messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum TopicMode {
    /// It answers from the topic.
    #[default]
    Answer,
    /// It only takes messages for you.
    TakeMessage,
}

impl TopicMode {
    /// The mode in words.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Answer => "answer: it answers from the topic",
            Self::TakeMessage => "take-message: it only takes messages for you",
        }
    }
}

impl Topic {
    /// A topic called `name` that covers `about`, answering from the knowledge base topics
    /// `knowledge`, with the skills `skills`, the MCP tools `mcp` names (each
    /// `server=tool1,tool2`, see [`parse_mcp`]) and the mode `mode`. Names are trimmed, and
    /// empty ones left out; nothing is checked against the profile yet (see
    /// [`Topic::check`]).
    pub fn new(
        name: &str,
        about: &str,
        knowledge: &[String],
        skills: &[String],
        mcp: &[String],
        mode: TopicMode,
    ) -> Result<Self> {
        Ok(Self::of(
            name,
            about,
            knowledge,
            skills,
            parse_mcp(mcp)?,
            mode,
        ))
    }

    /// [`Topic::new`] with the MCP tools given as a map from each server to its tools, as the
    /// web UI sends them: servers and tools are trimmed, each tool kept once, and the tools
    /// of servers that are the same once trimmed put together.
    pub fn of(
        name: &str,
        about: &str,
        knowledge: &[String],
        skills: &[String],
        mcp: BTreeMap<String, Vec<String>>,
        mode: TopicMode,
    ) -> Self {
        Self {
            name: name.trim().to_owned(),
            description: about.trim().to_owned(),
            knowledge: names(knowledge),
            skills: names(skills),
            mcp: trimmed_mcp(mcp),
            mode,
            expert: None,
            post_at: None,
            draft_at: None,
            fresh_days: None,
            tone: None,
            style: None,
            sources: Vec::new(),
            other: Map::new(),
        }
    }

    /// The topic with `tone` and the style note `style`, trimmed, for its replies: none, or
    /// an empty note, for none. [`Topic::check`] refuses a note of more than one line or
    /// longer than [`writing::MAX_STYLE_CHARS`] characters.
    pub fn with_tone(mut self, tone: Option<writing::Tone>, style: &str) -> Self {
        self.tone = tone;
        let style = style.trim();
        self.style = (!style.is_empty()).then(|| style.to_owned());
        self
    }

    /// The tone the topic sets, with its style note, if it sets either.
    pub fn tone_set(&self) -> Option<writing::ToneSet> {
        writing::ToneSet::of(self.tone, self.style.as_deref())
    }

    /// The topic with the thresholds `thresholds` (see [`confidence::Applied`]) and its
    /// knowledge fresh for `fresh_days` days (none: the default). [`Topic::check`] refuses
    /// thresholds above 100 or crossed, and a freshness of 0 days or more than
    /// [`confidence::MAX_FRESH_DAYS`].
    pub fn with_confidence(
        mut self,
        thresholds: confidence::Thresholds,
        fresh_days: Option<u32>,
    ) -> Self {
        self.post_at = thresholds.post_at;
        self.draft_at = thresholds.draft_at;
        self.fresh_days = fresh_days;
        self
    }

    /// The thresholds the topic sets.
    pub fn thresholds(&self) -> confidence::Thresholds {
        confidence::Thresholds {
            post_at: self.post_at,
            draft_at: self.draft_at,
        }
    }

    /// How long its knowledge counts as fresh, in days.
    pub fn fresh_days(&self) -> u32 {
        self.fresh_days.unwrap_or(confidence::DEFAULT_FRESH_DAYS)
    }

    /// The topic with `expert` as its expert, trimmed: the person an answer that covers only
    /// part of a question names for the rest. Empty: none, and the escalation contact is
    /// named instead. [`Topic::check`] refuses a name of more than one line or longer than
    /// [`MAX_EXPERT_CHARS`] characters.
    pub fn with_expert(mut self, expert: &str) -> Self {
        let expert = expert.trim();
        self.expert = (!expert.is_empty()).then(|| expert.to_owned());
        self
    }

    /// Fails, saying what is wrong, unless the topic can work with `profile`: its name is one
    /// a profile could have, but not `never` or `none` (see [`RESERVED_TOPIC_NAMES`]); it
    /// says what it covers in a line; it answers from topics of the profile's knowledge base,
    /// named one by one; its skills exist; each of its MCP servers is one the profile
    /// configured, but not `workiq` (which reads the owner's Microsoft 365), with the tools
    /// named one by one, each one the server lets tasks call; and its expert, if it has one,
    /// is a name on one line of at most [`MAX_EXPERT_CHARS`] characters.
    pub fn check(&self, profile: &Profile) -> Result<()> {
        self.check_via(profile, Via::Cli)
    }

    /// [`Topic::check`] for a topic added or changed `via` the command line or the web UI.
    pub fn check_via(&self, profile: &Profile, via: Via) -> Result<()> {
        self.check_fields_via(profile, via).map_err(|(_, e)| e)
    }

    /// [`Topic::check`], saying which of the topic's fields fails with the error: `name`,
    /// `about`, `knowledge`, `skills`, `mcp`, `expert`, `post_at`, `draft_at`, `fresh_days`
    /// or `style`.
    pub fn check_fields(
        &self,
        profile: &Profile,
    ) -> std::result::Result<(), (&'static str, anyhow::Error)> {
        self.check_fields_via(profile, Via::Cli)
    }

    /// [`Topic::check_fields`] for a topic added or changed `via` the command line or the web
    /// UI: from the web UI, no refusal names a command line option or command, and a topic
    /// with no knowledge passes (see [`Via::Web`]).
    pub fn check_fields_via(
        &self,
        profile: &Profile,
        via: Via,
    ) -> std::result::Result<(), (&'static str, anyhow::Error)> {
        self.check_name().map_err(|e| ("name", e))?;
        self.check_about(via).map_err(|e| ("about", e))?;
        self.check_knowledge(profile, via)
            .map_err(|e| ("knowledge", e))?;
        self.check_skills(profile, via).map_err(|e| ("skills", e))?;
        check_mcp_via(profile, &self.mcp, "topic", via).map_err(|e| ("mcp", e))?;
        self.check_expert().map_err(|e| ("expert", e))?;
        self.check_confidence()?;
        self.check_style().map_err(|e| ("style", e))
    }

    /// Whether the topic has nothing to answer from yet: no knowledge, no sources and no MCP
    /// tools, as a topic added from the web UI before its sources has. It only takes messages
    /// until it has some. A topic with MCP tools alone answers from what they return.
    pub fn has_nothing_to_answer_from(&self) -> bool {
        self.knowledge.is_empty() && self.sources.is_empty() && self.mcp.is_empty()
    }

    /// Fails unless each of the topic's skills exists: a built-in, profile or plugin skill.
    fn check_skills(&self, profile: &Profile, via: Via) -> Result<()> {
        let skills = profile.skills();
        for skill in &self.skills {
            match via {
                Via::Cli => {
                    skills.text(skill)?;
                }
                Via::Web => ensure!(
                    skills.has(skill)?,
                    "there is no skill '{skill}': no built-in, profile or plugin skill has that \
                     name"
                ),
            }
        }
        Ok(())
    }

    /// Fails unless the topic's style note, if it has one, is one line of at most
    /// [`writing::MAX_STYLE_CHARS`] characters.
    pub(super) fn check_style(&self) -> Result<()> {
        if let Some(style) = &self.style {
            writing::checked_style(style)?;
        }
        Ok(())
    }

    /// Fails, naming the field, unless the topic's thresholds are scores up to 100 with
    /// draft-at not above post-at, and its freshness is from 1 to
    /// [`confidence::MAX_FRESH_DAYS`] days.
    pub(super) fn check_confidence(
        &self,
    ) -> std::result::Result<(), (&'static str, anyhow::Error)> {
        if let Err(e) = self.thresholds().check() {
            let field = match self.post_at {
                Some(post_at) if post_at > 100 => "post_at",
                _ => "draft_at",
            };
            return Err((field, e));
        }
        if let Some(days) = self.fresh_days
            && !(1..=confidence::MAX_FRESH_DAYS).contains(&days)
        {
            let why = anyhow::anyhow!(
                "a topic's knowledge stays fresh from 1 to {} days, not {days}",
                confidence::MAX_FRESH_DAYS
            );
            return Err(("fresh_days", why));
        }
        Ok(())
    }

    /// Fails unless the topic's expert, if it has one, is a name on one line of at most
    /// [`MAX_EXPERT_CHARS`] characters.
    fn check_expert(&self) -> Result<()> {
        let Some(expert) = &self.expert else {
            return Ok(());
        };
        ensure!(
            !expert.trim().is_empty(),
            "give the expert's name, or leave it out for your escalation contact"
        );
        ensure!(
            !expert.chars().any(char::is_control),
            "an expert's name is one line of text"
        );
        let chars = expert.chars().count();
        ensure!(
            chars <= MAX_EXPERT_CHARS,
            "an expert's name has at most {MAX_EXPERT_CHARS} characters, not {chars}"
        );
        Ok(())
    }

    /// Fails unless the topic's name can be a file's and isn't one topic routing keeps.
    fn check_name(&self) -> Result<()> {
        let name = &self.name;
        ensure!(
            crate::profile::name_ok(name),
            "a topic's name is letters, digits, '-', '_' and '.', at most 64 characters and not \
             starting with '.', not {name:?}"
        );
        ensure!(
            !RESERVED_TOPIC_NAMES
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved)),
            "a topic can't be called '{name}': topic routing sends the questions no topic takes \
             to 'never' or 'none'"
        );
        Ok(())
    }

    /// Fails unless the topic says what it covers, in one line.
    fn check_about(&self, via: Via) -> Result<()> {
        let (say, one_line) = match via {
            Via::Cli => (
                "say what the topic covers with --about: topic routing reads it",
                "what a topic covers (--about) is one line of text",
            ),
            Via::Web => (
                "say what the topic covers: topic routing reads it",
                "what a topic covers is one line of text",
            ),
        };
        ensure!(!self.description.is_empty(), "{say}");
        ensure!(
            !self.description.chars().any(char::is_control),
            "{one_line}"
        );
        Ok(())
    }

    /// Fails unless the topic answers from topics of `profile`'s knowledge base, named one by
    /// one (`all` would give it every topic, also those added later). A topic that exists but
    /// can't be read passes here, so that the label check refuses it, saying why. Added `via`
    /// the web UI, a topic may have no knowledge yet.
    fn check_knowledge(&self, profile: &Profile, via: Via) -> Result<()> {
        ensure!(
            !self.knowledge.is_empty() || via == Via::Web,
            "name the knowledge base topics it answers from with --knowledge (see proofkin kb \
             list --profile {})",
            profile.name
        );
        let known = profile.knowledge().names();
        for topic in &self.knowledge {
            ensure!(
                topic != "all",
                "name the knowledge base topics it answers from one by one: 'all' would give it \
                 every topic"
            );
            if known.contains(topic) {
                continue;
            }
            match via {
                Via::Cli => bail!(
                    "the knowledge base has no topic '{topic}' (see proofkin kb list --profile {})",
                    profile.name
                ),
                Via::Web => bail!(
                    "the knowledge base has no topic '{topic}': pick one it has, or leave it out \
                     and give the topic sources"
                ),
            }
        }
        Ok(())
    }

    /// The MCP servers the topic offers, as `shares` configure them: each server it names,
    /// with only the tools it names that the server lets tasks call, and nothing else from
    /// that server. Work IQ is never offered, nor a server no longer configured, paused by
    /// its owner or with its plugin off, or left with no tools.
    pub fn mcp_servers(&self, shares: &ShareStore) -> BTreeMap<String, McpServer> {
        mcp_servers_of(&self.mcp, shares)
    }

    /// Why the topic's knowledge holds Microsoft 365 content that askers who may only get
    /// content with `labels` may not get, if it does: the first of its knowledge base topics
    /// in `kb` that holds content without label information, or with other labels, or that
    /// can't be read, which might hold anything. Knowledge that isn't Microsoft 365 content,
    /// or that `kb` no longer has, holds none.
    pub fn not_allowed(&self, kb: &KnowledgeBase, labels: &[String]) -> Option<NotAllowed> {
        self.knowledge
            .iter()
            .find_map(|knowledge| match kb.read_if_exists(knowledge) {
                Ok(Some(text)) => mark_not_allowed(knowledge, &parse_mark(&text)?, labels),
                Ok(None) => None,
                Err(error) => Some(NotAllowed::Unreadable {
                    knowledge: knowledge.clone(),
                    error: format!("{error:#}"),
                }),
            })
    }

    /// The topic as `proofkin standin topic list` prints it: its name and what it covers,
    /// then its mode, knowledge, skills and MCP tools, and its expert, when it has one.
    pub fn describe(&self) -> String {
        let tools = if self.mcp.is_empty() {
            "none".to_owned()
        } else {
            let servers: Vec<String> = self
                .mcp
                .iter()
                .map(|(server, tools)| format!("{server}: {}", or_none(tools)))
                .collect();
            servers.join("; ")
        };
        let mut text = format!("{}: {}\n", self.name, self.description);
        let mut rows = vec![
            ("mode", self.mode.describe().to_owned()),
            ("knowledge", or_none(&self.knowledge)),
            ("skills", or_none(&self.skills)),
            ("tools", tools),
        ];
        if let Some(expert) = &self.expert {
            rows.push(("expert", one_line(expert)));
        }
        if !self.thresholds().is_unset() {
            rows.push(("confidence", self.thresholds().describe()));
        }
        if let Some(days) = self.fresh_days {
            rows.push(("fresh", format!("{days} days")));
        }
        if let Some(tone) = self.tone_set() {
            rows.push(("tone", tone.describe()));
        }
        if !self.sources.is_empty() {
            let origins: Vec<String> = self.sources.iter().map(|s| s.origin.short()).collect();
            rows.push(("sources", origins.join("; ")));
        }
        for (field, value) in rows {
            text.push_str(&format!("  {field:<10} {value}\n"));
        }
        text
    }
}

/// The MCP tools `specs` name, each `server=tool1,tool2`: each server with its tools, trimmed
/// and each one once. A server given twice gets the tools of both; one given without tools
/// gets none, which [`Topic::check`] refuses.
pub fn parse_mcp(specs: &[String]) -> Result<BTreeMap<String, Vec<String>>> {
    parse_mcp_via(specs, Via::Cli)
}

/// [`parse_mcp`] for MCP tools given `via` the command line or the web UI, whose refusal
/// names no command line option.
pub fn parse_mcp_via(specs: &[String], via: Via) -> Result<BTreeMap<String, Vec<String>>> {
    let mut mcp: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for spec in specs {
        let (server, tools) = spec.split_once('=').unwrap_or((spec.as_str(), ""));
        let server = server.trim();
        if server.is_empty() {
            match via {
                Via::Cli => bail!(
                    "--mcp takes an MCP server and the tools the topic may use from it, like \
                     team-wiki=search_pages,get_page, not {spec:?}"
                ),
                Via::Web => bail!(
                    "name an MCP server and the tools the topic may use from it, like \
                     team-wiki=search_pages,get_page, not {spec:?}"
                ),
            }
        }
        let named = mcp.entry(server.to_owned()).or_default();
        for tool in tools.split(',').map(str::trim) {
            if !tool.is_empty() && !named.iter().any(|known| known == tool) {
                named.push(tool.to_owned());
            }
        }
    }
    Ok(mcp)
}

/// Fails unless each MCP server of `mcp` (each with the tools named for it) is one `profile`
/// configured, but not `workiq`, with the tools named one by one, each one the server lets
/// tasks call; `who` names what uses them ("topic", or an Inbox "handler", which picks its
/// tools as a topic does).
pub fn check_mcp(profile: &Profile, mcp: &BTreeMap<String, Vec<String>>, who: &str) -> Result<()> {
    check_mcp_via(profile, mcp, who, Via::Cli)
}

/// [`check_mcp`] for MCP tools picked `via` the command line or the web UI, whose refusals
/// name no command line option or command.
pub(super) fn check_mcp_via(
    profile: &Profile,
    mcp: &BTreeMap<String, Vec<String>>,
    who: &str,
    via: Via,
) -> Result<()> {
    if mcp.is_empty() {
        return Ok(());
    }
    let shares = profile.shares()?;
    for (server, tools) in mcp {
        let definition = configured(&shares, server);
        ensure!(
            !is_workiq(server, definition),
            "a {who} can't use the MCP server '{server}': it is Work IQ, which reads your \
             Microsoft 365, and what you can read isn't what askers may"
        );
        let Some(definition) = definition else {
            match via {
                Via::Cli => bail!(
                    "the profile has no MCP server '{server}' (see proofkin mcp list --profile {})",
                    profile.name
                ),
                Via::Web => bail!("the profile has no MCP server '{server}'"),
            }
        };
        let all = |tool: &String| tool == "*" || tool.eq_ignore_ascii_case("all");
        if tools.is_empty() || tools.iter().any(all) {
            match via {
                Via::Cli => bail!(
                    "name the tools the {who} may use from the MCP server '{server}' one by one, \
                     like --mcp {server}=search_pages,get_page, and pick ones that only read"
                ),
                Via::Web => bail!(
                    "name the tools the {who} may use from the MCP server '{server}' one by one, \
                     and pick ones that only read"
                ),
            }
        }
        for tool in tools {
            ensure!(
                valid_tool(tool),
                "{tool:?} can't be a tool of the MCP server '{server}': a tool's name is \
                 letters, digits, '_', '-' and '.'"
            );
            ensure!(
                definition.allows_tool(tool),
                "the MCP server '{server}' doesn't let tasks call '{tool}' (it allows: {})",
                definition.tools.join(", ")
            );
        }
    }
    Ok(())
}

/// The MCP servers `mcp` names, as `shares` configure them: each server, with only the tools
/// named for it that the server lets tasks call, and nothing else from that server. Work IQ
/// is never offered, nor a server no longer configured, paused by its owner or with its
/// plugin off, or left with no tools.
pub fn mcp_servers_of(
    mcp: &BTreeMap<String, Vec<String>>,
    shares: &ShareStore,
) -> BTreeMap<String, McpServer> {
    let mut servers = BTreeMap::new();
    for (name, tools) in mcp {
        let Some(definition) = configured(shares, name) else {
            continue;
        };
        if is_workiq(name, Some(definition)) || definition.paused || definition.plugin_off {
            continue;
        }
        let tools: Vec<String> = tools
            .iter()
            .filter(|tool| valid_tool(tool) && definition.allows_tool(tool))
            .cloned()
            .collect();
        if tools.is_empty() {
            continue;
        }
        let server = McpServer {
            tools,
            ..definition.clone()
        };
        servers.insert(name.clone(), server);
    }
    servers
}

/// `mcp`, each server and tool trimmed, each tool kept once, and the tools of servers that
/// are the same once trimmed put together, as [`Topic::of`] keeps them.
pub fn trimmed_mcp(mcp: BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    let mut servers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (server, tools) in mcp {
        let named = servers.entry(server.trim().to_owned()).or_default();
        for tool in names(&tools) {
            if !named.contains(&tool) {
                named.push(tool);
            }
        }
    }
    servers
}

/// `list` trimmed, without empty entries, and each entry once, in the order given.
pub(super) fn names(list: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in list {
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// `names` separated by commas, or "none".
pub(super) fn or_none(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

/// The definition of the MCP server called `name` in `shares`: the first shared folder's that
/// configures one.
fn configured<'a>(shares: &'a ShareStore, name: &str) -> Option<&'a McpServer> {
    shares.shares.iter().find_map(|share| share.mcp.get(name))
}

/// Whether the MCP server called `name`, configured as `definition`, is Work IQ.
fn is_workiq(name: &str, definition: Option<&McpServer>) -> bool {
    name.eq_ignore_ascii_case(crate::workiq::gateway::SERVER)
        || definition.is_some_and(|server| server.workiq)
}

/// The command that adds a topic to the stand-in of the profile called `profile`.
pub(super) fn add_topic_command(profile: &str) -> String {
    format!(
        "proofkin standin topic add <name> --about \"<what it covers>\" --knowledge <topics> \
         --profile {profile}"
    )
}

/// What `show` and the web UI say while the agent should poll (see [`StandIn::should_poll`])
/// when `profile`'s agent isn't running as its sign-in service, since the stand-in answers
/// only while an agent runs (see docs/stand-in.md, "Hosting an always-on stand-in"): how to
/// install it, or to check it once it is installed. Nothing when it runs.
pub fn hosting_warning(profile: &Profile) -> Option<String> {
    let name = &profile.name;
    let fix = match crate::service::supervised(profile) {
        Ok(true) => return None,
        Ok(false) if crate::service::configured(profile) => format!(
            "its sign-in service is installed but isn't running; to check it: proofkin service \
             status --profile {name}"
        ),
        Ok(false) => format!(
            "to run it as a sign-in service, on a machine that stays on: proofkin service \
             install --profile {name} -- --ui"
        ),
        Err(e) => format!("whether it runs as a sign-in service couldn't be checked: {e:#}"),
    };
    Some(format!(
        "the stand-in is on and you are away, but the agent isn't running as a sign-in service, \
         so it answers only while an agent you started yourself runs, and stops when you sign \
         out or the machine sleeps, restarts or turns off; {fix} (see Hosting an always-on \
         stand-in in docs/stand-in.md)"
    ))
}

/// Why a topic's knowledge holds, or might hold, Microsoft 365 content the stand-in's askers
/// may not get (see [`Topic::not_allowed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAllowed {
    /// A knowledge base topic holds content without label information (`unknown`): its
    /// sensitivity isn't known, so no labels allow it.
    NoLabelInformation {
        /// The knowledge base topic.
        knowledge: String,
    },
    /// A knowledge base topic holds content with labels the stand-in doesn't allow.
    Labels {
        /// The knowledge base topic.
        knowledge: String,
        /// Those labels (`unlabeled` for content without a label).
        labels: Vec<String>,
    },
    /// A knowledge base topic exists but couldn't be read (it isn't a file or isn't UTF-8,
    /// say): it might hold any content, so no labels allow it.
    Unreadable {
        /// The knowledge base topic.
        knowledge: String,
        /// Why it couldn't be read.
        error: String,
    },
}

impl NotAllowed {
    /// What the knowledge holds, or why it counts as holding content askers may not get, in
    /// words.
    pub fn describe(&self) -> String {
        match self {
            Self::NoLabelInformation { knowledge } => format!(
                "the knowledge base topic '{knowledge}' holds Microsoft 365 content without label \
                 information (its sensitivity isn't known) that the stand-in's askers may not get"
            ),
            Self::Labels { knowledge, labels } => format!(
                "the knowledge base topic '{knowledge}' holds Microsoft 365 content (labels: {}) \
                 that the stand-in's askers may not get",
                labels.join(", ")
            ),
            Self::Unreadable { knowledge, error } => format!(
                "the knowledge base topic '{knowledge}' couldn't be read ({error}), so it counts \
                 as holding content the stand-in's askers may not get"
            ),
        }
    }
}

/// Why the Microsoft 365 content of the knowledge base topic `knowledge`, marked with the
/// labels `mark`, may not go to askers who may only get content with `labels`, if it may not.
/// Content without label information (`unknown`) never may; names compare without case.
pub(super) fn mark_not_allowed(
    knowledge: &str,
    mark: &[String],
    labels: &[String],
) -> Option<NotAllowed> {
    if mark
        .iter()
        .any(|label| label.trim().eq_ignore_ascii_case(UNKNOWN))
    {
        return Some(NotAllowed::NoLabelInformation {
            knowledge: knowledge.to_owned(),
        });
    }
    let allowed = |label: &String| {
        labels
            .iter()
            .any(|name| name.trim().eq_ignore_ascii_case(label))
    };
    let outside: Vec<String> = labels_of_mark(mark)
        .into_iter()
        .filter(|label| !allowed(label))
        .collect();
    if outside.is_empty() {
        None
    } else {
        Some(NotAllowed::Labels {
            knowledge: knowledge.to_owned(),
            labels: outside,
        })
    }
}

/// `topic` as `topic list` and `show` print it (see [`Topic::describe`]), with a warning when
/// it has nothing to answer from yet (see [`Topic::has_nothing_to_answer_from`]), or when its
/// knowledge in `kb` holds Microsoft 365 content without label information or with labels
/// other than `labels`, or can't be read: it only takes messages.
pub(super) fn describe_topic(topic: &Topic, kb: &KnowledgeBase, labels: &[String]) -> String {
    let mut text = topic.describe();
    let why = if topic.has_nothing_to_answer_from() {
        Some(NOTHING_YET.to_owned())
    } else {
        topic.not_allowed(kb, labels).map(|why| why.describe())
    };
    if let Some(why) = why {
        let field = "warning";
        text.push_str(&format!("  {field:<10} it only takes messages: {why}\n"));
    }
    text
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{marked, mcp, profile_with_topics, strings, topic};
    use super::*;

    /// Adding a topic is refused, saying what is wrong, and changes nothing: knowledge that
    /// isn't a topic of the profile's knowledge base (named exactly), `all` or none; a skill
    /// that doesn't exist; an MCP server the profile doesn't have, or Work IQ; an MCP server
    /// without its tools named one by one (none, `*` or `all`); a tool the server doesn't let
    /// tasks call, or one that can't be a tool's name; a name a profile couldn't have, or
    /// `never` or `none`, which topic routing keeps for itself; and no description, or one of
    /// more than one line.
    #[test]
    fn a_topic_refuses_what_the_profile_does_not_have() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut standin = StandIn::default();
        standin.add_topic(&profile, topic("questions")).unwrap();
        // Each refused topic would replace that one, and has one field changed.
        let refused = |field: &str, value: &str| -> String {
            let mut wrong = topic("Questions");
            match field {
                "name" => wrong.name = value.to_owned(),
                "about" => wrong.description = value.to_owned(),
                "knowledge" => wrong.knowledge = names(&strings(&[value])),
                "skills" => wrong.skills = names(&strings(&[value])),
                _ => wrong.mcp = mcp(&[value]),
            }
            let mut changed = standin.clone();
            let error = changed.add_topic(&profile, wrong).unwrap_err();
            assert_eq!(changed, standin, "{field} {value:?}");
            error.to_string()
        };

        let kb = "(see proofkin kb list --profile alice)";
        assert_eq!(
            refused("knowledge", "payroll"),
            format!("the knowledge base has no topic 'payroll' {kb}")
        );
        assert_eq!(
            refused("knowledge", "Payments-Release"),
            format!("the knowledge base has no topic 'Payments-Release' {kb}")
        );
        assert_eq!(
            refused("knowledge", "all"),
            "name the knowledge base topics it answers from one by one: 'all' would give it \
             every topic"
        );
        assert_eq!(
            refused("knowledge", " "),
            format!("name the knowledge base topics it answers from with --knowledge {kb}")
        );
        assert_eq!(
            refused("skills", "release-notez"),
            "there is no skill 'release-notez': no built-in, profile or plugin skill has that \
             name (see proofkin skill list)"
        );

        assert_eq!(
            refused("mcp", "wiki=search_pages"),
            "the profile has no MCP server 'wiki' (see proofkin mcp list --profile alice)"
        );
        for server in ["workiq", "WorkIQ"] {
            assert_eq!(
                refused("mcp", &format!("{server}=search")),
                format!(
                    "a topic can't use the MCP server '{server}': it is Work IQ, which reads \
                     your Microsoft 365, and what you can read isn't what askers may"
                )
            );
        }
        let one_by_one = "name the tools the topic may use from the MCP server 'team-wiki' one \
                          by one, like --mcp team-wiki=search_pages,get_page, and pick ones \
                          that only read";
        for tools in ["team-wiki", "team-wiki=", "team-wiki=*", "team-wiki=All"] {
            assert_eq!(refused("mcp", tools), one_by_one, "{tools}");
        }
        assert_eq!(
            refused("mcp", "tickets=get_ticket,close_ticket"),
            "the MCP server 'tickets' doesn't let tasks call 'close_ticket' (it allows: \
             get_ticket, search_tickets)"
        );
        assert_eq!(
            refused("mcp", "team-wiki=get page"),
            "\"get page\" can't be a tool of the MCP server 'team-wiki': a tool's name is \
             letters, digits, '_', '-' and '.'"
        );

        for name in ["never", "None"] {
            assert_eq!(
                refused("name", name),
                format!(
                    "a topic can't be called '{name}': topic routing sends the questions no \
                     topic takes to 'never' or 'none'"
                )
            );
        }
        for name in ["pay roll", "", ".hidden"] {
            assert_eq!(
                refused("name", name),
                format!(
                    "a topic's name is letters, digits, '-', '_' and '.', at most 64 \
                     characters and not starting with '.', not {name:?}"
                )
            );
        }
        assert_eq!(
            refused("about", ""),
            "say what the topic covers with --about: topic routing reads it"
        );
        assert_eq!(
            refused("about", "two\nlines"),
            "what a topic covers (--about) is one line of text"
        );
        assert_eq!(standin.topics, [topic("questions")]);
    }

    /// A topic with no knowledge and no sources yet, as the web UI adds one before its
    /// sources, only takes messages until it has some: `topic list` and `show` say so. Its
    /// stored form says it has no knowledge, and loading it again gives the same topic.
    #[test]
    fn a_topic_with_no_knowledge_or_sources_yet_only_takes_messages() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let guides = Topic::of(
            "tsg-guides",
            "Troubleshooting guides",
            &[],
            &[],
            BTreeMap::new(),
            TopicMode::Answer,
        );
        let mut standin = StandIn::default();
        assert!(!standin.add_topic_via(&profile, guides, Via::Web).unwrap());
        let added = &standin.topics[0];
        assert!(added.has_nothing_to_answer_from());
        let warning = "  warning    it only takes messages: it has no knowledge or sources yet\n";
        let listed = standin.describe_topics(&profile);
        assert!(listed.ends_with(warning), "{listed}");
        assert!(listed.contains("  knowledge  none\n"), "{listed}");
        let shown = standin.describe(&profile);
        assert!(shown.contains(&format!("    {warning}")), "{shown}");
        let json = serde_json::to_value(added).unwrap();
        assert_eq!(json["knowledge"], json!([]));
        assert_eq!(json.get("sources"), None);
        assert_eq!(&serde_json::from_value::<Topic>(json).unwrap(), added);
        assert!(!topic("payments").has_nothing_to_answer_from());
        let tools = Topic {
            knowledge: Vec::new(),
            mcp: mcp(&["tickets=get_ticket"]),
            ..topic("tickets")
        };
        assert!(!tools.has_nothing_to_answer_from());
    }

    /// From the web UI, a topic's refusals name no command line option or command, and a
    /// topic may have no knowledge yet; from the command line, the same topics are refused in
    /// the command line's words, and a topic with no knowledge is refused with `--knowledge`.
    #[test]
    fn a_topics_refusals_from_the_web_ui_name_no_cli_option_while_the_cli_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        marked(&profile, "launch", &["Confidential"]);
        let with = |field: &str, value: &str| -> Topic {
            let mut wrong = topic("questions");
            match field {
                "about" => wrong.description = value.to_owned(),
                "knowledge" => wrong.knowledge = names(&strings(&[value])),
                "skills" => wrong.skills = strings(&[value]),
                _ => wrong.mcp = mcp(&[value]),
            }
            wrong
        };
        let refusal = |topic: &Topic, via: Via| -> (&'static str, String) {
            let (field, error) = topic.check_fields_via(&profile, via).unwrap_err();
            (field, error.to_string())
        };
        let cases = [
            (
                "knowledge",
                "payroll",
                "the knowledge base has no topic 'payroll': pick one it has, or leave it out and \
                 give the topic sources",
                "the knowledge base has no topic 'payroll' (see proofkin kb list --profile alice)",
            ),
            (
                "about",
                "",
                "say what the topic covers: topic routing reads it",
                "say what the topic covers with --about: topic routing reads it",
            ),
            (
                "about",
                "two\nlines",
                "what a topic covers is one line of text",
                "what a topic covers (--about) is one line of text",
            ),
            (
                "skills",
                "release-notez",
                "there is no skill 'release-notez': no built-in, profile or plugin skill has that \
                 name",
                "there is no skill 'release-notez': no built-in, profile or plugin skill has that \
                 name (see proofkin skill list)",
            ),
            (
                "mcp",
                "wiki=search_pages",
                "the profile has no MCP server 'wiki'",
                "the profile has no MCP server 'wiki' (see proofkin mcp list --profile alice)",
            ),
            (
                "mcp",
                "team-wiki=*",
                "name the tools the topic may use from the MCP server 'team-wiki' one by one, \
                 and pick ones that only read",
                "name the tools the topic may use from the MCP server 'team-wiki' one by one, \
                 like --mcp team-wiki=search_pages,get_page, and pick ones that only read",
            ),
        ];
        let no_cli = |error: &str| !error.contains("--") && !error.contains("proofkin");
        for (field, value, web, cli) in cases {
            let wrong = with(field, value);
            assert_eq!(
                refusal(&wrong, Via::Web),
                (field, web.to_owned()),
                "{value:?}"
            );
            assert!(no_cli(web), "{web}");
            assert_eq!(
                refusal(&wrong, Via::Cli),
                (field, cli.to_owned()),
                "{value:?}"
            );
        }

        let mut standin = StandIn::default();
        let launch = with("knowledge", "launch");
        let web = standin
            .add_topic_via(&profile, launch.clone(), Via::Web)
            .unwrap_err()
            .to_string();
        let allow = "the knowledge base topic 'launch' holds Microsoft 365 content (labels: \
                     Confidential) that the stand-in's askers may not get: the stand-in allows \
                     General, Public. Give the topic other knowledge, or allow those labels in \
                     Who and limits, under Sensitivity labels askers may get: General, Public, \
                     Confidential";
        assert_eq!(web, allow);
        let cli = standin.add_topic(&profile, launch).unwrap_err().to_string();
        assert!(
            cli.ends_with("proofkin standin labels General,Public,Confidential --profile alice"),
            "{cli}"
        );
        let spec = parse_mcp_via(&strings(&["=search_pages"]), Via::Web).unwrap_err();
        let spec = spec.to_string();
        assert_eq!(
            spec,
            "name an MCP server and the tools the topic may use from it, like \
             team-wiki=search_pages,get_page, not \"=search_pages\""
        );

        let empty = with("knowledge", " ");
        assert_eq!(empty.knowledge, Vec::<String>::new());
        assert!(empty.check_via(&profile, Via::Web).is_ok());
        let cli = empty.check(&profile).unwrap_err().to_string();
        assert_eq!(
            cli,
            "name the knowledge base topics it answers from with --knowledge (see proofkin kb \
             list --profile alice)"
        );
        assert!(standin.add_topic(&profile, empty).is_err());
        assert!(standin.topics.is_empty());
    }

    /// A topic with knowledge is kept as it was, whether added from the command line or the
    /// web UI: its stored form is the same, it reads back as the same topic, nothing warns
    /// that it only takes messages, and the web UI refuses what the command line refuses.
    #[test]
    fn a_topic_with_knowledge_is_kept_the_same_from_the_web_ui_and_the_cli() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let stored = json!({
            "name": "payments",
            "description": "The payments release",
            "knowledge": ["payments-release", "onboarding"],
            "skills": ["release-notes"],
            "mcp": { "tickets": ["get_ticket"] },
            "mode": "answer",
            "expert": "Megan Bowen",
            "later": "kept",
        });
        let old: Topic = serde_json::from_value(stored.clone()).unwrap();
        let mut from_cli = StandIn::default();
        from_cli.add_topic(&profile, old.clone()).unwrap();
        let mut from_web = StandIn::default();
        from_web
            .add_topic_via(&profile, old.clone(), Via::Web)
            .unwrap();
        assert_eq!(from_web, from_cli);
        assert_eq!(serde_json::to_value(&from_web.topics[0]).unwrap(), stored);
        assert!(!from_web.topics[0].has_nothing_to_answer_from());
        let listed = from_web.describe_topics(&profile);
        assert!(!listed.contains("warning"), "{listed}");

        for (field, value) in [("knowledge", "all"), ("name", "never"), ("expert", "a\nb")] {
            let mut wrong = old.clone();
            match field {
                "knowledge" => wrong.knowledge = strings(&[value]),
                "name" => wrong.name = value.to_owned(),
                _ => wrong.expert = Some(value.to_owned()),
            }
            let cli = wrong.check_fields(&profile).unwrap_err();
            let web = wrong.check_fields_via(&profile, Via::Web).unwrap_err();
            assert_eq!(
                (web.0, web.1.to_string()),
                (cli.0, cli.1.to_string()),
                "{field}"
            );
        }
    }

    /// A topic's expert is a person's name, trimmed, as askers see it: `topic list` shows it,
    /// and standin.json keeps it only when one is set; empty is none. A name of more than one
    /// line, or longer than 100 characters, is refused, naming the field, and changes nothing.
    #[test]
    fn a_topic_names_its_expert_on_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut standin = StandIn::default();
        let megan = topic("payments").with_expert("  Megan Bowen ");
        assert_eq!(megan.expert.as_deref(), Some("Megan Bowen"));
        standin.add_topic(&profile, megan).unwrap();
        let shown = standin.topics[0].describe();
        assert!(
            shown.ends_with("  tools      none\n  expert     Megan Bowen\n"),
            "{shown}"
        );
        let json = serde_json::to_value(&standin.topics[0]).unwrap();
        assert_eq!(json["expert"], json!("Megan Bowen"));
        let read: Topic = serde_json::from_value(json).unwrap();
        assert_eq!(read, standin.topics[0]);

        let no_one = topic("payments").with_expert(" ");
        assert_eq!(no_one.expert, None);
        assert_eq!(serde_json::to_value(&no_one).unwrap().get("expert"), None);
        assert!(
            !no_one.describe().contains("expert"),
            "{}",
            no_one.describe()
        );

        let long = "M".repeat(101);
        for (name, why) in [
            (
                "Megan\nBowen",
                "an expert's name is one line of text".to_owned(),
            ),
            (
                long.as_str(),
                "an expert's name has at most 100 characters, not 101".to_owned(),
            ),
        ] {
            let wrong = topic("payments").with_expert(name);
            let (field, error) = wrong.check_fields(&profile).unwrap_err();
            assert_eq!((field, error.to_string()), ("expert", why));
            let mut changed = standin.clone();
            assert!(changed.add_topic(&profile, wrong).is_err());
            assert_eq!(changed, standin, "{name:?}");
        }
    }

    /// A topic offers each MCP server it names with only the tools it names that the server
    /// lets tasks call, and nothing else from that server, also when the server lets tasks
    /// call all of its tools. It never offers Work IQ (by name or by its definition), nor a
    /// server the profile no longer has, has paused or whose plugin is off, or that is left
    /// with no tools.
    #[test]
    fn a_topic_offers_only_the_tools_named_for_each_server() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let mut shares = profile.shares().unwrap();
        let app = shares
            .shares
            .iter_mut()
            .find(|share| share.name == "app")
            .unwrap();
        app.mcp.insert("m365".into(), McpServer::workiq(Vec::new()));
        let questions = Topic {
            mcp: mcp(&[
                "team-wiki=search_pages,get_page",
                "tickets=get_ticket,close_ticket",
                "workiq=search",
                "m365=search",
                "gone=search",
            ]),
            ..topic("questions")
        };
        let offered = |shares: &ShareStore| -> Vec<String> {
            questions.mcp_servers(shares).into_keys().collect()
        };

        let servers = questions.mcp_servers(&shares);
        assert_eq!(offered(&shares), ["team-wiki", "tickets"]);
        let mut wiki = McpServer::remote("https://wiki.contoso.com/mcp", false);
        wiki.tools = strings(&["search_pages", "get_page"]);
        assert_eq!(servers["team-wiki"], wiki);
        let mut tickets = McpServer::local("tickets-mcp", Vec::new());
        tickets.tools = strings(&["get_ticket"]);
        assert_eq!(servers["tickets"], tickets);

        shares
            .edit_mcp("app", "team-wiki", |server| {
                server.paused = true;
                Ok(())
            })
            .unwrap();
        assert_eq!(offered(&shares), ["tickets"]);
        shares
            .edit_mcp("app", "tickets", |server| {
                server.plugin_off = true;
                Ok(())
            })
            .unwrap();
        assert!(offered(&shares).is_empty());
        shares
            .edit_mcp("app", "tickets", |server| {
                server.plugin_off = false;
                server.tools = strings(&["search_tickets"]);
                Ok(())
            })
            .unwrap();
        assert!(offered(&shares).is_empty());
    }

    /// `--mcp` takes an MCP server and the tools the topic may use from it,
    /// `server=tool1,tool2`: names are trimmed, each tool is kept once, a server given twice
    /// gets the tools of both, and one given without tools gets none (which adding the topic
    /// refuses). One without a server is refused.
    #[test]
    fn the_mcp_option_names_a_server_and_its_tools() {
        let specs = strings(&[
            " team-wiki = search_pages, get_page ",
            "tickets=get_ticket",
            "team-wiki=get_page,list_spaces,",
            "notes",
        ]);
        assert_eq!(
            serde_json::to_value(parse_mcp(&specs).unwrap()).unwrap(),
            json!({
                "team-wiki": ["search_pages", "get_page", "list_spaces"],
                "tickets": ["get_ticket"],
                "notes": []
            })
        );
        for wrong in ["=search_pages", " = get_page", ""] {
            let error = parse_mcp(&strings(&[wrong])).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "--mcp takes an MCP server and the tools the topic may use from it, like \
                     team-wiki=search_pages,get_page, not {wrong:?}"
                )
            );
        }
    }

    /// Adding a topic whose knowledge holds Microsoft 365 content with labels the stand-in
    /// doesn't allow is refused, whatever the topic's mode, naming the knowledge base topic
    /// and those labels and saying how to allow them; content without a label counts as
    /// `unlabeled`. Content without label information is refused whatever the labels. Labels
    /// compare without case, and knowledge that isn't Microsoft 365 content has none. A
    /// refusal changes nothing.
    #[test]
    fn a_topic_refuses_knowledge_with_labels_its_askers_may_not_get() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let launch = ["Confidential", "General", "Highly Confidential"];
        marked(&profile, "launch", &launch);
        marked(&profile, "notes", &[]);
        marked(&profile, "standup", &["General", "unknown"]);
        marked(&profile, "handbook", &["general", "PUBLIC"]);
        let from = |name: &str, knowledge: &[&str]| Topic {
            knowledge: strings(knowledge),
            ..topic(name)
        };
        let refused = |standin: &StandIn, wrong: Topic| -> String {
            let mut changed = standin.clone();
            let error = changed.add_topic(&profile, wrong).unwrap_err();
            assert_eq!(&changed, standin);
            error.to_string()
        };
        let mut standin = StandIn::default();
        standin.add_topic(&profile, topic("questions")).unwrap();

        let launch = from("launch", &["onboarding", "launch"]);
        let message = Topic {
            mode: TopicMode::TakeMessage,
            ..launch.clone()
        };
        for wrong in [launch, message] {
            assert_eq!(
                refused(&standin, wrong),
                "the knowledge base topic 'launch' holds Microsoft 365 content (labels: \
                 Confidential, Highly Confidential) that the stand-in's askers may not get: the \
                 stand-in allows General, Public. Give the topic other knowledge, or allow those \
                 labels with: proofkin standin labels \"General,Public,Confidential,Highly \
                 Confidential\" --profile alice"
            );
        }
        assert_eq!(
            refused(&standin, from("notes", &["notes"])),
            "the knowledge base topic 'notes' holds Microsoft 365 content (labels: unlabeled) \
             that the stand-in's askers may not get: the stand-in allows General, Public. Give \
             the topic other knowledge, or allow those labels with: proofkin standin labels \
             General,Public,unlabeled --profile alice"
        );
        let standup = "the knowledge base topic 'standup' holds Microsoft 365 content without \
                       label information (its sensitivity isn't known) that the stand-in's \
                       askers may not get. Give the topic other knowledge";
        assert_eq!(refused(&standin, from("standup", &["standup"])), standup);
        let handbook = from("handbook", &["handbook", "onboarding"]);
        standin.add_topic(&profile, handbook).unwrap();

        let wide = [
            "General",
            "Public",
            "Confidential",
            "Highly Confidential",
            "unlabeled",
        ];
        standin.set_labels(&strings(&wide)).unwrap();
        let launch = from("launch", &["launch", "notes"]);
        assert!(!standin.add_topic(&profile, launch).unwrap());
        let message = Topic {
            mode: TopicMode::TakeMessage,
            ..from("standup", &["standup"])
        };
        assert_eq!(refused(&standin, message), standup);
        let added: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(added, ["questions", "handbook", "launch"]);
    }

    /// Narrowing the labels keeps the topics, also those whose knowledge holds labels no
    /// longer allowed: they only take messages, and `topic list` and `show` say so and why.
    /// So does a topic whose knowledge has come to hold content without label information;
    /// widening the labels again lets the others answer.
    #[test]
    fn a_topic_whose_knowledge_the_labels_no_longer_allow_only_takes_messages() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let kb = profile.knowledge();
        marked(&profile, "launch", &["Confidential", "General"]);
        let mut standin = StandIn::default();
        let wide = strings(&["General", "Public", "Confidential"]);
        standin.set_labels(&wide).unwrap();
        let launch = Topic {
            knowledge: strings(&["launch"]),
            ..topic("launch")
        };
        standin.add_topic(&profile, launch).unwrap();
        standin.add_topic(&profile, topic("payments")).unwrap();
        assert!(standin.topics_not_allowed(&kb).is_empty());
        let listed = standin.describe_topics(&profile);
        assert!(!listed.contains("warning"), "{listed}");

        let narrow = strings(&["General", "Public"]);
        standin.set_labels(&narrow).unwrap();
        assert_eq!(standin.topics.len(), 2);
        let confidential = NotAllowed::Labels {
            knowledge: "launch".into(),
            labels: strings(&["Confidential"]),
        };
        assert_eq!(
            standin.topics_not_allowed(&kb),
            [(&standin.topics[0], confidential.clone())]
        );
        let warning = "  warning    it only takes messages: the knowledge base topic 'launch' \
                       holds Microsoft 365 content (labels: Confidential) that the stand-in's \
                       askers may not get\n";
        let launch = standin.topics[0].describe();
        let payments = standin.topics[1].describe();
        assert_eq!(
            standin.describe_topics(&profile),
            format!("profile 'alice': the stand-in has 2 topics\n{launch}{warning}{payments}")
        );
        let shown = standin.describe(&profile);
        let indented: String = format!("{launch}{warning}{payments}")
            .lines()
            .map(|line| format!("    {line}\n"))
            .collect();
        assert!(shown.contains(&indented), "{shown}");

        marked(&profile, "payments-release", &["unknown"]);
        let unknown = NotAllowed::NoLabelInformation {
            knowledge: "payments-release".into(),
        };
        assert_eq!(
            standin.topics_not_allowed(&kb),
            [
                (&standin.topics[0], confidential),
                (&standin.topics[1], unknown.clone()),
            ]
        );
        let no_information = "  warning    it only takes messages: the knowledge base topic \
                              'payments-release' holds Microsoft 365 content without label \
                              information (its sensitivity isn't known) that the stand-in's \
                              askers may not get\n";
        let listed = standin.describe_topics(&profile);
        let tail = format!("{payments}{no_information}");
        assert!(listed.ends_with(&tail), "{listed}");

        standin.set_labels(&wide).unwrap();
        assert_eq!(
            standin.topics_not_allowed(&kb),
            [(&standin.topics[1], unknown)]
        );
    }

    /// A topic can't answer from, or take messages about, a knowledge base topic that exists
    /// but can't be read (a directory in its place, or a file that isn't UTF-8), whatever the
    /// labels allow: it might hold any content. The refusal says that it couldn't be read and
    /// why, and changes nothing; once it can be read, the topic is added.
    #[test]
    fn a_topic_refuses_knowledge_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let kb = profile.knowledge();
        std::fs::create_dir(kb.dir().join("launch.md")).unwrap();
        std::fs::write(kb.dir().join("notes.md"), b"\xff\xfe\x80").unwrap();
        let mut standin = StandIn::default();
        let wide = strings(&["General", "Public", "Confidential", "unlabeled"]);
        standin.set_labels(&wide).unwrap();
        standin.add_topic(&profile, topic("payments")).unwrap();
        let from = |name: &str| Topic {
            knowledge: strings(&["onboarding", name]),
            ..topic(name)
        };

        for name in ["launch", "notes"] {
            let error = format!("{:#}", kb.read_if_exists(name).unwrap_err());
            assert!(!error.is_empty(), "{name}");
            let refusal = format!(
                "the knowledge base topic '{name}' couldn't be read ({error}), so it counts as \
                 holding content the stand-in's askers may not get. Try again once it can be \
                 read, or give the topic other knowledge"
            );
            let message = Topic {
                mode: TopicMode::TakeMessage,
                ..from(name)
            };
            for wrong in [from(name), message] {
                let mut changed = standin.clone();
                let refused = changed.add_topic(&profile, wrong).unwrap_err();
                assert_eq!(refused.to_string(), refusal);
                assert_eq!(changed, standin);
            }
        }

        std::fs::remove_dir(kb.dir().join("launch.md")).unwrap();
        marked(&profile, "launch", &["Confidential"]);
        kb.write("notes", "Meeting notes.", "").unwrap();
        for name in ["launch", "notes"] {
            assert!(!standin.add_topic(&profile, from(name)).unwrap());
        }
        let added: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(added, ["payments", "launch", "notes"]);
    }

    /// A topic whose knowledge base topic can no longer be read (a directory in its place, or
    /// a file that isn't UTF-8) counts as not allowed whatever the labels allow, since it
    /// might hold any content: it only takes messages, and `topic list` and `show` say so and
    /// why, until it can be read again.
    #[test]
    fn a_topic_whose_knowledge_cannot_be_read_only_takes_messages() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let kb = profile.knowledge();
        let mut standin = StandIn::default();
        standin.add_topic(&profile, topic("payments")).unwrap();
        let practices = Topic {
            knowledge: strings(&["onboarding", "team-practices"]),
            ..topic("practices")
        };
        standin.add_topic(&profile, practices).unwrap();
        let wide = strings(&["General", "Public", "Confidential", "unlabeled"]);
        standin.set_labels(&wide).unwrap();
        assert!(standin.topics_not_allowed(&kb).is_empty());

        let release = kb.dir().join("payments-release.md");
        std::fs::remove_file(&release).unwrap();
        std::fs::create_dir(&release).unwrap();
        std::fs::write(kb.dir().join("team-practices.md"), b"\xff\xfe\x80").unwrap();
        let why_unreadable = |knowledge: &str| {
            let error = format!("{:#}", kb.read_if_exists(knowledge).unwrap_err());
            assert!(!error.is_empty(), "{knowledge}");
            error
        };
        let directory = why_unreadable("payments-release");
        let not_utf8 = why_unreadable("team-practices");
        let unreadable = |knowledge: &str, error: &str| NotAllowed::Unreadable {
            knowledge: knowledge.to_owned(),
            error: error.to_owned(),
        };
        let release_knowledge = unreadable("payments-release", &directory);
        let practices_knowledge = unreadable("team-practices", &not_utf8);
        assert_eq!(
            standin.topics_not_allowed(&kb),
            [
                (&standin.topics[0], release_knowledge),
                (&standin.topics[1], practices_knowledge),
            ]
        );
        let warning = |knowledge: &str, error: &str| {
            format!(
                "  warning    it only takes messages: the knowledge base topic '{knowledge}' \
                 couldn't be read ({error}), so it counts as holding content the stand-in's \
                 askers may not get\n"
            )
        };
        let payments = standin.topics[0].describe();
        let practices = standin.topics[1].describe();
        let topics = format!(
            "{payments}{}{practices}{}",
            warning("payments-release", &directory),
            warning("team-practices", &not_utf8)
        );
        assert_eq!(
            standin.describe_topics(&profile),
            format!("profile 'alice': the stand-in has 2 topics\n{topics}")
        );
        let shown = standin.describe(&profile);
        let indented: String = topics.lines().map(|line| format!("    {line}\n")).collect();
        assert!(shown.contains(&indented), "{shown}");

        std::fs::remove_dir(&release).unwrap();
        for name in ["payments-release", "team-practices"] {
            kb.write(name, "It can be read again.", "").unwrap();
        }
        assert!(standin.topics_not_allowed(&kb).is_empty());
        let listed = standin.describe_topics(&profile);
        assert!(!listed.contains("warning"), "{listed}");
    }

    /// A topic whose knowledge base topic was removed holds nothing from it: once the
    /// knowledge base topic with labels the stand-in no longer allows is removed, the topic
    /// doesn't count as not allowed, and `topic list` and `show` give no warning.
    #[test]
    fn a_topic_whose_knowledge_was_removed_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile_with_topics(dir.path());
        let kb = profile.knowledge();
        marked(&profile, "launch", &["Confidential"]);
        let mut standin = StandIn::default();
        let wide = strings(&["General", "Public", "Confidential"]);
        standin.set_labels(&wide).unwrap();
        let launch = Topic {
            knowledge: strings(&["onboarding", "launch"]),
            ..topic("launch")
        };
        standin.add_topic(&profile, launch).unwrap();
        let narrow = strings(&["General", "Public"]);
        standin.set_labels(&narrow).unwrap();
        let confidential = NotAllowed::Labels {
            knowledge: "launch".into(),
            labels: strings(&["Confidential"]),
        };
        assert_eq!(
            standin.topics_not_allowed(&kb),
            [(&standin.topics[0], confidential)]
        );

        assert!(kb.remove("launch").unwrap());
        assert!(standin.topics_not_allowed(&kb).is_empty());
        let listed = standin.describe_topics(&profile);
        assert!(!listed.contains("warning"), "{listed}");
        let shown = standin.describe(&profile);
        assert!(!shown.contains("warning"), "{shown}");
    }
}
