//! The tools Work IQ offers, and the [`Client`] that calls them: its MCP session, retries
//! and audit.

use super::*;
use crate::tool_progress::{ToolCategory, ToolTally};

/// A tool Work IQ offers.
#[derive(Debug, Clone, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Value,
    /// MCP's hints about what it does (`readOnlyHint`, `destructiveHint`, ...).
    #[serde(default)]
    pub annotations: Option<Value>,
}

impl Tool {
    /// Whether Work IQ says the tool changes things: not read only, or destructive. A tool
    /// without hints says nothing either way.
    pub fn says_it_changes(&self) -> bool {
        let hint = |name: &str| {
            self.annotations
                .as_ref()
                .and_then(|a| a.get(name))
                .and_then(Value::as_bool)
        };
        hint("readOnlyHint") == Some(false) || hint("destructiveHint") == Some(true)
    }
}

/// The answer to `tools/call`.
#[derive(Debug, Clone)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
    pub ids: RequestIds,
}

impl ToolResult {
    /// Work IQ's structured answer (or JSON in its text), and its status when given.
    pub(crate) fn answer_with_status(&self) -> (Cow<'_, Value>, Option<u16>) {
        let answer = match &self.structured_content {
            Some(answer) => Cow::Borrowed(answer),
            None => text_parts(&self.content)
                .find_map(|text| serde_json::from_str(text).ok())
                .map_or(Cow::Borrowed(&Value::Null), Cow::Owned),
        };
        let status = ["status", "statusCode", "httpStatusCode"]
            .iter()
            .find_map(|key| number(answer.get(*key)))
            .map(|status| u16::try_from(status).unwrap_or(u16::MAX));
        (answer, status)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Session {
    id: Option<String>,
    protocol_version: String,
}

struct Reply {
    result: Value,
    ids: RequestIds,
    session_id: Option<String>,
}

/// Where a tool call is while the client makes it (see [`Client::with_calls`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPhase {
    /// Waiting for one of the transport's slots: the Work IQ CLI runs a few reads at once,
    /// and a change alone.
    Queued,
    /// Being sent, or waiting for Work IQ's answer.
    Running,
    /// Waiting to be sent again, after Work IQ throttled it, it failed for a moment, or the
    /// Work IQ CLI stopped before answering it.
    Retrying,
    /// Over: `ok` when Work IQ answered it without an error.
    Finished { ok: bool },
    /// Over before it ended: its caller stopped waiting, or timed it out.
    Cancelled,
}

/// A tool call's [`CallPhase`]: the client's number for the call, the tool's name and what it
/// reads (see [`crate::tool_progress::workiq_category`]), never its arguments or what it
/// returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallEvent {
    pub call: u64,
    pub tool: String,
    pub category: ToolCategory,
    pub phase: CallPhase,
}

/// Where a client's [`CallEvent`]s go.
pub type CallSink = Arc<dyn Fn(CallEvent) + Send + Sync>;

/// Says one call's phases on the client's [`CallSink`]; says it was cancelled if it is
/// dropped before [`Phases::finish`].
struct Phases {
    sink: CallSink,
    call: u64,
    tool: String,
    category: ToolCategory,
    finished: bool,
}

impl Phases {
    fn say(&self, phase: CallPhase) {
        (self.sink)(CallEvent {
            call: self.call,
            tool: self.tool.clone(),
            category: self.category,
            phase,
        });
    }

    /// What the transport says of the call's slot, as phases.
    fn slot_sink(&self) -> SlotSink {
        let (sink, call, tool) = (self.sink.clone(), self.call, self.tool.clone());
        let category = self.category;
        Arc::new(move |slot| {
            let phase = match slot {
                Slot::Waiting => CallPhase::Queued,
                Slot::Running => CallPhase::Running,
                Slot::Retrying => CallPhase::Retrying,
            };
            sink(CallEvent {
                call,
                tool: tool.clone(),
                category,
                phase,
            });
        })
    }

    fn finish(mut self, ok: bool) {
        self.finished = true;
        self.say(CallPhase::Finished { ok });
    }
}

impl Drop for Phases {
    fn drop(&mut self) {
        if !self.finished {
            self.say(CallPhase::Cancelled);
        }
    }
}

/// An MCP client for Work IQ.
pub struct Client {
    transport: Arc<dyn Transport>,
    tokens: Arc<dyn TokenSource>,
    session: Mutex<Option<Session>>,
    tools: Mutex<Option<Vec<Tool>>>,
    sleeper: Arc<dyn Sleeper>,
    next_id: AtomicU64,
    audit: Option<Arc<Audit>>,
    context: CallContext,
    progress: Option<ProgressSink>,
    calls: Option<CallSink>,
    next_call: AtomicU64,
    answer_timeout: Duration,
}

/// Whether a call may be sent again after a failure that leaves it unknown whether it ran.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeat {
    /// It only reads.
    Safe,
    /// It changes things in Microsoft 365, or isn't known to only read.
    Never,
}

impl Repeat {
    fn of_tool(name: &str) -> Self {
        if READ_TOOLS.contains(&name) {
            Repeat::Safe
        } else {
            Repeat::Never
        }
    }
}

impl Client {
    /// A client for the MCP endpoint at `url` ([`DEFAULT_URL`] for the hosted service).
    pub fn new(url: &str, tokens: Arc<dyn TokenSource>) -> Result<Self> {
        Ok(Self::with_transport(
            Arc::new(HttpTransport::new(url)?),
            tokens,
        ))
    }

    pub fn with_transport(transport: Arc<dyn Transport>, tokens: Arc<dyn TokenSource>) -> Self {
        Client {
            transport,
            tokens,
            session: Mutex::new(None),
            tools: Mutex::new(None),
            sleeper: Arc::new(TokioSleeper),
            next_id: AtomicU64::new(1),
            audit: None,
            context: CallContext::command(),
            progress: None,
            calls: None,
            next_call: AtomicU64::new(1),
            answer_timeout: ANSWER_TIMEOUT,
        }
    }

    /// Asks Work IQ to report progress on tool calls (`_meta.progressToken`) and passes what
    /// it reports, and any answer so far, to `sink` while the call runs.
    pub fn with_progress(mut self, sink: ProgressSink) -> Self {
        self.progress = Some(sink);
        self
    }

    /// Tells `sink` where each tool call this client sends is: queued for a slot of the
    /// transport, running, waiting to be sent again, or finished.
    pub fn with_calls(mut self, sink: CallSink) -> Self {
        self.calls = Some(sink);
        self
    }

    /// Waits up to `limit` for an `ask` answer instead of [`ANSWER_TIMEOUT`].
    pub fn with_answer_timeout(mut self, limit: Duration) -> Self {
        self.answer_timeout = limit;
        self
    }

    /// Audits every tool call in `audit`, and refuses the calls its budgets don't allow.
    pub fn with_audit(mut self, audit: Arc<Audit>) -> Self {
        self.audit = Some(audit);
        self
    }

    /// The audit that records its calls and budgets them (see [`Client::with_audit`]), if any.
    pub fn audit(&self) -> Option<&Audit> {
        self.audit.as_deref()
    }

    /// The purpose and audience of the calls that don't give their own (see
    /// [`Client::call_tool_in`]); a command for the owner when not set.
    pub fn with_context(mut self, context: CallContext) -> Self {
        self.context = context;
        self
    }

    /// Waits between attempts with `sleeper` instead of the clock.
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = sleeper;
        self
    }

    pub(in crate::workiq) fn is_cli(&self) -> bool {
        self.transport.is_cli()
    }

    /// Counts this client's tool calls in `tally`, saying how many wait for a slot when its
    /// transport says (the Work IQ CLI's does; over HTTP each call runs at once).
    pub fn counting_in(self, tally: &ToolTally) -> Self {
        let sink = tally.workiq_sink(self.is_cli());
        self.with_calls(sink)
    }

    /// The tools Work IQ offers, cached per client. Typed tool calls can refresh the list.
    pub async fn list_tools(&self) -> Result<Vec<Tool>> {
        self.tools_for(None).await
    }

    /// Asks the current session for a fresh tools list and keeps it for later calls.
    pub(in crate::workiq) async fn refresh_tools(&self) -> Result<Vec<Tool>> {
        let mut cached = self.tools.lock().await;
        let tools = cached.insert(self.request_tools().await?);
        Ok(tools.clone())
    }

    async fn tools_for(&self, required: Option<&str>) -> Result<Vec<Tool>> {
        let mut cached = self.tools.lock().await;
        let tools = match &mut *cached {
            Some(tools) => tools,
            empty => empty.insert(self.request_tools().await?),
        };
        // The CLI can list only its local tools while the service's tools are loading.
        if required.is_some_and(|name| !tools.iter().any(|tool| tool.name == name)) {
            self.sleeper.sleep(TOOL_LIST_RETRY_DELAY).await;
            *tools = self.request_tools().await?;
        }
        Ok(tools.clone())
    }

    async fn request_tools(&self) -> Result<Vec<Tool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let reply = self.rpc("tools/list", params, Repeat::Safe).await?;
            let page = reply.result.get("tools").cloned().unwrap_or(json!([]));
            let page: Vec<Tool> = serde_json::from_value(page)
                .context("Work IQ sent a tools list that doesn't parse")?;
            tools.extend(page);
            cursor = reply
                .result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Calls a tool. A tool that reports a failure (`isError`, `stoppedReason: "error"`) is an
    /// `Err` with a [`WorkIqError`]. Only the tools in [`READ_TOOLS`] are sent again after a
    /// transient failure; any other call is sent once.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<ToolResult> {
        self.call_tool_in(&self.context, name, arguments).await
    }

    /// [`Client::call_tool`] for a given purpose and audience. With an audit, the call is
    /// refused before it is sent when a budget is used up, and is recorded however it ends.
    pub async fn call_tool_in(
        &self,
        context: &CallContext,
        name: &str,
        arguments: Value,
    ) -> Result<ToolResult> {
        let Some(audit) = &self.audit else {
            return self.send_tool(name, arguments).await;
        };
        let pending = audit.begin(context, name, &arguments)?;
        let result = self.send_tool(name, arguments).await;
        pending.finish(&result);
        result
    }

    async fn send_tool(&self, name: &str, arguments: Value) -> Result<ToolResult> {
        let phases = self.calls.clone().map(|sink| Phases {
            sink,
            call: self.next_call.fetch_add(1, Ordering::Relaxed),
            tool: name.to_owned(),
            category: crate::tool_progress::workiq_category(name, &arguments),
            finished: false,
        });
        let result = self.send_tool_with(name, arguments, phases.as_ref()).await;
        if let Some(phases) = phases {
            phases.finish(result.as_ref().is_ok_and(|r| !r.is_error));
        }
        result
    }

    async fn send_tool_with(
        &self,
        name: &str,
        arguments: Value,
        phases: Option<&Phases>,
    ) -> Result<ToolResult> {
        let params = json!({ "name": name, "arguments": arguments });
        let repeat = Repeat::of_tool(name);
        let reply = if name == "ask" {
            // A Microsoft 365 answer can take minutes. Each attempt may use the whole limit,
            // so an ask that timed out is never sent again.
            let limit = self.answer_timeout;
            let timeout = Some(limit + ANSWER_GRACE);
            let call = self.rpc_with("tools/call", params, repeat, timeout, phases);
            match tokio::time::timeout(limit, call).await {
                Ok(reply) => reply?,
                Err(_) => {
                    let message = format!(
                        "Microsoft 365 took too long to answer: no answer in {}",
                        spoken_duration(limit)
                    );
                    let error = WorkIqError::new(
                        WorkIqErrorKind::Transport,
                        Class::Transient,
                        message,
                        RequestIds::default(),
                    );
                    return Err(error.into());
                }
            }
        } else {
            self.rpc_with("tools/call", params, repeat, None, phases)
                .await?
        };
        let result = reply.result;
        let content = match result.get("content") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        Ok(ToolResult {
            content,
            structured_content: result
                .get("structuredContent")
                .filter(|v| !v.is_null())
                .cloned(),
            is_error: result
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            ids: reply.ids,
        })
    }

    /// Cited search over Microsoft 365. `strategy` is `grounding` (Work IQ's default when
    /// `None`) or `copilot`; `capabilities` are Work IQ capability names (`Email`, `Meetings`,
    /// `OneDriveAndSharePoint`, `TeamsMessages`, `People`, `GraphConnectors`), none for all.
    pub async fn retrieve(
        &self,
        query: &str,
        strategy: Option<&str>,
        capabilities: &[&str],
    ) -> Result<ToolResult> {
        self.retrieve_in(&self.context, query, strategy, capabilities)
            .await
    }

    /// [`Client::retrieve`] for a given purpose and audience.
    pub async fn retrieve_in(
        &self,
        context: &CallContext,
        query: &str,
        strategy: Option<&str>,
        capabilities: &[&str],
    ) -> Result<ToolResult> {
        let mut arguments = json!({ "query": query });
        if let Some(strategy) = strategy {
            arguments["strategy"] = json!(strategy);
        }
        if !capabilities.is_empty() {
            let capabilities: Vec<Value> = capabilities
                .iter()
                .map(|name| json!({ "name": name }))
                .collect();
            arguments["capabilities"] = json!(capabilities);
        }
        self.call_offered_in(context, "retrieve", arguments).await
    }

    /// [`Client::ask`] for a given purpose and audience.
    pub async fn ask_in(
        &self,
        context: &CallContext,
        question: &str,
        agent_id: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<ToolResult> {
        let mut arguments = json!({ "question": question });
        if let Some(agent_id) = agent_id {
            arguments["agentId"] = json!(agent_id);
        }
        if let Some(conversation_id) = conversation_id {
            arguments["conversationId"] = json!(conversation_id);
        }
        self.call_offered_in(context, "ask", arguments).await
    }

    /// A chat question with a bounded transcript of previous turns, separate from the
    /// question so the audit hashes only what was asked this turn.
    pub(in crate::workiq) async fn ask_with_context(
        &self,
        call: &CallContext,
        question: &str,
        agent_id: Option<&str>,
        prior_turns: &str,
    ) -> Result<ToolResult> {
        let tool = self.offered_tool("ask").await?;
        let kind = &tool.input_schema["properties"]["context"]["type"];
        let is_array = kind == "array"
            || kind.as_array().is_some_and(|types| {
                types.iter().any(|kind| kind == "array")
                    && !types.iter().any(|kind| kind == "string")
            });
        let context = if is_array {
            json!([prior_turns])
        } else {
            json!(prior_turns)
        };
        let mut arguments = json!({ "question": question, "context": context });
        if let Some(agent_id) = agent_id {
            arguments["agentId"] = json!(agent_id);
        }
        self.call_tool_in(call, "ask", arguments).await
    }

    /// An answer from Microsoft 365 Copilot, or from the declarative agent `agent_id`.
    pub async fn ask(
        &self,
        question: &str,
        agent_id: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<ToolResult> {
        self.ask_in(&self.context, question, agent_id, conversation_id)
            .await
    }

    /// Entities by their Work IQ paths (Microsoft Graph paths such as `/me/messages`).
    pub async fn fetch(&self, entity_urls: &[&str]) -> Result<ToolResult> {
        self.fetch_in(&self.context, entity_urls).await
    }

    /// [`Client::fetch`] for a given purpose and audience.
    pub async fn fetch_in(
        &self,
        context: &CallContext,
        entity_urls: &[&str],
    ) -> Result<ToolResult> {
        self.call_offered_in(context, "fetch", json!({ "entityUrls": entity_urls }))
            .await
    }

    /// A file's bytes by its Work IQ path (such as `/shares/{id}/driveItem/content`), for a
    /// given purpose and audience; Work IQ gives them base64-encoded, up to 4 MB.
    pub async fn fetch_blob_in(&self, context: &CallContext, path: &str) -> Result<ToolResult> {
        self.call_offered_in(context, "fetch_blob", json!({ "path": path }))
            .await
    }

    /// The Microsoft Graph function at `function_url` (a Work IQ path such as
    /// `/teams/{id}/channels/{id}/messages/delta`), called with Work IQ's `call_function`, for a
    /// given purpose and audience. The path goes in the argument its input schema names for a
    /// URL, `functionUrl` unless it names another.
    pub async fn call_function_in(
        &self,
        context: &CallContext,
        function_url: &str,
    ) -> Result<ToolResult> {
        let tool = self.offered_tool("call_function").await?;
        let properties = tool
            .input_schema
            .get("properties")
            .and_then(Value::as_object);
        let names: Vec<&str> = properties
            .into_iter()
            .flat_map(|properties| properties.keys().map(String::as_str))
            .collect();
        let key = if names.contains(&"functionUrl") {
            "functionUrl"
        } else {
            let url = |name: &&str| name.to_ascii_lowercase().ends_with("url");
            names.into_iter().find(url).unwrap_or("functionUrl")
        };
        let mut arguments = json!({});
        arguments[key] = json!(function_url);
        self.call_tool_in(context, "call_function", arguments).await
    }

    pub async fn list_agents(&self) -> Result<ToolResult> {
        self.call_offered("list_agents", json!({})).await
    }

    /// Find entries in the organization's catalog, optionally limited to these media types.
    pub async fn discover(&self, intent: &str, types: &[&str], top: u32) -> Result<ToolResult> {
        let mut arguments = json!({ "intent": intent, "top": top });
        if !types.is_empty() {
            arguments["types"] = json!(types);
        }
        self.call_offered("discover", arguments).await
    }

    async fn call_offered(&self, name: &str, arguments: Value) -> Result<ToolResult> {
        self.call_offered_in(&self.context, name, arguments).await
    }

    async fn call_offered_in(
        &self,
        context: &CallContext,
        name: &str,
        arguments: Value,
    ) -> Result<ToolResult> {
        self.offered_tool(name).await?;
        self.call_tool_in(context, name, arguments).await
    }

    pub(in crate::workiq) async fn offered_tool(&self, name: &str) -> Result<Tool> {
        let mut tools = self.tools_for(Some(name)).await?;
        if let Some(index) = tools.iter().position(|tool| tool.name == name) {
            return Ok(tools.swap_remove(index));
        }
        let offered: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        let hint = if !self.is_cli() {
            ""
        } else if offered.contains(&"accept_eula") {
            concat!(
                ". The Work IQ CLI may still be loading its tools, ",
                "or you may need to accept its EULA (run `workiq accept-eula` yourself)",
            )
        } else {
            ". The Work IQ CLI may still be loading its tools"
        };
        bail!(
            "Work IQ does not offer the {name} tool (it offers: {}){hint}",
            offered.join(", ")
        )
    }

    /// A request in the current session. A 404 on a session means the server forgot it: a new
    /// session is started once and the request sent again.
    async fn rpc(&self, method: &str, params: Value, repeat: Repeat) -> Result<Reply> {
        self.rpc_with(method, params, repeat, None, None).await
    }

    /// [`Client::rpc`], waiting up to `timeout` for each attempt when given, and saying the
    /// call's phases on `phases`.
    async fn rpc_with(
        &self,
        method: &str,
        params: Value,
        repeat: Repeat,
        timeout: Option<Duration>,
        phases: Option<&Phases>,
    ) -> Result<Reply> {
        let mut renewed = false;
        loop {
            let session = self.session().await?;
            let outcome = self
                .retrying(repeat, phases, || {
                    self.call(&session, method, &params, timeout, phases)
                })
                .await;
            match outcome {
                Err(e) if !renewed && session.id.is_some() && is_http_status(&e, 404) => {
                    renewed = true;
                    self.forget(&session).await;
                }
                other => return other,
            }
        }
    }

    async fn call(
        &self,
        session: &Session,
        method: &str,
        params: &Value,
        timeout: Option<Duration>,
        phases: Option<&Phases>,
    ) -> Result<Reply> {
        let slot = phases.map(Phases::slot_sink);
        let reply = self
            .request(Some(session), method, params.clone(), timeout, slot)
            .await?;
        if method == "tools/call" {
            let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
            check_tool_result(tool, &reply.result, &reply.ids)?;
        }
        Ok(reply)
    }

    /// Runs `attempt`, sending it again where that is safe:
    /// - a 401 asks the token source to refresh, once, and the call is sent once more;
    /// - a throttled read waits for the server's delay if it is at most [`MAX_THROTTLE_WAIT`],
    ///   at most [`MAX_RETRIES`] times;
    /// - a transient failure of a read backs off with jitter, at most [`MAX_RETRIES`] times;
    /// - a change that timed out or lost its connection is reported as uncertain, not sent
    ///   again. Every other failure is returned as it is.
    ///
    /// A wait before sending it again is said on `phases` as [`CallPhase::Retrying`].
    async fn retrying<T, F, Fut>(
        &self,
        repeat: Repeat,
        phases: Option<&Phases>,
        mut attempt: F,
    ) -> Result<T>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let retrying = || {
            if let Some(phases) = phases {
                phases.say(CallPhase::Retrying);
            }
        };
        let (mut refreshed, mut throttled, mut transient) = (false, 0, 0);
        loop {
            let error = match attempt().await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            let Some(failure) = error.downcast_ref::<WorkIqError>() else {
                return Err(error);
            };
            let (class, kind) = (failure.class.clone(), failure.kind.clone());
            match class {
                Class::SignInAgain if !refreshed && kind == WorkIqErrorKind::Http(401) => {
                    refreshed = true;
                    if let Err(e) = self.tokens.refresh().await {
                        let message =
                            format!("{}; refreshing the token failed: {e:#}", failure.message);
                        let failure = WorkIqError::new(kind, class, message, failure.ids.clone());
                        return Err(failure.into());
                    }
                }
                Class::Throttled(Some(delay))
                    if repeat == Repeat::Safe
                        && throttled < MAX_RETRIES
                        && delay <= MAX_THROTTLE_WAIT =>
                {
                    throttled += 1;
                    retrying();
                    self.sleeper.sleep(delay).await;
                }
                Class::Transient if repeat == Repeat::Safe && transient < MAX_RETRIES => {
                    retrying();
                    self.sleeper.sleep(backoff(transient)).await;
                    transient += 1;
                }
                Class::Transient
                    if repeat == Repeat::Never && kind == WorkIqErrorKind::Transport =>
                {
                    let message = format!(
                        "the change may or may not have been made, because {}",
                        failure.message
                    );
                    let failure = WorkIqError::new(
                        kind,
                        Class::UncertainChange,
                        message,
                        failure.ids.clone(),
                    );
                    return Err(failure.into());
                }
                _ => return Err(error),
            }
        }
    }

    async fn session(&self) -> Result<Session> {
        let mut current = self.session.lock().await;
        if let Some(session) = current.as_ref() {
            return Ok(session.clone());
        }
        let session = self.initialize().await?;
        *current = Some(session.clone());
        Ok(session)
    }

    // Only drops the session that failed: a concurrent request may have renewed it already.
    async fn forget(&self, failed: &Session) {
        let mut current = self.session.lock().await;
        if current.as_ref() == Some(failed) {
            *current = None;
        }
    }

    async fn initialize(&self) -> Result<Session> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "proofkin", "version": env!("CARGO_PKG_VERSION") },
        });
        let reply = self
            .retrying(Repeat::Safe, None, || {
                self.request(None, "initialize", params.clone(), None, None)
            })
            .await?;
        let protocol_version = reply
            .result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(PROTOCOL_VERSION)
            .to_string();
        let session = Session {
            id: reply.session_id,
            protocol_version,
        };
        let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        self.retrying(Repeat::Safe, None, || {
            self.post(initialized.clone(), None, Some(&session), None, None, None)
        })
        .await?;
        Ok(session)
    }

    async fn request(
        &self,
        session: Option<&Session>,
        method: &str,
        mut params: Value,
        timeout: Option<Duration>,
        slot: Option<SlotSink>,
    ) -> Result<Reply> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let progress = self.progress.clone().filter(|_| method == "tools/call");
        if progress.is_some() {
            params["_meta"] = json!({ "progressToken": id });
        }
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let incoming = self
            .post(message, Some(id), session, progress, timeout, slot)
            .await?;
        let ids = incoming.ids;
        let body = incoming.body.ok_or_else(|| {
            WorkIqError::protocol(format!("no response to {method}"), ids.clone())
        })?;
        if let Some(error) = body.get("error") {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            let class = classify(message, &Payload::of(error.get("data")));
            let detail = first_reported_sentence(&redacted_line(message));
            return Err(WorkIqError::with_source(
                WorkIqErrorKind::Rpc(code),
                class,
                format!("{method} failed with error {code}: {detail}"),
                message,
                ids,
            )
            .into());
        }
        let result = body.get("result").cloned().ok_or_else(|| {
            WorkIqError::protocol(
                format!("the response to {method} has no result"),
                ids.clone(),
            )
        })?;
        Ok(Reply {
            result,
            ids,
            session_id: incoming.session_id,
        })
    }

    async fn post(
        &self,
        message: Value,
        expect_id: Option<u64>,
        session: Option<&Session>,
        progress: Option<ProgressSink>,
        timeout: Option<Duration>,
        slot: Option<SlotSink>,
    ) -> Result<Incoming> {
        let bearer = self
            .tokens
            .token()
            .await
            .context("could not get a Work IQ token")?;
        let outgoing = Outgoing {
            message,
            expect_id,
            session_id: session.and_then(|s| s.id.clone()),
            protocol_version: session.map(|s| s.protocol_version.clone()),
            bearer,
            client_request_id: uuid::Uuid::new_v4().to_string(),
            progress,
            timeout,
            slot,
        };
        Ok(self.transport.send(outgoing).await?)
    }
}

/// `duration` in words: "3 minutes", "90 seconds".
fn spoken_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        60 => "1 minute".to_string(),
        s if s > 60 && s % 60 == 0 => format!("{} minutes", s / 60),
        1 => "1 second".to_string(),
        s => format!("{s} seconds"),
    }
}

fn is_http_status(error: &anyhow::Error, status: u16) -> bool {
    matches!(
        error.downcast_ref::<WorkIqError>(),
        Some(WorkIqError { kind: WorkIqErrorKind::Http(s), .. }) if *s == status
    )
}

/// How long to wait before sending a read again after its `attempt`th transient failure
/// (counting from 0): 0.5 s, then 1 s, each cut by up to half at random.
fn backoff(attempt: u32) -> Duration {
    let full = BACKOFF_BASE * 2u32.pow(attempt);
    let half = full / 2;
    let jitter = uuid::Uuid::new_v4().as_u128() % (half.as_nanos() + 1);
    half + Duration::from_nanos(jitter as u64)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use super::super::tests::{
        Canned, Recorder, Run, TEST_TIMEOUT, TIMED_OUT_MS, Tokens, client, header_of, run,
        run_with, secs, start,
    };
    use super::*;

    #[tokio::test]
    async fn initialize_announces_the_protocol_and_client_then_sends_initialized() {
        let (fake, url) = start().await;
        client(&url).list_tools().await.unwrap();

        let seen = fake.seen.lock().unwrap();
        let methods: Vec<&str> = seen.iter().map(|s| s.method.as_str()).collect();
        assert_eq!(
            methods,
            ["initialize", "notifications/initialized", "tools/list"]
        );
        assert_eq!(seen[0].params["protocolVersion"], "2025-06-18");
        assert_eq!(seen[0].params["clientInfo"]["name"], "proofkin");
        assert_eq!(
            seen[0].params["clientInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(header_of(&seen[0].headers, "mcp-protocol-version"), None);
        for later in &seen[1..] {
            assert_eq!(
                header_of(&later.headers, "mcp-protocol-version").as_deref(),
                Some("2025-06-18")
            );
        }
    }

    #[tokio::test]
    async fn the_session_id_is_kept_and_sent_on_later_requests() {
        let (fake, url) = start().await;
        let client = client(&url);
        client.list_tools().await.unwrap();
        client.call_tool("retrieve", json!({})).await.unwrap();

        assert_eq!(fake.header(0, "mcp-session-id"), None);
        for index in 1..4 {
            assert_eq!(
                fake.header(index, "mcp-session-id").as_deref(),
                Some("session-1")
            );
        }
        assert_eq!(fake.count("initialize"), 1);
    }

    #[tokio::test]
    async fn a_forgotten_session_is_renewed_and_the_request_sent_again() {
        let (fake, url) = start().await;
        let client = client(&url);
        client.call_tool("retrieve", json!({})).await.unwrap();
        fake.sessions.lock().unwrap().clear();

        let result = client
            .call_tool("retrieve", json!({"query": "q"}))
            .await
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(fake.count("initialize"), 2);
        assert_eq!(fake.count("tools/call"), 3);
        let seen = fake.seen.lock().unwrap();
        let last = seen.last().unwrap();
        assert_eq!(last.params["arguments"]["query"], "q");
        let renewed = header_of(&last.headers, "mcp-session-id").unwrap();
        assert_ne!(renewed, "session-1");
        assert!(fake.sessions.lock().unwrap().contains(&renewed));
    }

    #[tokio::test]
    async fn a_session_that_is_forgotten_again_fails_after_one_renewal() {
        let (fake, url) = start().await;
        let client = client(&url);
        client.call_tool("retrieve", json!({})).await.unwrap();
        fake.always_404.store(true, Ordering::SeqCst);

        let error = client.call_tool("retrieve", json!({})).await.unwrap_err();
        let error = error.downcast_ref::<WorkIqError>().unwrap();
        assert_eq!(error.kind, WorkIqErrorKind::Http(404));
        assert!(error.ids.correlation_id.is_some());
        assert_eq!(fake.count("initialize"), 2);
        assert_eq!(fake.count("tools/call"), 3);
    }

    #[tokio::test]
    async fn tools_list_is_cached_per_client() {
        let (fake, url) = start().await;
        let first = client(&url);
        first.list_tools().await.unwrap();
        first.fetch(&["a/b"]).await.unwrap();
        first.list_agents().await.unwrap();
        assert_eq!(fake.count("tools/list"), 1);

        let names: Vec<String> = first
            .list_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(names, ["retrieve", "ask", "fetch", "list_agents"]);
        assert_eq!(fake.count("tools/list"), 1);

        client(&url).list_tools().await.unwrap();
        assert_eq!(fake.count("tools/list"), 2);
    }

    #[tokio::test]
    async fn a_short_tools_list_is_refreshed_once_and_cached_without_spending_budget() {
        let (fake, url) = start().await;
        *fake.tools.lock().unwrap() = ["accept_eula", "ask", "list_agents", "get_debug_link"]
            .map(String::from)
            .to_vec();
        let recorder = Arc::new(Recorder::default());
        let dir = tempfile::tempdir().unwrap();
        let (client, audit) = audited(&url, dir.path(), budget(2, 2));
        let client = client.with_sleeper(recorder.clone());

        assert_eq!(client.list_tools().await.unwrap().len(), 4);
        fake.tools
            .lock()
            .unwrap()
            .extend(["retrieve", "fetch"].map(String::from));

        let context = step("run-1");
        for query in ["first", "second"] {
            let result = client
                .retrieve_in(&context, query, None, &[])
                .await
                .unwrap();
            assert_eq!(result.structured_content.unwrap()["name"], "retrieve");
            assert_eq!(fake.count("tools/list"), 2);
        }
        assert_eq!(fake.count("tools/call"), 2);
        assert_eq!(*recorder.0.lock().unwrap(), [Duration::from_secs(2)]);
        let entries = audit::read(audit.path()).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry.tool == "retrieve"));
        let usage = audit.usage(Some("run-1"));
        assert_eq!((usage.today, usage.run), (2, Some(2)));
    }

    #[tokio::test]
    async fn a_tool_the_server_does_not_offer_is_a_clear_error() {
        let (fake, url) = start().await;
        fake.tools.lock().unwrap().retain(|name| name != "fetch");

        let recorder = Arc::new(Recorder::default());
        let client = client(&url).with_sleeper(recorder.clone());
        let error = client.fetch(&["a/b"]).await.unwrap_err().to_string();
        assert_eq!(
            error,
            "Work IQ does not offer the fetch tool (it offers: retrieve, ask, list_agents)"
        );
        assert_eq!(*recorder.0.lock().unwrap(), [Duration::from_secs(2)]);
        assert_eq!(fake.count("tools/list"), 2);
        assert_eq!(fake.count("tools/call"), 0);
    }

    const CHANGE_TOOLS: [&str; 6] = [
        "create_entity",
        "update_entity",
        "delete_entity",
        "do_action",
        "call_function",
        "a_tool_added_later",
    ];

    #[tokio::test]
    async fn a_401_refreshes_the_token_once_and_sends_the_call_again() {
        let run = run("retrieve", vec![Canned::http(401, "expired"), Canned::ok()]).await;

        assert!(run.outcome.is_ok());
        assert_eq!(run.refreshes(), 1);
        assert_eq!(run.sent(), 2);
        assert_eq!(
            run.call_bearers(),
            ["Bearer test-token", "Bearer refreshed-token"]
        );
        assert!(run.slept().is_empty());
    }

    #[tokio::test]
    async fn a_change_rejected_with_401_is_sent_again_after_the_refresh() {
        let run = run("create_entity", vec![Canned::http(401, ""), Canned::ok()]).await;

        assert!(run.outcome.is_ok());
        assert_eq!((run.refreshes(), run.sent()), (1, 2));
    }

    #[tokio::test]
    async fn a_401_after_the_refresh_is_sign_in_again_and_not_refreshed_twice() {
        let challenge = r#"Bearer error="invalid_token", error_description="expired""#;
        let rejected = || Canned::http(401, "").header("www-authenticate", challenge);
        let run = run("retrieve", vec![rejected(), rejected(), Canned::ok()]).await;

        assert_eq!((run.refreshes(), run.sent()), (1, 2));
        let error = run.error();
        assert_eq!(error.class, Class::SignInAgain);
        assert_eq!(error.fix.who, Who::User);
        let text = error.to_string();
        assert!(text.contains("proofkin auth login workiq"), "{text}");
    }

    #[tokio::test]
    async fn a_failed_refresh_is_reported_with_its_reason() {
        let run = run_with("retrieve", vec![Canned::http(401, ""), Canned::ok()], true).await;

        assert_eq!((run.refreshes(), run.sent()), (1, 1));
        assert_eq!(run.error().class, Class::SignInAgain);
        let text = run.error().to_string();
        assert!(text.contains("the refresh token has expired"), "{text}");
    }

    #[tokio::test]
    async fn a_429_with_a_two_second_delay_is_sent_again_after_it() {
        let throttled = Canned::http(429, "slow down").header("retry-after", "2");
        let run = run("retrieve", vec![throttled, Canned::ok()]).await;

        assert!(run.outcome.is_ok());
        assert_eq!(run.sent(), 2);
        assert_eq!(run.slept(), [secs(2)]);
    }

    #[tokio::test]
    async fn retry_after_seconds_in_the_payload_is_waited_for_in_both_places() {
        let fields = json!({ "stoppedReason": "error", "errorCode": "Throttled",
            "retryAfterSeconds": 3 });
        let shapes = [
            json!({ "application/vnd.ms-workiq.retrieval": fields.clone() }),
            fields,
        ];
        for structured in shapes {
            let throttled = Canned::result(json!({ "content": [], "isError": false,
                "structuredContent": structured }));
            let run = run("retrieve", vec![throttled, Canned::ok()]).await;

            assert!(run.outcome.is_ok(), "{structured}");
            assert_eq!(run.sent(), 2, "{structured}");
            assert_eq!(run.slept(), [secs(3)], "{structured}");
        }
    }

    #[tokio::test]
    async fn throttling_is_waited_for_at_most_twice_then_reported() {
        let throttled = || Canned::http(429, "").header("retry-after", "1");
        let run = run("retrieve", vec![throttled(), throttled(), throttled()]).await;

        assert_eq!(run.sent(), 3);
        assert_eq!(run.slept(), [secs(1), secs(1)]);
        assert_eq!(run.error().class, Class::Throttled(Some(secs(1))));
    }

    #[tokio::test]
    async fn a_delay_over_60_seconds_or_none_at_all_is_reported_without_waiting() {
        let too_long = Canned::http(429, "").header("retry-after", "61");
        let run_long = run("retrieve", vec![too_long, Canned::ok()]).await;
        assert_eq!(run_long.error().class, Class::Throttled(Some(secs(61))));

        let no_hint = run("retrieve", vec![Canned::http(429, ""), Canned::ok()]).await;
        assert_eq!(no_hint.error().class, Class::Throttled(None));

        let at_the_limit = Canned::http(429, "").header("retry-after", "60");
        let run_limit = run("retrieve", vec![at_the_limit, Canned::ok()]).await;
        assert!(run_limit.outcome.is_ok());
        assert_eq!(run_limit.slept(), [secs(60)]);

        for run in [&run_long, &no_hint] {
            assert_eq!(run.sent(), 1);
            assert!(run.slept().is_empty());
        }
    }

    #[tokio::test]
    async fn a_transient_failure_of_a_read_is_retried_with_backoff() {
        let run = run("retrieve", vec![Canned::http(503, "busy"), Canned::ok()]).await;

        assert!(run.outcome.is_ok());
        assert_eq!(run.sent(), 2);
        let slept = run.slept();
        assert_eq!(slept.len(), 1);
        assert!(slept[0] >= Duration::from_millis(250) && slept[0] <= Duration::from_millis(500));
    }

    #[tokio::test]
    async fn a_read_is_retried_at_most_twice_with_growing_backoff() {
        let busy = || Canned::http(503, "busy");
        let run = run("retrieve", vec![busy(), busy(), busy(), Canned::ok()]).await;

        assert_eq!(run.sent(), 3);
        assert_eq!(run.error().class, Class::Transient);
        assert_eq!(run.error().kind, WorkIqErrorKind::Http(503));
        let slept = run.slept();
        assert_eq!(slept.len(), 2);
        let range = |low, high| Duration::from_millis(low)..=Duration::from_millis(high);
        assert!(range(250, 500).contains(&slept[0]), "{slept:?}");
        assert!(range(500, 1000).contains(&slept[1]), "{slept:?}");
    }

    #[tokio::test]
    async fn a_read_that_timed_out_is_retried() {
        let run = run(
            "retrieve",
            vec![Canned::ok().delayed(TIMED_OUT_MS), Canned::ok()],
        )
        .await;

        assert!(run.outcome.is_ok());
        assert_eq!(run.sent(), 2);
        assert_eq!(run.slept().len(), 1);
    }

    #[tokio::test]
    async fn every_read_tool_is_retried_after_a_transient_failure() {
        for tool in READ_TOOLS {
            let run = run(tool, vec![Canned::http(502, ""), Canned::ok()]).await;
            assert!(run.outcome.is_ok(), "{tool}");
            assert_eq!(run.sent(), 2, "{tool}");
        }
    }

    #[tokio::test]
    async fn a_change_that_timed_out_is_sent_exactly_once_and_reported_uncertain() {
        // At once, so the test waits for one timeout rather than one per tool.
        let runs = futures_util::future::join_all(
            CHANGE_TOOLS
                .map(|tool| run(tool, vec![Canned::ok().delayed(TIMED_OUT_MS), Canned::ok()])),
        )
        .await;
        for (tool, run) in CHANGE_TOOLS.into_iter().zip(runs) {
            assert_eq!(run.sent(), 1, "{tool}");
            assert!(run.slept().is_empty(), "{tool}");
            let error = run.error();
            assert_eq!(error.class, Class::UncertainChange, "{tool}");
            let text = error.to_string();
            assert!(text.contains("may or may not have been made"), "{text}");
            assert!(text.contains("client-request-id"), "{text}");
        }
    }

    /// An `ask` to a fake server that answers with `canned`, waiting up to `limit`.
    async fn run_ask(canned: Vec<Canned>, limit: Duration) -> Run {
        let (fake, url) = start().await;
        fake.canned.lock().unwrap().extend(canned);
        let recorder = Arc::new(Recorder::default());
        let tokens = Arc::new(Tokens {
            current: std::sync::Mutex::new("test-token".to_string()),
            refreshes: AtomicUsize::new(0),
            refresh_fails: AtomicBool::new(false),
        });
        let transport = HttpTransport::with_timeout(&url, TEST_TIMEOUT).unwrap();
        let client = Client::with_transport(Arc::new(transport), tokens.clone())
            .with_sleeper(recorder.clone())
            .with_answer_timeout(limit);
        let outcome = client
            .call_tool("ask", json!({ "question": "Summarize my week" }))
            .await;
        Run {
            fake,
            recorder,
            tokens,
            outcome,
        }
    }

    #[tokio::test]
    async fn an_ask_waits_past_the_request_timeout_up_to_its_limit_and_is_sent_once() {
        // Both at once, so the test waits for the limit once. The limit stands in for the
        // three minutes an ask may take; the transport's own timeout is shorter.
        let limit = Duration::from_millis(TIMED_OUT_MS + 3_000);
        let [slow, too_slow]: [Run; 2] = futures_util::future::join_all([
            run_ask(
                vec![Canned::ok().delayed(TIMED_OUT_MS), Canned::ok()],
                limit,
            ),
            run_ask(
                vec![Canned::ok().delayed(TIMED_OUT_MS + 6_000), Canned::ok()],
                limit,
            ),
        ])
        .await
        .try_into()
        .ok()
        .unwrap();

        assert!(slow.outcome.is_ok(), "{:?}", slow.outcome.as_ref().err());
        assert_eq!(slow.sent(), 1);
        assert!(slow.slept().is_empty());

        assert_eq!(too_slow.sent(), 1);
        assert!(too_slow.slept().is_empty());
        let text = too_slow.error().to_string();
        assert!(text.contains("took too long to answer"), "{text}");
        assert!(text.contains("10 seconds"), "{text}");
    }

    #[tokio::test]
    async fn change_tools_are_never_sent_again_after_a_5xx_or_a_throttle() {
        for tool in CHANGE_TOOLS {
            let run = run(tool, vec![Canned::http(503, ""), Canned::ok()]).await;
            assert_eq!(
                (run.sent(), run.error().class.clone()),
                (1, Class::Transient)
            );
            assert!(run.slept().is_empty(), "{tool}");

            let throttled = Canned::http(429, "").header("retry-after", "1");
            let run = run_with(tool, vec![throttled, Canned::ok()], false).await;
            assert_eq!(run.sent(), 1, "{tool}");
            assert_eq!(run.error().class, Class::Throttled(Some(secs(1))), "{tool}");
            assert!(run.slept().is_empty(), "{tool}");
        }
    }

    use crate::profile::{WorkIqBudget, WorkIqNotices};
    use crate::workiq::audit::{self, Audit, CallContext, Clock, Purpose};
    use crate::workiq::notice::{Notifier, SignOff};
    use chrono::{DateTime, Local, TimeZone};
    use sha2::{Digest, Sha256};

    const SECRET_QUERY: &str = "salary review for project nightingale";

    struct TestClock(std::sync::Mutex<DateTime<Local>>);

    impl TestClock {
        fn at_noon(day: u32) -> Arc<Self> {
            let noon = Local
                .with_ymd_and_hms(2026, 11, day, 12, 0, 0)
                .single()
                .unwrap();
            Arc::new(TestClock(std::sync::Mutex::new(noon)))
        }

        fn next_day(&self) {
            let mut now = self.0.lock().unwrap();
            *now += chrono::Duration::days(1);
        }
    }

    impl Clock for TestClock {
        fn now(&self) -> DateTime<Local> {
            *self.0.lock().unwrap()
        }
    }

    fn budget(per_day: u32, per_run: u32) -> WorkIqBudget {
        WorkIqBudget {
            calls_per_day: Some(per_day),
            calls_per_run: Some(per_run),
        }
    }

    /// A client whose calls are audited in `dir`.
    fn audited(url: &str, dir: &std::path::Path, budget: WorkIqBudget) -> (Client, Arc<Audit>) {
        let audit = Arc::new(Audit::new(dir.join(audit::FILE), "alice", budget));
        (client(url).with_audit(audit.clone()), audit)
    }

    fn step(run: &str) -> CallContext {
        CallContext::local(Purpose::Step {
            run: run.to_string(),
            step: "research".to_string(),
        })
    }

    fn retrieval(results: Value) -> Canned {
        Canned::result(json!({
            "content": [],
            "structuredContent": { "application/vnd.ms-workiq.retrieval": { "results": results } },
            "isError": false,
        }))
    }

    async fn query(client: &Client, context: &CallContext) -> Result<ToolResult> {
        let arguments = json!({ "query": SECRET_QUERY });
        client.call_tool_in(context, "retrieve", arguments).await
    }

    #[tokio::test]
    async fn every_call_is_one_audit_line_and_none_holds_the_query_text() {
        let (fake, url) = start().await;
        let dir = tempfile::tempdir().unwrap();
        let (client, audit) = audited(&url, dir.path(), WorkIqBudget::default());
        fake.canned.lock().unwrap().extend([
            retrieval(json!([
                { "contentProtection": "allowed", "sensitivityLabel": "General" },
                { "contentProtection": "allowed" },
                { "contentProtection": "blocked", "sensitivityLabel": "Secret" },
            ])),
            Canned::failed("the tool broke"),
            Canned::http(403, r#"{"error":"forbidden"}"#),
        ]);
        let peer = CallContext::peer("bob", vec!["General".to_string()], Purpose::Gateway);

        assert!(query(&client, &step("run-1")).await.is_ok());
        assert!(query(&client, &CallContext::command()).await.is_err());
        assert!(query(&client, &peer).await.is_err());

        let text = std::fs::read_to_string(audit.path()).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert!(
            !text.contains("nightingale") && !text.contains("salary"),
            "{text}"
        );
        let entries = audit::read(audit.path()).unwrap();
        let outcomes: Vec<&str> = entries.iter().map(|e| e.outcome.as_str()).collect();
        assert_eq!(outcomes, ["ok", "tool", "denied-by-policy"]);

        let sha = data_encoding::HEXLOWER.encode(&Sha256::digest(SECRET_QUERY.as_bytes()));
        let first = &entries[0];
        assert_eq!(
            (first.tool.as_str(), first.purpose.as_str()),
            ("retrieve", "step")
        );
        assert_eq!(first.run.as_deref(), Some("run-1"));
        assert_eq!(first.step.as_deref(), Some("research"));
        assert_eq!(first.audience, "local");
        assert_eq!(first.query_sha256, sha);
        assert_eq!(first.query_chars, SECRET_QUERY.chars().count());
        assert_eq!((first.results, first.withheld), (Some(3), Some(1)));
        assert_eq!(first.labels, ["General", "Secret", "unknown"]);
        assert!(first.request_id.as_deref().unwrap().starts_with("req-"));
        assert!(
            first
                .correlation_id
                .as_deref()
                .unwrap()
                .starts_with("corr-")
        );
        assert!(first.client_request_id.is_some() && first.ts_ms > 0);

        assert_eq!(entries[1].purpose, "command");
        assert_eq!(entries[1].results, None);
        assert_eq!(entries[2].audience, "bob");
        assert!(entries[2].request_id.is_some());
    }

    #[tokio::test]
    async fn answered_statuses_set_audit_outcomes_and_still_count_against_budgets() {
        let (fake, url) = start().await;
        let dir = tempfile::tempdir().unwrap();
        let (client, audit) = audited(&url, dir.path(), WorkIqBudget::default());
        let client = Arc::new(client);
        fake.canned.lock().unwrap().extend([
            Canned::result(json!({ "structuredContent": { "statusCode": 403 } })),
            Canned::result(json!({ "structuredContent": { "statusCode": 201 } })),
            Canned::result(json!({
                "content": [{ "type": "text", "text": r#"{"httpStatusCode":"503"}"# }],
            })),
        ]);

        let notices = Notifier::new(client.clone(), WorkIqNotices::Mail, "alice@example.com");
        let error = notices
            .send(&SignOff {
                agent: "alice".into(),
                title: "Sign off the draft".into(),
                run: Some("run-1".into()),
                step: Some("review".into()),
                ..SignOff::default()
            })
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<WorkIqError>().unwrap().class,
            Class::DeniedByPolicy
        );
        let context = step("run-1");
        client
            .call_tool_in(
                &context,
                "create_entity",
                json!({ "parentUrl": "/me/events", "jsonBody": { "subject": "Sync" } }),
            )
            .await
            .unwrap();
        client
            .call_tool_in(&context, "get_schema", json!({}))
            .await
            .unwrap();

        let entries = audit::read(audit.path()).unwrap();
        let outcomes: Vec<&str> = entries.iter().map(|e| e.outcome.as_str()).collect();
        assert_eq!(outcomes, ["denied-by-policy", "ok", "transient"]);
        assert_eq!(entries[0].purpose, "notice");
        assert!(entries.iter().all(|e| e.request_id.is_some()));
        assert_eq!(fake.count("tools/call"), 3);
        let usage = audit.usage(Some("run-1"));
        assert_eq!(usage.today, 3);
        assert_eq!(usage.run, Some(3));
    }

    #[tokio::test]
    async fn the_daily_budget_refuses_the_next_call_before_it_is_sent() {
        let (fake, url) = start().await;
        let dir = tempfile::tempdir().unwrap();
        let (client, audit) = audited(&url, dir.path(), budget(2, 25));
        let context = CallContext::command();

        assert!(query(&client, &context).await.is_ok());
        assert!(query(&client, &context).await.is_ok());
        let refused = query(&client, &context).await.unwrap_err();

        let failure = refused.downcast_ref::<WorkIqError>().unwrap();
        assert_eq!(failure.class, Class::OverBudget);
        assert!(failure.message.contains("daily"), "{failure}");
        assert!(failure.message.contains("2 calls"), "{failure}");
        assert!(
            failure.message.contains("proofkin workiq budget --per-day"),
            "{failure}"
        );
        assert!(failure.message.contains("--profile alice"), "{failure}");
        assert_eq!(fake.count("tools/call"), 2);
        let entries = audit::read(audit.path()).unwrap();
        let outcomes: Vec<&str> = entries.iter().map(|e| e.outcome.as_str()).collect();
        assert_eq!(outcomes, ["ok", "ok", "refused"]);
        assert_eq!(audit.usage(None).today, 2);
    }

    #[tokio::test]
    async fn the_per_run_budget_refuses_the_next_call_of_that_run_only() {
        let (fake, url) = start().await;
        let dir = tempfile::tempdir().unwrap();
        let (client, audit) = audited(&url, dir.path(), budget(100, 2));

        assert!(query(&client, &step("run-1")).await.is_ok());
        assert!(query(&client, &step("run-1")).await.is_ok());
        let refused = query(&client, &step("run-1")).await.unwrap_err();

        let failure = refused.downcast_ref::<WorkIqError>().unwrap();
        assert_eq!(failure.class, Class::OverBudget);
        assert!(failure.message.contains("per run"), "{failure}");
        assert!(failure.message.contains("run run-1"), "{failure}");
        assert!(
            failure.message.contains("proofkin workiq budget --per-run"),
            "{failure}"
        );
        assert_eq!(fake.count("tools/call"), 2);

        assert!(query(&client, &step("run-2")).await.is_ok());
        assert!(query(&client, &CallContext::command()).await.is_ok());
        let outcomes: Vec<String> = audit::read(audit.path())
            .unwrap()
            .into_iter()
            .map(|e| e.outcome)
            .collect();
        assert_eq!(outcomes, ["ok", "ok", "refused", "ok", "ok"]);
        assert_eq!(audit.usage(Some("run-1")).run, Some(2));
    }

    #[tokio::test]
    async fn a_new_day_resets_the_daily_count() {
        let (_fake, url) = start().await;
        let dir = tempfile::tempdir().unwrap();
        let clock = TestClock::at_noon(20);
        let audit = Arc::new(
            Audit::new(dir.path().join(audit::FILE), "alice", budget(1, 25))
                .with_clock(clock.clone()),
        );
        let client = client(&url).with_audit(audit.clone());
        let context = CallContext::command();

        assert!(query(&client, &context).await.is_ok());
        assert!(query(&client, &context).await.is_err());
        assert_eq!(audit.usage(None).today, 1);

        clock.next_day();
        assert_eq!(audit.usage(None).today, 0);
        assert!(query(&client, &context).await.is_ok());
        assert!(query(&client, &context).await.is_err());
        assert_eq!(audit.usage(None).today, 1);
        assert_eq!(audit.report().unwrap().today, 1);
    }
}
