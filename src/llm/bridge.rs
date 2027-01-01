use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

use super::activity::{ActivityReporter, PROBE_LIMIT};
use super::images::{ImageFiles, prompt_note};
use super::{Access, LlmTask, Provider, Ran, Usage};
use crate::mcp::{ArgRule, McpServer};
use crate::profile::{INHERITED_CREDENTIAL_VARS, MODEL_SHELL_VAR};

/// How long the bridge gets to say that a run it was told to stop has stopped, in awake time.
const CANCEL_WAIT: Duration = Duration::from_secs(30);

type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Replied>>>>>;

/// The bridge's reply to a request: the run, or its error, and what the run spent its time on
/// (see [`super::timing::TimingRecorder::bridge_report`]), sent either way.
struct Replied {
    result: Result<Ran, String>,
    timing: Option<serde_json::Value>,
    refused_writes: Vec<String>,
    refused_commands: Vec<String>,
}

#[derive(Serialize)]
struct Request<'a> {
    id: u64,
    provider: Provider,
    prompt: &'a str,
    cwd: &'a Path,
    access: Access,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    question_only: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    review_files: bool,
    model: Option<&'a str>,
    /// The reasoning effort (see [`crate::models::EFFORTS`]); the bridge maps it to what
    /// each SDK takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<&'a str>,
    /// The context window (see [`crate::models::CONTEXTS`]); the bridge asks the SDK for
    /// the model's larger one only where the SDK says it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<&'a str>,
    /// MCP servers by name, as `{type, command|url, ..., tools}`.
    #[serde(skip_serializing_if = "serde_json::Map::is_empty")]
    mcp: serde_json::Map<String, serde_json::Value>,
    /// The paths of the task's images in its temp folder (see [`super::images`]): Claude may
    /// read them, Codex attaches them with its `--image` option.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    images: &'a [&'a Path],
    /// The files the task's plan step names as files it changes ([`LlmTask::changes`]): of a
    /// repository's `.proofkin/`, Claude may change only these. An older bridge, which doesn't
    /// read them, refuses `.proofkin/` whole.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    changes: &'a [String],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    record_refusals: bool,
}

#[derive(Deserialize)]
struct Response {
    id: u64,
    ok: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    error: String,
    /// The model that answered, if the SDK says.
    #[serde(default)]
    model: Option<String>,
    /// The reasoning effort it was given, as the SDK took it.
    #[serde(default)]
    effort: Option<String>,
    /// What the run used, as the SDK reported it (read leniently: see [`Usage::from_json`]).
    #[serde(default)]
    usage: Option<serde_json::Value>,
    /// The context window the model ran on, in tokens, and the SDK's name for it, as the
    /// SDK says (read leniently: see [`crate::models::ContextUsed::of`]).
    #[serde(default)]
    context_window: Option<serde_json::Value>,
    #[serde(default)]
    context_tier: Option<serde_json::Value>,
    /// The run's tool calls and model turns, timed (older bridges don't say).
    #[serde(default)]
    timing: Option<serde_json::Value>,
    /// File tools Claude's permission hook denied, not text from the model.
    #[serde(default)]
    refused_writes: Vec<String>,
    /// Shell commands it denied: our own policy finds which files they write.
    #[serde(default)]
    refused_commands: Vec<String>,
}

/// The feature of a bridge that checks MCP servers' argument rules before each call.
pub const ARG_RULES_FEATURE: &str = "mcp-arg-rules";

/// The feature of a bridge that also checks `--deny-arg` rules ([`ArgRule::Deny`]).
pub const ARG_DENY_FEATURE: &str = "mcp-arg-deny";

/// The feature of a bridge that gives Claude and Codex a task's images (see
/// [`super::images`]); an older bridge would leave them out.
pub const IMAGES_FEATURE: &str = "images";

/// The feature of a bridge that reports the writes and commands it denied Claude. With an
/// older bridge, a denied edit would read as the model's own choice (#3975).
pub const WRITE_REFUSALS_FEATURE: &str = "write-refusals";

/// Client for `bridge/index.mjs`, a long-lived Node process that runs tasks
/// with the official Claude Agent SDK and OpenAI Codex SDK. Requests are
/// multiplexed by id, so several tasks can run concurrently.
pub struct Bridge {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    pending: Pending,
    next_id: AtomicU64,
    /// Cancel lines, written by a background task (`Drop` can't await the stdin lock).
    cancels: mpsc::UnboundedSender<Vec<u8>>,
    child: Arc<Child>,
    /// What the bridge can do, once asked (see [`Bridge::features`]).
    features: tokio::sync::OnceCell<Vec<String>>,
    /// It answered no probe after the machine slept, or didn't say that a run it was told to
    /// stop has stopped (#4360): new runs need another one.
    frozen: Arc<AtomicBool>,
}

impl Bridge {
    /// Starts `node <script>` with inherited credential variables removed and
    /// `env` (the agent profile's config homes and secrets) set instead.
    pub fn spawn_node(script: &Path, env: Vec<(String, OsString)>) -> Result<Self> {
        if !script.is_file() {
            return Err(anyhow!(
                "bridge script {} not found; run `proofkin setup` (needed for claude and codex)",
                script.display()
            ));
        }
        let mut cmd = Command::new("node");
        cmd.arg(script);
        for var in INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd.envs(env).env(MODEL_SHELL_VAR, "1");
        Self::spawn(cmd)
    }

    pub fn spawn(mut cmd: Command) -> Result<Self> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .context("starting the Node bridge (is Node.js installed?)")?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));

        let reader_pending = pending.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(resp) = serde_json::from_str::<Response>(&line) else {
                    eprintln!("bridge: unexpected output: {line}");
                    continue;
                };
                let waiter = reader_pending
                    .lock()
                    .unwrap()
                    .as_mut()
                    .and_then(|p| p.remove(&resp.id));
                if let Some(waiter) = waiter {
                    let result = if resp.ok {
                        let context = crate::models::ContextUsed::of(
                            resp.context_tier
                                .as_ref()
                                .and_then(|t| t.as_str())
                                .map(str::to_owned),
                            resp.context_window.as_ref().and_then(|n| n.as_u64()),
                        );
                        Ok(Ran::new(resp.text, resp.model)
                            .with_effort(resp.effort)
                            .with_context(context)
                            .with_usage(resp.usage.as_ref().and_then(Usage::from_json)))
                    } else {
                        Err(resp.error)
                    };
                    let _ = waiter.send(Replied {
                        result,
                        timing: resp.timing,
                        refused_writes: resp.refused_writes,
                        refused_commands: resp.refused_commands,
                    });
                }
            }
            // Bridge exited: dropping the waiters fails in-flight requests; `None` refuses new ones.
            reader_pending.lock().unwrap().take();
        });

        let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
        let (cancels, mut cancel_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let cancel_stdin = stdin.clone();
        tokio::spawn(async move {
            while let Some(line) = cancel_rx.recv().await {
                let mut stdin = cancel_stdin.lock().await;
                if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            stdin,
            pending,
            next_id: AtomicU64::new(1),
            cancels,
            child: Arc::new(child),
            features: tokio::sync::OnceCell::new(),
            frozen: Arc::default(),
        })
    }

    /// Whether it stopped answering, so that no new run can go on it.
    pub(super) fn is_frozen(&self) -> bool {
        self.frozen.load(Ordering::SeqCst)
    }

    /// Whether it still answers, asked what it can do: that runs no model, and any reply
    /// answers, an older bridge's error too. The bridge drives every session itself, so its
    /// answer stands for theirs. No reply marks it frozen.
    pub(super) async fn answers(&self) -> bool {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = serde_json::json!({ "id": id, "features": true });
        let asked = crate::awake::timeout(PROBE_LIMIT, self.send(id, &request, None)).await;
        let answered = matches!(asked, Some(Ok(_)));
        if !answered {
            self.frozen.store(true, Ordering::SeqCst);
        }
        answered
    }

    /// The process ID of the bridge child, if still available.
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn run(&self, task: &LlmTask, cwd: &Path, access: Access) -> Result<Ran> {
        self.run_with(task, cwd, access, &BTreeMap::new()).await
    }

    /// [`Bridge::run`] with the MCP servers the model may use.
    pub async fn run_with(
        &self,
        task: &LlmTask,
        cwd: &Path,
        access: Access,
        mcp: &BTreeMap<String, McpServer>,
    ) -> Result<Ran> {
        self.run_task(task, cwd, access, mcp, false, None, None)
            .await
    }

    /// Runs `task` on its provider. `timing` is told the run's tool calls and model turns, as
    /// the bridge timed them, whether the run succeeded or failed. `activity` is told what
    /// stops the run once it is dropped, to wait for it.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_task(
        &self,
        task: &LlmTask,
        cwd: &Path,
        access: Access,
        mcp: &BTreeMap<String, McpServer>,
        review_files: bool,
        timing: Option<&super::timing::TimingRecorder>,
        activity: Option<&ActivityReporter>,
    ) -> Result<Ran> {
        self.check_arg_rules(task.provider, mcp).await?;
        if !task.images.is_empty() {
            self.check_images(task.provider).await?;
        }
        if task.provider == Provider::Claude
            && task.write_refusals.as_ref().is_some_and(|r| r.required)
            && !self
                .features()
                .await?
                .iter()
                .any(|f| f == WRITE_REFUSALS_FEATURE)
        {
            bail!(
                "this agent's Claude bridge can't report the edits its policy denies, which a \
                 review round needs; run `proofkin setup` to update the bridge"
            );
        }
        // Its images, in its temp folder until its run ends. Claude reads them by the paths
        // its prompt names; Codex attaches them.
        let images = ImageFiles::write(cwd, &task.images)?;
        let paths: Vec<&Path> = images.files().iter().map(|f| f.path.as_path()).collect();
        let prompt = match task.provider {
            Provider::Claude => format!("{}{}", task.prompt, prompt_note(images.files())),
            Provider::Copilot | Provider::Codex => task.prompt.clone(),
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = Request {
            id,
            provider: task.provider,
            prompt: &prompt,
            cwd,
            access,
            // An older bridge must still disable Codex's shell for a review.
            question_only: task.question_only || (review_files && task.provider == Provider::Codex),
            review_files,
            model: task.model.as_deref(),
            effort: task.effort.as_deref(),
            context: task.context_window.as_deref(),
            mcp: mcp
                .iter()
                .map(|(name, server)| (name.clone(), server.to_json()))
                .collect(),
            images: &paths,
            changes: &task.changes,
            record_refusals: task.write_refusals.is_some(),
        };
        let started = std::time::Instant::now();
        let replied = self.send(id, &request, activity).await?;
        let denied = !replied.refused_writes.is_empty() || !replied.refused_commands.is_empty();
        if task.write_refusals.is_some() && denied {
            let policy = super::policy::Workspace::new(cwd)?.for_task(task);
            // Record only a write our own policy also refuses, with its rule.
            for path in replied.refused_writes {
                policy.check_write(&path);
            }
            for command in replied.refused_commands {
                policy.denied_command(&command);
            }
        }
        if let (Some(timing), Some(report)) = (timing, &replied.timing) {
            timing.bridge_report(report, started);
        }
        replied.result.map_err(|error| anyhow!(error))
    }

    /// What the bridge can do, as it says (asked once). An older bridge, which doesn't
    /// know the question, can do none of it.
    pub async fn features(&self) -> Result<&[String]> {
        let features = self
            .features
            .get_or_try_init(|| async {
                let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let request = serde_json::json!({ "id": id, "features": true });
                Ok::<_, anyhow::Error>(match self.send(id, &request, None).await?.result {
                    Ok(ran) => ran.output.split_whitespace().map(str::to_owned).collect(),
                    Err(_) => Vec::new(),
                })
            })
            .await?;
        Ok(features)
    }

    /// Fails unless this bridge gives `provider`'s model a task's images: a runner is never
    /// given images it can't take.
    pub async fn check_images(&self, provider: Provider) -> Result<()> {
        if provider == Provider::Copilot {
            bail!("the bridge doesn't run Copilot tasks");
        }
        let features = self.features().await?;
        if !features.iter().any(|f| f == IMAGES_FEATURE) {
            bail!(
                "this agent's {provider} bridge can't take images; run `proofkin setup` to update \
                 the bridge"
            );
        }
        Ok(())
    }

    /// Fails unless the task's provider, through this bridge, checks the argument rules of
    /// its MCP servers before each call: a server with rules is never given unchecked.
    async fn check_arg_rules(
        &self,
        provider: Provider,
        mcp: &BTreeMap<String, McpServer>,
    ) -> Result<()> {
        let Some((name, _)) = mcp.iter().find(|(_, s)| !s.arg_rules.is_empty()) else {
            return Ok(());
        };
        if provider != Provider::Claude {
            bail!(
                "MCP server '{name}' has argument rules {provider} tasks can't enforce, so \
                 this task doesn't get it; use Copilot or Claude"
            );
        }
        let features = self.features().await?;
        if !features.iter().any(|f| f == ARG_RULES_FEATURE) {
            bail!(
                "MCP server '{name}' has argument rules this agent's Claude bridge can't \
                 enforce, so this task doesn't get it; run `proofkin setup` to update the bridge"
            );
        }
        let deny = mcp.iter().find(|(_, s)| {
            s.arg_rules
                .iter()
                .any(|r| matches!(r, ArgRule::Deny { .. }))
        });
        if let Some((name, _)) = deny
            && !features.iter().any(|f| f == ARG_DENY_FEATURE)
        {
            bail!(
                "MCP server '{name}' has --deny-arg rules this agent's Claude bridge can't \
                 enforce, so this task doesn't get it; run `proofkin setup` to update the bridge"
            );
        }
        Ok(())
    }

    /// Sends request `id` and waits for its reply: the bridge's error as `Err` inside. Dropped
    /// before that, it cancels the request, and `activity` is told what waits until it stopped.
    async fn send(
        &self,
        id: u64,
        request: &impl Serialize,
        activity: Option<&ActivityReporter>,
    ) -> Result<Replied> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap()
            .as_mut()
            .ok_or_else(|| anyhow!("bridge process exited"))?
            .insert(id, tx);

        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        let written = {
            let mut stdin = self.stdin.lock().await;
            match stdin.write_all(&line).await {
                Ok(()) => stdin.flush().await,
                Err(e) => Err(e),
            }
        };
        if let Err(e) = written {
            forget(&self.pending, id);
            return Err(e).context("writing to bridge");
        }

        let mut guard = CancelOnDrop {
            bridge: self,
            id,
            reply: Some(rx),
            activity,
        };
        let result = guard.reply.as_mut().expect("just set").await;
        guard.reply = None;
        result.map_err(|_| anyhow!("bridge process exited"))
    }

    /// Tells the bridge to abort request `id` (best effort; never blocks).
    fn cancel(&self, id: u64) {
        let mut line = serde_json::to_vec(&serde_json::json!({ "cancel": id })).unwrap();
        line.push(b'\n');
        let _ = self.cancels.send(line);
    }
}

/// Forgets request `id`, whose reply no one waits for any more.
fn forget(pending: &Pending, id: u64) {
    if let Some(p) = pending.lock().unwrap().as_mut() {
        p.remove(&id);
    }
}

/// Ends the bridge `child` with every process it started, its models' sessions among them, and
/// says whether they ended.
fn end_with_sessions(child: &Child) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let Some(pid) = child.id().map(Pid::from_u32) else {
        return true;
    };
    let Ok(mut system) = System::new() else {
        return false;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let protected = HashSet::from([Pid::from_u32(std::process::id())]);
    crate::evidence::end_process_trees(&mut system, &[pid], &protected, |_| true)
}

/// Cancels a bridge request whose future was dropped before the reply arrived.
struct CancelOnDrop<'a> {
    bridge: &'a Bridge,
    id: u64,
    /// None once it arrived.
    reply: Option<oneshot::Receiver<Replied>>,
    activity: Option<&'a ActivityReporter>,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        let Some(reply) = self.reply.take() else {
            return;
        };
        self.bridge.cancel(self.id);
        let (id, pending) = (self.id, self.bridge.pending.clone());
        let runtime = tokio::runtime::Handle::try_current();
        let (Some(activity), Ok(runtime)) = (self.activity, runtime) else {
            forget(&pending, id);
            return;
        };
        let frozen = self.bridge.frozen.clone();
        // Kept until the run stopped, also once the bridge is replaced and dropped: that would
        // end Node alone, and leave its sessions running with nothing to find them by.
        let (child, stdin) = (self.bridge.child.clone(), self.bridge.stdin.clone());
        activity.stopping(runtime.spawn(async move {
            let _stdin = stdin;
            // Only its answer says that the model stopped: a bridge that exited doesn't.
            if let Some(Ok(_)) = crate::awake::timeout(CANCEL_WAIT, reply).await {
                return;
            }
            forget(&pending, id);
            frozen.store(true, Ordering::SeqCst);
            eprintln!("  bridge: a cancelled run didn't say it stopped: ending the bridge");
            // Other runs may keep this bridge, and only it knows which session is this run's.
            // They all end with it, so that this one can't write beside the next attempt.
            let ended = tokio::task::spawn_blocking(move || end_with_sessions(&child)).await;
            if !matches!(ended, Ok(true)) {
                eprintln!("  bridge: could not end it with its sessions");
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::policy::{WriteRefusals, WriteRule};

    /// A Claude Agent SDK whose model is denied a read, a write and two commands, then fails.
    const DENIED_SDK: &str = r#"export async function* query({ options }) {
  const guard = options.hooks.PreToolUse[0].hooks[0];
  for (const [tool_name, tool_input] of [
    ["Read", { file_path: ".proofkin/.env" }],
    ["Bash", { command: "cat .proofkin/.env" }],
    ["Write", { file_path: ".proofkin/skills/x.md" }],
    ["Bash", { command: "echo x > .proofkin/.env" }],
  ]) {
    const { hookSpecificOutput } = await guard({ tool_name, tool_input });
    if (hookSpecificOutput?.permissionDecision !== "deny") throw new Error(`allowed ${tool_name}`);
  }
  throw new Error("boom");
}
"#;

    /// #4742: what Claude and Codex run through the bridge is known as a model's.
    #[tokio::test]
    async fn the_bridge_marks_the_commands_of_its_models() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("marked.mjs");
        std::fs::write(
            &script,
            r#"import { createInterface } from "node:readline";
for await (const line of createInterface({ input: process.stdin })) {
  const { id } = JSON.parse(line);
  console.log(JSON.stringify({ id, ok: true, text: process.env.PROOFKIN_MODEL_SHELL ?? "" }));
}
"#,
        )
        .unwrap();
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        let task = LlmTask::new(Provider::Codex, "hi");
        let ran = bridge.run(&task, dir.path(), Access::Full).await.unwrap();
        assert_eq!(ran.output, "1");
    }

    fn claude_task(required: bool) -> (LlmTask, WriteRefusals) {
        let refusals = WriteRefusals::new(required);
        let mut task = LlmTask::new(Provider::Claude, "review");
        task.write_refusals = Some(refusals.clone());
        (task, refusals)
    }

    /// #3975: the writes the bridge's hook denied Claude, by a file tool or a command, are
    /// recorded even when its run then fails; what it was denied reading isn't.
    #[tokio::test]
    async fn a_failed_claude_run_still_records_the_writes_it_was_denied() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("index.mjs");
        for file in std::fs::read_dir(root.join("bridge")).unwrap() {
            let file = file.unwrap();
            if file.path().extension().is_some_and(|ext| ext == "mjs") {
                std::fs::copy(file.path(), dir.path().join(file.file_name())).unwrap();
            }
        }
        let sdk = dir
            .path()
            .join("node_modules/@anthropic-ai/claude-agent-sdk");
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::write(sdk.join("package.json"), r#"{"exports":"./index.mjs"}"#).unwrap();
        std::fs::write(sdk.join("index.mjs"), DENIED_SDK).unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");

        let (task, refusals) = claude_task(true);
        let error = bridge.run(&task, &ws, Access::Full).await.err().unwrap();
        assert!(error.to_string().contains("boom"), "{error:#}");
        let records: Vec<_> = refusals
            .records()
            .into_iter()
            .map(|refused| (refused.file, refused.rule))
            .collect();
        assert_eq!(
            records,
            [
                (".proofkin/skills/x.md".to_owned(), WriteRule::Unnamed),
                (".proofkin/.env".to_owned(), WriteRule::Credentials),
            ]
        );
    }

    /// #4360: after a sleep the bridge is asked what it can do, which runs no model. One from
    /// before that question answers too, and one that says nothing in time is frozen.
    #[tokio::test]
    async fn a_bridge_answers_a_probe_with_any_reply_and_is_frozen_without_one() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = root.join("tests/fixtures/fake_bridge.mjs");
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        assert!(bridge.answers().await);
        assert!(!bridge.is_frozen());

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("frozen.mjs");
        std::fs::write(&script, "process.stdin.resume();\n").unwrap();
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        tokio::time::pause();
        let start = tokio::time::Instant::now();
        // On Windows, reading the bridge's output keeps a paused clock from going on by itself.
        let clock = async {
            loop {
                tokio::time::advance(std::time::Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            answered = bridge.answers() => assert!(!answered),
            () = clock => {}
        }
        assert!(start.elapsed() >= PROBE_LIMIT);
        assert!(bridge.is_frozen());
    }

    /// #4360: a dropped run has stopped once the bridge answered its cancellation, which its
    /// attempt waits for. A bridge that doesn't in time is frozen: new runs get another one.
    #[tokio::test]
    async fn a_dropped_run_is_waited_for_until_the_bridge_says_it_stopped() {
        // It says that a cancelled run stopped only once it is asked something else.
        const STOPS_LATE: &str = r#"import { createInterface } from "node:readline";
let cancelled;
createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, cancel, features } = JSON.parse(line);
  if (cancel !== undefined) cancelled = cancel;
  if (!features) return;
  for (const done of [cancelled, id]) {
    process.stdout.write(JSON.stringify({ id: done, ok: false, error: "cancelled" }) + "\n");
  }
});
"#;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("late.mjs");
        std::fs::write(&script, STOPS_LATE).unwrap();
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        let task = LlmTask::new(Provider::Claude, "hang");
        let mcp = BTreeMap::new();
        let moment = Duration::from_millis(200);
        for stops in [true, false] {
            let activity = ActivityReporter::default();
            let (ws, all) = (dir.path(), Access::Full);
            let run = bridge.run_task(&task, ws, all, &mcp, false, None, Some(&activity));
            let ran = tokio::time::timeout(moment, run).await;
            assert!(ran.is_err(), "it never ends by itself");
            let mut stopped = Box::pin(activity.stopped());
            let early = tokio::time::timeout(moment, &mut stopped).await;
            assert!(early.is_err(), "the bridge didn't say yet that it stopped");
            if stops {
                assert!(bridge.answers().await);
                stopped.await;
            } else {
                tokio::time::pause();
                let clock = async {
                    loop {
                        tokio::time::advance(Duration::from_secs(1)).await;
                    }
                };
                tokio::select! {
                    () = stopped => {}
                    () = clock => {}
                }
            }
            assert_eq!(bridge.is_frozen(), !stops);
        }
    }

    /// A bridge whose sessions ignore their cancellation.
    const NEVER_STOPS: &str = r#"import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
createInterface({ input: process.stdin }).on("line", (line) => {
  const { cwd } = JSON.parse(line);
  if (cwd) spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { cwd, stdio: "ignore" });
});
"#;

    /// Runs `task` in `ws` on `bridge`, and drops the run once its session works there.
    async fn drop_once_it_works(
        bridge: &Bridge,
        task: &LlmTask,
        ws: &Path,
        activity: &ActivityReporter,
    ) {
        let (all, mcp) = (Access::Full, BTreeMap::new());
        let run = bridge.run_task(task, ws, all, &mcp, false, None, Some(activity));
        let works = async {
            while crate::evidence::processes_in(ws).is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            _ = run => panic!("it never ends by itself"),
            works = tokio::time::timeout(Duration::from_secs(60), works) => {
                works.expect("its session starts");
            }
        }
    }

    /// #4360: a dropped run whose session doesn't stop has it ended, also while another run
    /// keeps the bridge: once its attempt goes on, nothing of it works in its folder.
    #[tokio::test]
    async fn a_dropped_runs_session_that_doesnt_stop_is_ended_with_its_bridge() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("never.mjs");
        std::fs::write(&script, NEVER_STOPS).unwrap();
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        let task = LlmTask::new(Provider::Claude, "hang");
        let (ws, others) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let activity = ActivityReporter::default();
        let dropped = async {
            let ws = ws.path();
            drop_once_it_works(&bridge, &task, ws, &activity).await;
            tokio::time::pause();
            while !bridge.is_frozen() {
                tokio::time::advance(Duration::from_secs(1)).await;
            }
            // Ending the processes takes real time.
            tokio::time::resume();
            activity.stopped().await;
            crate::evidence::processes_in(ws)
        };
        let other = bridge.run(&task, others.path(), Access::Full);
        let (other, left) = tokio::join!(other, dropped);
        assert_eq!(left, Vec::<String>::new());
        let error = other.err().unwrap().to_string();
        assert_eq!(error, "bridge process exited");
    }

    /// #4360: a bridge replaced and dropped before a run it was told to stop has stopped still
    /// ends that run's session, before the run's attempt goes on.
    #[tokio::test]
    async fn a_bridge_dropped_while_its_run_stops_still_ends_the_runs_session() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("never.mjs");
        std::fs::write(&script, NEVER_STOPS).unwrap();
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        let task = LlmTask::new(Provider::Claude, "hang");
        let ws = tempfile::tempdir().unwrap();
        let activity = ActivityReporter::default();
        drop_once_it_works(&bridge, &task, ws.path(), &activity).await;
        let frozen = bridge.frozen.clone();
        drop(bridge);
        // Were Node ended with the bridge, its output would close meanwhile, in real time.
        tokio::time::sleep(Duration::from_millis(500)).await;
        tokio::time::pause();
        for _ in 0..2 * CANCEL_WAIT.as_secs() {
            if frozen.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        // Ending the processes takes real time.
        tokio::time::resume();
        activity.stopped().await;
        let left = crate::evidence::processes_in(ws.path());
        assert_eq!(left, Vec::<String>::new());
    }

    /// #3975: a review round needs the edits its policy denied, so Claude doesn't run for one
    /// on a bridge that can't report them. Other tasks still do.
    #[tokio::test]
    async fn a_review_round_needs_a_bridge_that_reports_refused_writes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = root.join("tests/fixtures/fake_bridge.mjs");
        let bridge = Bridge::spawn_node(&script, Vec::new()).expect("node must be installed");
        let ws = tempfile::tempdir().unwrap();
        let (round, _) = claude_task(true);
        let error = bridge.run(&round, ws.path(), Access::Full).await;
        let error = error.err().unwrap().to_string();
        assert!(error.contains("run `proofkin setup`"), "{error}");
        let (other, _) = claude_task(false);
        assert!(bridge.run(&other, ws.path(), Access::Full).await.is_ok());
    }
}
