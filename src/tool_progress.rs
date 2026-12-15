//! What an answer's tool calls are doing while it is written, as a turn-scoped summary for the
//! asker (#2757): which kind of source the calls read, how many wait for a slot, run, finished
//! or failed, and whether they are still going. It names no query, argument, output or id, and
//! has no total: more calls may come.
//!
//! A [`ToolTally`] counts one turn's calls. It learns them from Work IQ clients' call events
//! ([`ToolTally::workiq_sink`]) and from Copilot's MCP tool events
//! ([`ToolTally::note_copilot_event`]); [`ToolTally::during`] sends its summary as it changes
//! while the turn runs, and never after.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::workiq::{CallEvent, CallPhase, CallSink};

/// The least time between two summaries [`ToolTally::during`] sends: changes in between are
/// sent together.
pub const SEND_GAP: Duration = Duration::from_millis(250);

/// The most calls one turn's tally counts; calls past it are left out.
const MAX_CALLS: usize = 4096;

/// What a tool call reads, as far as Proofkin can tell without saying what it asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Mail,
    Calendar,
    Teams,
    /// Microsoft 365 through Work IQ, of no one source or of several.
    Microsoft365,
    /// Another MCP server's tool, or tools of several kinds.
    Tool,
    /// One a newer peer names.
    #[default]
    #[serde(other)]
    Other,
}

impl ToolCategory {
    /// Mail, the calendar or Teams: one source of Microsoft 365.
    fn is_source(self) -> bool {
        matches!(self, Self::Mail | Self::Calendar | Self::Teams)
    }

    fn is_microsoft_365(self) -> bool {
        self.is_source() || self == Self::Microsoft365
    }
}

/// Where a turn's tool calls are, together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    /// Some are queued or running.
    Running,
    /// Some wait to be sent again, after a throttle or a passing failure.
    Retrying,
    /// None is left, and some were stopped before they ended.
    Cancelled,
    /// None is left.
    Done,
    /// One a newer peer names.
    #[default]
    #[serde(other)]
    Other,
}

/// A turn's tool calls so far (see the module's doc).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSummary {
    /// The one kind all calls share; [`ToolCategory::Microsoft365`] for Work IQ calls of
    /// several sources, and [`ToolCategory::Tool`] when other tools are among them.
    #[serde(default)]
    pub category: ToolCategory,
    /// The sources, when the calls read more than one and only them (mail and calendar).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ToolCategory>,
    /// Calls waiting for a slot, only where the transport says (the Work IQ CLI's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<u32>,
    /// Calls running or waiting to be sent again.
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub complete: u32,
    #[serde(default)]
    pub failed: u32,
    #[serde(default)]
    pub state: ToolState,
}

impl ToolSummary {
    /// A peer's summary as its requester keeps it: its sources only when they are all mail,
    /// the calendar or Teams, each once and in order, and only when there are several, as this
    /// agent's own. A source it doesn't know leaves none named: the calls read more than those
    /// it knows.
    #[must_use]
    pub fn checked(mut self) -> Self {
        if !self.sources.iter().all(|source| source.is_source()) {
            self.sources.clear();
        }
        self.sources.sort_unstable();
        self.sources.dedup();
        if self.sources.len() < 2 {
            self.sources.clear();
        }
        self
    }

    /// In words, for a reader that shows only a progress line: "Mail and calendar lookups: 2
    /// running, 1 queued, 3 done".
    pub fn describe(&self) -> String {
        let name = |category: ToolCategory| match category {
            ToolCategory::Mail => "mail",
            ToolCategory::Calendar => "calendar",
            ToolCategory::Teams => "Teams",
            ToolCategory::Microsoft365 => "Microsoft 365",
            ToolCategory::Tool | ToolCategory::Other => "tool",
        };
        let what = match self.sources.as_slice() {
            [] => format!(
                "{} {}",
                name(self.category),
                match self.category {
                    ToolCategory::Tool | ToolCategory::Other => "calls",
                    _ => "lookups",
                }
            ),
            [only] => format!("{} lookups", name(*only)),
            [first @ .., last] => {
                let first: Vec<&str> = first.iter().map(|c| name(*c)).collect();
                format!("{} and {} lookups", first.join(", "), name(*last))
            }
        };
        let mut what = what.chars();
        let what: String = what
            .next()
            .map(|c| c.to_uppercase().chain(what).collect())
            .unwrap_or_default();
        let mut counts = Vec::new();
        if self.running > 0 || self.state == ToolState::Running {
            counts.push(format!("{} running", self.running));
        }
        if let Some(queued) = self.queued.filter(|n| *n > 0) {
            counts.push(format!("{queued} queued"));
        }
        if self.complete > 0 {
            counts.push(format!("{} done", self.complete));
        }
        if self.failed > 0 {
            counts.push(format!("{} failed", self.failed));
        }
        match self.state {
            ToolState::Retrying => counts.push("retrying".to_owned()),
            ToolState::Cancelled => counts.push("stopped".to_owned()),
            _ => {}
        }
        format!("{what}: {}", counts.join(", "))
    }
}

/// What a Work IQ tool call reads, from its tool and arguments: a `fetch` or `call_function`
/// of mail, calendar or Teams paths only, or a `retrieve` of the one capability; any other is
/// [`ToolCategory::Microsoft365`]. Only the category leaves the client.
pub fn workiq_category(tool: &str, arguments: &Value) -> ToolCategory {
    match tool {
        "fetch" => paths_category(
            arguments["entityUrls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        ),
        "call_function" => paths_category(
            arguments
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, _)| key.to_ascii_lowercase().ends_with("url"))
                .filter_map(|(_, value)| value.as_str()),
        ),
        "retrieve" => match arguments["capabilities"].as_array().map(Vec::as_slice) {
            Some([one]) => match one["name"].as_str().or(one.as_str()) {
                Some("Email") => ToolCategory::Mail,
                Some("TeamsMessages") => ToolCategory::Teams,
                _ => ToolCategory::Microsoft365,
            },
            _ => ToolCategory::Microsoft365,
        },
        _ => ToolCategory::Microsoft365,
    }
}

/// The one source all `paths` read, or Microsoft 365 when they read several or none.
fn paths_category<'a>(paths: impl Iterator<Item = &'a str>) -> ToolCategory {
    let mut found = None;
    for path in paths {
        let category = path_category(path);
        if found.is_some_and(|f| f != category) {
            return ToolCategory::Microsoft365;
        }
        found = Some(category);
    }
    found.unwrap_or(ToolCategory::Microsoft365)
}

/// The source a Microsoft Graph path, as Work IQ takes them (`/me/messages`,
/// `/users/{id}/calendarView`, `/chats/{id}/messages`), reads.
fn path_category(path: &str) -> ToolCategory {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = path.split_once("://").map_or(path, |(_, rest)| {
        rest.split_once('/').map_or("", |(_, path)| path)
    });
    let path = path.to_ascii_lowercase();
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if matches!(parts.first(), Some(&"v1.0" | &"beta")) {
        parts.remove(0);
    }
    let rest = match parts.as_slice() {
        ["me", rest @ ..] => rest,
        ["users", _, rest @ ..] => rest,
        rest => rest,
    };
    match rest.first().copied() {
        Some("messages" | "mailfolders") => ToolCategory::Mail,
        Some("events" | "calendar" | "calendarview" | "calendars" | "calendargroups") => {
            ToolCategory::Calendar
        }
        Some("chats" | "joinedteams" | "teams") => ToolCategory::Teams,
        _ => ToolCategory::Microsoft365,
    }
}

/// A call the tally counts: one client's call by its number, or a Copilot tool call by id.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    WorkIq(u32, u64),
    Copilot(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Live {
    Queued,
    Running,
    Retrying,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Complete,
    Failed,
    Cancelled,
}

#[derive(Default)]
struct Turn {
    active: BTreeMap<Key, (ToolCategory, Live)>,
    ended: BTreeSet<Key>,
    kinds: BTreeSet<ToolCategory>,
    complete: u32,
    failed: u32,
    cancelled: u32,
    /// Whether a transport that says when calls wait for a slot reports here.
    queues_known: bool,
    sinks: u32,
    /// MCP servers whose calls are counted from their own client, not from Copilot's events.
    elsewhere: BTreeSet<String>,
}

impl Turn {
    /// Notes `key`'s new phase; whether the summary may have changed.
    fn note(&mut self, key: Key, category: ToolCategory, phase: Result<Live, End>) -> bool {
        if self.ended.contains(&key) {
            return false;
        }
        let known = self.active.contains_key(&key);
        if !known && self.active.len() + self.ended.len() >= MAX_CALLS {
            return false;
        }
        self.kinds.insert(category);
        match phase {
            Ok(live) => self.active.insert(key, (category, live)) != Some((category, live)),
            Err(end) => {
                self.active.remove(&key);
                self.ended.insert(key);
                let count = match end {
                    End::Complete => &mut self.complete,
                    End::Failed => &mut self.failed,
                    End::Cancelled => &mut self.cancelled,
                };
                *count = count.saturating_add(1);
                true
            }
        }
    }

    fn summary(&self) -> Option<ToolSummary> {
        let first = *self.kinds.first()?;
        let category = if self.kinds.len() == 1 {
            first
        } else if self.kinds.iter().all(|k| k.is_microsoft_365()) {
            ToolCategory::Microsoft365
        } else {
            ToolCategory::Tool
        };
        let sources = if self.kinds.len() > 1 && self.kinds.iter().all(|k| k.is_source()) {
            self.kinds.iter().copied().collect()
        } else {
            Vec::new()
        };
        let count = |live: &[Live]| {
            let n = self
                .active
                .values()
                .filter(|(_, l)| live.contains(l))
                .count();
            u32::try_from(n).unwrap_or(u32::MAX)
        };
        let queued = count(&[Live::Queued]);
        let retrying = count(&[Live::Retrying]) > 0;
        let state = if self.active.is_empty() {
            if self.cancelled > 0 {
                ToolState::Cancelled
            } else {
                ToolState::Done
            }
        } else if retrying {
            ToolState::Retrying
        } else {
            ToolState::Running
        };
        Some(ToolSummary {
            category,
            sources,
            queued: (self.queues_known || queued > 0).then_some(queued),
            running: count(&[Live::Running, Live::Retrying]),
            complete: self.complete,
            failed: self.failed,
            state,
        })
    }
}

struct Shared {
    turn: Mutex<Turn>,
    changed: watch::Sender<u64>,
}

/// One turn's tool calls (see the module's doc). Clones share what they count; two are equal
/// when they share it. A new turn gets a new tally, so nothing carries over.
#[derive(Clone)]
pub struct ToolTally(Arc<Shared>);

impl Default for ToolTally {
    fn default() -> Self {
        Self(Arc::new(Shared {
            turn: Mutex::default(),
            changed: watch::Sender::new(0),
        }))
    }
}

impl std::fmt::Debug for ToolTally {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToolTally")
    }
}

impl PartialEq for ToolTally {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ToolTally {}

impl ToolTally {
    fn with<T>(&self, f: impl FnOnce(&mut Turn) -> T) -> T {
        f(&mut self.0.turn.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn note(&self, key: Key, category: ToolCategory, phase: Result<Live, End>) {
        if self.with(|turn| turn.note(key, category, phase)) {
            self.0.changed.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    /// A sink for a Work IQ client's call events (see [`crate::workiq::Client::with_calls`]).
    /// With `queues_known`, its transport says when a call waits for a slot, and the summary
    /// says how many do.
    pub fn workiq_sink(&self, queues_known: bool) -> CallSink {
        let sink = self.with(|turn| {
            turn.queues_known |= queues_known;
            turn.sinks += 1;
            turn.sinks
        });
        let tally = self.clone();
        Arc::new(move |event: CallEvent| {
            let phase = match event.phase {
                CallPhase::Queued => Ok(Live::Queued),
                CallPhase::Running => Ok(Live::Running),
                CallPhase::Retrying => Ok(Live::Retrying),
                CallPhase::Finished { ok: true } => Err(End::Complete),
                CallPhase::Finished { ok: false } => Err(End::Failed),
                CallPhase::Cancelled => Err(End::Cancelled),
            };
            tally.note(Key::WorkIq(sink, event.call), event.category, phase);
        })
    }

    /// Leaves MCP server `name`'s calls out of [`ToolTally::note_copilot_event`]: they are
    /// counted from its client's call events.
    pub fn counted_elsewhere(&self, name: &str) {
        self.with(|turn| turn.elsewhere.insert(name.to_owned()));
    }

    /// Notes a Copilot session event of type `kind` with `data`: an MCP server's tool call
    /// starting or ending. Copilot's own tools aren't counted.
    pub fn note_copilot_event(&self, kind: &str, data: &Value) {
        let Some(id) = data["toolCallId"].as_str() else {
            return;
        };
        let key = Key::Copilot(id.to_owned());
        match kind {
            "tool.execution_start" => {
                let Some(server) = data["mcpServerName"].as_str().filter(|s| !s.is_empty()) else {
                    return;
                };
                let name = server.strip_prefix("mcp-").unwrap_or(server);
                if self
                    .with(|turn| turn.elsewhere.contains(name) || turn.elsewhere.contains(server))
                {
                    return;
                }
                self.note(key, ToolCategory::Tool, Ok(Live::Running));
            }
            "tool.execution_complete" => {
                if !self.with(|turn| turn.active.contains_key(&key)) {
                    return;
                }
                let end = if data["success"] == false {
                    End::Failed
                } else {
                    End::Complete
                };
                self.note(key, ToolCategory::Tool, Err(end));
            }
            _ => {}
        }
    }

    /// The turn's calls so far; none before the first.
    pub fn summary(&self) -> Option<ToolSummary> {
        self.with(|turn| turn.summary())
    }

    /// Runs `run`, passing each new summary to `send` as the calls change, at most one every
    /// [`SEND_GAP`]; nothing is sent once `run` has ended.
    pub async fn during<T>(
        &self,
        run: impl Future<Output = T>,
        mut send: impl FnMut(ToolSummary),
    ) -> T {
        let mut changes = self.0.changed.subscribe();
        tokio::pin!(run);
        let mut changed = self.summary().is_some();
        let mut next = tokio::time::Instant::now();
        let mut sent: Option<ToolSummary> = None;
        loop {
            if !changed {
                tokio::select! {
                    biased;
                    out = &mut run => return out,
                    _ = changes.changed() => {}
                }
            }
            tokio::select! {
                biased;
                out = &mut run => return out,
                () = tokio::time::sleep_until(next) => {}
            }
            changes.borrow_and_update();
            changed = false;
            if let Some(summary) = self.summary()
                && sent.as_ref() != Some(&summary)
            {
                send(summary.clone());
                sent = Some(summary);
                next = tokio::time::Instant::now() + SEND_GAP;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(call: u64, category: ToolCategory, phase: CallPhase) -> CallEvent {
        CallEvent {
            call,
            tool: "fetch".into(),
            category,
            phase,
        }
    }

    #[test]
    fn work_iq_calls_are_categorized_by_the_paths_and_capability_they_read_only() {
        let fetch = |urls: Value| workiq_category("fetch", &json!({ "entityUrls": urls }));
        assert_eq!(fetch(json!(["/me/messages?$top=10"])), ToolCategory::Mail);
        assert_eq!(fetch(json!(["/me/mailFolders/inbox"])), ToolCategory::Mail);
        assert_eq!(
            fetch(json!(["/users/ada@contoso.example/calendarView?start=1"])),
            ToolCategory::Calendar
        );
        assert_eq!(fetch(json!(["/me/events/1"])), ToolCategory::Calendar);
        assert_eq!(
            fetch(json!(["/chats/19:a@thread.v2/messages"])),
            ToolCategory::Teams
        );
        assert_eq!(
            fetch(json!(["https://graph.microsoft.com/v1.0/teams/1/channels"])),
            ToolCategory::Teams
        );
        // Paths of several sources, or of none it knows, are Microsoft 365.
        let mixed = json!(["/me/messages", "/me/events"]);
        assert_eq!(fetch(mixed), ToolCategory::Microsoft365);
        assert_eq!(fetch(json!(["/me/drive/root"])), ToolCategory::Microsoft365);
        assert_eq!(fetch(json!([])), ToolCategory::Microsoft365);
        let function = json!({ "functionUrl": "/teams/1/channels/2/messages/delta" });
        assert_eq!(
            workiq_category("call_function", &function),
            ToolCategory::Teams
        );
        let retrieve = |capabilities: Value| {
            let arguments = json!({ "query": "q", "capabilities": capabilities });
            workiq_category("retrieve", &arguments)
        };
        assert_eq!(retrieve(json!([{ "name": "Email" }])), ToolCategory::Mail);
        assert_eq!(retrieve(json!(["TeamsMessages"])), ToolCategory::Teams);
        let both = json!([{ "name": "Email" }, { "name": "TeamsMessages" }]);
        assert_eq!(retrieve(both), ToolCategory::Microsoft365);
        let all = workiq_category("retrieve", &json!({ "query": "q" }));
        assert_eq!(all, ToolCategory::Microsoft365);
        let ask = workiq_category("ask", &json!({ "question": "/me/messages" }));
        assert_eq!(ask, ToolCategory::Microsoft365);
    }

    #[test]
    fn a_summary_counts_calls_by_phase_and_names_their_sources_but_no_total() {
        let tally = ToolTally::default();
        assert_eq!(tally.summary(), None, "nothing before the first call");
        let sink = tally.workiq_sink(true);
        sink(event(1, ToolCategory::Mail, CallPhase::Running));
        sink(event(2, ToolCategory::Calendar, CallPhase::Running));
        sink(event(3, ToolCategory::Teams, CallPhase::Queued));
        let summary = tally.summary().unwrap();
        let sources = vec![
            ToolCategory::Mail,
            ToolCategory::Calendar,
            ToolCategory::Teams,
        ];
        assert_eq!(
            summary,
            ToolSummary {
                category: ToolCategory::Microsoft365,
                sources: sources.clone(),
                queued: Some(1),
                running: 2,
                complete: 0,
                failed: 0,
                state: ToolState::Running,
            }
        );
        assert_eq!(
            summary.describe(),
            "Mail, calendar and Teams lookups: 2 running, 1 queued"
        );
        sink(event(
            1,
            ToolCategory::Mail,
            CallPhase::Finished { ok: true },
        ));
        sink(event(2, ToolCategory::Calendar, CallPhase::Retrying));
        let summary = tally.summary().unwrap();
        assert_eq!(
            (summary.queued, summary.running, summary.complete),
            (Some(1), 1, 1)
        );
        assert_eq!(summary.state, ToolState::Retrying);
        sink(event(
            2,
            ToolCategory::Calendar,
            CallPhase::Finished { ok: false },
        ));
        sink(event(3, ToolCategory::Teams, CallPhase::Running));
        sink(event(
            3,
            ToolCategory::Teams,
            CallPhase::Finished { ok: true },
        ));
        // A late event of a call that ended changes nothing.
        sink(event(3, ToolCategory::Teams, CallPhase::Running));
        let summary = tally.summary().unwrap();
        assert_eq!(
            (
                summary.queued,
                summary.running,
                summary.complete,
                summary.failed
            ),
            (Some(0), 0, 2, 1)
        );
        assert_eq!(summary.state, ToolState::Done);
        assert_eq!(
            summary.describe(),
            "Mail, calendar and Teams lookups: 2 done, 1 failed"
        );

        let wire = serde_json::to_value(&summary).unwrap();
        assert_eq!(
            wire,
            json!({
                "category": "microsoft365", "sources": ["mail", "calendar", "teams"],
                "queued": 0, "running": 0, "complete": 2, "failed": 1, "state": "done",
            })
        );
        // A newer peer's kinds and states read as other.
        let newer = json!({ "category": "files", "state": "paused", "running": 1 });
        let read: ToolSummary = serde_json::from_value(newer).unwrap();
        assert_eq!(
            (read.category, read.state, read.running, read.queued),
            (ToolCategory::Other, ToolState::Other, 1, None)
        );
    }

    #[test]
    fn a_peers_sources_are_kept_only_when_this_agent_knows_them_all() {
        let peer = |sources: Value| {
            let summary = json!({ "category": "microsoft365", "sources": sources, "running": 2 });
            serde_json::from_value::<ToolSummary>(summary)
                .unwrap()
                .checked()
        };
        let kept = peer(json!(["teams", "mail", "calendar", "mail"]));
        let all = [
            ToolCategory::Mail,
            ToolCategory::Calendar,
            ToolCategory::Teams,
        ];
        assert_eq!(kept.sources, all);
        // A newer peer's source this agent doesn't know: the calls read more than mail and
        // calendar, so it names none.
        let newer = peer(json!(["mail", "calendar", "files"]));
        assert_eq!(newer.sources, []);
        assert_eq!(newer.category, ToolCategory::Microsoft365);
        assert_eq!(newer.describe(), "Microsoft 365 lookups: 2 running");
        assert_eq!(peer(json!(["mail", "mail"])).sources, []);
    }

    #[test]
    fn cancelled_calls_are_neither_complete_nor_failed_and_one_source_has_no_list() {
        let tally = ToolTally::default();
        let sink = tally.workiq_sink(false);
        sink(event(1, ToolCategory::Mail, CallPhase::Running));
        sink(event(2, ToolCategory::Mail, CallPhase::Running));
        sink(event(1, ToolCategory::Mail, CallPhase::Cancelled));
        let summary = tally.summary().unwrap();
        assert_eq!(summary.state, ToolState::Running, "one still runs");
        sink(event(2, ToolCategory::Mail, CallPhase::Cancelled));
        let summary = tally.summary().unwrap();
        assert_eq!(
            summary,
            ToolSummary {
                category: ToolCategory::Mail,
                sources: Vec::new(),
                queued: None,
                running: 0,
                complete: 0,
                failed: 0,
                state: ToolState::Cancelled,
            },
            "over HTTP nothing says a call is queued"
        );
        assert_eq!(summary.describe(), "Mail lookups: stopped");
    }

    #[test]
    fn copilot_mcp_calls_count_as_tools_but_not_its_own_tools_or_servers_counted_elsewhere() {
        let tally = ToolTally::default();
        tally.counted_elsewhere("workiq");
        let start = |id: &str, server: Option<&str>| {
            let data = json!({ "toolCallId": id, "toolName": "x", "mcpServerName": server });
            tally.note_copilot_event("tool.execution_start", &data);
        };
        let end = |id: &str, success: bool| {
            let data = json!({ "toolCallId": id, "success": success });
            tally.note_copilot_event("tool.execution_complete", &data);
        };
        start("shell", None);
        start("gateway", Some("mcp-workiq"));
        end("shell", true);
        end("gateway", true);
        assert_eq!(tally.summary(), None);
        start("a", Some("mcp-docs"));
        start("b", Some("docs"));
        end("b", false);
        let summary = tally.summary().unwrap();
        assert_eq!(summary.category, ToolCategory::Tool);
        assert_eq!(
            (summary.queued, summary.running, summary.failed),
            (None, 1, 1)
        );
        assert_eq!(summary.describe(), "Tool calls: 1 running, 1 failed");
        // Work IQ's calls beside another server's are tools, with no list of sources.
        tally.workiq_sink(true)(event(1, ToolCategory::Mail, CallPhase::Running));
        let summary = tally.summary().unwrap();
        assert_eq!(summary.category, ToolCategory::Tool);
        assert!(summary.sources.is_empty());
    }

    #[test]
    fn two_clients_calls_of_the_same_number_are_counted_apart() {
        let tally = ToolTally::default();
        let (first, second) = (tally.workiq_sink(true), tally.workiq_sink(true));
        first(event(1, ToolCategory::Mail, CallPhase::Running));
        second(event(1, ToolCategory::Mail, CallPhase::Running));
        assert_eq!(tally.summary().unwrap().running, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn during_sends_changes_spaced_out_while_the_turn_runs_and_nothing_after() {
        let tally = ToolTally::default();
        let sink = tally.workiq_sink(true);
        let sent = Arc::new(Mutex::new(Vec::new()));
        let kept = sent.clone();
        let calls = async {
            sink(event(1, ToolCategory::Mail, CallPhase::Running));
            tokio::time::sleep(Duration::from_millis(10)).await;
            sink(event(2, ToolCategory::Mail, CallPhase::Queued));
            sink(event(2, ToolCategory::Mail, CallPhase::Running));
            tokio::time::sleep(Duration::from_millis(500)).await;
            sink(event(
                1,
                ToolCategory::Mail,
                CallPhase::Finished { ok: true },
            ));
            sink(event(
                2,
                ToolCategory::Mail,
                CallPhase::Finished { ok: true },
            ));
            "answer"
        };
        let started = tokio::time::Instant::now();
        let at = move |s: ToolSummary| {
            kept.lock()
                .unwrap()
                .push((started.elapsed().as_millis(), s.running, s.complete))
        };
        assert_eq!(tally.during(calls, at).await, "answer");
        // The second call's start waited out the gap; the last change came as the turn ended.
        assert_eq!(*sent.lock().unwrap(), [(0, 1, 0), (250, 2, 0)]);
        sink(event(3, ToolCategory::Mail, CallPhase::Running));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(sent.lock().unwrap().len(), 2, "nothing after the turn");
    }
}
