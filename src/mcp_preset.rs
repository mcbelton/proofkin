//! Built-in MCP servers: servers Proofkin knows how to start with safe defaults from one
//! option of `proofkin mcp add`, next to Work IQ (`--workiq`).
//!
//! Azure Data Explorer (`--azure-data-explorer`): Microsoft's Azure MCP server
//! (`@azure/mcp`, a pinned version) with only its Kusto tools, in read-only mode, started
//! with `npx` on this machine. It signs in with the folder owner's Azure identity here
//! (`DefaultAzureCredential`: Azure CLI, VS Code, Azure PowerShell or Windows SSO), so
//! calls get that identity's access. Its argument rules ([`ArgRule`]) refuse KQL
//! management commands, and with a cluster URI keep every call on that cluster.
//!
//! Microsoft Dev Box (`--devbox`): Microsoft's Dev Box MCP server (`@microsoft/devbox-mcp`,
//! a pinned version) run with `node` from its install in Proofkin's own folder
//! ([`devbox_dir`]), never with `npx`, which resolves and installs the package again at each
//! start. [`devbox`] installs it there with npm and checks it, when the server is added and
//! again before it is used. It signs in the same way, so calls get the owner's access to their
//! dev boxes. Its tools put reads and changes behind one argument, so its argument rules allow
//! only reads and the power actions (start, stop, restart). The owner's rule: creating, deleting
//! and repairing dev boxes are never allowed, and no rule of the owner's own can allow them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::llm::Access;
use crate::mcp::{ArgRule, McpServer};

pub mod devbox;

/// The least access a peer's task needs to use a built-in server, unless its owner gives
/// another: none of their tools touches the folder's files.
pub const PRESET_ACCESS: Access = Access::ReadOnly;

/// The `@azure/mcp` version the preset was tested with, and runs unless told otherwise.
pub const ADX_VERSION: &str = "4.0.0-beta.11";

/// Its tools with `--namespace kusto --mode all --read-only`, all annotated read-only (as
/// its `tools/list` gives them).
pub const ADX_TOOLS: [&str; 7] = [
    "kusto_cluster_list",
    "kusto_cluster_get",
    "kusto_database_list",
    "kusto_table_list",
    "kusto_table_schema",
    "kusto_sample",
    "kusto_query",
];

/// Those of [`ADX_TOOLS`] that take a `cluster-uri` argument.
pub const ADX_CLUSTER_TOOLS: [&str; 5] = [
    "kusto_database_list",
    "kusto_table_list",
    "kusto_table_schema",
    "kusto_sample",
    "kusto_query",
];

/// The tool that runs KQL: its description says it can run management operations.
const QUERY_TOOL: &str = "kusto_query";
const QUERY_ARG: &str = "query";
/// KQL management commands start with a dot (`.drop`, `.set`, `.show`…).
const MANAGEMENT_PREFIX: &str = ".";
const CLUSTER_ARG: &str = "cluster-uri";
/// The arguments its cluster tools also take to name a cluster, instead of `cluster-uri`.
const OTHER_CLUSTER_ARGS: [&str; 2] = ["cluster", "subscription"];

/// The package the Dev Box preset runs.
pub const DEVBOX_PACKAGE: &str = "@microsoft/devbox-mcp";

/// The [`DEVBOX_PACKAGE`] version the preset was tested with, and runs unless told otherwise.
/// The package is in alpha and its tool names may change: the check of an install
/// ([`devbox::Install::check`]) wants the tools this version lists, [`DEVBOX_LISTED`].
pub const DEVBOX_VERSION: &str = "0.0.3-alpha.4";

/// The tools [`DEVBOX_VERSION`] lists (`tools/list`): those tasks may call, [`DEVBOX_TOOLS`],
/// and the one the preset leaves out.
pub const DEVBOX_LISTED: [&str; 10] = [
    "devbox_resource",
    "project_resource",
    "pool_resource",
    "schedule_resource",
    "get_operation_status",
    "devbox_entra_id_check",
    "devbox_think",
    "search_doc",
    "devbox_action",
    DEVBOX_LEFT_OUT,
];

/// The tools of [`DEVBOX_PACKAGE`] tasks may call, as its `tools/list` gives them: reads, and
/// `devbox_action` for the power actions. It also has `task_resource`, left out.
pub const DEVBOX_TOOLS: [&str; 9] = [
    "devbox_resource",
    "project_resource",
    "pool_resource",
    "schedule_resource",
    "get_operation_status",
    "devbox_entra_id_check",
    "devbox_think",
    "search_doc",
    "devbox_action",
];

/// The tool of [`DEVBOX_PACKAGE`] the preset leaves out until the owner decides on it.
const DEVBOX_LEFT_OUT: &str = "task_resource";
const DEVBOX_LEFT_OUT_WHY: &str = "its runTasks runs commands on a dev box";

/// The Dev Box tools that put reads and changes behind one argument: that argument, which
/// each call must give, and the only values it may have. Others are left out until the owner
/// decides on them: a connection link (`devbox_action` `getRemoteConnection`) and changing
/// the auto-shutdown schedule (`schedule_resource` `delayAll` and `skipAll`).
const DEVBOX_ALLOWED: [(&str, &str, &[&str]); 5] = [
    ("devbox_resource", "operation", &["read"]),
    ("project_resource", "operation", &["read"]),
    ("pool_resource", "operation", &["read"]),
    ("schedule_resource", "action", &["listAll"]),
    ("devbox_action", "action", &["start", "stop", "restart"]),
];

/// The owner's rule: what tasks never do to a dev box, whatever rules are added.
const DEVBOX_NEVER: [(&str, &str, &str); 3] = [
    ("devbox_resource", "operation", "create"),
    ("devbox_resource", "operation", "delete"),
    ("devbox_action", "action", "repair"),
];
const DEVBOX_NEVER_WHY: &str = "creating, deleting and repairing dev boxes are never allowed";

/// The server's script in an install of [`DEVBOX_PACKAGE`], by the parts of its path.
const DEVBOX_SCRIPT: [&str; 5] = [
    "node_modules",
    "@microsoft",
    "devbox-mcp",
    "dist",
    "devbox-mcp-server.mjs",
];

/// A built-in server an [`McpServer`] was made from, with the options it was given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "kebab-case")]
pub enum McpPreset {
    /// `--azure-data-explorer [--cluster-uri URI] [--version V]`.
    AzureDataExplorer {
        /// The `@azure/mcp` version it runs.
        version: String,
        /// The only cluster its tools may be given, if one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cluster_uri: Option<String>,
    },
    /// `--devbox [--version V]`.
    #[serde(rename = "devbox")]
    DevBox {
        /// The [`DEVBOX_PACKAGE`] version it runs, from its install in [`devbox_dir`].
        version: String,
    },
}

impl std::fmt::Display for McpPreset {
    /// The preset, its version, and its cluster or what it may do, for listings.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpPreset::AzureDataExplorer {
                version,
                cluster_uri,
            } => {
                write!(
                    f,
                    "Azure Data Explorer (--azure-data-explorer), @azure/mcp {version}, "
                )?;
                match cluster_uri {
                    Some(uri) => write!(f, "only the cluster {uri}"),
                    None => write!(f, "any cluster"),
                }
            }
            McpPreset::DevBox { version } => write!(
                f,
                "Microsoft Dev Box (--devbox), {DEVBOX_PACKAGE} {version}, reads and start, stop \
                 or restart; never create, delete or repair"
            ),
        }
    }
}

/// Checks an `@azure/mcp` version for `npx`: letters, digits, '.', '-' and '+'.
fn parse_version(text: &str) -> Result<String> {
    let version = text.trim();
    let valid = !version.is_empty()
        && version.len() <= 64
        && version.starts_with(|c: char| c.is_ascii_alphanumeric())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    if !valid {
        bail!("--version {text:?} isn't a version of @azure/mcp (like {ADX_VERSION})");
    }
    Ok(version.to_owned())
}

/// Checks a [`DEVBOX_PACKAGE`] version to pin: exactly one, MAJOR.MINOR.PATCH with an
/// optional -PRERELEASE of dot-separated lowercase letters, digits and '-' (like
/// [`DEVBOX_VERSION`]), not a tag such as `latest` or a range. It names the folder the version
/// is installed in, so two versions never share one where case doesn't count.
fn parse_exact_version(text: &str) -> Result<String> {
    let version = text.trim();
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let number = |part: &str| {
        !part.is_empty()
            && part.chars().all(|c| c.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    let identifier = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let valid = version.len() <= 64
        && numbers.len() == 3
        && numbers.iter().all(|part| number(part))
        && pre.is_none_or(|pre| pre.split('.').all(identifier));
    if !valid {
        bail!(
            "--version {text:?} isn't an exact version of {DEVBOX_PACKAGE} (like \
             {DEVBOX_VERSION}): a tag such as latest, or a range, can't be pinned"
        );
    }
    Ok(version.to_owned())
}

/// The folder in Proofkin's own folder that [`DEVBOX_PACKAGE`] `version` is installed in
/// (`npm install --prefix`, see [`devbox::Install`]), and the Dev Box preset runs it from:
/// `<Proofkin home>/mcp/devbox/<version>`.
pub fn devbox_dir(version: &str) -> Result<PathBuf> {
    let version = parse_exact_version(version)?;
    let home = std::path::absolute(crate::profile::data_root()?)
        .context("resolving Proofkin home for the Dev Box MCP server")?;
    Ok(devbox_root(&home).join(version))
}

/// The folder in Proofkin home `home` that the versions of [`DEVBOX_PACKAGE`] are installed in.
fn devbox_root(home: &Path) -> PathBuf {
    home.join("mcp").join("devbox")
}

/// The server's script in [`devbox_dir`], which the Dev Box preset runs with `node`.
pub fn devbox_script(version: &str) -> Result<PathBuf> {
    let mut script = devbox_dir(version)?;
    script.extend(DEVBOX_SCRIPT);
    Ok(script)
}

/// Why one of `rules` can't be on the Dev Box server, if one can't. A rule of the owner's own
/// on an argument the preset limits ([`DEVBOX_ALLOWED`]) may only narrow what it allows: it
/// can't name a value the preset leaves out, least of all one that creates, deletes or repairs
/// a dev box ([`DEVBOX_NEVER`]).
fn devbox_widening(rules: &[ArgRule]) -> Option<String> {
    rules.iter().find_map(|rule| {
        let ArgRule::Allow { arg, values, .. } = rule else {
            return None;
        };
        let (tool, name, allowed) = DEVBOX_ALLOWED
            .into_iter()
            .find(|&(tool, name, _)| rule.applies_to(tool) && arg.eq_ignore_ascii_case(name))?;
        let never = |value: &str| {
            DEVBOX_NEVER
                .iter()
                .any(|&(t, a, v)| t == tool && a == name && value.eq_ignore_ascii_case(v))
        };
        if let Some(value) = values.iter().find(|value| never(value)) {
            return Some(format!(
                "the rule {rule} can't allow {name}={value}: {DEVBOX_NEVER_WHY}"
            ));
        }
        let value = values
            .iter()
            .find(|value| !allowed.contains(&value.as_str()))?;
        let only = alternatives(allowed);
        Some(format!(
            "the rule {rule} can't allow {name}={value}: tasks may call {tool} only with \
             {name} {only}"
        ))
    })
}

/// `values` as alternatives in words: `a`, `a or b`, `a, b or c`.
fn alternatives(values: &[&str]) -> String {
    match values {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// Checks a cluster's address: `https://` and a host (and port), nothing else. Returns it
/// as `https://host[:port]`, without a trailing slash.
fn parse_cluster_uri(text: &str) -> Result<String> {
    let shape = "--cluster-uri must be a cluster's https:// address, like \
                 https://mycluster.westeurope.kusto.windows.net";
    let url = reqwest::Url::parse(text.trim())
        .ok()
        .with_context(|| format!("{shape}, not {text:?}"))?;
    let host = url.host_str().filter(|host| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && !host.contains(',')
    });
    let Some(host) = host else {
        bail!("{shape}, not {text:?}");
    };
    Ok(match url.port() {
        Some(port) => format!("https://{host}:{port}"),
        None => format!("https://{host}"),
    })
}

impl McpPreset {
    /// The Azure Data Explorer preset: `version` (none: [`ADX_VERSION`]) and, if given,
    /// the only cluster its tools may be given.
    pub fn azure_data_explorer(version: Option<&str>, cluster_uri: Option<&str>) -> Result<Self> {
        Ok(McpPreset::AzureDataExplorer {
            version: parse_version(version.unwrap_or(ADX_VERSION))?,
            cluster_uri: cluster_uri.map(parse_cluster_uri).transpose()?,
        })
    }

    /// The Dev Box preset: `version` (none: [`DEVBOX_VERSION`]), an exact version.
    pub fn devbox(version: Option<&str>) -> Result<Self> {
        Ok(McpPreset::DevBox {
            version: parse_exact_version(version.unwrap_or(DEVBOX_VERSION))?,
        })
    }

    /// The tools it can offer.
    pub fn tools(&self) -> &'static [&'static str] {
        match self {
            McpPreset::AzureDataExplorer { .. } => &ADX_TOOLS,
            McpPreset::DevBox { .. } => &DEVBOX_TOOLS,
        }
    }

    /// The version of its package it runs.
    pub fn version(&self) -> &str {
        match self {
            McpPreset::AzureDataExplorer { version, .. } | McpPreset::DevBox { version } => version,
        }
    }

    /// Makes sure it can start, before the server is used: a Dev Box server's install is there
    /// and passes its check, installed again from scratch with npm if it was missing or broken
    /// ([`devbox::Install::ensure`]). npx installs Azure Data Explorer's package itself.
    pub async fn ready(&self) -> Result<()> {
        match self {
            McpPreset::AzureDataExplorer { .. } => Ok(()),
            McpPreset::DevBox { version } => {
                let install = devbox::Install::of(version)?;
                install.ensure(&devbox::Npm::system()).await.map(drop)
            }
        }
    }

    /// That it offers only [`McpPreset::tools`], not `tool`, and why it leaves `tool` out if
    /// it does.
    fn offers_only(&self, tool: &str) -> String {
        let why = match self {
            McpPreset::DevBox { .. } if tool == DEVBOX_LEFT_OUT => {
                format!(" ({tool} is left out: {DEVBOX_LEFT_OUT_WHY})")
            }
            _ => String::new(),
        };
        let all = self.tools().join(", ");
        format!("offers only {all}, not '{tool}'{why}")
    }

    /// The command that starts it, and its arguments.
    pub fn command(&self) -> Result<(&'static str, Vec<String>)> {
        match self {
            McpPreset::AzureDataExplorer { version, .. } => {
                let package = format!("@azure/mcp@{version}");
                let args = [
                    "-y",
                    package.as_str(),
                    "server",
                    "start",
                    "--namespace",
                    "kusto",
                    "--mode",
                    "all",
                    "--read-only",
                ];
                Ok(("npx", args.map(str::to_owned).to_vec()))
            }
            McpPreset::DevBox { version } => {
                let script = devbox_script(version)?;
                match script.to_str() {
                    Some(script) => Ok(("node", vec![script.to_owned()])),
                    None => bail!("Proofkin home is not valid UTF-8: {}", script.display()),
                }
            }
        }
    }

    /// The argument rules it needs when tasks may call `tools`. Azure Data Explorer:
    /// `kusto_query` refuses management commands, and with a cluster URI every tool that
    /// takes `cluster-uri` must be given that URI (with or without a trailing slash) and
    /// can't name a cluster another way (`cluster` and `subscription`). Dev Box: each tool
    /// that puts reads and changes behind one argument must be given it, with a value that
    /// reads, or for `devbox_action` start, stop or restart.
    pub fn rules(&self, tools: &[String]) -> Vec<ArgRule> {
        let offered = |tool: &str| tools.iter().any(|t| t == tool);
        match self {
            McpPreset::AzureDataExplorer { cluster_uri, .. } => {
                let mut rules = Vec::new();
                if offered(QUERY_TOOL) {
                    rules.push(ArgRule::DenyPrefix {
                        tool: QUERY_TOOL.to_owned(),
                        arg: QUERY_ARG.to_owned(),
                        prefix: MANAGEMENT_PREFIX.to_owned(),
                    });
                }
                if let Some(uri) = cluster_uri {
                    for tool in ADX_CLUSTER_TOOLS {
                        if !offered(tool) {
                            continue;
                        }
                        rules.push(ArgRule::Allow {
                            tool: tool.to_owned(),
                            arg: CLUSTER_ARG.to_owned(),
                            values: vec![uri.clone(), format!("{uri}/")],
                        });
                        for arg in OTHER_CLUSTER_ARGS {
                            rules.push(ArgRule::Deny {
                                tool: tool.to_owned(),
                                arg: arg.to_owned(),
                            });
                        }
                    }
                }
                rules
            }
            McpPreset::DevBox { .. } => DEVBOX_ALLOWED
                .into_iter()
                .filter(|&(tool, ..)| offered(tool))
                .map(|(tool, arg, values)| ArgRule::Allow {
                    tool: tool.to_owned(),
                    arg: arg.to_owned(),
                    values: values.iter().map(|value| (*value).to_owned()).collect(),
                })
                .collect(),
        }
    }

    /// The server, offering `tools` (none: all of [`McpPreset::tools`]) with the rules
    /// they need, to tasks with at least [`PRESET_ACCESS`].
    pub fn server(&self, tools: &[String]) -> Result<McpServer> {
        let all = self.tools();
        if let Some(bad) = tools.iter().find(|t| !all.contains(&t.as_str())) {
            bail!("{} {}", self.flag(), self.offers_only(bad));
        }
        let tools: Vec<String> = if tools.is_empty() {
            all.iter().map(|t| (*t).to_owned()).collect()
        } else {
            tools.to_vec()
        };
        let (command, args) = self.command()?;
        let mut server = McpServer::local(command, args);
        server.arg_rules = self.rules(&tools);
        server.tools = tools;
        server.access = PRESET_ACCESS;
        server.preset = Some(self.clone());
        Ok(server)
    }

    /// Fails unless `server` (called `name`) is still what the preset makes: its command,
    /// tools tasks may call (listed: a newer version may add tools), and the rules those
    /// tools need. Rules of the owner's own may come on top; on a Dev Box server they may
    /// only narrow what it allows, and never allow creating, deleting or repairing a dev box.
    pub fn check(&self, server: &McpServer, name: &str) -> Result<()> {
        let what = format!("MCP server '{name}' is the built-in {}", self.title());
        match self {
            McpPreset::AzureDataExplorer {
                version,
                cluster_uri,
            } => {
                if parse_version(version)? != *version
                    || cluster_uri
                        .as_deref()
                        .map(parse_cluster_uri)
                        .transpose()?
                        .as_ref()
                        != cluster_uri.as_ref()
                {
                    bail!("{what}: its version or cluster URI was changed by hand");
                }
            }
            McpPreset::DevBox { version } => {
                if parse_exact_version(version).ok().as_ref() != Some(version) {
                    bail!("{what}: its version was changed by hand");
                }
            }
        }
        let (command, args) = self.command()?;
        if server.command.as_deref() != Some(command)
            || server.args != args
            || !server.env.is_empty()
            || server.url.is_some()
            || !server.headers.is_empty()
            || server.sse
            || server.workiq
            || server.from.is_some()
        {
            bail!(
                "{what}: it starts with `{command} {}` and nothing else",
                args.join(" ")
            );
        }
        let all = self.tools();
        if server.tools.is_empty() {
            bail!(
                "{what}: list the tools tasks may call (of {})",
                all.join(", ")
            );
        }
        if let Some(bad) = server.tools.iter().find(|t| !all.contains(&t.as_str())) {
            bail!("{what}: it {}", self.offers_only(bad));
        }
        if let Some(rule) = self
            .rules(&server.tools)
            .into_iter()
            .find(|rule| !server.arg_rules.contains(rule))
        {
            bail!("{what}: it needs the rule {rule}");
        }
        if let McpPreset::DevBox { .. } = self
            && let Some(why) = devbox_widening(&server.arg_rules)
        {
            bail!("{what}: {why}");
        }
        Ok(())
    }

    /// What its owner should know once it is offered: what it runs with, and what it needs.
    pub fn added_note(&self) -> String {
        let providers =
            "Claude and Copilot tasks can use it; Codex tasks can't (it has argument rules).";
        match self {
            McpPreset::AzureDataExplorer { .. } => format!(
                "It runs here with your Azure sign-in (Azure CLI, VS Code, Azure PowerShell or \
                 Windows SSO), so tasks' calls get your access to the clusters (Viewer or more \
                 on a database to read it), and needs Node.js 18+ for npx: `proofkin doctor` \
                 checks both. {providers}"
            ),
            McpPreset::DevBox { version } => {
                let install = match devbox_dir(version) {
                    Ok(dir) => dir.display().to_string(),
                    Err(e) => format!("Proofkin's own folder ({e:#})"),
                };
                format!(
                    "It runs here with your Azure sign-in (Azure CLI, VS Code, Azure PowerShell \
                     or Windows SSO), so tasks' calls get your access to your dev boxes (as a Dev \
                     Box User on their projects): they may read dev boxes, projects, pools and \
                     schedules, and start, stop or restart a dev box; {DEVBOX_NEVER_WHY}. It runs \
                     node (Node.js 18+) on {DEVBOX_PACKAGE} {version}, installed with npm in \
                     {install} and checked; Proofkin installs it again from scratch whenever it \
                     finds it missing or broken before it uses the server. `proofkin doctor` \
                     checks the install and the sign-in too. {providers}"
                )
            }
        }
    }

    /// What tasks may never do with it, whatever rules are added, for listings: on a Dev Box
    /// server, create, delete or repair a dev box. Azure Data Explorer has no more than its
    /// rules.
    pub fn never(&self) -> Option<String> {
        let McpPreset::DevBox { .. } = self else {
            return None;
        };
        let mut calls: Vec<(&str, &str, Vec<&str>)> = Vec::new();
        for (tool, arg, value) in DEVBOX_NEVER {
            match calls.iter_mut().find(|(t, a, _)| (*t, *a) == (tool, arg)) {
                Some((_, _, values)) => values.push(value),
                None => calls.push((tool, arg, vec![value])),
            }
        }
        let calls: Vec<String> = calls
            .iter()
            .map(|(tool, arg, values)| format!("{tool} {arg}={}", alternatives(values)))
            .collect();
        Some(format!(
            "creating, deleting and repairing dev boxes ({}), whatever rules are added",
            calls.join(", ")
        ))
    }

    /// The `proofkin mcp add` option that makes it.
    fn flag(&self) -> &'static str {
        match self {
            McpPreset::AzureDataExplorer { .. } => "--azure-data-explorer",
            McpPreset::DevBox { .. } => "--devbox",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            McpPreset::AzureDataExplorer { .. } => "Azure Data Explorer server",
            McpPreset::DevBox { .. } => "Microsoft Dev Box server",
        }
    }
}

/// The major version of Node.js in what `node --version` says (`v20.11.1`: 20).
fn node_major(version: &str) -> Option<u32> {
    version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// Whether `npx` can start the Azure Data Explorer server, for `doctor`: `node` and `npx`
/// are their `--version` outputs (none: not found). Returns whether it can, and what to do.
pub fn npx_ready(node: Option<&str>, npx: Option<&str>) -> (bool, String) {
    let major = node.and_then(node_major);
    match (node, major, npx) {
        (Some(node), Some(major), _) if major < 18 => (
            false,
            format!("node {node} is too old for @azure/mcp: install Node.js 18 or later"),
        ),
        (Some(node), Some(_), Some(npx)) => (true, format!("npx {npx}, node {node}")),
        (_, _, None) => (
            false,
            "npx not found: install Node.js 18 or later (it comes with npx)".to_owned(),
        ),
        (_, _, Some(_)) => (
            false,
            "node not found: install Node.js 18 or later".to_owned(),
        ),
    }
}

/// What the Azure CLI says about its sign-in (`az account show`), for `doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AzAccount {
    /// The Azure CLI isn't installed: the sign-in can't be checked here.
    NoCli,
    SignedIn {
        user: String,
        subscription: String,
    },
    SignedOut,
    /// It couldn't be run or said something else: why.
    Unknown(String),
}

/// A value from the CLI's output, safe to print: one line, at most 80 characters, with
/// anything that looks like a secret hidden.
fn printable(value: &serde_json::Value) -> String {
    let text: String = value
        .as_str()
        .unwrap_or("?")
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    crate::redact::redact(&text).0
}

impl AzAccount {
    /// Reads `az account show --output json`: whether it succeeded, and what it printed.
    /// Only the user's and the subscription's names are kept.
    pub fn read(success: bool, stdout: &[u8]) -> Self {
        if !success {
            return AzAccount::SignedOut;
        }
        match serde_json::from_slice::<serde_json::Value>(stdout) {
            Ok(account) if account.is_object() => AzAccount::SignedIn {
                user: printable(&account["user"]["name"]),
                subscription: printable(&account["name"]),
            },
            _ => AzAccount::Unknown("its output isn't an account".to_owned()),
        }
    }

    /// Runs `az account show` with the Azure CLI at `az` (for at most 30 seconds). Its
    /// output stays here: only [`AzAccount::read`]'s names are kept.
    pub async fn check(az: &Path) -> Self {
        let run = tokio::process::Command::new(az)
            .args(["account", "show", "--output", "json"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(Duration::from_secs(30), run).await {
            Ok(Ok(out)) => Self::read(out.status.success(), &out.stdout),
            Ok(Err(e)) => AzAccount::Unknown(format!("it didn't run: {e}")),
            Err(_) => AzAccount::Unknown("it took over 30 seconds".to_owned()),
        }
    }

    /// Whether an Azure sign-in is available, and what to do if not.
    pub fn report(&self) -> (bool, String) {
        let others = "VS Code, Azure PowerShell or Windows SSO";
        match self {
            AzAccount::SignedIn { user, subscription } => (
                true,
                format!(
                    "Azure CLI signed in as {user} (subscription {subscription}); Data Explorer \
                     and Dev Box calls run with this identity's access"
                ),
            ),
            AzAccount::SignedOut => (
                false,
                format!("the Azure CLI isn't signed in: run az login (or sign in with {others})"),
            ),
            AzAccount::NoCli => (
                false,
                format!(
                    "Azure CLI not found, so not checked: the Data Explorer and Dev Box servers \
                     sign in with the Azure CLI, {others}; install the Azure CLI and run az \
                     login, or sign in with one of the others"
                ),
            ),
            AzAccount::Unknown(why) => (
                false,
                format!(
                    "couldn't check the Azure CLI's sign-in ({why}): run az account show to see \
                     why, and az login if it isn't signed in"
                ),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_azure_data_explorer_preset_runs_the_pinned_read_only_kusto_server_with_its_rules() {
        let preset = McpPreset::azure_data_explorer(None, None).unwrap();
        let server = preset.server(&[]).unwrap();
        server.validate("adx").unwrap();
        server.check_rules_on_allowed_tools("adx").unwrap();
        assert_eq!(server.command.as_deref(), Some("npx"));
        assert_eq!(
            server.describe(),
            "npx -y @azure/mcp@4.0.0-beta.11 server start --namespace kusto --mode all --read-only"
        );
        assert_eq!(
            server.tools,
            [
                "kusto_cluster_list",
                "kusto_cluster_get",
                "kusto_database_list",
                "kusto_table_list",
                "kusto_table_schema",
                "kusto_sample",
                "kusto_query",
            ]
        );
        let rules: Vec<String> = server.arg_rules.iter().map(ToString::to_string).collect();
        assert_eq!(rules, ["--deny-arg-prefix kusto_query:query=."]);
        assert_eq!(
            preset.to_string(),
            "Azure Data Explorer (--azure-data-explorer), @azure/mcp 4.0.0-beta.11, any cluster"
        );
        assert_eq!(server.access, Access::ReadOnly);
        let saved = serde_json::to_value(&server).unwrap();
        assert_eq!(
            saved["preset"],
            json!({"name": "azure-data-explorer", "version": "4.0.0-beta.11"})
        );
        assert_eq!(serde_json::from_value::<McpServer>(saved).unwrap(), server);
        assert!(
            server.to_json().get("preset").is_none(),
            "the providers get the server, its tools and rules"
        );

        // --version and --cluster-uri change the command and the rules.
        let pinned = McpPreset::azure_data_explorer(
            Some("4.1.0"),
            Some(" https://Help.Kusto.Windows.net/ "),
        )
        .unwrap();
        assert_eq!(
            pinned,
            McpPreset::AzureDataExplorer {
                version: "4.1.0".into(),
                cluster_uri: Some("https://help.kusto.windows.net".into()),
            }
        );
        let server = pinned.server(&[]).unwrap();
        server.validate("adx").unwrap();
        assert_eq!(server.args[1], "@azure/mcp@4.1.0");
        let rules: Vec<String> = server.arg_rules.iter().map(ToString::to_string).collect();
        let cluster = "cluster-uri=https://help.kusto.windows.net,https://help.kusto.windows.net/";
        let mut expected = vec!["--deny-arg-prefix kusto_query:query=.".to_owned()];
        for tool in ADX_CLUSTER_TOOLS {
            expected.push(format!("--allow-arg {tool}:{cluster}"));
            expected.push(format!("--deny-arg {tool}:cluster"));
            expected.push(format!("--deny-arg {tool}:subscription"));
        }
        assert_eq!(rules, expected);
        assert!(
            pinned
                .to_string()
                .ends_with("@azure/mcp 4.1.0, only the cluster https://help.kusto.windows.net")
        );

        // Fewer tools: only their rules. Tools it doesn't have, bad versions and addresses
        // are refused.
        let narrow = pinned
            .server(&strings(&["kusto_cluster_list", "kusto_sample"]))
            .unwrap();
        narrow.validate("adx").unwrap();
        narrow.check_rules_on_allowed_tools("adx").unwrap();
        assert_eq!(narrow.arg_rules.len(), 3);
        assert!(narrow.arg_rules.iter().all(|r| r.tool() == "kusto_sample"));
        let err = preset
            .server(&strings(&["kusto_query", "kusto_table_drop"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not 'kusto_table_drop'"), "{err}");
        for bad in ["", "4.0.0 --mode", "@latest", "4;rm", "-y"] {
            assert!(
                McpPreset::azure_data_explorer(Some(bad), None).is_err(),
                "{bad:?}"
            );
        }
        for bad in [
            "http://help.kusto.windows.net",
            "https://help.kusto.windows.net/Samples",
            "https://help.kusto.windows.net?x=1",
            "https://user@help.kusto.windows.net",
            "help.kusto.windows.net",
            "https://a,b.kusto.windows.net",
        ] {
            assert!(
                McpPreset::azure_data_explorer(None, Some(bad)).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_preset_server_changed_away_from_what_it_makes_is_refused() {
        let preset =
            McpPreset::azure_data_explorer(None, Some("https://help.kusto.windows.net")).unwrap();
        let server = preset.server(&[]).unwrap();
        let refused = |change: &dyn Fn(&mut McpServer), says: &str| {
            let mut changed = server.clone();
            change(&mut changed);
            let err = changed.validate("adx").unwrap_err().to_string();
            assert!(err.contains(says), "{err}");
        };
        refused(&|s| s.args.retain(|a| a != "--read-only"), "nothing else");
        refused(&|s| s.args[1] = "@azure/mcp@latest".into(), "nothing else");
        refused(
            &|s| {
                s.env.insert("X".into(), "y".into());
            },
            "nothing else",
        );
        refused(&|s| s.tools.clear(), "list the tools tasks may call");
        refused(&|s| s.tools.push("kusto_x".into()), "not 'kusto_x'");
        refused(
            &|s| s.arg_rules.retain(|r| r.tool() != "kusto_query"),
            "needs the rule --deny-arg-prefix kusto_query:query=.",
        );
        refused(
            &|s| {
                s.preset = Some(McpPreset::AzureDataExplorer {
                    version: "4.0.0-beta.11".into(),
                    cluster_uri: Some("https://help.kusto.windows.net/".into()),
                })
            },
            "changed by hand",
        );
        // Rules of the owner's own may come on top.
        let mut more = server.clone();
        more.add_rules(&[ArgRule::parse_deny_prefix("kusto_sample:table=.").unwrap()]);
        more.validate("adx").unwrap();

        // Editing its tools keeps the rules they need.
        let dir = tempfile::tempdir().unwrap();
        let mut shares = crate::shares::ShareStore::with_data(dir.path().join("data"));
        shares
            .add("app", dir.path(), crate::Access::ReadOnly)
            .unwrap();
        let narrow = preset.server(&strings(&["kusto_cluster_list"])).unwrap();
        assert!(narrow.arg_rules.is_empty());
        shares.add_mcp("app", "adx", narrow).unwrap();
        shares
            .edit_mcp("app", "adx", |s| {
                s.tools = strings(&["kusto_cluster_list", "kusto_query"]);
                Ok(())
            })
            .unwrap();
        let edited = &shares.get("app").unwrap().mcp["adx"];
        assert_eq!(edited.arg_rules, preset.rules(&edited.tools));
        assert_eq!(edited.arg_rules.len(), 4);
        assert!(
            shares
                .edit_mcp("app", "adx", |s| {
                    s.tools.clear();
                    Ok(())
                })
                .is_err(),
            "blank would allow every tool a newer version adds"
        );
    }

    #[test]
    fn the_azure_data_explorer_rules_refuse_management_commands_and_other_clusters() {
        let uri = "https://help.kusto.windows.net";
        let server = McpPreset::azure_data_explorer(None, Some(uri))
            .unwrap()
            .server(&[])
            .unwrap();
        let refusal = |tool: &str, args: serde_json::Value| server.arg_refusal(tool, &args);
        for (tool, args) in [
            (
                "kusto_query",
                json!({"cluster-uri": uri, "database": "Samples", "query": "StormEvents | take 10"}),
            ),
            (
                "kusto_query",
                json!({"cluster-uri": "https://help.kusto.windows.net/", "database": "Samples",
                       "query": "// recent\nStormEvents | where Text has '.drop' | count"}),
            ),
            ("kusto_database_list", json!({"cluster-uri": uri})),
            (
                "kusto_table_schema",
                json!({"cluster-uri": uri, "database": "Samples", "table": "StormEvents"}),
            ),
            ("kusto_cluster_list", json!({"subscription": "sub"})),
            (
                "kusto_cluster_get",
                json!({"subscription": "sub", "cluster": "other"}),
            ),
        ] {
            assert_eq!(refusal(tool, args.clone()), None, "{tool} {args}");
        }
        for (tool, args, says) in [
            (
                "kusto_query",
                json!({"cluster-uri": uri, "database": "Samples", "query": ".drop table StormEvents"}),
                "--deny-arg-prefix kusto_query:query=.: query starts with \".\"",
            ),
            (
                "kusto_query",
                json!({"cluster-uri": uri, "database": "Samples",
                       "query": "// tidy up\n  .set-or-append T <| StormEvents"}),
                "query starts with \".\"",
            ),
            (
                "kusto_query",
                json!({"cluster-uri": uri, "database": "Samples", "query": "\u{feff} .show tables"}),
                "query starts with \".\"",
            ),
            (
                "kusto_query",
                json!({"cluster-uri": "https://other.kusto.windows.net", "database": "Samples",
                       "query": "StormEvents | take 1"}),
                "cluster-uri is \"https://other.kusto.windows.net\"",
            ),
            (
                "kusto_sample",
                json!({"cluster-uri": "https://help.kusto.windows.net.evil.example",
                       "database": "Samples", "table": "StormEvents"}),
                "--allow-arg kusto_sample:cluster-uri=",
            ),
            (
                "kusto_table_list",
                json!({"subscription": "sub", "cluster": "other", "database": "Samples"}),
                "the call has no argument \"cluster-uri\"",
            ),
        ] {
            let why = refusal(tool, args.clone()).unwrap_or_default();
            assert!(why.contains(says), "{tool} {args}: {why:?}");
        }
        // Without --cluster-uri, any cluster; management commands are still refused.
        let any = McpPreset::azure_data_explorer(None, None)
            .unwrap()
            .server(&[])
            .unwrap();
        let other = json!({"cluster-uri": "https://other.kusto.windows.net", "query": "T"});
        assert_eq!(any.arg_refusal("kusto_query", &other), None);
        assert!(
            any.arg_refusal("kusto_query", &json!({"query": ".drop table T"}))
                .is_some()
        );
    }

    #[test]
    fn a_pinned_cluster_uri_refuses_calls_that_also_name_a_cluster_or_subscription() {
        let uri = "https://help.kusto.windows.net";
        let preset = McpPreset::azure_data_explorer(None, Some(uri)).unwrap();
        let server = preset.server(&[]).unwrap();
        for tool in ADX_CLUSTER_TOOLS {
            let pinned = json!({"cluster-uri": uri, "database": "Samples", "table": "T",
                                "query": "T | take 1"});
            assert_eq!(server.arg_refusal(tool, &pinned), None, "{tool}");
            for (arg, value) in [
                ("cluster", "other"),
                ("subscription", "sub"),
                ("Cluster", ""),
                ("SUBSCRIPTION", "sub"),
            ] {
                let mut args = pinned.clone();
                args[arg] = json!(value);
                let why = server.arg_refusal(tool, &args).unwrap_or_default();
                let rule = format!("--deny-arg {tool}:{}", arg.to_ascii_lowercase());
                assert_eq!(
                    why,
                    format!(
                        "refused by the rule {rule}: the call has the argument {}",
                        json!(arg)
                    ),
                    "{tool} {args}"
                );
            }
        }
        // Tools that don't take cluster-uri still name clusters their own way.
        let list = json!({"subscription": "sub", "cluster": "other"});
        assert_eq!(server.arg_refusal("kusto_cluster_get", &list), None);
        // Without --cluster-uri, any cluster, named any way.
        let any = McpPreset::azure_data_explorer(None, None)
            .unwrap()
            .server(&[])
            .unwrap();
        let other = json!({"subscription": "sub", "cluster": "other", "query": "T"});
        assert_eq!(any.arg_refusal("kusto_query", &other), None);

        // The server must keep them, and they come back with its tools.
        let mut changed = server.clone();
        changed
            .arg_rules
            .retain(|r| r.to_string() != "--deny-arg kusto_sample:subscription");
        let err = changed.validate("adx").unwrap_err().to_string();
        assert!(
            err.contains("needs the rule --deny-arg kusto_sample:subscription"),
            "{err}"
        );
        let mut more = server.clone();
        more.add_rules(&[ArgRule::parse_deny("kusto_cluster_get:cluster").unwrap()]);
        more.validate("adx").unwrap();

        // A pinned server saved before these rules gets them when its folder is loaded.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shares.json");
        let mut shares = crate::shares::ShareStore::with_data(dir.path().join("data"));
        shares
            .add("app", dir.path(), crate::Access::ReadOnly)
            .unwrap();
        shares.add_mcp("app", "adx", server.clone()).unwrap();
        shares
            .shares
            .iter_mut()
            .find(|s| s.name == "app")
            .unwrap()
            .mcp
            .get_mut("adx")
            .unwrap()
            .arg_rules
            .retain(|r| !matches!(r, ArgRule::Deny { .. }));
        shares.save(&file).unwrap();
        let loaded = crate::shares::ShareStore::load(&file, dir.path().join("data")).unwrap();
        let adx = &loaded.get("app").unwrap().mcp["adx"];
        assert_eq!(adx.arg_rules.len(), server.arg_rules.len());
        assert!(server.arg_rules.iter().all(|r| adx.arg_rules.contains(r)));
        adx.validate("adx").unwrap();
    }

    #[test]
    fn doctor_says_whether_npx_and_an_azure_sign_in_are_ready_and_never_prints_tokens() {
        assert_eq!(
            npx_ready(Some("v20.11.1"), Some("10.2.4")),
            (true, "npx 10.2.4, node v20.11.1".to_owned())
        );
        let (ok, says) = npx_ready(Some("v16.20.0"), Some("8.19.4"));
        assert!(
            !ok && says.contains("too old") && says.contains("18"),
            "{says}"
        );
        let (ok, says) = npx_ready(None, None);
        assert!(!ok && says.contains("install Node.js 18"), "{says}");

        let token = "eyJ0eXAiOiJKV1QiLCJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl";
        let shown = json!({
            "environmentName": "AzureCloud",
            "id": "00000000-0000-0000-0000-000000000001",
            "name": "Contoso Analytics",
            "tenantId": "00000000-0000-0000-0000-000000000002",
            "user": {"name": "alice@contoso.example", "type": "user"},
            "accessToken": token,
        });
        let account = AzAccount::read(true, shown.to_string().as_bytes());
        assert_eq!(
            account,
            AzAccount::SignedIn {
                user: "alice@contoso.example".into(),
                subscription: "Contoso Analytics".into(),
            }
        );
        let (ok, says) = account.report();
        assert!(ok, "{says}");
        assert!(says.contains("alice@contoso.example") && says.contains("Contoso Analytics"));
        assert!(!says.contains(token) && !says.contains("tenant"), "{says}");
        let sneaky = json!({"name": format!("Bearer {token}"), "user": {"name": "bob"}});
        let (_, says) = AzAccount::read(true, sneaky.to_string().as_bytes()).report();
        assert!(!says.contains(token), "{says}");

        for (account, fix) in [
            (AzAccount::read(false, b""), "run az login"),
            (AzAccount::NoCli, "install the Azure CLI and run az login"),
            (AzAccount::read(true, b"not json"), "run az account show"),
        ] {
            let (ok, says) = account.report();
            assert!(!ok && says.contains(fix), "{says}");
        }
    }

    /// Where the Dev Box preset runs `version` from: its install in Proofkin's own folder.
    fn devbox_install(version: &str) -> PathBuf {
        let home = std::path::absolute(crate::profile::data_root().unwrap()).unwrap();
        home.join("mcp").join("devbox").join(version)
    }

    #[test]
    fn devbox_preset_pins_default_version() {
        let preset = McpPreset::devbox(None).unwrap();
        assert_eq!(
            preset,
            McpPreset::DevBox {
                version: "0.0.3-alpha.4".into(),
            }
        );
        let server = preset.server(&[]).unwrap();
        server.validate("devbox").unwrap();
        server.check_rules_on_allowed_tools("devbox").unwrap();

        // node on the pinned install in Proofkin's own folder: never npx, or a tag like @latest.
        let install = devbox_install("0.0.3-alpha.4");
        assert_eq!(devbox_dir("0.0.3-alpha.4").unwrap(), install);
        let script = install
            .join("node_modules")
            .join("@microsoft")
            .join("devbox-mcp")
            .join("dist")
            .join("devbox-mcp-server.mjs");
        assert_eq!(devbox_script("0.0.3-alpha.4").unwrap(), script);
        assert_eq!(server.command.as_deref(), Some("node"));
        assert_eq!(server.args, [script.to_str().unwrap()]);
        let describe = server.describe();
        assert!(
            !describe.contains("npx") && !describe.contains("@latest"),
            "{describe}"
        );
        assert_eq!(
            server.tools,
            [
                "devbox_resource",
                "project_resource",
                "pool_resource",
                "schedule_resource",
                "get_operation_status",
                "devbox_entra_id_check",
                "devbox_think",
                "search_doc",
                "devbox_action",
            ]
        );
        assert_eq!(server.access, Access::ReadOnly);
        assert_eq!(
            preset.to_string(),
            "Microsoft Dev Box (--devbox), @microsoft/devbox-mcp 0.0.3-alpha.4, reads and start, \
             stop or restart; never create, delete or repair"
        );
        let saved = serde_json::to_value(&server).unwrap();
        assert_eq!(
            saved["preset"],
            json!({"name": "devbox", "version": "0.0.3-alpha.4"})
        );
        assert_eq!(serde_json::from_value::<McpServer>(saved).unwrap(), server);
        assert!(
            server.to_json().get("preset").is_none(),
            "the providers get the server, its tools and rules"
        );

        // It must stay that: run another way, or from another version's install, it is
        // refused, and so is a version changed by hand.
        let refused = |change: &dyn Fn(&mut McpServer), says: &str| {
            let mut changed = server.clone();
            change(&mut changed);
            let err = changed.validate("devbox").unwrap_err().to_string();
            assert!(err.contains(says), "{err}");
        };
        let only = format!("`node {}` and nothing else", script.display());
        let npx = ["-y", "@microsoft/devbox-mcp@latest"].map(str::to_owned);
        refused(
            &|s| {
                s.command = Some("npx".into());
                s.args = npx.to_vec();
            },
            &only,
        );
        let other = devbox_script("0.0.4").unwrap().display().to_string();
        refused(&|s| s.args = vec![other.clone()], &only);
        refused(&|s| s.args.push("--debug".into()), &only);
        refused(
            &|s| {
                s.env.insert("AZURE_CLIENT_ID".into(), "x".into());
            },
            &only,
        );
        for version in ["latest", " 0.0.3-alpha.4", "../0.0.3-alpha.4"] {
            let hand = McpPreset::DevBox {
                version: version.into(),
            };
            refused(
                &|s| s.preset = Some(hand.clone()),
                "its version was changed by hand",
            );
        }
    }

    #[test]
    fn devbox_preset_allows_reads_and_power_only() {
        let preset = McpPreset::devbox(None).unwrap();
        let server = preset.server(&[]).unwrap();
        let rules: Vec<String> = server.arg_rules.iter().map(ToString::to_string).collect();
        assert_eq!(
            rules,
            [
                "--allow-arg devbox_resource:operation=read",
                "--allow-arg project_resource:operation=read",
                "--allow-arg pool_resource:operation=read",
                "--allow-arg schedule_resource:action=listAll",
                "--allow-arg devbox_action:action=start,stop,restart",
            ]
        );

        // Reads, and the power actions.
        let boxes = json!({"scope": "/projects/*/users/me/devboxes/*", "operation": "read"});
        for (tool, args) in [
            ("devbox_resource", boxes),
            ("project_resource", json!({"operation": "read"})),
            ("pool_resource", json!({"operation": " read\n"})),
            ("schedule_resource", json!({"action": "listAll"})),
            ("get_operation_status", json!({"id": "op-1"})),
            ("devbox_entra_id_check", json!({})),
            ("devbox_think", json!({"thought": "Which box is off?"})),
            ("search_doc", json!({"query": "hibernate"})),
            ("devbox_action", json!({"action": "start"})),
            ("devbox_action", json!({"action": "stop", "box": "b1"})),
            ("devbox_action", json!({"action": "restart"})),
        ] {
            assert!(server.allows_tool(tool), "{tool}");
            assert_eq!(server.arg_refusal(tool, &args), None, "{tool} {args}");
        }

        // Left out until the owner decides: a connection link, changing the auto-shutdown
        // schedule, operations that don't read, and running tasks on a dev box.
        for (tool, args, says) in [
            (
                "devbox_action",
                json!({"action": "getRemoteConnection"}),
                "refused by the rule --allow-arg devbox_action:action=start,stop,restart: action \
                 is \"getRemoteConnection\"",
            ),
            (
                "schedule_resource",
                json!({"action": "delayAll"}),
                "refused by the rule --allow-arg schedule_resource:action=listAll: action is \
                 \"delayAll\"",
            ),
            (
                "schedule_resource",
                json!({"action": "skipAll"}),
                "action is \"skipAll\"",
            ),
            (
                "pool_resource",
                json!({"operation": "update"}),
                "operation is \"update\"",
            ),
            (
                "project_resource",
                json!({"operation": "Read"}),
                "operation is \"Read\"",
            ),
            (
                "devbox_resource",
                json!({"scope": "/projects/p"}),
                "the call has no argument \"operation\"",
            ),
        ] {
            let why = server.arg_refusal(tool, &args).unwrap_or_default();
            assert!(why.contains(says), "{tool} {args}: {why:?}");
        }
        assert!(!server.allows_tool("task_resource"));
        let err = preset
            .server(&strings(&["devbox_resource", "task_resource"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("--devbox offers only"), "{err}");
        let left_out = "not 'task_resource' (task_resource is left out: its runTasks runs \
                        commands on a dev box)";
        assert!(err.contains(left_out), "{err}");

        // Rules of the owner's own may narrow what it allows, never widen it.
        let mut narrow = server.clone();
        narrow.add_rules(&[ArgRule::parse_allow("devbox_action:action=start").unwrap()]);
        narrow.validate("devbox").unwrap();
        let (start, stop) = (json!({"action": "start"}), json!({"action": "stop"}));
        assert_eq!(narrow.arg_refusal("devbox_action", &start), None);
        assert!(narrow.arg_refusal("devbox_action", &stop).is_some());
        for (rule, says) in [
            (
                "devbox_action:action=start,getRemoteConnection",
                "can't allow action=getRemoteConnection: tasks may call devbox_action only with \
                 action start, stop or restart",
            ),
            (
                "schedule_resource:Action=listAll,delayAll",
                "can't allow action=delayAll: tasks may call schedule_resource only with action \
                 listAll",
            ),
            (
                "pool_resource:operation=read,update",
                "can't allow operation=update",
            ),
        ] {
            let mut wider = server.clone();
            wider.add_rules(&[ArgRule::parse_allow(rule).unwrap()]);
            let err = wider.validate("devbox").unwrap_err().to_string();
            assert!(err.contains(says), "{rule}: {err}");
        }

        // Fewer tools: only their rules, which the server must keep, and no tool it leaves out.
        let power = preset
            .server(&strings(&["devbox_resource", "devbox_action"]))
            .unwrap();
        power.validate("devbox").unwrap();
        power.check_rules_on_allowed_tools("devbox").unwrap();
        assert_eq!(power.arg_rules, preset.rules(&power.tools));
        assert_eq!(power.arg_rules.len(), 2);
        let mut unruled = power.clone();
        unruled.arg_rules.retain(|r| r.tool() != "devbox_action");
        let err = unruled.validate("devbox").unwrap_err().to_string();
        assert!(
            err.contains("needs the rule --allow-arg devbox_action:action=start,stop,restart"),
            "{err}"
        );
        let mut more = power.clone();
        more.tools.push("task_resource".into());
        let err = more.validate("devbox").unwrap_err().to_string();
        assert!(err.contains(left_out), "{err}");
    }

    #[test]
    fn devbox_preset_refuses_create_delete_repair() {
        let server = McpPreset::devbox(None).unwrap().server(&[]).unwrap();
        let boxes = "/projects/*/users/me/devboxes/*";

        // A call that asks for one is refused before it reaches the server, however it asks.
        for (tool, args, says) in [
            (
                "devbox_resource",
                json!({"scope": boxes, "operation": "create"}),
                "refused by the rule --allow-arg devbox_resource:operation=read: operation is \
                 \"create\"",
            ),
            (
                "devbox_resource",
                json!({"scope": boxes, "operation": "delete"}),
                "refused by the rule --allow-arg devbox_resource:operation=read: operation is \
                 \"delete\"",
            ),
            (
                "devbox_action",
                json!({"action": "repair", "box": "b1"}),
                "refused by the rule --allow-arg devbox_action:action=start,stop,restart: action \
                 is \"repair\"",
            ),
            (
                "devbox_resource",
                json!({"operation": " Create\n"}),
                "operation is \"Create\"",
            ),
            (
                "devbox_resource",
                json!({"operation": "DELETE"}),
                "operation is \"DELETE\"",
            ),
            (
                "devbox_resource",
                json!({"operation": "read", "Operation": "delete"}),
                "operation is \"delete\"",
            ),
            (
                "devbox_resource",
                json!({"operation": ["create"]}),
                "operation isn't a string",
            ),
            (
                "devbox.resource",
                json!({"operation": "create"}),
                "operation is \"create\"",
            ),
            (
                "devbox_action",
                json!({"action": "start", "ACTION": "repair"}),
                "action is \"repair\"",
            ),
            ("devbox_action", json!("repair"), "aren't an object"),
        ] {
            let why = server.arg_refusal(tool, &args).unwrap_or_default();
            assert!(why.contains(says), "{tool} {args}: {why:?}");
        }

        // Its rules edited by hand to allow them: its folder gets the preset's rules back when
        // it is loaded, so such calls are still refused, and the server can't be saved so.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shares.json");
        let mut shares = crate::shares::ShareStore::with_data(dir.path().join("data"));
        shares
            .add("app", dir.path(), crate::Access::ReadOnly)
            .unwrap();
        shares.add_mcp("app", "devbox", server.clone()).unwrap();
        let saved = shares
            .shares
            .iter_mut()
            .find(|s| s.name == "app")
            .unwrap()
            .mcp
            .get_mut("devbox")
            .unwrap();
        for rule in &mut saved.arg_rules {
            if let ArgRule::Allow { values, .. } = rule {
                values.extend(["create", "delete", "repair"].map(str::to_owned));
            }
        }
        shares.save(&file).unwrap();
        let loaded = crate::shares::ShareStore::load(&file, dir.path().join("data")).unwrap();
        let got = &loaded.get("app").unwrap().mcp["devbox"];
        assert!(server.arg_rules.iter().all(|r| got.arg_rules.contains(r)));
        for (tool, args) in [
            ("devbox_resource", json!({"operation": "create"})),
            ("devbox_resource", json!({"operation": "delete"})),
            ("devbox_action", json!({"action": "repair"})),
        ] {
            assert!(got.arg_refusal(tool, &args).is_some(), "{tool} {args}");
        }
        let err = got.validate("devbox").unwrap_err().to_string();
        let edited = "the rule --allow-arg devbox_resource:operation=read,create,delete,repair \
                      can't allow operation=create: creating, deleting and repairing dev boxes \
                      are never allowed";
        assert!(err.contains(edited), "{err}");
    }
}
