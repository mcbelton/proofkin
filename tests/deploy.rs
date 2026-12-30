//! Deployed factory agents over real iroh endpoints on localhost (`Network::Local`): a
//! digital worker pinned to a release gives every task the release's instructions first,
//! works at no more access than the agent asks for, hands work to nobody unless its release
//! delegates, keeps to its budgets, and takes only its owner's canary tasks until its canary
//! passes (docs/agent-factory.md, sections 9 and 11).

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::wait;
use proofkin::audit::{AuditLog, Outcome};
use proofkin::factory::blueprint::Budgets;
use proofkin::factory::deploy::{Deployed, Pinned};
use proofkin::factory::routing::{Fallback, Route, pin};
use proofkin::factory::runner::SHARE;
use proofkin::factory::store::DeployState;
use proofkin::llm::ActivityReporter;
use proofkin::mcp::McpServer;
use proofkin::shares::{DATA_SHARE, ShareStore};
use proofkin::team::TeamRequest;
use proofkin::{
    Access, Agent, AgentConfig, Executor, LlmTask, Network, Provider, Ran, SecretKey, TaskContext,
    TrustStore, TrustedPeer,
};

/// A model that keeps what it was asked and the access it had.
#[derive(Default)]
struct Model {
    calls: Mutex<Vec<(String, Access)>>,
}

#[async_trait]
impl Executor for Model {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.calls
            .lock()
            .unwrap()
            .push((task.prompt.clone(), ctx.access));
        Ok(Ran::new("Revenue: 12M (p. 4).", task.model.clone()))
    }
}

fn pinned(state: DeployState, delegate: bool, budgets: Budgets) -> Pinned {
    Pinned {
        agent: "fin-analyst".into(),
        version: "1.2.0".into(),
        state,
        instructions: "\n### Agent: fin-analyst 1.2.0\nYou analyze financial reports.\n".into(),
        budgets,
        routes: Vec::new(),
        delegate,
        access: Access::ReadOnly,
        release: release("1.2.0"),
    }
}

/// Release `version` of fin-analyst, as alice released it.
fn release(version: &str) -> proofkin::plan::AgentRelease {
    proofkin::plan::AgentRelease {
        name: "fin-analyst".into(),
        version: version.into(),
        manifest_sha256: "ab".repeat(32),
        signer: "alice".into(),
        signer_id: "11".repeat(32),
        imported: None,
    }
}

fn allowed(name: &str, key: &SecretKey, shares: &[&str]) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: BTreeSet::new(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        // Granted full access: the folder and the release keep it lower.
        access: Access::Full,
        shares: shares.iter().map(|s| s.to_string()).collect(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

/// The deployed worker `fin-analyst` (running `deployed`), its owner `alice` and a peer
/// `bob`, connected. The worker shares `reports` at the release's access level, and the
/// folder of its canary.
struct World {
    _tmp: tempfile::TempDir,
    owner: Agent,
    bob: Agent,
    worker: Agent,
    audit: std::path::PathBuf,
}

async fn world(deployed: Arc<Deployed>, executor: Arc<dyn Executor>) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let (owner_key, bob_key, worker_key) = (
        SecretKey::generate(),
        SecretKey::generate(),
        SecretKey::generate(),
    );
    let folder = |name: &str| {
        let dir = tmp.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    };
    let release = deployed.current().unwrap();
    let mut shares = ShareStore::with_data(folder("data"));
    shares
        .add_with(
            "reports",
            &folder("reports"),
            release.access,
            [("always-fails".into(), "exit 1".into())].into(),
            false,
        )
        .unwrap();
    let mut docs = McpServer::local("fake-mcp", Vec::new());
    docs.access = Access::ReadOnly;
    // It runs with alice's accounts: bob, another person's peer, is named (#1210).
    docs.peers = vec!["bob".into()];
    shares.add_mcp("reports", "docs", docs).unwrap();
    shares
        .add_with(
            SHARE,
            &folder("canary"),
            Access::ReadOnly,
            Default::default(),
            false,
        )
        .unwrap();
    let mut trust = TrustStore::default();
    trust.allow(allowed(
        "alice",
        &owner_key,
        &[DATA_SHARE, "reports", SHARE],
    ));
    trust.allow(allowed("bob", &bob_key, &["reports"]));
    let audit = tmp.path().join("audit.jsonl");
    let mut config = AgentConfig::new("fin-analyst", worker_key.clone());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust = trust;
    config.executor = Some(executor);
    if let Some(chosen) = release.routes.first() {
        config.models = pin(chosen, &release.routes).unwrap();
    }
    config.shares = shares;
    config.audit = Some(Arc::new(AuditLog::new(audit.clone())));
    config.worktrees_dir = tmp.path().join("worktrees");
    config.owner = Some("alice".into());
    config.owner_id = Some(owner_key.public());
    config.deployed = Some(deployed);
    let (worker, _) = Agent::bind(config).await.unwrap();
    let peer = |name: &str, key: SecretKey| {
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let mut trust = TrustStore::default();
        trust.allow(TrustedPeer {
            can_delegate: false,
            ..allowed("fin-analyst", &worker_key, &[])
        });
        config.trust = trust;
        config
    };
    let (owner, _) = Agent::bind(peer("alice", owner_key)).await.unwrap();
    let (bob, _) = Agent::bind(peer("bob", bob_key)).await.unwrap();
    for a in [&owner, &bob] {
        a.connect(worker.addr()).await.unwrap();
    }
    wait_until(|| owner.peers().len() == 1 && bob.peers().len() == 1).await;
    World {
        _tmp: tmp,
        owner,
        bob,
        worker,
        audit,
    }
}

async fn wait_until(done: impl Fn() -> bool) {
    tokio::time::timeout(wait(), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("timed out");
}

fn audited(path: &Path) -> Vec<proofkin::audit::AuditEntry> {
    AuditLog::read(path, 100).unwrap()
}

/// Gives `task` to `to` from `from`, which must refuse it before running it; returns why.
async fn refused(from: &Agent, to: proofkin::EndpointId, task: LlmTask) -> String {
    let delivered = from.delegate_verified(to, task).await.unwrap();
    assert!(!delivered.ok && delivered.refused, "{delivered:?}");
    delivered.output
}

/// AC-18, TM-5 and AC-7: every task the deployed worker serves gets its release's
/// instructions first, runs at the agent's read-only access whatever the peer was granted,
/// gets no MCP server its folder doesn't offer, and is named by the release in its signed
/// evidence, its audit and the worker's hello; a team step is refused, its release not
/// delegating, and the worker can hand work to no peer that hasn't granted it.
#[tokio::test]
async fn a_deployed_worker_runs_its_release_on_every_task_at_the_access_it_asks_for() {
    let model = Arc::new(Model::default());
    let w = world(
        Deployed::fixed(pinned(DeployState::Running, false, Budgets::default())),
        model.clone(),
    )
    .await;
    let id = w.worker.id();
    assert_eq!(
        w.bob.peers()[0].agent.as_deref(),
        Some("fin-analyst@1.2.0"),
        "peers see the agent and its version"
    );
    let task =
        LlmTask::new(Provider::Copilot, "Extract the revenue from q3.md.").in_share("reports");
    let done = w.bob.delegate_verified(id, task.clone()).await.unwrap();
    assert!(
        done.ok && done.verified,
        "signed by the worker for this output"
    );
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.agent.as_deref(), Some("fin-analyst@1.2.0"));
    let (prompt, access) = model.calls.lock().unwrap()[0].clone();
    assert!(
        prompt.starts_with(
            "Follow these instructions:\n\n### Agent: fin-analyst 1.2.0\nYou analyze financial reports.\n\n---\n"
        ),
        "{prompt}"
    );
    assert!(
        prompt.ends_with("Extract the revenue from q3.md."),
        "{prompt}"
    );
    assert_eq!(
        access,
        Access::ReadOnly,
        "granted full, the folder keeps it read-only"
    );

    let mut tools = task.clone();
    tools.mcp = vec!["pdf".into()];
    let why = refused(&w.bob, id, tools).await;
    assert!(why.contains("offers no MCP server named 'pdf'"), "{why}");

    let mut team = task.clone();
    team.team = Some(TeamRequest {
        levels: 1,
        chain: Vec::new(),
        brief: "Review it".into(),
    });
    let why = refused(&w.owner, id, team).await;
    assert!(
        why.contains("fin-analyst@1.2.0 doesn't hand work to other agents"),
        "{why}"
    );
    // Delegating itself grants nothing: bob hasn't allowed it to give him work.
    let to_bob = w
        .worker
        .delegate_verified(w.bob.id(), LlmTask::new(Provider::Copilot, "hi"))
        .await;
    assert!(
        to_bob.map_or(true, |d| !d.ok && d.refused),
        "bob never granted it a task"
    );

    let entries = audited(&w.audit);
    let done = entries.iter().find(|e| e.outcome == Outcome::Done).unwrap();
    assert_eq!(done.agent.as_deref(), Some("fin-analyst@1.2.0"));
    assert_eq!(done.attempts, Some(1));
    assert_eq!(
        model.calls.lock().unwrap().len(),
        1,
        "refused tasks ran no model"
    );
}

/// #3048: a task pinned to a factory release is recorded with it, name, version and
/// provenance, in the deployed worker's signed evidence; one pinned to another release is
/// refused before any model call, naming both, so it never runs on another release.
#[tokio::test]
async fn a_deployed_worker_signs_the_pinned_release_it_ran_and_refuses_another() {
    let model = Arc::new(Model::default());
    let w = world(
        Deployed::fixed(pinned(DeployState::Running, false, Budgets::default())),
        model.clone(),
    )
    .await;
    let id = w.worker.id();
    let mut task =
        LlmTask::new(Provider::Copilot, "Extract the revenue from q3.md.").in_share("reports");
    task.agent = Some("fin-analyst@1.2.0".into());
    task.release = Some(release("1.2.0"));
    let done = w.bob.delegate_verified(id, task.clone()).await.unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.agent.as_deref(), Some("fin-analyst@1.2.0"));
    assert_eq!(evidence.release, Some(release("1.2.0")), "signed with it");

    let mut other = task.clone();
    other.release = Some(release("1.1.0"));
    other.agent = Some("fin-analyst@1.1.0".into());
    let why = refused(&w.bob, id, other).await;
    assert!(
        why.contains(
            "runs only its deployed release fin-analyst@1.2.0, not agent release fin-analyst@1.1.0"
        ),
        "{why}"
    );
    // The same name and version from another manifest or signer is another release too: it
    // isn't run, nor credited in the worker's evidence.
    for change in [
        (|r: &mut proofkin::plan::AgentRelease| r.manifest_sha256 = "cd".repeat(32))
            as fn(&mut proofkin::plan::AgentRelease),
        |r| r.signer_id = "22".repeat(32),
    ] {
        let mut forged = task.clone();
        let mut asked = release("1.2.0");
        change(&mut asked);
        forged.release = Some(asked);
        let why = refused(&w.bob, id, forged).await;
        assert!(
            why.contains("runs only its deployed release fin-analyst@1.2.0 (manifest abababababab")
                && why.contains("not agent release fin-analyst@1.2.0 ("),
            "{why}"
        );
    }
    // A release that isn't the agent the task acts as is refused too.
    let mut mismatched = task;
    mismatched.agent = Some("fin-analyst".into());
    let why = refused(&w.bob, id, mismatched).await;
    assert!(why.contains("doesn't match the agent it acts as"), "{why}");
    assert_eq!(
        model.calls.lock().unwrap().len(),
        1,
        "refused tasks ran no model"
    );
}

/// AC-23: a task over the deployment's budgets is refused before any model call, with a
/// line naming the budget, and audited as refused by it.
#[tokio::test]
async fn a_deployed_worker_refuses_what_its_budgets_dont_allow_before_any_model_call() {
    let budgets = Budgets {
        tasks_per_day: Some(1),
        attempts: Some(1),
        timeout_secs: None,
    };
    let model = Arc::new(Model::default());
    let w = world(
        Deployed::fixed(pinned(DeployState::Running, false, budgets)),
        model.clone(),
    )
    .await;
    let id = w.worker.id();
    let task = LlmTask::new(Provider::Copilot, "Summarize q3.md.").in_share("reports");
    let retries = task.clone().with_checks(Vec::new(), Some(3));
    let why = refused(&w.bob, id, retries).await;
    assert!(
        why.contains("the task asks for 3 attempts; fin-analyst@1.2.0's budget allows 1"),
        "{why}"
    );
    assert!(w.bob.delegate_verified(id, task.clone()).await.unwrap().ok);
    let why = refused(&w.bob, id, task).await;
    assert!(
        why.contains("fin-analyst@1.2.0 took its budget of 1 task today"),
        "{why}"
    );
    assert_eq!(model.calls.lock().unwrap().len(), 1);
    let entries = audited(&w.audit);
    let by_budget: Vec<_> = entries
        .iter()
        .filter(|e| e.outcome == Outcome::Refused && e.refused_by.as_deref() == Some("budget"))
        .collect();
    assert_eq!(by_budget.len(), 2, "{entries:?}");
    assert!(
        by_budget
            .iter()
            .all(|e| e.agent.as_deref() == Some("fin-analyst@1.2.0"))
    );
}

/// AC-19: during its canary the deployed worker refuses peers' tasks (so a squad step moves
/// to another member) and takes its owner's canary tasks.
#[tokio::test]
async fn a_deployment_in_its_canary_takes_only_its_owners_canary_tasks() {
    let w = world(
        Deployed::fixed(pinned(DeployState::Canary, false, Budgets::default())),
        Arc::new(Model::default()),
    )
    .await;
    let id = w.worker.id();
    let task = LlmTask::new(Provider::Copilot, "Summarize q3.md.").in_share("reports");
    let why = refused(&w.bob, id, task.clone()).await;
    assert!(why.contains("fin-analyst 1.2.0 is in its canary"), "{why}");
    let why = refused(&w.owner, id, task).await;
    assert!(
        why.contains("in its canary"),
        "only in the canary's folder: {why}"
    );
    let canary = LlmTask::new(Provider::Copilot, "Summarize q3.md.").in_share(SHARE);
    assert!(w.owner.delegate_verified(id, canary).await.unwrap().ok);
    let entries = audited(&w.audit);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.refused_by.as_deref() == Some("canary"))
            .count(),
        2
    );
}

const COPILOT_ERROR: &str = "Copilot task failed: not signed in";
const CLAUDE_ERROR: &str = "Claude task failed: quota exhausted";
const CLAUDE_ANSWER: &str = "Revenue: 12M (p. 4).";

struct Call {
    task: LlmTask,
    has_mcp: bool,
    activity: bool,
}

struct SwitchingModel {
    calls: Mutex<Vec<Call>>,
    copilot_error: String,
    claude_error: Option<&'static str>,
}

impl SwitchingModel {
    fn new(copilot_error: impl Into<String>, claude_error: Option<&'static str>) -> Self {
        Self {
            calls: Mutex::default(),
            copilot_error: copilot_error.into(),
            claude_error,
        }
    }

    fn called_routes(&self) -> Vec<Route> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| Route {
                provider: call.task.provider,
                model: call.task.model.clone(),
                effort: call.task.effort.clone(),
            })
            .collect()
    }
}

#[async_trait]
impl Executor for SwitchingModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot, Provider::Claude, Provider::Codex]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.execute_with_activity(task, ctx, None).await
    }

    async fn execute_with_activity(
        &self,
        task: &LlmTask,
        ctx: &TaskContext,
        activity: Option<&ActivityReporter>,
    ) -> anyhow::Result<Ran> {
        self.calls.lock().unwrap().push(Call {
            task: task.clone(),
            has_mcp: !ctx.mcp.is_empty(),
            activity: activity.is_some(),
        });
        if let Some(activity) = activity {
            activity.record(Some("I started reading the revenue table."), |_| {});
        }
        match task.provider {
            Provider::Copilot => anyhow::bail!("{}", self.copilot_error),
            Provider::Claude => match self.claude_error {
                Some(error) => anyhow::bail!("{error}"),
                None => Ok(Ran::new(CLAUDE_ANSWER, task.model.clone())),
            },
            Provider::Codex => Ok(Ran::new("Codex answered.", task.model.clone())),
        }
    }
}

fn route(provider: Provider, name: &str) -> Route {
    Route {
        provider,
        model: Some(name.into()),
        effort: None,
    }
}

fn passing_pair() -> [Route; 2] {
    [
        route(Provider::Copilot, "gpt-x"),
        route(Provider::Claude, "claude-y"),
    ]
}

fn routed(routes: impl Into<Vec<Route>>) -> Arc<Deployed> {
    let mut release = pinned(DeployState::Running, false, Budgets::default());
    release.routes = routes.into();
    Deployed::fixed(release)
}

fn copilot_task() -> LlmTask {
    LlmTask::new(Provider::Copilot, "Extract the revenue from q3.md.").in_share("reports")
}

#[tokio::test]
async fn provider_failure_resumes_on_an_evaluated_route_and_signs_and_audits_the_switch() {
    let model = Arc::new(SwitchingModel::new(COPILOT_ERROR, None));
    let w = world(routed(passing_pair()), model.clone()).await;
    let mut progress = Vec::new();
    let done = w
        .bob
        .send_task(w.worker.id(), copilot_task(), None)
        .unwrap()
        .finish(|event| progress.push(event))
        .await
        .unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    assert!(
        progress.iter().any(|p| {
            p.attempt == Some(1)
                && p.text
                    == concat!(
                        "copilot gpt-x's run failed: going on on claude claude-y, ",
                        "another model its release passed its evaluation on"
                    )
        }),
        "{progress:?}"
    );
    let (routing, answer) = done.output.split_once(CLAUDE_ANSWER).unwrap();
    for text in ["copilot gpt-x", "claude claude-y", COPILOT_ERROR] {
        assert!(routing.contains(text), "{routing}");
    }
    assert!(answer.contains("**Model** `claude-y` (claude)"), "{answer}");

    let [from, to] = passing_pair();
    let expected = Fallback {
        from,
        to,
        error: COPILOT_ERROR.into(),
    };
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.provider, Some(Provider::Copilot));
    assert_eq!(evidence.attempts, 1);
    assert_eq!(evidence.fallback.as_ref(), Some(&expected));
    let entries = audited(&w.audit);
    assert_eq!(entries[0].model.as_deref(), Some("claude-y"));
    assert_eq!(entries[0].attempts, Some(1));
    assert_eq!(entries[0].fallback.as_ref(), Some(&expected));

    assert_eq!(model.called_routes(), passing_pair());
    let calls = model.calls.lock().unwrap();
    // Claude's run has a reporter too: it counts the machine's sleeps, and a stopped run's
    // session is waited for through it (#4360).
    assert!(calls[0].activity && calls[1].activity);
    let resumed = &calls[1].task.prompt;
    for text in [
        "Your previous attempt at this task stopped before you finished",
        COPILOT_ERROR,
        "I started reading the revenue table.",
        "You analyze financial reports.",
        "Extract the revenue from q3.md.",
    ] {
        assert!(resumed.contains(text), "{resumed}");
    }
}

/// Copilot's runs fail; Claude's resolve the task's context window for the model they
/// run on, as the bridge does from what the Claude Agent SDK says of that model: `max` is
/// claude-y's larger window, `default` its normal one.
#[derive(Default)]
struct WindowedModel {
    calls: Mutex<Vec<LlmTask>>,
}

impl WindowedModel {
    /// The model and context window each run since the last call asked for.
    fn runs(&self) -> Vec<String> {
        let calls = std::mem::take(&mut *self.calls.lock().unwrap());
        calls
            .iter()
            .map(|task| {
                let model = task.model.as_deref().unwrap_or_default();
                let window = task.context_window.as_deref().unwrap_or_default();
                format!("{model} {window}")
            })
            .collect()
    }
}

#[async_trait]
impl Executor for WindowedModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot, Provider::Claude]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.calls.lock().unwrap().push(task.clone());
        if task.provider == Provider::Copilot {
            anyhow::bail!("{COPILOT_ERROR}");
        }
        let larger = task.model.as_deref() == Some("claude-y")
            && task.context_window.as_deref() == Some("max");
        let tokens = if larger { 1_000_000 } else { 200_000 };
        let window = proofkin::models::ContextUsed::of(None, Some(tokens));
        Ok(Ran::new(CLAUDE_ANSWER, task.model.clone()).with_context(window))
    }
}

#[tokio::test]
async fn a_task_that_falls_back_to_another_model_runs_on_the_context_window_resolved_for_it() {
    let model = Arc::new(WindowedModel::default());
    let w = world(routed(passing_pair()), model.clone()).await;
    let id = w.worker.id();
    // Asking for none, it runs on the largest window allowed, resolved for the model it
    // falls back to.
    let done = w.bob.delegate_verified(id, copilot_task()).await.unwrap();
    assert!(done.ok, "{done:?}");
    assert_eq!(model.runs(), ["gpt-x max", "claude-y max"]);
    let said = "**Model** `claude-y` (claude), 1M context\n";
    assert!(done.output.contains(said), "{}", done.output);
    // Where the worker allows Claude only its normal window, a task asking for max falls
    // back onto that one, and says so.
    let mut models = w.worker.models();
    proofkin::models::set_contexts(&mut models, Provider::Claude, &["default".into()]).unwrap();
    w.worker.set_models(models);
    let mut task = copilot_task();
    task.context_window = Some("max".into());
    let done = w.bob.delegate_verified(id, task).await.unwrap();
    assert!(done.ok, "{done:?}");
    assert_eq!(model.runs(), ["gpt-x max", "claude-y default"]);
    let said = "**Model** `claude-y` (claude), 200K context, max context not allowed here\n";
    assert!(done.output.contains(said), "{}", done.output);
}

#[tokio::test]
async fn exhausting_the_passing_routes_keeps_the_first_error_and_reports_each_failure() {
    let model = Arc::new(SwitchingModel::new(COPILOT_ERROR, Some(CLAUDE_ERROR)));
    let w = world(routed(passing_pair()), model.clone()).await;
    let task = copilot_task().with_checks(Vec::new(), Some(2));
    let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
    assert!(!done.ok && !done.refused, "{done:?}");
    let first = format!("the model's run stopped: {COPILOT_ERROR}");
    assert_eq!(done.stopped.as_deref(), Some(first.as_str()));
    let copilot = format!("copilot gpt-x's run failed: {COPILOT_ERROR}");
    let claude = format!("claude claude-y's run failed: {CLAUDE_ERROR}");
    assert!(done.output.find(&copilot).unwrap() < done.output.find(&claude).unwrap());
    assert_eq!(model.called_routes(), passing_pair());
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.attempts, 1);
    assert!(evidence.fallback.is_none(), "neither route did the work");
    let entries = audited(&w.audit);
    assert_eq!(entries[0].outcome, Outcome::Failed);
    assert_eq!(entries[0].error.as_deref(), Some(first.as_str()));
}

const COPILOT_SIGNED_OUT: &str = "Copilot task failed: Authorization error. Your credentials may \
                                  be expired or invalid. (Request ID: C0DE:1F2A:77AB)";

/// #4476: a deployment that does a task on its release's next model, as the first one's sign-in
/// failed, is warned about at the requester and still gets that provider's work.
#[tokio::test]
async fn a_fallback_from_a_failed_sign_in_still_warns_of_it() {
    let model = Arc::new(SwitchingModel::new(COPILOT_SIGNED_OUT, None));
    let w = world(routed(passing_pair()), model.clone()).await;
    let done = w
        .bob
        .delegate_verified(w.worker.id(), copilot_task())
        .await
        .unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    assert_eq!(model.called_routes(), passing_pair());
    let worker = w.bob.peers().remove(0);
    let warned: Vec<_> = worker
        .refusals
        .iter()
        .map(|refusal| (refusal.provider, refusal.sign_in))
        .collect();
    assert_eq!(warned, [(Provider::Copilot, true)]);
    assert!(!worker.signed_out(Provider::Copilot));
}

/// #4476: an attempt whose every route failed on its sign-in isn't counted; one that also failed
/// for another reason is.
#[tokio::test]
async fn an_attempt_whose_every_route_is_signed_out_is_not_counted() {
    for (claude, attempts) in [("Not logged in · Please run /login", 0), (CLAUDE_ERROR, 1)] {
        let model = Arc::new(SwitchingModel::new(COPILOT_SIGNED_OUT, Some(claude)));
        let w = world(routed(passing_pair()), model.clone()).await;
        let task = copilot_task().with_checks(Vec::new(), Some(2));
        let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
        assert!(!done.ok && done.verified, "{done:?}");
        assert_eq!(model.called_routes(), passing_pair());
        assert_eq!(done.evidence.unwrap().attempts, attempts, "{claude}");
        assert!(w.bob.peers()[0].signed_out(Provider::Copilot));
    }
}

/// #4476: when no route could do the task, the requester warns of each provider whose sign-in
/// failed, whichever route came first, and sends it no more work. Only a task that failed on
/// sign-ins alone moves on for free.
#[tokio::test]
async fn each_failed_sign_in_of_a_failed_task_is_warned_of_and_only_those_alone_reroute_it() {
    const CLAUDE_SIGNED_OUT: &str = "Not logged in · Please run /login";
    let (copilot, claude) = (Provider::Copilot, Provider::Claude);
    for (copilot_error, claude_error, failed, reroutes) in [
        (COPILOT_ERROR, CLAUDE_SIGNED_OUT, vec![claude], false),
        (COPILOT_SIGNED_OUT, CLAUDE_ERROR, vec![copilot], false),
        (
            COPILOT_SIGNED_OUT,
            CLAUDE_SIGNED_OUT,
            vec![copilot, claude],
            true,
        ),
    ] {
        let model = Arc::new(SwitchingModel::new(copilot_error, Some(claude_error)));
        let w = world(routed(passing_pair()), model.clone()).await;
        let done = w
            .bob
            .delegate_verified(w.worker.id(), copilot_task())
            .await
            .unwrap();
        assert!(!done.ok && done.verified, "{done:?}");
        assert_eq!(model.called_routes(), passing_pair());
        let worker = w.bob.peers().remove(0);
        let skipped: Vec<_> = [copilot, claude]
            .into_iter()
            .filter(|provider| worker.signed_out(*provider))
            .collect();
        assert_eq!(skipped, failed, "{copilot_error}, {claude_error}");
        assert_eq!(worker.refusals.len(), failed.len());
        let rerouted = done.model_refused.map(|refusal| refusal.provider);
        assert_eq!(rerouted, reroutes.then_some(copilot), "{failed:?}");
        assert_eq!(done.evidence.unwrap().attempts, u32::from(!reroutes));
    }
}

#[tokio::test]
async fn a_timeout_retries_the_original_route_without_falling_back() {
    let timeout = "Copilot task failed: timed out after 1200s";
    let model = Arc::new(SwitchingModel::new(timeout, None));
    let w = world(routed(passing_pair()), model.clone()).await;
    let task = copilot_task().with_checks(Vec::new(), Some(2));
    let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
    assert!(!done.ok && !done.refused, "{done:?}");
    let stopped = format!("the model's run stopped: {timeout}");
    assert_eq!(done.stopped.as_deref(), Some(stopped.as_str()));
    let [copilot, _] = passing_pair();
    assert_eq!(model.called_routes(), [copilot.clone(), copilot]);
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.attempts, 2);
    assert!(evidence.fallback.is_none());
}

#[tokio::test]
async fn a_single_route_still_retries_after_a_provider_failure() {
    let model = Arc::new(SwitchingModel::new(COPILOT_ERROR, None));
    let [copilot, _] = passing_pair();
    let w = world(routed([copilot.clone()]), model.clone()).await;
    let task = copilot_task().with_checks(Vec::new(), Some(2));
    let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
    assert!(!done.ok && !done.refused, "{done:?}");
    assert!(
        done.output
            .contains("Attempt 2 of 2, after the model's run stopped")
    );
    assert_eq!(model.called_routes(), [copilot.clone(), copilot]);
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.attempts, 2);
    assert!(evidence.fallback.is_none());
}

/// A model whose first run fails, as its provider would, and whose later runs answer.
#[derive(Default)]
struct FailsOnce {
    calls: Mutex<Vec<Route>>,
}

#[async_trait]
impl Executor for FailsOnce {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot, Provider::Codex]
    }

    async fn execute(&self, task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        let first = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(Route {
                provider: task.provider,
                model: task.model.clone(),
                effort: task.effort.clone(),
            });
            calls.len() == 1
        };
        if first {
            anyhow::bail!("{COPILOT_ERROR}");
        }
        Ok(Ran::new(CLAUDE_ANSWER, task.model.clone()))
    }
}

#[tokio::test]
async fn a_provider_failure_with_no_eligible_route_is_retried_on_the_same_route() {
    let model = Arc::new(FailsOnce::default());
    let [copilot, _] = passing_pair();
    let codex = route(Provider::Codex, "codex-z");
    let w = world(routed([copilot.clone(), codex]), model.clone()).await;
    // Codex can't use the task's MCP server, so no other passing route can take it.
    let mut task = copilot_task().with_checks(Vec::new(), Some(2));
    task.mcp = vec!["docs".into()];
    let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    assert!(
        done.output
            .contains("Attempt 2 of 2, after the model's run stopped"),
        "{}",
        done.output
    );
    assert_eq!(*model.calls.lock().unwrap(), [copilot.clone(), copilot]);
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.attempts, 2);
    assert!(evidence.fallback.is_none());
    assert!(audited(&w.audit)[0].fallback.is_none());
}

#[tokio::test]
async fn a_fallback_skips_codex_when_the_task_has_mcp_servers() {
    let model = Arc::new(SwitchingModel::new(COPILOT_ERROR, None));
    let [copilot, claude] = passing_pair();
    let codex = route(Provider::Codex, "codex-z");
    let w = world(routed([copilot, codex, claude.clone()]), model.clone()).await;
    let mut task = copilot_task();
    task.mcp = vec!["docs".into()];
    let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    assert_eq!(model.called_routes(), passing_pair());
    assert!(model.calls.lock().unwrap().iter().all(|call| call.has_mcp));
    assert_eq!(done.evidence.unwrap().fallback.unwrap().to, claude);
}

#[tokio::test]
async fn check_retries_keep_the_fallback_route_and_record_a_redacted_bounded_error() {
    let secret = format!("ghp_{}", "a".repeat(36));
    let error = format!("{COPILOT_ERROR}: {secret} {}", "detail ".repeat(80));
    let model = Arc::new(SwitchingModel::new(error, None));
    let [copilot, mut claude] = passing_pair();
    claude.effort = Some("low".into());
    let mut release = pinned(DeployState::Running, false, Budgets::default());
    release.access = Access::Full;
    release.routes = vec![copilot.clone(), claude.clone()];
    let w = world(Deployed::fixed(release), model.clone()).await;
    let task = copilot_task().with_checks(vec!["always-fails".into()], Some(2));
    let done = w.bob.delegate_verified(w.worker.id(), task).await.unwrap();
    assert!(
        !done.ok && done.verified && done.stopped.is_none(),
        "{done:?}"
    );
    assert_eq!(model.called_routes(), [copilot, claude.clone(), claude]);
    let evidence = done.evidence.unwrap();
    assert_eq!(evidence.attempts, 2);
    assert_eq!(evidence.checks[0].exit_code, Some(1));
    let fallback = evidence.fallback.unwrap();
    assert_eq!(fallback.error.chars().count(), 300);
    assert!(fallback.error.contains("[REDACTED:github-token]"));
    assert!(!done.output.contains(&secret));
    assert!(!model.calls.lock().unwrap()[1].task.prompt.contains(&secret));
    assert_eq!(audited(&w.audit)[0].fallback.as_ref(), Some(&fallback));
}
