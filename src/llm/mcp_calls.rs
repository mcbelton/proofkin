//! Which MCP tools a model called in one run, by server and tool, for a caller that names them
//! to its owner (#3799: a stand-in draft names each tool it called). A run's timing keeps only
//! kinds and durations (see [`super::timing`]), so nothing keeps these names unless its caller
//! asks (see [`super::timing::TimingRecorder::name_calls`]). Never a call's arguments or what it
//! returned.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::mcp::McpServer;

/// The most calls one run's record keeps.
const MAX_CALLS: usize = 2_000;

/// The MCP tool calls of a run, noted as its provider says they start and end. Clones share it.
#[derive(Clone, Default)]
pub struct McpCalls(Arc<Mutex<Noted>>);

#[derive(Default)]
struct Noted {
    calls: Vec<Call>,
    /// Copilot's calls by `toolCallId`: where each is in `calls`.
    open: HashMap<String, usize>,
    unnamed: bool,
}

struct Call {
    server: String,
    tool: String,
    failed: bool,
}

/// The MCP tools a run called (see [`McpCalls::of`]), each as its server and tool, once.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Called {
    /// Those a call of which worked, or whose end wasn't said: its result may have reached the
    /// model.
    pub used: Vec<(String, String)>,
    /// Those whose every call failed.
    pub failed: Vec<(String, String)>,
    /// Whether the run called a tool its bridge didn't name, as one older than this version
    /// doesn't.
    pub unnamed: bool,
}

/// `name` as Claude names MCP servers and tools (`mcpName` in bridge/index.mjs).
fn claude_name(name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    name.chars()
        .map(|c| if plain(c) { c } else { '_' })
        .collect()
}

impl McpCalls {
    fn with<T>(&self, f: impl FnOnce(&mut Noted) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn note(&self, id: Option<&str>, server: &str, tool: &str, failed: bool) {
        self.with(|noted| {
            if noted.calls.len() >= MAX_CALLS {
                return;
            }
            if let Some(id) = id {
                noted.open.insert(id.to_owned(), noted.calls.len());
            }
            noted.calls.push(Call {
                server: server.to_owned(),
                tool: tool.to_owned(),
                failed,
            });
        });
    }

    /// Notes a Copilot session event of type `kind` with `data`: an MCP server's tool call
    /// starting or ending.
    pub(super) fn note_copilot_event(&self, kind: &str, data: &Value) {
        let Some(id) = data["toolCallId"].as_str() else {
            return;
        };
        match kind {
            "tool.execution_start" => {
                let Some(server) = data["mcpServerName"].as_str().filter(|s| !s.is_empty()) else {
                    return;
                };
                let tool = match data["mcpToolName"].as_str() {
                    Some(tool) => tool,
                    // Copilot names a tool `<server>-<tool>`.
                    None => {
                        let named = data["toolName"].as_str().unwrap_or_default();
                        named
                            .strip_prefix(server)
                            .and_then(|tool| tool.strip_prefix('-'))
                            .unwrap_or(named)
                    }
                };
                let server = server.strip_prefix("mcp-").unwrap_or(server);
                self.note(Some(id), server, tool, false);
            }
            "tool.execution_complete" => self.with(|noted| {
                if let Some(at) = noted.open.remove(id) {
                    noted.calls[at].failed = data["success"] == false;
                }
            }),
            _ => {}
        }
    }

    /// Notes a tool call of the bridge's report of a run: an MCP call says its `server` and
    /// `tool`, and `failed` when it did.
    pub(super) fn note_bridge_call(&self, call: &Value) {
        if call["kind"] != "mcp" {
            return;
        }
        match (call["server"].as_str(), call["tool"].as_str()) {
            (Some(server), Some(tool)) => self.note(None, server, tool, call["failed"] == true),
            _ => self.with(|noted| noted.unnamed = true),
        }
    }

    /// The tools called, in the order of their first call, named as `offered`, the servers and
    /// tools the run was given, has them. A failed call of a tool it wasn't given was refused,
    /// so it isn't listed.
    pub fn of(&self, offered: &BTreeMap<String, McpServer>) -> Called {
        self.with(|noted| {
            let mut called = Called {
                unnamed: noted.unnamed,
                ..Called::default()
            };
            for call in &noted.calls {
                let given = offered.iter().find_map(|(name, server)| {
                    if claude_name(name) != claude_name(&call.server) {
                        return None;
                    }
                    let mut tools = server.tools.iter();
                    let tool = tools.find(|tool| claude_name(tool) == claude_name(&call.tool))?;
                    Some((name.clone(), tool.clone()))
                });
                let named = match given {
                    Some(named) => named,
                    None if call.failed => continue,
                    None => (call.server.clone(), call.tool.clone()),
                };
                let list = if call.failed {
                    &mut called.failed
                } else {
                    &mut called.used
                };
                if !list.contains(&named) {
                    list.push(named);
                }
            }
            called.failed.retain(|named| !called.used.contains(named));
            called
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::json;

    use super::super::timing::TimingRecorder;
    use super::*;

    fn pair(server: &str, tool: &str) -> (String, String) {
        (server.to_owned(), tool.to_owned())
    }

    /// #3799: a run whose caller asks names each MCP tool it called once, as the task was given
    /// it, from Copilot's events and from the bridge's report, where Claude's names have other
    /// characters. A tool whose calls all failed is apart, one that worked once is used, one
    /// that never said it ended counts as used, and a refused call of a tool it wasn't given is
    /// left out.
    #[test]
    fn a_run_names_the_mcp_tools_it_called_as_it_was_given_them() {
        let mut tickets = McpServer::local("tickets-mcp", Vec::new());
        tickets.tools = ["get.ticket", "find", "slow"].map(String::from).to_vec();
        let offered = BTreeMap::from([("team tickets".to_owned(), tickets)]);
        let calls = McpCalls::default();
        let recorder = TimingRecorder::default();
        recorder.name_calls(calls.clone());
        let now = Instant::now();
        let start = |id: &str, server: Option<&str>, tool: &str| {
            let data = json!({ "toolCallId": id, "mcpServerName": server, "mcpToolName": tool,
                "toolName": tool });
            recorder.note_copilot_event("tool.execution_start", &data, now);
        };
        let end = |id: &str, success: bool| {
            let data = json!({ "toolCallId": id, "success": success });
            recorder.note_copilot_event("tool.execution_complete", &data, now);
        };
        start("1", Some("mcp-team tickets"), "get.ticket");
        end("1", false);
        start("2", Some("mcp-team tickets"), "find");
        end("2", false);
        start("3", None, "view");
        end("3", true);
        start("4", Some("mcp-team tickets"), "close");
        end("4", false);
        start("5", Some("mcp-team tickets"), "slow");

        let called = calls.of(&offered);
        assert_eq!(called.used, [pair("team tickets", "slow")]);
        let failed = [
            pair("team tickets", "get.ticket"),
            pair("team tickets", "find"),
        ];
        assert_eq!(called.failed, failed);
        assert!(!called.unnamed);

        let named = json!({ "kind": "mcp", "server": "team_tickets", "tool": "get_ticket",
            "at": 1, "ms": 2 });
        let report = json!({ "calls": [named, named, { "kind": "read", "at": 1, "ms": 2 }] });
        recorder.bridge_report(&report, now);
        let called = calls.of(&offered);
        let used = [
            pair("team tickets", "slow"),
            pair("team tickets", "get.ticket"),
        ];
        assert_eq!(called.used, used);
        assert_eq!(called.failed, [pair("team tickets", "find")]);

        let older = json!({ "calls": [{ "kind": "mcp", "at": 1, "ms": 2 }] });
        recorder.bridge_report(&older, now);
        assert!(calls.of(&offered).unnamed, "a bridge that names no tool");
    }
}
