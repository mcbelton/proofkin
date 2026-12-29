//! The MCP servers a digital worker has in its folders: each is one its owner's folder offers,
//! with no more of its tools than are offered there, when it is given and at each task after.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use super::check_workiq;
use crate::mcp::{McpServer, valid_tool};
use crate::profile::Profile;
use crate::shares::{DATA_SHARE, Share, ShareStore};
use crate::workiq::changes::TOOLS as CHANGE_TOOLS;

/// An MCP server of a worker in one of its folders: what is asked for it, and what it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerMcp {
    pub folder: String,
    pub server: String,
    /// The tools it may call; left out: all the folder offers of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Work IQ's server with its change tools too; its owner still signs off each change.
    #[serde(default)]
    pub changes: bool,
}

impl WorkerMcp {
    /// `offer`, which its owner's folder makes of the server, with just what is asked of it.
    fn of(&self, offer: &McpServer) -> Result<McpServer> {
        let Self { folder, server, .. } = self;
        ensure!(
            offer.workiq || !self.changes,
            "changes is only for Work IQ's server, not '{server}'"
        );
        ensure!(
            offer.changes || !self.changes,
            "your folder '{folder}' offers Work IQ only for reading, so changes can't be true"
        );
        let withheld = |tool: &str| offer.workiq && !self.changes && CHANGE_TOOLS.contains(&tool);
        let mut given = match &self.tools {
            Some(tools) => {
                ensure!(
                    !tools.is_empty(),
                    "name the tools of '{server}' in '{folder}', or leave tools out for all it \
                     offers"
                );
                let known = offer.known_tools();
                let mut named: Vec<String> = Vec::new();
                for tool in tools {
                    ensure!(
                        valid_tool(tool) && (known.is_empty() || known.contains(tool)),
                        "your folder '{folder}' doesn't offer the tool '{tool}' of '{server}'"
                    );
                    ensure!(
                        !withheld(tool),
                        "'{tool}' of '{server}' in '{folder}' changes Microsoft 365: set changes \
                         to true to give it"
                    );
                    if !named.contains(tool) {
                        named.push(tool.clone());
                    }
                }
                offer.with_tools(&named)
            }
            None => {
                let mut all = offer.clone();
                all.tools.retain(|tool| !withheld(tool));
                // No tools listed would mean all of them.
                ensure!(
                    offer.tools.is_empty() || !all.tools.is_empty(),
                    "your folder '{folder}' offers only tools of '{server}' that change \
                     Microsoft 365: set changes to true to give them"
                );
                all
            }
        };
        given.changes = self.changes;
        given.given_from = Some(folder.clone());
        given.validate(server)?;
        Ok(given)
    }
}

/// The MCP servers `worker` has in each folder, as they are asked for.
pub fn servers(worker: &Profile) -> Vec<WorkerMcp> {
    let folders = worker.shares().map(|s| s.shares).unwrap_or_default();
    let mut servers = Vec::new();
    for folder in folders {
        for (server, has) in folder.mcp {
            servers.push(WorkerMcp {
                folder: folder.name.clone(),
                server,
                tools: (!has.tools.is_empty()).then_some(has.tools),
                changes: has.changes,
            });
        }
    }
    servers
}

/// What a worker has of an MCP server that its owner's folder doesn't offer now: its tasks go
/// without it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkerMcpGone {
    pub folder: String,
    pub server: String,
    /// It gets nothing of the server now. Otherwise just `tools` and `changes` are gone.
    pub all: bool,
    pub tools: Vec<String>,
    pub changes: bool,
}

/// What `worker` has of the MCP servers given to it from its owner's folders, `offers`, that they
/// don't offer now. A server set up on the worker itself isn't held to them.
pub fn servers_gone(offers: &ShareStore, worker: &Profile) -> Vec<WorkerMcpGone> {
    let folders = worker.shares().map(|s| s.shares).unwrap_or_default();
    let mut gone = Vec::new();
    for folder in folders {
        for (server, has) in folder.mcp {
            let Some(from) = &has.given_from else {
                continue;
            };
            let offer = offers.get(from).and_then(|f| f.mcp.get(&server));
            let left = offer.and_then(|offer| has.within(offer));
            let (tools, changes) = left.as_ref().map_or_else(Default::default, |left| {
                // Work IQ's are known also when none are listed; none known means every tool.
                let (mut lost, kept) = (has.known_tools(), left.known_tools());
                lost.retain(|tool| !kept.is_empty() && !kept.contains(tool));
                (lost, has.changes && !left.changes)
            });
            let gone_now = WorkerMcpGone {
                folder: folder.name.clone(),
                server,
                all: left.is_none(),
                tools,
                changes,
            };
            if gone_now.all || gone_now.changes || !gone_now.tools.is_empty() {
                gone.push(gone_now);
            }
        }
    }
    gone
}

/// Gives a worker's `folders` the MCP servers `asked`, of those `owner`'s folders offer now, in
/// place of the ones they have. Changes nothing when one is refused.
pub(super) fn give(owner: &Profile, folders: &mut [Share], asked: &[WorkerMcp]) -> Result<()> {
    let offers = owner.shares()?;
    let mut given: BTreeMap<&str, BTreeMap<String, McpServer>> = BTreeMap::new();
    for ask in asked {
        let WorkerMcp { folder, server, .. } = ask;
        ensure!(
            folder != DATA_SHARE && folders.iter().any(|f| f.name == *folder),
            "'{folder}' isn't one of the worker's folders"
        );
        let offer = offers
            .get(folder)
            .ok_or_else(|| anyhow!("you share no folder '{folder}'"))?
            .mcp
            .get(server)
            .filter(|offer| offer.live())
            .with_context(|| {
                format!("your folder '{folder}' offers no MCP server '{server}' now")
            })?;
        check_workiq(owner, offer.workiq)?;
        let servers = given.entry(folder).or_default();
        if servers.insert(server.clone(), ask.of(offer)?).is_some() {
            bail!("it lists '{server}' of '{folder}' twice");
        }
    }
    for folder in folders {
        folder.mcp = given.remove(folder.name.as_str()).unwrap_or_default();
    }
    Ok(())
}

/// Refuses a worker with Work IQ's server in one of `folders` that doesn't use its owner's Work
/// IQ account (`workiq`): the server would have no account to read with.
pub(super) fn check_sign_in(folders: &[Share], workiq: bool) -> Result<()> {
    let has = |folder: &&Share| folder.mcp.values().any(|server| server.workiq);
    if !workiq && let Some(folder) = folders.iter().find(has) {
        bail!(
            "a folder's Work IQ server needs \"Uses your Work IQ sign-in\": turn workiq on, or \
             leave the one in '{}' out of mcp",
            folder.name
        );
    }
    Ok(())
}

/// What changed about a worker's MCP servers from `had` to `has`, in words. Those of a folder
/// taken off it went with the folder.
pub(super) fn changes(had: &ShareStore, has: &ShareStore) -> Vec<String> {
    let mut changes = Vec::new();
    let none = BTreeMap::new();
    for Share { name, mcp, .. } in &has.shares {
        let before = had.get(name).map_or(&none, |folder| &folder.mcp);
        for server in before.keys().filter(|server| !mcp.contains_key(*server)) {
            changes.push(format!("MCP server {server} taken away in {name}"));
        }
        for (server, now) in mcp {
            let scope = scope(now);
            match before.get(server) {
                Some(was) if was == now => {}
                Some(was) if self::scope(was) == scope => changes.push(format!(
                    "MCP server {server} in {name} set up as you offer it"
                )),
                Some(_) => changes.push(format!("MCP server {server} in {name} set to {scope}")),
                None => changes.push(format!("MCP server {server} given in {name}: {scope}")),
            }
        }
    }
    changes
}

/// What a worker may do with `server`, in words.
fn scope(server: &McpServer) -> String {
    let tools = if server.tools.is_empty() {
        "all its tools".to_owned()
    } else {
        server.tools.join(", ")
    };
    match (server.workiq, server.changes) {
        (false, _) => tools,
        (true, true) => format!("{tools}, with changes"),
        (true, false) => format!("{tools}, only for reading"),
    }
}
