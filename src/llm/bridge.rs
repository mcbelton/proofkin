use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

use super::images::{ImageFiles, prompt_note};
use super::{Access, LlmTask, Provider, Ran, Usage};
use crate::mcp::{ArgRule, McpServer};
use crate::profile::INHERITED_CREDENTIAL_VARS;

type Pending = Arc<Mutex<Option<HashMap<u64, oneshot::Sender<Replied>>>>>;

/// The bridge's reply to a request: the run, or its error, and what the run spent its time on
/// (see [`super::timing::TimingRecorder::bridge_report`]), sent either way.
struct Replied {
    result: Result<Ran, String>,
    timing: Option<serde_json::Value>,
    refused_writes: Vec<String>,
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
}

/// The feature of a bridge that checks MCP servers' argument rules before each call.
pub const ARG_RULES_FEATURE: &str = "mcp-arg-rules";

/// The feature of a bridge that also checks `--deny-arg` rules ([`ArgRule::Deny`]).
pub const ARG_DENY_FEATURE: &str = "mcp-arg-deny";

/// The feature of a bridge that gives Claude and Codex a task's images (see
/// [`super::images`]); an older bridge would leave them out.
pub const IMAGES_FEATURE: &str = "images";

/// Client for `bridge/index.mjs`, a long-lived Node process that runs tasks
/// with the official Claude Agent SDK and OpenAI Codex SDK. Requests are
/// multiplexed by id, so several tasks can run concurrently.
pub struct Bridge {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    pending: Pending,
    next_id: AtomicU64,
    /// Cancel lines, written by a background task (`Drop` can't await the stdin lock).
    cancels: mpsc::UnboundedSender<Vec<u8>>,
    child: Child,
    /// What the bridge can do, once asked (see [`Bridge::features`]).
    features: tokio::sync::OnceCell<Vec<String>>,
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
        cmd.envs(env);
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
            child,
            features: tokio::sync::OnceCell::new(),
        })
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
        self.run_task(task, cwd, access, mcp, false, None).await
    }

    /// Runs `task` on its provider. `timing` is told the run's tool calls and model turns, as
    /// the bridge timed them, whether the run succeeded or failed.
    pub(super) async fn run_task(
        &self,
        task: &LlmTask,
        cwd: &Path,
        access: Access,
        mcp: &BTreeMap<String, McpServer>,
        review_files: bool,
        timing: Option<&super::timing::TimingRecorder>,
    ) -> Result<Ran> {
        self.check_arg_rules(task.provider, mcp).await?;
        if !task.images.is_empty() {
            self.check_images(task.provider).await?;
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
        let replied = self.send(id, &request).await?;
        if task.write_refusals.is_some() && !replied.refused_writes.is_empty() {
            let policy = super::policy::Workspace::new(cwd)?.for_task(task);
            for path in replied.refused_writes {
                // Record only a write our own policy also refuses, with its rule.
                policy.check_write(&path);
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
                Ok::<_, anyhow::Error>(match self.send(id, &request).await?.result {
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

    /// Sends request `id` and waits for its reply: the bridge's error as `Err` inside.
    async fn send(&self, id: u64, request: &impl Serialize) -> Result<Replied> {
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
            if let Some(p) = self.pending.lock().unwrap().as_mut() {
                p.remove(&id);
            }
            return Err(e).context("writing to bridge");
        }

        let mut guard = CancelOnDrop {
            bridge: self,
            id,
            armed: true,
        };
        let result = rx.await;
        guard.armed = false;
        result.map_err(|_| anyhow!("bridge process exited"))
    }

    /// Tells the bridge to abort request `id` (best effort; never blocks).
    fn cancel(&self, id: u64) {
        if let Some(p) = self.pending.lock().unwrap().as_mut() {
            p.remove(&id);
        }
        let mut line = serde_json::to_vec(&serde_json::json!({ "cancel": id })).unwrap();
        line.push(b'\n');
        let _ = self.cancels.send(line);
    }
}

/// Cancels a bridge request whose future was dropped before the reply arrived.
struct CancelOnDrop<'a> {
    bridge: &'a Bridge,
    id: u64,
    armed: bool,
}

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.bridge.cancel(self.id);
        }
    }
}
