//! Built-in MCP servers: servers Proofkin knows how to start with safe defaults from one
//! option of `proofkin mcp add`, next to Work IQ (`--workiq`).
//!
//! Azure Data Explorer (`--azure-data-explorer`): Microsoft's Azure MCP server
//! (`@azure/mcp`, a pinned version) with only its Kusto tools, in read-only mode, started
//! with `npx` on this machine. It signs in with the folder owner's Azure identity here
//! (`DefaultAzureCredential`: Azure CLI, VS Code, Azure PowerShell or Windows SSO), so
//! calls get that identity's access. Its argument rules ([`ArgRule`]) refuse KQL
//! management commands, and with a cluster URI keep every call on that cluster.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::mcp::{ArgRule, McpServer};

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
}

impl std::fmt::Display for McpPreset {
    /// The preset, its version and its cluster, for listings.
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

    /// The tools it can offer.
    pub fn tools(&self) -> &'static [&'static str] {
        match self {
            McpPreset::AzureDataExplorer { .. } => &ADX_TOOLS,
        }
    }

    /// The command that starts it, and its arguments.
    pub fn command(&self) -> (&'static str, Vec<String>) {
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
                ("npx", args.map(str::to_owned).to_vec())
            }
        }
    }

    /// The argument rules it needs when tasks may call `tools`: `kusto_query` refuses
    /// management commands, and with a cluster URI every tool that takes `cluster-uri`
    /// must be given that URI (with or without a trailing slash) and can't name a cluster
    /// another way (`cluster` and `subscription`).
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
        }
    }

    /// The server, offering `tools` (none: all of [`McpPreset::tools`]) with the rules
    /// they need.
    pub fn server(&self, tools: &[String]) -> Result<McpServer> {
        let all = self.tools();
        if let Some(bad) = tools.iter().find(|t| !all.contains(&t.as_str())) {
            bail!(
                "--azure-data-explorer offers only {}, not '{bad}'",
                all.join(", ")
            );
        }
        let tools: Vec<String> = if tools.is_empty() {
            all.iter().map(|t| (*t).to_owned()).collect()
        } else {
            tools.to_vec()
        };
        let (command, args) = self.command();
        let mut server = McpServer::local(command, args);
        server.arg_rules = self.rules(&tools);
        server.tools = tools;
        server.preset = Some(self.clone());
        Ok(server)
    }

    /// Fails unless `server` (called `name`) is still what the preset makes: its command,
    /// tools tasks may call (listed: a newer version may add tools), and the rules those
    /// tools need. Rules of the owner's own may come on top.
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
        }
        let (command, args) = self.command();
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
            bail!("{what}: it offers only {}, not '{bad}'", all.join(", "));
        }
        if let Some(rule) = self
            .rules(&server.tools)
            .into_iter()
            .find(|rule| !server.arg_rules.contains(rule))
        {
            bail!("{what}: it needs the rule {rule}");
        }
        Ok(())
    }

    fn title(&self) -> &'static str {
        match self {
            McpPreset::AzureDataExplorer { .. } => "Azure Data Explorer server",
        }
    }
}

/// Whether `npx` can start the Azure Data Explorer server, for `doctor`: `node` and `npx`
/// are their `--version` outputs (none: not found). Returns whether it can, and what to do.
pub fn npx_ready(node: Option<&str>, npx: Option<&str>) -> (bool, String) {
    let major = node.and_then(|v| {
        v.trim()
            .trim_start_matches('v')
            .split('.')
            .next()?
            .parse::<u32>()
            .ok()
    });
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
                     calls run with this identity's access"
                ),
            ),
            AzAccount::SignedOut => (
                false,
                format!("the Azure CLI isn't signed in: run az login (or sign in with {others})"),
            ),
            AzAccount::NoCli => (
                false,
                format!(
                    "Azure CLI not found, so not checked: the Data Explorer server signs in with \
                     the Azure CLI, {others}; install the Azure CLI and run az login, or sign in \
                     with one of the others"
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

/// Whether any of `servers` is made from a preset.
pub fn any_preset<'a>(mut servers: impl Iterator<Item = &'a McpServer>) -> bool {
    servers.any(|s| s.preset.is_some())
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
        assert_eq!(
            server.access,
            crate::Access::Full,
            "like other local servers"
        );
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
}
