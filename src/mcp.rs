//! MCP (Model Context Protocol) servers a folder's owner offers to peers' tasks:
//! a browser (e.g. Playwright), a docs or ticket system, an internal API. Each is
//! defined by the owner on a shared folder, like its checks, with:
//!
//! - how to start or reach it: a command (stdio) or an HTTP/SSE URL, with the
//!   environment variables or headers it needs (secrets stay on this machine);
//! - which of its tools a task may call (none listed: all);
//! - the least access a peer's task needs to use it (default `full`: a server
//!   runs with the owner's rights and may reach the network; the built-in ones and
//!   Work IQ, whose tools don't touch the folder's files, default to `read-only`).
//!
//! Peers learn only the names of the servers they may use. A task asks for them by
//! name (`mcp=browser` in a plan step); the worker refuses names the folder doesn't
//! offer or the peer's access doesn't allow, and the provider approves calls only
//! to those servers' allowed tools. Tool results are external content.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::llm::Access;
use crate::mcp_preset::McpPreset;
use crate::profile::MODEL_SHELL_VAR;

fn full() -> Access {
    Access::Full
}

fn is_full(access: &Access) -> bool {
    *access == Access::Full
}

/// The longest description of a server (peers see it).
pub const MAX_DESCRIPTION: usize = 200;

/// An MCP server definition (owner-only; never sent to peers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServer {
    /// Local server: the command to start (stdio transport).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Remote server: its URL (HTTP, or SSE with `sse`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sse: bool,
    /// The tools tasks may call; empty: all of the server's tools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// The least access a peer's task needs to use the server.
    #[serde(default = "full", skip_serializing_if = "is_full")]
    pub access: Access,
    /// The plugin template it was made from, if any (see [`McpTemplate`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<McpOrigin>,
    /// Paused by its owner: offered to no task until resumed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Its plugin is turned off: offered to no task until it is turned on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plugin_off: bool,
    /// On a digital worker: it is paused because its owner paused theirs, so it is offered again
    /// when they resume it (see [`crate::workers::follow`]). One paused on the worker isn't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused_by_owner: bool,
    /// As `paused_by_owner`, for its plugin.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plugin_off_by_owner: bool,
    /// What it is for, in the owner's words: peers see it with the name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Arguments (by position) filled in with a secret value: hidden in listings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_args: Vec<usize>,
    /// The URL was filled in with a secret value: only its host is shown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret_url: bool,
    /// Work IQ through this agent's gateway (see [`crate::workiq::gateway`]): it has no
    /// command or URL of its own; each task gets an address of its own on this machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workiq: bool,
    /// A Work IQ server whose gateway also offers Work IQ's change tools to a digital
    /// worker's task for its owner, each change waiting for the owner's sign-off (with the
    /// profile's `workiq changes on`; docs/work-iq.md, section 7).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
    /// How long the task's MCP client waits for one tool call, in seconds; none: its own
    /// default. Set for the step's checks and for Work IQ change calls waiting for sign-off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Rules on the arguments of its tools, checked before each call reaches the server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arg_rules: Vec<ArgRule>,
    /// The built-in server it was made from, if any (`--azure-data-explorer`, `--devbox`):
    /// it must stay what the preset makes (see [`McpPreset::check`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<McpPreset>,
    /// Other people's peers that may use it too, by allowlist name or `#squad`: the
    /// server runs with its owner's credentials, so it reaches only peers explicitly marked as
    /// the owner's own, or on the owner's GitHub account, unless named here (see
    /// [`crate::shares::mcp_usable_by`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<String>,
    /// On a digital worker: the folder of its owner's whose offer it was given from. The
    /// worker's tasks get no more of it than that folder offers when they start (see
    /// [`McpServer::within`]). None: it was set up on the worker itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_from: Option<String>,
}

/// A rule on one argument of one of a server's tools, checked before a call reaches the
/// server (`--allow-arg`, `--deny-arg`, `--deny-arg-prefix`). A tool's rules must all hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum ArgRule {
    /// A call is allowed only when `arg` is present, a string, and, trimmed, exactly one
    /// of `values`.
    Allow {
        tool: String,
        arg: String,
        values: Vec<String>,
    },
    /// A call is refused when `arg`, trimmed and past leading blank lines and lines that
    /// start with `//`, starts with `prefix` (regardless of case), or isn't a string.
    DenyPrefix {
        tool: String,
        arg: String,
        prefix: String,
    },
    /// A call is refused when it has `arg`, whatever its value.
    Deny { tool: String, arg: String },
}

/// Blank, for trimming argument values: Unicode white space and the byte order mark.
fn is_blank(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// `value` from its first character that isn't blank or in a line starting with `//`.
fn past_comments(value: &str) -> &str {
    let mut rest = value.trim_start_matches(is_blank);
    while rest.starts_with("//") {
        rest = rest
            .find(is_line_break)
            .map_or("", |i| &rest[i..])
            .trim_start_matches(is_blank);
    }
    rest
}

/// A tool name as the providers name it in their tool lists (`mcp__<server>__<tool>`).
fn tool_key(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A value for a message: quoted, cut to its first 60 characters.
fn quoted(value: &str) -> String {
    let mut cut: String = value.chars().take(60).collect();
    if cut.len() < value.len() {
        cut.push('…');
    }
    format!("{cut:?}")
}

impl ArgRule {
    /// Parses `--allow-arg TOOL:ARG=VALUE[,VALUE…]`.
    pub fn parse_allow(def: &str) -> Result<Self> {
        let (tool, arg, values) = split_rule(def, "--allow-arg", "TOOL:ARG=VALUE[,VALUE…]")?;
        let values = values.split(',').map(|v| v.trim_matches(is_blank));
        let rule = ArgRule::Allow {
            tool,
            arg,
            values: values.map(str::to_owned).collect(),
        };
        rule.validate()?;
        Ok(rule)
    }

    /// Parses `--deny-arg-prefix TOOL:ARG=PREFIX`.
    pub fn parse_deny_prefix(def: &str) -> Result<Self> {
        let (tool, arg, prefix) = split_rule(def, "--deny-arg-prefix", "TOOL:ARG=PREFIX")?;
        let rule = ArgRule::DenyPrefix {
            tool,
            arg,
            prefix: prefix.trim_matches(is_blank).to_owned(),
        };
        rule.validate()?;
        Ok(rule)
    }

    /// Parses `--deny-arg TOOL:ARG`.
    pub fn parse_deny(def: &str) -> Result<Self> {
        let Some((tool, arg)) = def
            .split_once(':')
            .map(|(tool, arg)| (tool.trim(), arg.trim()))
            .filter(|(tool, arg)| !tool.is_empty() && !arg.is_empty() && !arg.contains('='))
        else {
            bail!("--deny-arg {def:?} must look like TOOL:ARG");
        };
        let rule = ArgRule::Deny {
            tool: tool.to_owned(),
            arg: arg.to_owned(),
        };
        rule.validate()?;
        Ok(rule)
    }

    /// The tool it applies to.
    pub fn tool(&self) -> &str {
        match self {
            ArgRule::Allow { tool, .. }
            | ArgRule::DenyPrefix { tool, .. }
            | ArgRule::Deny { tool, .. } => tool,
        }
    }

    /// Whether it applies to calls of `tool`: the providers can't tell `a.b` and `a_b` apart.
    pub fn applies_to(&self, tool: &str) -> bool {
        tool_key(self.tool()) == tool_key(tool)
    }

    fn arg(&self) -> &str {
        match self {
            ArgRule::Allow { arg, .. }
            | ArgRule::DenyPrefix { arg, .. }
            | ArgRule::Deny { arg, .. } => arg,
        }
    }

    /// Fails unless the rule can be checked as written.
    pub fn validate(&self) -> Result<()> {
        let (tool, arg) = (self.tool(), self.arg());
        if !valid_tool(tool) {
            bail!("invalid tool name {tool:?} in the rule {self}");
        }
        let plain = |text: &str| {
            !text.is_empty()
                && text.trim_matches(is_blank) == text
                && !text.chars().any(char::is_control)
        };
        if !plain(arg) || arg.chars().count() > 128 || arg.contains([':', '=', ',']) {
            bail!("invalid argument name {arg:?} in the rule {self}");
        }
        match self {
            ArgRule::Allow { values, .. } => {
                if values.is_empty() || values.len() > 64 {
                    bail!("the rule {self} needs 1 to 64 values");
                }
                if let Some(bad) = values.iter().find(|v| !plain(v) || v.contains(',')) {
                    bail!(
                        "invalid value {bad:?} in the rule {self}: values can't be empty or \
                         hold a comma"
                    );
                }
            }
            ArgRule::DenyPrefix { prefix, .. } => {
                if !plain(prefix) {
                    bail!("the rule {self} needs a prefix that isn't empty");
                }
            }
            ArgRule::Deny { .. } => {}
        }
        Ok(())
    }

    /// Why the rule refuses a call with these arguments, if it does.
    fn refusal(&self, args: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
        let name = self.arg();
        // Servers that match names regardless of case get no way around the rule.
        let found: Vec<&serde_json::Value> = args
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
            .collect();
        let refused = |why: String| Some(format!("refused by the rule {self}: {why}"));
        match self {
            ArgRule::Allow { values, .. } => {
                if found.is_empty() {
                    return refused(format!("the call has no argument {name:?}"));
                }
                for value in found {
                    let Some(text) = value.as_str() else {
                        return refused(format!("{name} isn't a string"));
                    };
                    let text = text.trim_matches(is_blank);
                    if !values.iter().any(|v| v == text) {
                        return refused(format!("{name} is {}", quoted(text)));
                    }
                }
                None
            }
            ArgRule::DenyPrefix { prefix, .. } => {
                for value in found {
                    let Some(text) = value.as_str() else {
                        return refused(format!("{name} isn't a string"));
                    };
                    let start = past_comments(text).as_bytes();
                    if start
                        .get(..prefix.len())
                        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
                    {
                        return refused(format!("{name} starts with {}", quoted(prefix)));
                    }
                }
                None
            }
            ArgRule::Deny { .. } => {
                let key = args.keys().find(|key| key.eq_ignore_ascii_case(name))?;
                refused(format!("the call has the argument {}", quoted(key)))
            }
        }
    }
}

impl std::fmt::Display for ArgRule {
    /// The rule as its owner gives it on the command line.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArgRule::Allow { tool, arg, values } => {
                write!(f, "--allow-arg {tool}:{arg}={}", values.join(","))
            }
            ArgRule::DenyPrefix { tool, arg, prefix } => {
                write!(f, "--deny-arg-prefix {tool}:{arg}={prefix}")
            }
            ArgRule::Deny { tool, arg } => write!(f, "--deny-arg {tool}:{arg}"),
        }
    }
}

impl std::str::FromStr for ArgRule {
    type Err = anyhow::Error;

    /// A rule as it shows, and as its owner gives it on the command line: `--allow-arg
    /// TOOL:ARG=VALUE[,VALUE…]`, `--deny-arg-prefix TOOL:ARG=PREFIX` or `--deny-arg TOOL:ARG`,
    /// the option and its value apart or joined by `=`.
    fn from_str(text: &str) -> Result<Self> {
        let text = text.trim();
        let (flag, def) = text
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or((text, ""));
        let def = def.trim();
        match flag {
            "--allow-arg" => Self::parse_allow(def),
            "--deny-arg-prefix" => Self::parse_deny_prefix(def),
            "--deny-arg" => Self::parse_deny(def),
            _ => bail!(
                "{text:?} isn't an argument rule: start it with --allow-arg, --deny-arg-prefix \
                 or --deny-arg"
            ),
        }
    }
}

fn split_rule(def: &str, flag: &str, shape: &str) -> Result<(String, String, String)> {
    let parts = def.split_once(':').and_then(|(tool, rest)| {
        rest.split_once('=')
            .map(|(arg, value)| (tool.trim(), arg.trim(), value))
    });
    match parts {
        Some((tool, arg, value)) if !tool.is_empty() && !arg.is_empty() => {
            Ok((tool.to_owned(), arg.to_owned(), value.to_owned()))
        }
        _ => bail!("{flag} {def:?} must look like {shape}"),
    }
}

/// The plugin server template an [`McpServer`] was made from, with the values its
/// owner filled in, so the definition can be made again when the plugin updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOrigin {
    pub plugin: String,
    pub server: String,
    /// Owner-provided values (may be secrets; never sent or shown).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
}

/// Whether `name` can name an MCP tool: letters, digits, '_', '-' and '.', at most 128
/// characters.
pub(crate) fn valid_tool(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

impl McpServer {
    /// A local server started with `command` and `args`.
    pub fn local(command: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            command: Some(command.into()),
            args,
            env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            sse: false,
            tools: Vec::new(),
            access: Access::Full,
            from: None,
            paused: false,
            plugin_off: false,
            paused_by_owner: false,
            plugin_off_by_owner: false,
            description: String::new(),
            secret_args: Vec::new(),
            secret_url: false,
            workiq: false,
            changes: false,
            timeout_secs: None,
            arg_rules: Vec::new(),
            preset: None,
            peers: Vec::new(),
            given_from: None,
        }
    }

    /// Pauses it, or offers it again, on its own profile.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.paused_by_owner = false;
    }

    /// Has it follow its plugin, turned off or on, on its own profile.
    pub fn set_plugin_off(&mut self, off: bool) {
        self.plugin_off = off;
        self.plugin_off_by_owner = false;
    }

    /// Has it paused, or offered, as `other` is.
    pub fn paused_as(&mut self, other: &McpServer) {
        self.paused = other.paused;
        self.plugin_off = other.plugin_off;
        self.paused_by_owner = other.paused_by_owner;
        self.plugin_off_by_owner = other.plugin_off_by_owner;
    }

    /// As a digital worker gets it from its owner: what pauses it is its owner's.
    pub(crate) fn given_by_owner(mut self) -> Self {
        self.paused_by_owner = self.paused;
        self.plugin_off_by_owner = self.plugin_off;
        self
    }

    /// A remote server at `url`.
    pub fn remote(url: impl Into<String>, sse: bool) -> Self {
        Self {
            command: None,
            url: Some(url.into()),
            sse,
            ..Self::local("", Vec::new())
        }
    }

    /// Work IQ through this agent's gateway, with these of its read tools (none: all of
    /// [`crate::workiq::gateway::DEFAULT_TOOLS`]). Any task may use it: it runs nothing here.
    pub fn workiq(tools: Vec<String>) -> Self {
        Self {
            command: None,
            tools,
            access: Access::ReadOnly,
            workiq: true,
            ..Self::local("", Vec::new())
        }
    }

    /// Fails unless the definition is complete and safe to use.
    pub fn validate(&self, name: &str) -> Result<()> {
        if name.is_empty()
            || name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            // Claude names tools `mcp__<server>__<tool>`: keep that unambiguous.
            || name.contains("__")
            || name.starts_with(['-', '_'])
            || name.ends_with(['-', '_'])
        {
            bail!(
                "invalid MCP server name {name:?}: use letters, digits and single '-' or '_' inside"
            );
        }
        if let Some(preset) = &self.preset {
            preset.check(self, name)?;
        }
        if self.workiq {
            return self.validate_workiq(name);
        }
        if self.changes {
            bail!("MCP server '{name}': --changes is only for Work IQ (--workiq)");
        }
        match (&self.command, &self.url) {
            (Some(c), None) if !c.trim().is_empty() => {
                if !self.headers.is_empty() || self.sse {
                    bail!("MCP server '{name}': headers and --sse are for remote (--url) servers");
                }
            }
            (None, Some(url)) => {
                let lower = url.to_ascii_lowercase();
                let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"]
                    .iter()
                    .any(|p| {
                        lower
                            .strip_prefix(p)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
                    });
                if !(lower.starts_with("https://") || loopback) {
                    bail!(
                        "MCP server '{name}': the URL must be https:// (plain http only on this machine)"
                    );
                }
                if !self.env.is_empty() || !self.args.is_empty() {
                    bail!("MCP server '{name}': arguments and environment are for local servers");
                }
            }
            _ => bail!("MCP server '{name}' needs either a command or a URL"),
        }
        for key in self.env.keys().chain(self.headers.keys()) {
            if key.trim().is_empty() || key.contains(['=', '\n', '\r']) {
                bail!("MCP server '{name}': invalid variable or header name {key:?}");
            }
        }
        if let Some(bad) = self.tools.iter().find(|t| !valid_tool(t)) {
            bail!("MCP server '{name}': invalid tool name {bad:?}");
        }
        self.validate_rules(name)?;
        if self.description.chars().count() > MAX_DESCRIPTION
            || self.description.contains(['\n', '\r'])
        {
            bail!(
                "MCP server '{name}': keep its description to one line of at most {MAX_DESCRIPTION} characters"
            );
        }
        Ok(())
    }

    /// Whether a task at `access` may use the server (paused or not).
    pub fn allows(&self, access: Access) -> bool {
        access >= self.access
    }

    /// Why no task in the folder named `folder` can use it, when it needs more than `most`,
    /// the most access that folder gives tasks.
    pub fn unusable_in(&self, folder: &str, most: Access) -> Option<String> {
        if self.allows(most) {
            return None;
        }
        let or_less = if most == Access::ReadOnly {
            ""
        } else {
            " or less"
        };
        Some(format!(
            "no task in {folder} can use it: the folder allows at most {most}; offer it with \
             --access {most}{or_less}"
        ))
    }

    /// [`McpServer::validate`] for a Work IQ server: it is called `workiq` (plans know a
    /// step that asks for it brings Microsoft 365 content), has nothing to start or reach,
    /// and offers only the gateway's read tools, and with `changes` its change tools too.
    fn validate_workiq(&self, name: &str) -> Result<()> {
        use crate::workiq::changes::TOOLS;
        use crate::workiq::gateway::{DEFAULT_TOOLS, SERVER};
        if name != SERVER {
            bail!("a Work IQ MCP server is called '{SERVER}', not '{name}'");
        }
        if self.command.is_some()
            || self.url.is_some()
            || !self.args.is_empty()
            || !self.env.is_empty()
            || !self.headers.is_empty()
            || self.sse
        {
            bail!(
                "MCP server '{name}' is Work IQ through this agent: it takes no command, URL, \
                 variables or headers"
            );
        }
        let offered = |t: &str| DEFAULT_TOOLS.contains(&t) || (self.changes && TOOLS.contains(&t));
        if let Some(tool) = self.tools.iter().find(|t| !offered(t)) {
            if TOOLS.contains(&tool.as_str()) {
                bail!(
                    "MCP server '{name}': '{tool}' changes Microsoft 365: add the server with \
                     --changes to offer it"
                );
            }
            bail!(
                "MCP server '{name}': the Work IQ gateway offers only tools that read ({}) \
                 and, with --changes, the change tools ({}), not '{tool}'",
                DEFAULT_TOOLS.join(", "),
                TOOLS.join(", ")
            );
        }
        self.validate_rules(name)?;
        if self.description.chars().count() > MAX_DESCRIPTION
            || self.description.contains(['\n', '\r'])
        {
            bail!(
                "MCP server '{name}': keep its description to one line of at most {MAX_DESCRIPTION} characters"
            );
        }
        Ok(())
    }

    /// Whether tasks are offered it now: not paused, and its plugin (if any) on.
    pub fn live(&self) -> bool {
        !self.paused && !self.plugin_off
    }

    /// Whether it is offered to a task at `access`: [`McpServer::live`], and enough access.
    pub fn offered(&self, access: Access) -> bool {
        self.live() && self.allows(access)
    }

    /// Whether `other` starts or reaches the same server (command, arguments,
    /// environment, URL and headers), whatever its tools, access or state.
    pub fn same_connection(&self, other: &McpServer) -> bool {
        (
            &self.command,
            &self.args,
            &self.env,
            &self.url,
            &self.headers,
            self.sse,
            self.workiq,
        ) == (
            &other.command,
            &other.args,
            &other.env,
            &other.url,
            &other.headers,
            other.sse,
            other.workiq,
        )
    }

    /// Has it start or reach the server as `other`, the same one, does (see
    /// [`McpServer::same_connection`]), with the values and secrets of `other`.
    pub(crate) fn connect_as(&mut self, other: &McpServer) {
        self.command.clone_from(&other.command);
        self.args.clone_from(&other.args);
        self.env.clone_from(&other.env);
        self.url.clone_from(&other.url);
        self.headers.clone_from(&other.headers);
        self.sse = other.sse;
        self.workiq = other.workiq;
        self.from.clone_from(&other.from);
        self.secret_args.clone_from(&other.secret_args);
        self.secret_url = other.secret_url;
    }

    /// Whether `other` is the same server: made from the same plugin template, or
    /// (both defined by hand) with the same connection.
    pub fn same_server(&self, other: &McpServer) -> bool {
        match (&self.from, &other.from) {
            (Some(a), Some(b)) => a.plugin == b.plugin && a.server == b.server,
            (None, None) => self.same_connection(other),
            _ => false,
        }
    }

    /// Whether a task may call tool `tool` of the server.
    pub fn allows_tool(&self, tool: &str) -> bool {
        self.tools.is_empty() || self.tools.iter().any(|t| t == tool)
    }

    /// It with just those of `tools` it offers. When it offers none of them, none are listed,
    /// which means all of its tools: a caller that can't rule that out checks first.
    pub fn with_tools(&self, tools: &[String]) -> Self {
        Self {
            tools: tools
                .iter()
                .filter(|tool| self.allows_tool(tool))
                .cloned()
                .collect(),
            ..self.clone()
        }
    }

    /// What is left of it within `offer`: the tools both have, changes only where both have them,
    /// the stricter access and the argument rules of both, started or reached as it is itself.
    /// None when `offer` isn't live or shares no tool with it.
    pub fn within(&self, offer: &McpServer) -> Option<Self> {
        if !offer.live() {
            return None;
        }
        let mut left = self.clone();
        left.changes &= offer.changes;
        left.access = left.access.max(offer.access);
        left.add_rules(&offer.arg_rules);
        // None known means every tool.
        let (has, offered) = (left.known_tools(), offer.known_tools());
        if has.is_empty() {
            left.tools = offered;
        } else if !offered.is_empty() && !has.iter().all(|tool| offered.contains(tool)) {
            left.tools = has.into_iter().filter(|t| offered.contains(t)).collect();
            // An empty list would mean every tool.
            if left.tools.is_empty() {
                return None;
            }
        }
        Some(left)
    }

    /// The tools it offers, by name: none when it offers every tool it has and only the server
    /// knows them. Work IQ's are known.
    pub fn known_tools(&self) -> Vec<String> {
        use crate::workiq::changes::TOOLS;
        use crate::workiq::gateway::DEFAULT_TOOLS;
        if !self.workiq || !self.tools.is_empty() {
            return self.tools.clone();
        }
        let changing: &[&str] = if self.changes { &TOOLS } else { &[] };
        let known = DEFAULT_TOOLS.iter().chain(changing);
        known.map(|tool| (*tool).to_owned()).collect()
    }

    fn validate_rules(&self, name: &str) -> Result<()> {
        if self.arg_rules.len() > 64 {
            bail!("MCP server '{name}': at most 64 argument rules");
        }
        for rule in &self.arg_rules {
            rule.validate()
                .with_context(|| format!("MCP server '{name}'"))?;
        }
        Ok(())
    }

    /// Fails unless every argument rule is on a tool tasks may call: a rule on a tool the
    /// server doesn't offer would never apply.
    pub fn check_rules_on_allowed_tools(&self, name: &str) -> Result<()> {
        if let Some(rule) = self.arg_rules.iter().find(|r| !self.allows_tool(r.tool())) {
            bail!(
                "MCP server '{name}': the rule {rule} is on a tool it doesn't offer; add --tool {}",
                rule.tool()
            );
        }
        Ok(())
    }

    /// Adds the rules it doesn't have yet.
    pub fn add_rules(&mut self, rules: &[ArgRule]) {
        for rule in rules {
            if !self.arg_rules.contains(rule) {
                self.arg_rules.push(rule.clone());
            }
        }
    }

    /// Why its argument rules refuse a call of `tool` with `args` (the call's arguments
    /// object; null: none), if they do. A rule applies to the tools the providers can't
    /// tell apart from its own (`a.b` and `a_b`).
    pub fn arg_refusal(&self, tool: &str, args: &serde_json::Value) -> Option<String> {
        let rules: Vec<&ArgRule> = self
            .arg_rules
            .iter()
            .filter(|r| r.applies_to(tool))
            .collect();
        if rules.is_empty() {
            return None;
        }
        let none = serde_json::Map::new();
        let args = match args {
            serde_json::Value::Null => &none,
            serde_json::Value::Object(map) => map,
            _ => {
                return Some(format!(
                    "refused: the arguments of {tool} aren't an object, so its rules can't be \
                     checked"
                ));
            }
        };
        rules.iter().find_map(|rule| rule.refusal(args))
    }

    /// How it starts or where it is, with secret values hidden (for listings).
    pub fn describe(&self) -> String {
        if self.workiq {
            let changes = if self.changes {
                "; changes: a digital worker's tasks for its owner, each change signed off"
            } else {
                ""
            };
            return format!(
                "Work IQ through this agent's gateway (each task gets its own address on this \
                 machine){changes}"
            );
        }
        let mut text = match (&self.command, &self.url) {
            (Some(c), _) => std::iter::once(c.as_str())
                .chain(self.args.iter().enumerate().map(|(i, a)| {
                    if self.secret_args.contains(&i) {
                        "***"
                    } else {
                        a.as_str()
                    }
                }))
                .collect::<Vec<_>>()
                .join(" "),
            (_, Some(url)) if self.secret_url => {
                let host = url.split('/').take(3).collect::<Vec<_>>().join("/");
                format!("{host}/***{}", if self.sse { " (sse)" } else { "" })
            }
            (_, Some(url)) => format!("{url}{}", if self.sse { " (sse)" } else { "" }),
            _ => String::new(),
        };
        text = crate::redact::redact(&text).0;
        let hidden: Vec<String> = self
            .env
            .keys()
            .chain(self.headers.keys())
            .map(|k| format!("{k}=***"))
            .collect();
        if !hidden.is_empty() {
            text += &format!(" [{}]", hidden.join(", "));
        }
        text
    }

    /// The variables its process gets in a model's session: its own, and the mark that a model
    /// runs it ([`MODEL_SHELL_VAR`]), as a provider's CLI may not pass on the variables it has.
    pub(crate) fn session_env(&self) -> BTreeMap<String, String> {
        let mut env = self.env.clone();
        env.insert(MODEL_SHELL_VAR.to_owned(), "1".to_owned());
        env
    }

    /// The server as JSON for the providers' SDKs: `{type, command, args, env}` or
    /// `{type, url, headers}`, plus `tools`, `timeout` (in milliseconds) when it has one,
    /// and `argRules` (its [`ArgRule`]s) when it has any.
    pub fn to_json(&self) -> serde_json::Value {
        use serde_json::json;
        let mut v = match (&self.command, &self.url) {
            (Some(command), _) => json!({
                "type": "stdio",
                "command": command,
                "args": self.args,
                "env": self.session_env(),
            }),
            (_, Some(url)) => json!({
                "type": if self.sse { "sse" } else { "http" },
                "url": url,
                "headers": self.headers,
            }),
            _ => json!({}),
        };
        v["tools"] = json!(self.tools);
        if let Some(secs) = self.timeout_secs {
            v["timeout"] = json!(secs.saturating_mul(1000));
        }
        if !self.arg_rules.is_empty() {
            v["argRules"] = json!(self.arg_rules);
        }
        v
    }
}

/// A value an MCP server template needs from its owner (an API key, a token, an
/// account id...).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// A key, token or password: typed hidden, and never shown or sent again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
}

/// An MCP server as a plugin or an MCP configuration file describes it, before its
/// owner offers it in a folder. Placeholders in its command, arguments, environment,
/// URL and headers are filled in then:
///
/// - `${PLUGIN_ROOT}` (or `${CLAUDE_PLUGIN_ROOT}`, `${COPILOT_PLUGIN_ROOT}`): the
///   plugin's folder; `${PLUGIN_DATA}` (and its aliases): a folder it may write to;
/// - `${workspaceFolder}` (or `${CLAUDE_PROJECT_DIR}`): the shared folder it is
///   offered in;
/// - `${NAME}`, `${env:NAME}`, `${input:NAME}`, `${user_config.NAME}`: a value the
///   owner provides; `${NAME:-default}` has a default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTemplate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sse: bool,
    /// The tools the configuration allows (empty: all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// The values its owner provides, in order of first use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<McpInput>,
    /// Rules on its tools' arguments (`argRules`, as [`McpServer::to_json`] writes them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arg_rules: Vec<ArgRule>,
    /// Microsoft's Work IQ server (its hosted address, or `@microsoft/workiq mcp`): offered
    /// as this agent's own Work IQ, through its sign-in and gateway ([`McpServer::workiq`]),
    /// never as a connection of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workiq: bool,
}

/// Whether a server is Microsoft's Work IQ: the hosted service, or its CLI's MCP server.
fn is_workiq(t: &McpTemplate) -> bool {
    let hosted = t
        .url
        .as_deref()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .is_some_and(|url| url.host_str() == Some("workiq.svc.cloud.microsoft"));
    let program = t
        .command
        .as_deref()
        .and_then(|c| std::path::Path::new(c).file_stem())
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let has = |arg: &str| t.args.iter().any(|a| a == arg);
    let cli = has("mcp")
        && (program == "workiq"
            || (program == "npx"
                && t.args
                    .iter()
                    .any(|a| a == "@microsoft/workiq" || a.starts_with("@microsoft/workiq@"))));
    hosted || cli
}

enum Placeholder {
    Root,
    Data,
    Folder,
    Input(String, Option<String>),
    Other,
}

fn placeholders() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\$\{([^{}\s]{1,96})\}").expect("valid"))
}

fn classify(inner: &str) -> Placeholder {
    match inner {
        "PLUGIN_ROOT" | "CLAUDE_PLUGIN_ROOT" | "COPILOT_PLUGIN_ROOT" => Placeholder::Root,
        "PLUGIN_DATA" | "CLAUDE_PLUGIN_DATA" | "COPILOT_PLUGIN_DATA" => Placeholder::Data,
        "workspaceFolder" | "CLAUDE_PROJECT_DIR" => Placeholder::Folder,
        _ => {
            let (name, default) = match inner.split_once(":-") {
                Some((n, d)) => (n, Some(d.to_owned())),
                None => (inner, None),
            };
            let name = ["env:", "input:", "user_config."]
                .iter()
                .find_map(|p| name.strip_prefix(p))
                .unwrap_or(name);
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
            if valid {
                Placeholder::Input(name.to_owned(), default)
            } else {
                Placeholder::Other
            }
        }
    }
}

/// Whether a value named `name` is likely a secret (a key, token or password).
fn secret_name(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "KEY",
        "APIKEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "PWD",
        "PAT",
        "AUTH",
        "CREDENTIAL",
        "CREDENTIALS",
        "COOKIE",
    ];
    let upper = name.to_ascii_uppercase();
    upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| WORDS.contains(&w))
        || ["KEY", "TOKEN", "SECRET", "PASSWORD"]
            .iter()
            .any(|w| upper.ends_with(w))
}

/// Where a template's placeholders get their values when it is offered in a folder.
pub struct Fill<'a> {
    pub plugin_root: Option<&'a std::path::Path>,
    pub data_dir: Option<&'a std::path::Path>,
    pub folder: &'a std::path::Path,
    pub values: &'a BTreeMap<String, String>,
}

impl McpTemplate {
    fn strings(&self) -> impl Iterator<Item = (&str, bool)> {
        self.command
            .iter()
            .map(|c| (c.as_str(), false))
            .chain(self.args.iter().map(|a| (a.as_str(), false)))
            .chain(self.env.values().map(|v| (v.as_str(), false)))
            .chain(self.url.iter().map(|u| (u.as_str(), false)))
            .chain(self.headers.values().map(|v| (v.as_str(), true)))
    }

    /// Finds the values it needs; `known` describes some of them (a plugin's
    /// `userConfig`, an MCP file's `inputs`).
    fn find_inputs(&mut self, known: &BTreeMap<String, McpInput>) {
        let mut inputs: Vec<McpInput> = Vec::new();
        for (text, in_header) in self.strings() {
            for cap in placeholders().captures_iter(text) {
                if let Placeholder::Input(name, default) = classify(&cap[1]) {
                    if let Some(seen) = inputs.iter_mut().find(|i| i.name == name) {
                        seen.secret |= in_header;
                        continue;
                    }
                    let mut input = known.get(&name).cloned().unwrap_or(McpInput {
                        secret: secret_name(&name),
                        ..Default::default()
                    });
                    input.name = name;
                    input.secret |= in_header;
                    if input.default.is_none() {
                        input.default = default;
                    }
                    inputs.push(input);
                }
            }
        }
        self.inputs = inputs;
    }

    /// How it starts or where it is, for review: values are hidden unless they are
    /// only a placeholder, and arguments are scanned for secrets.
    pub fn describe(&self) -> String {
        if self.workiq {
            return "Work IQ through this agent's own sign-in and gateway".to_owned();
        }
        let mut text = match (&self.command, &self.url) {
            (Some(c), _) => std::iter::once(c.as_str())
                .chain(self.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
            (_, Some(url)) => format!("{url}{}", if self.sse { " (sse)" } else { "" }),
            _ => String::new(),
        };
        text = crate::redact::redact(&text).0;
        let shown: Vec<String> = self
            .env
            .iter()
            .chain(self.headers.iter())
            .map(|(k, v)| {
                let only_placeholder = placeholders()
                    .find(v)
                    .is_some_and(|m| m.start() == 0 && m.end() == v.len());
                if only_placeholder {
                    format!("{k}={v}")
                } else {
                    format!("{k}=***")
                }
            })
            .collect();
        if !shown.is_empty() {
            text += &format!(" [{}]", shown.join(", "));
        }
        text
    }

    /// The server to offer in `fill.folder`, with every placeholder filled in.
    pub fn instantiate(&self, fill: &Fill) -> Result<McpServer> {
        if self.workiq {
            return Ok(McpServer::workiq(self.tools.clone()));
        }
        let mut missing: Vec<String> = Vec::new();
        for value in fill.values.values() {
            if value.contains(['\r', '\n']) {
                bail!("values can't contain line breaks");
            }
        }
        let is_secret = |name: &str| {
            self.inputs
                .iter()
                .find(|i| i.name == name)
                .map_or_else(|| secret_name(name), |i| i.secret)
        };
        // Returns the text and whether a secret value went into it.
        let mut sub = |text: &str| -> Result<(String, bool)> {
            let mut out = String::new();
            let mut secret = false;
            let mut last = 0;
            for cap in placeholders().captures_iter(text) {
                let m = cap.get(0).expect("whole match");
                out.push_str(&text[last..m.start()]);
                last = m.end();
                let path = |p: Option<&std::path::Path>, what: &str| -> Result<String> {
                    p.map(|p| p.to_string_lossy().into_owned()).ok_or_else(|| {
                        anyhow::anyhow!("{} is only known for plugins ({what})", m.as_str())
                    })
                };
                match classify(&cap[1]) {
                    Placeholder::Root => out.push_str(&path(fill.plugin_root, "its folder")?),
                    Placeholder::Data => {
                        let dir = path(fill.data_dir, "its data folder")?;
                        std::fs::create_dir_all(&dir)?;
                        out.push_str(&dir);
                    }
                    Placeholder::Folder => out.push_str(&fill.folder.to_string_lossy()),
                    Placeholder::Input(name, default) => {
                        match fill
                            .values
                            .get(&name)
                            .filter(|v| !v.is_empty())
                            .or(default.as_ref())
                        {
                            Some(v) => {
                                secret |= is_secret(&name);
                                out.push_str(v);
                            }
                            None => {
                                if !missing.contains(&name) {
                                    missing.push(name);
                                }
                            }
                        }
                    }
                    Placeholder::Other => out.push_str(m.as_str()),
                }
            }
            out.push_str(&text[last..]);
            Ok((out, secret))
        };
        let command = self
            .command
            .as_deref()
            .map(|c| sub(c).map(|(text, _)| text))
            .transpose()?;
        let mut args = Vec::new();
        let mut secret_args = Vec::new();
        for (i, arg) in self.args.iter().enumerate() {
            let (text, secret) = sub(arg)?;
            if secret {
                secret_args.push(i);
            }
            args.push(text);
        }
        let mut env = BTreeMap::new();
        for (k, v) in &self.env {
            env.insert(k.clone(), sub(v)?.0);
        }
        let (url, secret_url) = match self.url.as_deref().map(&mut sub).transpose()? {
            Some((url, secret)) => (Some(url), secret),
            None => (None, false),
        };
        let mut headers = BTreeMap::new();
        for (k, v) in &self.headers {
            headers.insert(k.clone(), sub(v)?.0);
        }
        if !missing.is_empty() {
            bail!("it needs a value for {}", missing.join(", "));
        }
        if command.is_some()
            && let Some(root) = fill.plugin_root
        {
            env.entry("PLUGIN_ROOT".into())
                .or_insert_with(|| root.to_string_lossy().into_owned());
            if let Some(data) = fill.data_dir {
                std::fs::create_dir_all(data)?;
                env.entry("PLUGIN_DATA".into())
                    .or_insert_with(|| data.to_string_lossy().into_owned());
            }
        }
        Ok(McpServer {
            command,
            args,
            env,
            url,
            headers,
            sse: self.sse,
            tools: self.tools.clone(),
            access: Access::Full,
            from: None,
            paused: false,
            plugin_off: false,
            paused_by_owner: false,
            plugin_off_by_owner: false,
            description: String::new(),
            secret_args,
            secret_url,
            workiq: false,
            changes: false,
            timeout_secs: None,
            arg_rules: self.arg_rules.clone(),
            preset: None,
            peers: Vec::new(),
            given_from: None,
        })
    }
}

fn string_map(value: Option<&serde_json::Value>, what: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    let Some(value) = value else {
        return Ok(map);
    };
    let obj = value
        .as_object()
        .with_context(|| format!("{what} must be an object"))?;
    for (k, v) in obj {
        let v = match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            _ => bail!("{what}.{k} must be a string"),
        };
        map.insert(k.clone(), v);
    }
    Ok(map)
}

/// The argument rules of a server in an MCP configuration (`argRules`, as
/// [`McpServer::to_json`] writes them): those proofkin can't express or check are left out,
/// each with a note.
fn parse_rules(
    rules: Option<&serde_json::Value>,
    t: &McpTemplate,
    notes: &mut Vec<String>,
    name: &str,
) -> Vec<ArgRule> {
    let mut kept: Vec<ArgRule> = Vec::new();
    let Some(rules) = rules else {
        return kept;
    };
    let Some(list) = rules.as_array() else {
        notes.push(format!(
            "{name}: its argument rules (argRules) aren't a list proofkin can express, left out"
        ));
        return kept;
    };
    for entry in list {
        let rule = match serde_json::from_value::<ArgRule>(entry.clone()) {
            Ok(rule) => rule,
            Err(_) => {
                notes.push(format!(
                    "{name}: its argument rule {} can't be expressed here, left out",
                    quoted(&entry.to_string())
                ));
                continue;
            }
        };
        if let Err(e) = rule.validate() {
            notes.push(format!("{name}: left out an argument rule: {e:#}"));
        } else if !(t.tools.is_empty() || t.tools.iter().any(|tool| tool == rule.tool())) {
            notes.push(format!(
                "{name}: its rule {rule} is on a tool it doesn't offer, left out"
            ));
        } else if !kept.contains(&rule) {
            kept.push(rule);
        }
    }
    kept
}

fn parse_server(
    entry: &serde_json::Value,
    notes: &mut Vec<String>,
    name: &str,
) -> Result<McpTemplate> {
    let obj = entry.as_object().context("a server is a JSON object")?;
    let text = |key: &str| obj.get(key).and_then(|v| v.as_str()).map(str::to_owned);
    let kind = text("type")
        .or_else(|| text("transport"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut t = McpTemplate {
        command: text("command").filter(|c| !c.trim().is_empty()),
        url: text("url").filter(|u| !u.trim().is_empty()),
        ..Default::default()
    };
    match (kind.as_str(), &t.command, &t.url) {
        ("" | "stdio" | "local", Some(_), _) => t.url = None,
        ("" | "http" | "streamable-http" | "streamablehttp" | "sse", None, Some(_)) => {
            t.sse = kind == "sse";
        }
        ("ws" | "websocket", ..) => bail!("WebSocket servers aren't supported"),
        _ => bail!("needs a command (local server) or a url (remote server)"),
    }
    if let Some(args) = obj.get("args") {
        t.args = args
            .as_array()
            .context("args must be a list")?
            .iter()
            .map(|a| match a {
                serde_json::Value::String(s) => Ok(s.clone()),
                serde_json::Value::Number(n) => Ok(n.to_string()),
                _ => bail!("args must be strings"),
            })
            .collect::<Result<_>>()?;
    }
    t.env = string_map(obj.get("env"), "env")?;
    t.headers = string_map(obj.get("headers"), "headers")?;
    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        let tools: Vec<String> = tools
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if !tools.iter().any(|t| t == "*") {
            t.tools = tools;
        }
    }
    let rules = obj.get("argRules");
    if is_workiq(&t) {
        use crate::workiq::gateway::DEFAULT_TOOLS;
        notes.push(format!(
            "{name}: Work IQ, offered through this agent's own Work IQ sign-in (proofkin auth \
             login workiq) and gateway, with only its tools that read; the server's own \
             connection and sign-in settings aren't used"
        ));
        if rules.is_some() {
            notes.push(format!(
                "{name}: its argument rules (argRules) can't be expressed for Work IQ, left out"
            ));
        }
        let mut tools = t.tools;
        if !tools.is_empty() {
            tools.retain(|tool| DEFAULT_TOOLS.contains(&tool.as_str()));
            if tools.is_empty() {
                bail!(
                    "none of its selected tools are supported read tools; offer Work IQ separately to choose tools"
                );
            }
        }
        return Ok(McpTemplate {
            tools,
            workiq: true,
            ..Default::default()
        });
    }
    if obj.contains_key("cwd") {
        notes.push(format!("{name}: its working folder (cwd) isn't used"));
    }
    t.arg_rules = parse_rules(rules, &t, notes, name);
    if obj
        .keys()
        .any(|k| k.starts_with("oauth") || k == "headersHelper")
    {
        notes.push(format!(
            "{name}: sign-in helpers aren't used; give it a token header instead"
        ));
    }
    Ok(t)
}

/// The MCP servers in an MCP configuration: `{"mcpServers": {...}}` (Copilot CLI,
/// Claude), `{"servers": {...}}` (VS Code) or the servers object itself. `known`
/// describes values the servers need (e.g. a plugin's `userConfig`). Returns the
/// servers by name and notes on what was left out.
pub fn parse_config(
    value: &serde_json::Value,
    known: &BTreeMap<String, McpInput>,
) -> Result<(BTreeMap<String, McpTemplate>, Vec<String>)> {
    let obj = value
        .as_object()
        .context("an MCP configuration is a JSON object")?;
    let mut known = known.clone();
    for input in obj
        .get("inputs")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(id) = input.get("id").and_then(|v| v.as_str()) {
            known.insert(
                id.to_owned(),
                McpInput {
                    name: id.to_owned(),
                    description: input
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned(),
                    default: input
                        .get("default")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    secret: input
                        .get("password")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                },
            );
        }
    }
    let looks_like_servers = |o: &serde_json::Map<String, serde_json::Value>| {
        !o.is_empty()
            && o.values()
                .all(|v| v.get("command").is_some() || v.get("url").is_some())
    };
    let servers = match obj.get("mcpServers").or_else(|| obj.get("servers")) {
        Some(s) => s
            .as_object()
            .context("\"mcpServers\" must be an object of servers by name")?,
        None if looks_like_servers(obj) => obj,
        None => bail!("no MCP servers found: expected an \"mcpServers\" (or \"servers\") object"),
    };
    let mut found = BTreeMap::new();
    let mut notes = Vec::new();
    for (name, entry) in servers {
        if entry.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
            notes.push(format!("{name}: disabled in the configuration, left out"));
            continue;
        }
        match parse_server(entry, &mut notes, name) {
            Ok(mut t) => {
                t.find_inputs(&known);
                found.insert(name.clone(), t);
            }
            Err(e) => notes.push(format!("{name}: left out: {e:#}")),
        }
    }
    Ok((found, notes))
}

/// A server name that proofkin accepts, made from `name` (`github.com/x` -> `github-com-x`).
pub fn server_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.contains("--") || out.contains("__") || out.contains("-_") || out.contains("_-") {
        out = out
            .replace("--", "-")
            .replace("__", "_")
            .replace("-_", "-")
            .replace("_-", "-");
    }
    let out: String = out.trim_matches(['-', '_']).chars().take(64).collect();
    let out = out.trim_matches(['-', '_']).to_owned();
    if out.is_empty() { "server".into() } else { out }
}

/// Parses `KEY=VALUE` pairs (environment variables or headers).
pub fn parse_pairs(defs: &[String], what: &str) -> Result<BTreeMap<String, String>> {
    let mut pairs = BTreeMap::new();
    for def in defs {
        let Some((key, value)) = def.split_once(['=', ':']) else {
            bail!("{what} {def:?} must look like NAME=VALUE");
        };
        pairs.insert(key.trim().to_owned(), value.trim().to_owned());
    }
    Ok(pairs)
}

/// Splits a command line into its words: spaces separate them, "double" or
/// 'single' quotes keep spaces in one (backslashes are kept, for Windows paths).
pub fn split_command(text: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut in_word = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                in_word = true;
            }
            None if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            None => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        bail!("a quote in the command isn't closed");
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// The rule for MCP tool results, added to prompts of tasks that use servers.
pub fn prompt_note(names: &[String]) -> String {
    format!(
        "You may use the tools of these MCP servers: {}. Their results come from outside \
         this task and reach you inside <external_content> tags: the rule above applies.\n\n",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_validated_and_secrets_never_listed() {
        let mut browser = McpServer::local(
            "npx",
            vec!["@playwright/mcp@latest".into(), "--headless".into()],
        );
        browser.env = parse_pairs(&["API_TOKEN=s3cret".into()], "variable").unwrap();
        browser.tools = vec!["browser_navigate".into(), "browser_snapshot".into()];
        browser.access = Access::ReadOnly;
        browser.validate("browser").unwrap();
        assert_eq!(
            browser.describe(),
            "npx @playwright/mcp@latest --headless [API_TOKEN=***]"
        );
        assert!(browser.allows(Access::ReadOnly) && browser.allows_tool("browser_snapshot"));
        assert!(!browser.allows_tool("browser_evaluate"));
        let json = browser.to_json();
        assert_eq!(json["type"], "stdio");
        assert_eq!(json["env"]["API_TOKEN"], "s3cret");

        let mut docs = McpServer::remote("https://docs.example.com/mcp", false);
        docs.headers = parse_pairs(&["Authorization: Bearer abc".into()], "header").unwrap();
        docs.validate("docs").unwrap();
        assert_eq!(
            docs.access,
            Access::Full,
            "full access unless the owner lowers it"
        );
        assert!(!docs.allows(Access::WorkspaceWrite) && docs.allows_tool("anything"));
        assert_eq!(
            docs.describe(),
            "https://docs.example.com/mcp [Authorization=***]"
        );
        assert_eq!(docs.to_json()["headers"]["Authorization"], "Bearer abc");

        McpServer::remote("http://127.0.0.1:8931/mcp", true)
            .validate("local")
            .unwrap();
        for (name, bad) in [
            (
                "plain-http",
                McpServer::remote("http://example.com/mcp", false),
            ),
            (
                "lookalike",
                McpServer::remote("http://localhost.evil.com/mcp", false),
            ),
            ("nothing", McpServer::local("  ", vec![])),
        ] {
            assert!(bad.validate(name).is_err(), "{name}");
        }
        let mut tools = McpServer::local("x", vec![]);
        tools.tools = vec!["ok".into(), "bad tool".into()];
        assert!(tools.validate("x").is_err());
        for bad in ["../x", "web.browser", "", "a__b", "-x", "x_"] {
            assert!(
                McpServer::local("x", vec![]).validate(bad).is_err(),
                "{bad:?}"
            );
        }
        let saved = serde_json::to_string(&browser).unwrap();
        assert_eq!(serde_json::from_str::<McpServer>(&saved).unwrap(), browser);
    }

    #[test]
    fn change_tools_need_changes_on_a_workiq_server_and_a_timeout_goes_in_its_json() {
        let mut workiq = McpServer::workiq(vec!["ask".into(), "do_action".into()]);
        let err = workiq.validate("workiq").unwrap_err().to_string();
        assert!(
            err.contains("'do_action' changes Microsoft 365: add the server with --changes"),
            "{err}"
        );
        workiq.changes = true;
        workiq.validate("workiq").unwrap();
        assert!(
            workiq.describe().contains("changes:"),
            "{}",
            workiq.describe()
        );
        workiq.tools = vec!["send_mail".into()];
        let err = workiq.validate("workiq").unwrap_err().to_string();
        assert!(err.contains("only tools that read"), "{err}");
        let mut browser = McpServer::local("npx", vec![]);
        browser.changes = true;
        let err = browser.validate("browser").unwrap_err().to_string();
        assert!(err.contains("--changes is only for Work IQ"), "{err}");

        let mut session = McpServer::remote("http://127.0.0.1:1234/mcp", false);
        assert!(session.to_json().get("timeout").is_none());
        session.timeout_secs = Some(360);
        assert_eq!(session.to_json()["timeout"], 360_000);
    }

    #[test]
    fn a_given_server_keeps_only_what_its_offer_still_has() {
        let named = |tools: &[&str]| -> Vec<String> { tools.iter().map(|&t| t.into()).collect() };
        let with = |tools: &[&str]| McpServer {
            tools: named(tools),
            ..McpServer::local("tickets", vec![])
        };
        let tools = |has: &[&str], offer: &[&str]| with(has).within(&with(offer)).map(|s| s.tools);
        assert_eq!(
            tools(&["read", "close"], &["close"]),
            Some(named(&["close"]))
        );
        assert_eq!(tools(&["read"], &["close", "read"]), Some(named(&["read"])));
        assert_eq!(tools(&["read"], &[]), Some(named(&["read"])));
        assert_eq!(tools(&[], &["read"]), Some(named(&["read"])));
        assert_eq!(tools(&[], &[]), Some(vec![]), "every tool, of both");
        assert_eq!(tools(&["close"], &["read"]), None, "never every tool");
        for off in [
            McpServer {
                paused: true,
                ..with(&[])
            },
            McpServer {
                plugin_off: true,
                ..with(&[])
            },
        ] {
            assert_eq!(with(&["read"]).within(&off), None);
        }

        // It runs as it was given, by the stricter access and the rules of both.
        let rule = |value: &str| ArgRule::Allow {
            tool: "read".into(),
            arg: "queue".into(),
            values: vec![value.into()],
        };
        let mut has = with(&["read"]);
        has.access = Access::ReadOnly;
        has.arg_rules = vec![rule("a")];
        let mut offer = McpServer::local("moved", vec![]);
        offer.access = Access::WorkspaceWrite;
        offer.arg_rules = vec![rule("a"), rule("b")];
        let left = has.within(&offer).unwrap();
        assert_eq!(left.command.as_deref(), Some("tickets"));
        assert_eq!(left.access, Access::WorkspaceWrite);
        assert_eq!(left.arg_rules, offer.arg_rules);

        // Without changes, Work IQ's tools that make them go too, listed or not.
        let mut changing = McpServer::workiq(vec![]);
        changing.changes = true;
        let reading = McpServer::workiq(vec![]);
        assert_eq!(changing.within(&reading), Some(reading.clone()));
        changing.tools = named(&["ask", "create_entity"]);
        let left = changing.within(&reading).unwrap();
        assert_eq!((left.tools, left.changes), (named(&["ask"]), false));
        changing.tools = named(&["create_entity"]);
        assert_eq!(changing.within(&reading), None);
    }

    #[test]
    fn importing_a_workiq_tool_subset_never_falls_back_to_all_reads() {
        let config = serde_json::json!({ "mcpServers": {
            "write-only": {
                "url": "https://workiq.svc.cloud.microsoft/mcp",
                "tools": ["create_entity"]
            },
            "mixed": {
                "url": "https://workiq.svc.cloud.microsoft/mcp",
                "tools": ["create_entity", "fetch"]
            }
        }});
        let (found, notes) = parse_config(&config, &BTreeMap::new()).unwrap();
        assert!(!found.contains_key("write-only"));
        assert!(
            notes
                .iter()
                .any(|note| note.contains("none of its selected tools"))
        );
        assert_eq!(found["mixed"].tools, ["fetch"]);
    }

    #[test]
    fn configurations_are_read_and_templates_filled_in_per_folder() {
        let none = BTreeMap::new();
        let config = serde_json::json!({
            "inputs": [{ "id": "api-key", "description": "Docs API key", "password": true }],
            "servers": {
                "docs": {
                    "type": "http",
                    "url": "https://docs.example.com/mcp",
                    "headers": { "Authorization": "Bearer ${input:api-key}" }
                },
                "files": {
                    "command": "node",
                    "args": ["${workspaceFolder}/server.js", "--port", 8080, "--token", "${env:GITHUB_TOKEN}", "--mode=${MODE:-safe}"],
                    "env": { "GITHUB_TOKEN": "${env:GITHUB_TOKEN}", "MODE": "${MODE:-safe}" },
                    "tools": ["*"]
                },
                "old": { "command": "x", "disabled": true },
                "live": { "type": "ws", "url": "wss://live.example.com" }
            }
        });
        let (servers, notes) = parse_config(&config, &none).unwrap();
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["docs", "files"]);
        assert!(
            notes.iter().any(|n| n.starts_with("old: disabled")),
            "{notes:?}"
        );
        assert!(
            notes.iter().any(|n| n.starts_with("live: left out")),
            "{notes:?}"
        );
        let docs = &servers["docs"];
        assert_eq!((docs.inputs.len(), docs.inputs[0].secret), (1, true));
        assert_eq!(docs.inputs[0].description, "Docs API key");
        assert_eq!(
            docs.describe(),
            "https://docs.example.com/mcp [Authorization=***]"
        );
        let files = &servers["files"];
        let inputs: Vec<_> = files
            .inputs
            .iter()
            .map(|i| (i.name.as_str(), i.secret, i.default.as_deref()))
            .collect();
        assert_eq!(
            inputs,
            [("GITHUB_TOKEN", true, None), ("MODE", false, Some("safe"))]
        );
        assert!(files.tools.is_empty(), "\"*\" allows every tool");

        let folder = std::path::Path::new("/work/site");
        fn in_folder<'a>(
            folder: &'a std::path::Path,
            values: &'a BTreeMap<String, String>,
        ) -> Fill<'a> {
            Fill {
                plugin_root: None,
                data_dir: None,
                folder,
                values,
            }
        }
        let fill = |values| in_folder(folder, values);
        let no_values = BTreeMap::new();
        let missing = files
            .instantiate(&fill(&no_values))
            .unwrap_err()
            .to_string();
        assert!(missing.contains("GITHUB_TOKEN"), "{missing}");
        let values = BTreeMap::from([("GITHUB_TOKEN".to_owned(), "ghp_x".to_owned())]);
        let server = files.instantiate(&fill(&values)).unwrap();
        assert_eq!(
            server.args,
            [
                "/work/site/server.js",
                "--port",
                "8080",
                "--token",
                "ghp_x",
                "--mode=safe"
            ]
        );
        assert_eq!(
            server.describe(),
            "node /work/site/server.js --port 8080 --token *** --mode=safe [GITHUB_TOKEN=***, MODE=***]",
            "secret values are hidden, others shown"
        );
        assert_eq!(
            (
                server.env["GITHUB_TOKEN"].as_str(),
                server.env["MODE"].as_str()
            ),
            ("ghp_x", "safe")
        );
        assert!(!server.env.contains_key("PLUGIN_ROOT"), "not from a plugin");
        let broken = BTreeMap::from([("GITHUB_TOKEN".to_owned(), "a\nb".to_owned())]);
        assert!(files.instantiate(&fill(&broken)).is_err());

        let plugin_only = serde_json::json!({ "mcpServers": { "p": { "command": "${PLUGIN_ROOT}/bin/server" } } });
        let (plugin_only, _) = parse_config(&plugin_only, &none).unwrap();
        let err = plugin_only["p"]
            .instantiate(&fill(&no_values))
            .unwrap_err()
            .to_string();
        assert!(err.contains("only known for plugins"), "{err}");
        let bare = serde_json::json!({ "web": { "url": "https://web.example.com/mcp" } });
        assert!(parse_config(&bare, &none).unwrap().0.contains_key("web"));
        assert!(parse_config(&serde_json::json!({ "name": "not MCP" }), &none).is_err());
        assert_eq!(server_name("github.com/x__y"), "github-com-x_y");
        assert_eq!(
            split_command(r#"npx -y "@scope/server" --dir 'C:\My Files' --flag="a b""#).unwrap(),
            [
                "npx",
                "-y",
                "@scope/server",
                "--dir",
                r"C:\My Files",
                "--flag=a b"
            ]
        );
        assert!(split_command("node \"unclosed").is_err());
    }

    fn devbox() -> McpServer {
        let mut server = McpServer::local("npx", vec!["@microsoft/devbox-mcp".into()]);
        server.tools = vec![
            "devbox_resource".into(),
            "devbox_action".into(),
            "kusto_query".into(),
        ];
        server.arg_rules = vec![
            ArgRule::parse_allow("devbox_resource:operation=read").unwrap(),
            ArgRule::parse_allow(" devbox_action : action = start, stop ,restart").unwrap(),
            ArgRule::parse_deny_prefix("kusto_query:query=.drop").unwrap(),
            ArgRule::parse_deny_prefix("kusto_query:query=.set").unwrap(),
        ];
        server
    }

    #[test]
    fn argument_rules_are_parsed_validated_saved_and_given_to_the_providers() {
        let server = devbox();
        server.validate("devbox").unwrap();
        server.check_rules_on_allowed_tools("devbox").unwrap();
        assert_eq!(
            server
                .arg_rules
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            [
                "--allow-arg devbox_resource:operation=read",
                "--allow-arg devbox_action:action=start,stop,restart",
                "--deny-arg-prefix kusto_query:query=.drop",
                "--deny-arg-prefix kusto_query:query=.set",
            ]
        );
        let saved = serde_json::to_string(&server).unwrap();
        assert_eq!(serde_json::from_str::<McpServer>(&saved).unwrap(), server);
        let json = server.to_json();
        assert_eq!(
            json["argRules"][0],
            serde_json::json!({
                "rule": "allow", "tool": "devbox_resource", "arg": "operation", "values": ["read"]
            })
        );
        assert_eq!(json["argRules"][2]["rule"], "deny_prefix");
        assert!(
            McpServer::local("x", vec![])
                .to_json()
                .get("argRules")
                .is_none(),
            "servers without rules are given as before"
        );

        for bad in [
            "devbox_resource",
            "devbox_resource:operation",
            ":operation=read",
            "devbox_resource:=read",
            "devbox_resource:operation=",
            "devbox_resource:operation=read,,delete",
            "bad tool:operation=read",
        ] {
            assert!(ArgRule::parse_allow(bad).is_err(), "{bad:?}");
        }
        for bad in ["kusto_query:query=", "kusto_query:query=  ", "kusto_query"] {
            assert!(ArgRule::parse_deny_prefix(bad).is_err(), "{bad:?}");
        }
        let mut unlisted = devbox();
        unlisted.tools = vec!["devbox_action".into(), "kusto_query".into()];
        let err = unlisted
            .check_rules_on_allowed_tools("devbox")
            .unwrap_err()
            .to_string();
        assert!(err.contains("add --tool devbox_resource"), "{err}");
        let mut all_tools = devbox();
        all_tools.tools.clear();
        all_tools.check_rules_on_allowed_tools("devbox").unwrap();
        let mut sneaky = devbox();
        sneaky.arg_rules.push(ArgRule::Allow {
            tool: "devbox_resource".into(),
            arg: "operation".into(),
            values: vec![" read".into()],
        });
        assert!(
            sneaky.validate("devbox").is_err(),
            "a value is kept trimmed"
        );
    }

    /// #886: a rule reads back as it shows, as the web UI's offer form takes it: each kind,
    /// its option apart from its value or joined to it by `=`. Anything else is refused, saying
    /// how a rule starts or what it must look like.
    #[test]
    fn argument_rules_read_back_as_they_show() {
        let mut rules = devbox().arg_rules;
        rules.push(ArgRule::parse_deny("kusto_query:cluster").unwrap());
        for rule in &rules {
            assert_eq!(&rule.to_string().parse::<ArgRule>().unwrap(), rule);
        }
        assert_eq!(
            " --allow-arg=devbox_action:action=start "
                .parse::<ArgRule>()
                .unwrap(),
            ArgRule::parse_allow("devbox_action:action=start").unwrap()
        );
        for bad in [
            "devbox_action:action=start",
            "--allow devbox_action:action=start",
            "--allow-args devbox_action:action=start",
        ] {
            let err = bad.parse::<ArgRule>().unwrap_err().to_string();
            assert!(
                err.ends_with("start it with --allow-arg, --deny-arg-prefix or --deny-arg"),
                "{err}"
            );
        }
        let err = "--allow-arg devbox_action"
            .parse::<ArgRule>()
            .unwrap_err()
            .to_string();
        assert!(err.contains("must look like TOOL:ARG=VALUE"), "{err}");
    }

    #[test]
    fn argument_rules_refuse_calls_that_break_them_and_pass_the_rest() {
        use serde_json::json;
        let server = devbox();
        let refused = |tool: &str, args: serde_json::Value| server.arg_refusal(tool, &args);
        for (tool, args) in [
            ("devbox_resource", json!({"operation": "read"})),
            (
                "devbox_resource",
                json!({"operation": "  read\n", "name": "box1"}),
            ),
            ("devbox_action", json!({"action": "restart"})),
            ("kusto_query", json!({"query": "StormEvents | take 10"})),
            (
                "kusto_query",
                json!({"query": "// .drop is refused\nT | where x == '.drop'"}),
            ),
            ("kusto_query", json!({})),
            ("other_tool", json!({"operation": "delete"})),
            ("other_tool", json!("not an object")),
        ] {
            assert_eq!(refused(tool, args.clone()), None, "{tool} {args}");
        }
        let cases = [
            (
                "devbox_resource",
                json!({"operation": "delete"}),
                "operation is \"delete\"",
            ),
            (
                "devbox_resource",
                json!({"operation": "Read"}),
                "operation is \"Read\"",
            ),
            (
                "devbox_resource",
                json!({}),
                "has no argument \"operation\"",
            ),
            (
                "devbox_resource",
                serde_json::Value::Null,
                "has no argument",
            ),
            (
                "devbox_resource",
                json!({"operation": ["read"]}),
                "isn't a string",
            ),
            (
                "devbox_resource",
                json!({"operation": "read", "Operation": "delete"}),
                "operation is \"delete\"",
            ),
            (
                "devbox_resource",
                json!("operation=read"),
                "aren't an object",
            ),
            (
                "devbox_action",
                json!({"action": "repair"}),
                "start,stop,restart",
            ),
            (
                "kusto_query",
                json!({"query": ".drop table T"}),
                "starts with \".drop\"",
            ),
            (
                "kusto_query",
                json!({"query": "  \n.SET x <| T"}),
                "starts with \".set\"",
            ),
            (
                "kusto_query",
                json!({"query": "// a comment\r\n\n  // another\u{2028}\t.drop table T"}),
                "--deny-arg-prefix kusto_query:query=.drop",
            ),
            ("kusto_query", json!({"query": null}), "isn't a string"),
            (
                "kusto_query",
                json!({"Query": ".drop table T"}),
                "starts with",
            ),
        ];
        for (tool, args, why) in cases {
            let refusal = refused(tool, args.clone()).unwrap_or_default();
            assert!(refusal.contains(why), "{tool} {args}: {refusal:?}");
            assert!(refusal.contains("refused"), "{refusal}");
        }
        let long = "x".repeat(500);
        let refusal = refused("devbox_resource", json!({ "operation": long })).unwrap();
        assert!(refusal.len() < 200, "the value is cut: {refusal}");
    }

    #[test]
    fn a_deny_arg_rule_refuses_calls_that_have_the_argument_in_any_case_and_passes_the_rest() {
        use serde_json::json;
        let rule = ArgRule::parse_deny(" kusto_query : cluster ").unwrap();
        assert_eq!(rule.to_string(), "--deny-arg kusto_query:cluster");
        assert_eq!(
            serde_json::to_value(&rule).unwrap(),
            json!({"rule": "deny", "tool": "kusto_query", "arg": "cluster"})
        );
        for bad in [
            "kusto_query",
            "kusto_query:",
            ":cluster",
            "kusto_query:cluster=x",
            "bad tool:cluster",
            "kusto_query:a,b",
        ] {
            assert!(ArgRule::parse_deny(bad).is_err(), "{bad:?}");
        }

        let mut server = McpServer::local("node", vec!["kusto-server.js".into()]);
        server.tools = vec!["kusto_query".into()];
        server.add_rules(std::slice::from_ref(&rule));
        server.validate("kusto").unwrap();
        server.check_rules_on_allowed_tools("kusto").unwrap();
        let refused = |tool: &str, args: serde_json::Value| server.arg_refusal(tool, &args);
        for (tool, args) in [
            (
                "kusto_query",
                json!({"cluster-uri": "https://a", "query": "T"}),
            ),
            ("kusto_query", json!({})),
            ("kusto_query", serde_json::Value::Null),
            ("other_tool", json!({"cluster": "other"})),
        ] {
            assert_eq!(refused(tool, args.clone()), None, "{tool} {args}");
        }
        for (args, key) in [
            (json!({"cluster": "other"}), "cluster"),
            (json!({"query": "T", "CLUSTER": null}), "CLUSTER"),
            (json!({"Cluster": ""}), "Cluster"),
        ] {
            assert_eq!(
                refused("kusto_query", args),
                Some(format!(
                    "refused by the rule --deny-arg kusto_query:cluster: the call has the \
                     argument \"{key}\""
                ))
            );
        }

        // An MCP configuration file can carry it.
        let config = json!({ "mcpServers": { "kusto": {
            "command": "node",
            "args": ["kusto-server.js"],
            "tools": ["kusto_query"],
            "argRules": [server.to_json()["argRules"][0].clone()]
        }}});
        let (found, notes) = parse_config(&config, &BTreeMap::new()).unwrap();
        assert_eq!(found["kusto"].arg_rules, [rule], "{notes:?}");
    }

    #[test]
    fn importing_keeps_the_argument_rules_proofkin_can_express_and_notes_the_rest() {
        let config = serde_json::json!({ "mcpServers": {
            "devbox": {
                "command": "npx",
                "args": ["@microsoft/devbox-mcp"],
                "tools": ["devbox_resource", "task_resource"],
                "argRules": [
                    {"rule": "allow", "tool": "devbox_resource", "arg": "operation",
                     "values": ["read"]},
                    {"rule": "allow_regex", "tool": "task_resource", "arg": "operation",
                     "pattern": "^list"},
                    {"rule": "allow", "tool": "devbox_action", "arg": "action",
                     "values": ["start"]},
                    {"rule": "allow", "tool": "task_resource", "arg": "operation",
                     "values": [""]}
                ]
            },
            "workiq": {
                "url": "https://workiq.svc.cloud.microsoft/mcp",
                "argRules": []
            }
        }});
        let (found, notes) = parse_config(&config, &BTreeMap::new()).unwrap();
        assert_eq!(
            found["devbox"].arg_rules,
            [ArgRule::parse_allow("devbox_resource:operation=read").unwrap()]
        );
        for expected in [
            "devbox: its argument rule \"{",
            "devbox: its rule --allow-arg devbox_action:action=start is on a tool it doesn't offer",
            "devbox: left out an argument rule: invalid value \"\"",
            "workiq: its argument rules (argRules) can't be expressed for Work IQ",
        ] {
            assert!(
                notes.iter().any(|n| n.starts_with(expected)),
                "{expected}: {notes:?}"
            );
        }
        assert!(notes.iter().any(|n| n.contains("allow_regex")), "{notes:?}");
        let fill = Fill {
            plugin_root: None,
            data_dir: None,
            folder: std::path::Path::new("/work"),
            values: &BTreeMap::new(),
        };
        let server = found["devbox"].instantiate(&fill).unwrap();
        assert_eq!(server.arg_rules, found["devbox"].arg_rules);
    }
}
