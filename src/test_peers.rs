//! Test only: stand-in peers for the web UI's UX check (`e2e/`, issue #1395). With
//! `PROOFKIN_TEST_PEERS` naming a JSON file, an agent allowlists the peers the file lists
//! and connects those online to itself over loopback. Each speaks the real protocol from
//! its own endpoint: it says hello with the shares, capabilities and owner the file gives,
//! reports the machine readings the file gives, and answers each plan step with what the
//! file says for it (by default, that it is working on it, so the step stays running): its
//! result, or progress, or a list of progress reports sent in their order (such as an earlier
//! attempt's activity log, then the current one's).
//! Nothing reaches the network, and an agent without the variable runs none.
//!
//! The web UI's performance fixture (`e2e/perf/`, issue #3185) streams task progress through
//! them: [`push_progress`] has every stand-in connected to an agent report it on each task it
//! is running for that agent, as the real progress path does.
//!
//! Anyone can derive a stand-in's secret key from its name (`TestPeer::key`), so only tests
//! and a build with the `test-peers` cargo feature (off by default) have this module, and the
//! stand-ins go only on a throwaway test profile: [`TestPeers::allow`] refuses a profile whose
//! allowlist has any other peer.
//!
//! ```json
//! { "peers": [
//!   { "name": "builder-one",
//!     "trust": { "own": true },
//!     "hello": { "capabilities": ["copilot"], "shares": [{ "name": "app", "access": "workspace-write" }] },
//!     "messages": [{ "type": "load", "running": 1, "queued": 0, "slots": 2, "machine": { ... } }],
//!     "steps": { "add-login-form": { "result": { "ok": true, "output": "Added it" } },
//!                "wire-session-store": { "progress": { "phase": "checking", "text": "Running test" } } } },
//!   { "name": "old-laptop", "online": false }
//! ] }
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointId, SecretKey};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::broadcast;

use crate::protocol::{ALPN, Message, Progress, write_message};
use crate::{Agent, Profile, TrustedPeer};

/// The variable that names the file of stand-in peers.
pub const ENV: &str = "PROOFKIN_TEST_PEERS";

/// Only the standalone performance agent sets this, after checking its throwaway
/// profile and loopback listeners. In-process tests use a clock per UI instead.
pub static FIXTURE_MS: OnceLock<u64> = OnceLock::new();

/// How often a stand-in sends its `messages` again, and dials the agent again if it isn't
/// connected.
const AGAIN: Duration = Duration::from_secs(15);

/// The progress pushed to the stand-ins connected to each agent, by the agent's id (see
/// [`push_progress`]).
static PUSHES: LazyLock<Mutex<HashMap<EndpointId, broadcast::Sender<Progress>>>> =
    LazyLock::new(Default::default);

/// How many pushes a stand-in may fall behind before it skips the oldest.
const PUSHES_BEHIND: usize = 256;

fn pushes(agent: EndpointId) -> broadcast::Sender<Progress> {
    PUSHES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(agent)
        .or_insert_with(|| broadcast::channel(PUSHES_BEHIND).0)
        .clone()
}

/// Has every stand-in connected to agent `agent` report `progress` on each task it is running
/// for it, as a `task_progress` message: the agent takes it as it takes any peer's progress.
/// Returns how many stand-in connections it went to: 0 when none is connected to `agent`.
pub fn push_progress(agent: EndpointId, progress: Progress) -> usize {
    let sender = PUSHES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&agent)
        .cloned();
    sender.map_or(0, |sender| sender.send(progress).unwrap_or(0))
}

/// The tasks each agent sent the stand-ins, in the order they came (see [`sent`]).
#[cfg(test)]
static SENT: LazyLock<Mutex<HashMap<EndpointId, Vec<Sent>>>> = LazyLock::new(Default::default);

/// A plan step's task as a stand-in got it.
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct Sent {
    pub step: String,
    /// The stand-in it was sent to.
    pub peer: String,
    pub prompt: String,
    pub taken_up: Option<Box<crate::llm::TakenUp>>,
}

/// What agent `agent` sent the stand-ins for plan step `step`, in the order it came.
#[cfg(test)]
pub(crate) fn sent(agent: EndpointId, step: &str) -> Vec<Sent> {
    let sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
    let tasks = sent.get(&agent).into_iter().flatten();
    tasks.filter(|task| task.step == step).cloned().collect()
}

/// The stand-in peers a file lists.
#[derive(Debug, Clone, Deserialize)]
pub struct TestPeers {
    pub peers: Vec<TestPeer>,
}

/// A stand-in peer.
#[derive(Debug, Clone, Deserialize)]
pub struct TestPeer {
    pub name: String,
    /// Off: it is only on the allowlist, and never connects.
    #[serde(default = "online")]
    pub online: bool,
    /// Its allowlist entry's fields besides its name and id, as `trust.json` has them.
    #[serde(default)]
    pub trust: Map<String, Value>,
    /// Its hello's fields besides its name, version and address, as the protocol has them.
    #[serde(default)]
    pub hello: Map<String, Value>,
    /// The messages it sends once connected, and again every so often, as the protocol has
    /// them (its load and machine readings, its telemetry).
    #[serde(default)]
    pub messages: Vec<Value>,
    /// What it answers each plan step with, by the step's name.
    #[serde(default)]
    pub steps: BTreeMap<String, StepAnswer>,
    /// The fields of the `task_result` it answers a cancelled task with, besides its task's id
    /// (`ok` and `output` by default false and "cancelled").
    #[serde(default)]
    pub cancelled: Map<String, Value>,
}

fn online() -> bool {
    true
}

/// What a stand-in answers a plan step with: progress it reports (and nothing more, so the
/// step stays running), or its result.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepAnswer {
    /// A `progress` object of a `task_progress` message, or a list of them, reported in their
    /// order (an earlier attempt's activity log, then the current one's).
    Progress(Value),
    /// The fields of a `task_result` message besides its task's id (`ok` and `output` by
    /// default true and "done").
    Result(Map<String, Value>),
}

impl TestPeers {
    /// The stand-ins the file `PROOFKIN_TEST_PEERS` names, if it names one.
    pub fn from_env() -> Result<Option<Self>> {
        match std::env::var_os(ENV).filter(|path| !path.is_empty()) {
            Some(path) => {
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {ENV} ({})", path.to_string_lossy()))?;
                Self::parse(&text).map(Some)
            }
            None => Ok(None),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let peers: Self = serde_json::from_str(text).context("parsing the test peers")?;
        for peer in &peers.peers {
            crate::profile::validate_name(&peer.name)?;
        }
        Ok(peers)
    }

    /// Their allowlist entries, each with the id its name gives it.
    pub fn trusted(&self) -> Result<Vec<TrustedPeer>> {
        self.peers.iter().map(TestPeer::trusted).collect()
    }

    /// Puts those not on `profile`'s allowlist yet on it, as the file says. Refuses, changing
    /// nothing, when the allowlist has a peer that isn't one of them: their keys are public,
    /// so they must never sit beside real peers.
    pub fn allow(&self, profile: &Profile) -> Result<()> {
        let trusted = self.trusted()?;
        profile.update_trust(|trust| {
            let others: Vec<&str> = trust
                .peers
                .iter()
                .filter(|p| !trusted.iter().any(|t| t.id == p.id))
                .map(|p| p.name.as_str())
                .collect();
            if !others.is_empty() {
                bail!(
                    "{ENV} is for a throwaway test profile, but profile {}'s allowlist has peers \
                     other than the stand-ins ({}): unset {ENV}, or use a new profile",
                    profile.name,
                    others.join(", ")
                );
            }
            for peer in trusted {
                if !trust.peers.iter().any(|p| p.name == peer.name) {
                    trust.allow(peer);
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Connects the online stand-ins to `agent`, each from an endpoint of its own on
    /// loopback, and keeps them connected while the agent runs.
    pub async fn connect(&self, agent: &Agent) -> Result<()> {
        let pushed = pushes(agent.id());
        for peer in self.peers.iter().filter(|p| p.online) {
            let endpoint = Endpoint::builder(presets::Minimal)
                .secret_key(peer.key())
                .alpns(vec![ALPN.to_vec()])
                .bind_addr("127.0.0.1:0".parse::<SocketAddr>()?)?
                .bind()
                .await
                .with_context(|| format!("binding test peer {}", peer.name))?;
            let accepting = endpoint.clone();
            let answering = peer.clone();
            let pushed = pushed.clone();
            tokio::spawn(async move {
                while let Some(incoming) = accepting.accept().await {
                    let peer = answering.clone();
                    let addr = accepting.addr();
                    let pushes = pushed.subscribe();
                    tokio::spawn(async move {
                        if let Ok(conn) = incoming.await
                            && let Err(e) = peer.serve(conn, addr, pushes).await
                        {
                            eprintln!("test peer {}: {e:#}", peer.name);
                        }
                    });
                }
            });
            let agent = agent.clone();
            let id = peer.id();
            let name = peer.name.clone();
            tokio::spawn(async move {
                loop {
                    if !agent.peers().iter().any(|p| p.id == id)
                        && let Err(e) = agent.connect(endpoint.addr()).await
                    {
                        eprintln!("test peer {name} couldn't connect: {e:#}");
                    }
                    tokio::time::sleep(AGAIN).await;
                }
            });
        }
        Ok(())
    }
}

impl TestPeer {
    /// Its key, the same for its name every time.
    pub(crate) fn key(&self) -> SecretKey {
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&Sha256::digest(format!("proofkin test peer {}", self.name)));
        SecretKey::from_bytes(&seed)
    }

    pub fn id(&self) -> EndpointId {
        self.key().public()
    }

    fn trusted(&self) -> Result<TrustedPeer> {
        let mut entry = self.trust.clone();
        entry.insert("name".into(), json!(self.name));
        entry.insert("id".into(), serde_json::to_value(self.id())?);
        serde_json::from_value(Value::Object(entry))
            .with_context(|| format!("test peer {}'s allowlist entry", self.name))
    }

    fn hello(&self, addr: iroh::EndpointAddr) -> Result<Message> {
        let mut hello = self.hello.clone();
        hello.insert("type".into(), json!("hello"));
        hello.insert("name".into(), json!(self.name));
        hello
            .entry("version")
            .or_insert_with(|| json!(env!("CARGO_PKG_VERSION")));
        hello.insert("addr".into(), serde_json::to_value(addr)?);
        serde_json::from_value(Value::Object(hello))
            .with_context(|| format!("test peer {}'s hello", self.name))
    }

    fn messages(&self) -> Result<Vec<Message>> {
        self.messages
            .iter()
            .map(|m| {
                serde_json::from_value(m.clone())
                    .with_context(|| format!("test peer {}'s message {m}", self.name))
            })
            .collect()
    }

    /// What it answers task `task_id`, plan step `step` if it is one, in order.
    fn answer(&self, task_id: u64, step: Option<&str>) -> Result<Vec<Message>> {
        let progress = |progress: &Value| json!({ "type": "task_progress", "task_id": task_id, "progress": progress });
        let answers = match step.and_then(|step| self.steps.get(step)) {
            Some(StepAnswer::Result(fields)) => vec![result(task_id, true, "done", fields)],
            Some(StepAnswer::Progress(Value::Array(each))) => each.iter().map(progress).collect(),
            Some(StepAnswer::Progress(one)) => vec![progress(one)],
            None => vec![progress(
                &json!({ "phase": "running", "text": "Working on it" }),
            )],
        };
        answers
            .into_iter()
            .map(|answer| {
                serde_json::from_value(answer)
                    .with_context(|| format!("test peer {}'s answer to step {step:?}", self.name))
            })
            .collect()
    }

    /// Talks with the agent on `conn` until it closes: hello, its messages (again every so
    /// often), an answer to each task, and the progress pushed to it (see [`push_progress`]) on
    /// each task it is running.
    async fn serve(
        &self,
        conn: Connection,
        addr: iroh::EndpointAddr,
        mut pushes: broadcast::Receiver<Progress>,
    ) -> Result<()> {
        let (mut writer, reader) = conn.accept_bi().await?;
        let mut lines = BufReader::new(reader).lines();
        let Some(first) = lines.next_line().await? else {
            bail!("the agent closed the stream before its hello");
        };
        if !matches!(serde_json::from_str(&first)?, Message::Hello { .. }) {
            bail!("the agent didn't start with its hello: {first}");
        }
        write_message(&mut writer, &self.hello(addr)?).await?;
        let messages = self.messages()?;
        let mut again = tokio::time::interval(AGAIN);
        let mut running = BTreeSet::new();
        loop {
            tokio::select! {
                _ = again.tick() => {
                    for message in &messages {
                        write_message(&mut writer, message).await?;
                    }
                }
                line = lines.next_line() => {
                    let Some(line) = line? else { return Ok(()) };
                    #[cfg(test)]
                    self.keep_sent(conn.remote_id(), &line);
                    for answer in self.reply(&line)? {
                        track(&mut running, &answer);
                        write_message(&mut writer, &answer).await?;
                    }
                }
                pushed = pushes.recv() => {
                    // Fallen behind: the next push is newer anyway.
                    let Ok(progress) = pushed else { continue };
                    for &task_id in &running {
                        let progress = progress.clone();
                        write_message(&mut writer, &Message::TaskProgress { task_id, progress })
                            .await?;
                    }
                }
            }
        }
    }

    /// Keeps the plan step's task `agent` sent it as `line`, if that is one (see [`sent`]).
    #[cfg(test)]
    fn keep_sent(&self, agent: EndpointId, line: &str) {
        if let Ok(Message::TaskRequest { task, origin, .. }) = serde_json::from_str(line)
            && let Some(step) = origin.and_then(|origin| origin.step)
        {
            let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
            sent.entry(agent).or_default().push(Sent {
                step,
                peer: self.name.clone(),
                prompt: task.prompt,
                taken_up: task.taken_up,
            });
        }
    }

    /// What it answers the agent's message `line` with, if anything: a task's answer, and a
    /// cancelled task's end.
    fn reply(&self, line: &str) -> Result<Vec<Message>> {
        Ok(match serde_json::from_str(line) {
            Ok(Message::TaskRequest {
                task_id, origin, ..
            }) => {
                let step = origin.as_ref().and_then(|o| o.step.as_deref());
                self.answer(task_id, step)?
            }
            Ok(Message::TaskCancel { task_id, .. }) => {
                let answer = result(task_id, false, "cancelled", &self.cancelled);
                let answer = serde_json::from_value(answer);
                vec![answer.with_context(|| format!("test peer {}'s cancelled", self.name))?]
            }
            _ => Vec::new(),
        })
    }
}

/// The `task_result` of task `task_id`: `ok` and `output`, unless `fields` have others.
fn result(task_id: u64, ok: bool, output: &str, fields: &Map<String, Value>) -> Value {
    let mut result = Map::from_iter([
        ("ok".to_owned(), json!(ok)),
        ("output".to_owned(), json!(output)),
    ]);
    result.extend(fields.clone());
    result.insert("type".into(), json!("task_result"));
    result.insert("task_id".into(), json!(task_id));
    Value::Object(result)
}

/// Keeps `running` the tasks a stand-in's answers leave running: progress starts or keeps one,
/// and its result, a cancelled one's too, ends it.
fn track(running: &mut BTreeSet<u64>, answer: &Message) {
    match answer {
        Message::TaskProgress { task_id, .. } => {
            running.insert(*task_id);
        }
        Message::TaskResult { task_id, .. } => {
            running.remove(task_id);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentConfig, Network, Provider};

    const PEERS: &str = r#"{ "peers": [
        { "name": "builder-one", "trust": { "own": true, "can_delegate": true },
          "hello": { "capabilities": ["copilot"],
                     "shares": [{ "name": "app", "access": "workspace-write", "checks": ["test"] }] },
          "messages": [{ "type": "load", "running": 1, "queued": 0, "slots": 2,
            "machine": { "id": "6f1c0f5e-3c1a-4c55-9d8e-2f0a7d3b9e11", "tasks_running": 1,
              "checks_running": 0, "checks_waiting": 0,
              "resources": { "processors": 16, "cpu_percent": 37,
                "memory_total": 34359738368, "memory_available": 2147483648,
                "home_disk": { "free": 53687091200, "total": 1099511627776 } } } }],
          "steps": { "slow-step": { "progress": { "phase": "checking", "text": "Running test" } } } },
        { "name": "old-laptop", "online": false, "hello": { "capabilities": ["copilot"] } }
    ] }"#;

    async fn boss(
        peers: &TestPeers,
    ) -> (Agent, tokio::sync::mpsc::UnboundedReceiver<crate::Event>) {
        let mut config = AgentConfig::new("boss", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        for peer in peers.trusted().unwrap() {
            config.trust.allow(peer);
        }
        Agent::bind(config).await.unwrap()
    }

    async fn until(what: &str, ready: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !ready() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    }

    /// The allowlist gets each stand-in once, with the id its name gives it, and an online
    /// one connects with its shares, capabilities and machine readings, while an offline
    /// one stays on the allowlist only.
    #[tokio::test]
    async fn test_peers_connect_with_their_shares_and_machine_readings_and_offline_ones_stay_away()
    {
        let peers = TestPeers::parse(PEERS).unwrap();
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        peers.allow(&profile).unwrap();
        peers.allow(&profile).unwrap();
        let trust = profile.trust().unwrap();
        let names: Vec<&str> = trust.peers.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["builder-one", "old-laptop"]);
        assert_eq!(
            trust.peers[0].id,
            TestPeers::parse(PEERS).unwrap().peers[0].id()
        );
        assert!(trust.peers[0].own && trust.peers[0].can_delegate);

        let (agent, _events) = boss(&peers).await;
        peers.connect(&agent).await.unwrap();
        until("builder-one connects with its machine readings", || {
            agent
                .peers()
                .iter()
                .any(|p| p.name == "builder-one" && p.machine.is_some())
        })
        .await;
        let builder = agent
            .peers()
            .into_iter()
            .find(|p| p.name == "builder-one")
            .unwrap();
        assert_eq!(builder.capabilities, [Provider::Copilot]);
        assert_eq!(builder.shares[0].name, "app");
        assert_eq!(builder.shares[0].checks, ["test"]);
        let resources = builder.machine.unwrap().resources.unwrap();
        assert_eq!(resources.memory_total, Some(32 << 30));
        assert_eq!(resources.cpu_percent, Some(37));
        assert!(!agent.peers().iter().any(|p| p.name == "old-laptop"));
    }

    /// Issue #3185: progress pushed for an agent reaches it from each stand-in connected to it,
    /// on each task the stand-in is running for it, through the real progress path, after the
    /// stand-in's own "Working on it"; a push for an agent no stand-in serves goes nowhere.
    #[tokio::test]
    async fn pushed_progress_reaches_the_agent_on_each_task_its_stand_ins_are_running() {
        use crate::protocol::Phase;
        let peers = TestPeers::parse(PEERS).unwrap();
        let (agent, _events) = boss(&peers).await;
        peers.connect(&agent).await.unwrap();
        let builder = peers.peers[0].id();
        until("builder-one connects", || {
            agent.peers().iter().any(|p| p.id == builder)
        })
        .await;
        let task = crate::llm::LlmTask::new(Provider::Copilot, "Build the login form");
        let delegation = agent.send_task(builder, task, None).unwrap();
        let (sent, mut texts) = tokio::sync::mpsc::unbounded_channel();
        let running = tokio::spawn(delegation.finish(move |p| {
            let _ = sent.send(p.text);
        }));
        async fn seen(texts: &mut tokio::sync::mpsc::UnboundedReceiver<String>, want: &str) {
            tokio::time::timeout(Duration::from_secs(60), async {
                while texts.recv().await.expect("the task still running") != want {}
            })
            .await
            .unwrap_or_else(|_| panic!("no progress {want:?} within a minute"));
        }
        seen(&mut texts, "Working on it").await;

        let pushed = Progress::new(Phase::Running, "Editing src/login.rs (3 of 7)");
        assert!(push_progress(agent.id(), pushed) >= 1);
        seen(&mut texts, "Editing src/login.rs (3 of 7)").await;
        let nobody = SecretKey::generate().public();
        assert_eq!(push_progress(nobody, Progress::default()), 0);
        running.abort();
    }

    /// Anyone can derive the stand-ins' keys, so a profile whose allowlist has a real peer
    /// refuses them, even when the real peer has a stand-in's name, and keeps its allowlist
    /// as it was.
    #[test]
    fn test_peers_refuse_a_profile_that_has_a_real_peer_even_under_a_stand_ins_name() {
        let peers = TestPeers::parse(PEERS).unwrap();
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let real = SecretKey::generate().public();
        profile
            .update_trust(|trust| {
                trust.allow(serde_json::from_value(
                    json!({ "name": "builder-one", "id": real }),
                )?);
                Ok(())
            })
            .unwrap();

        let error = format!("{:#}", peers.allow(&profile).unwrap_err());
        assert!(
            error.contains(&format!("{ENV} is for a throwaway test profile"))
                && error.contains("(builder-one)"),
            "{error}"
        );
        let trust = profile.trust().unwrap();
        let ids: Vec<EndpointId> = trust.peers.iter().map(|p| p.id).collect();
        assert_eq!(ids, [real]);
    }

    /// The UX check's own file of stand-ins (e2e/agent/peers.json) gives each a valid
    /// allowlist entry, hello, messages and answers, so they keep up with the protocol.
    #[test]
    fn the_ux_checks_stand_ins_say_valid_hellos_messages_and_answers() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("e2e/agent/peers.json");
        let peers = TestPeers::parse(&std::fs::read_to_string(file).unwrap()).unwrap();
        let trusted = peers.trusted().unwrap();
        assert!(trusted.iter().any(|p| p.m365.is_some()));
        assert!(peers.peers.iter().any(|p| !p.online));
        let addr = iroh::EndpointAddr::new(SecretKey::generate().public());
        let mut readings = 0;
        for peer in peers.peers.iter().filter(|p| p.online) {
            assert!(matches!(
                peer.hello(addr.clone()).unwrap(),
                Message::Hello { .. }
            ));
            for message in peer.messages().unwrap() {
                if let Message::Load {
                    machine: Some(machine),
                    ..
                } = message
                {
                    assert!(crate::check_slots::machine_id(&machine.id).is_some());
                    readings += usize::from(machine.resources.is_some());
                }
            }
            for step in peer.steps.keys() {
                peer.answer(1, Some(step)).unwrap();
            }
        }
        assert!(readings >= 2, "machine readings: {readings}");
    }

    /// A stand-in answers a plan step with what the file says for it, in order when that is a
    /// list of progress reports, and any other task with "Working on it", leaving them running.
    #[test]
    fn a_test_peer_answers_each_step_as_its_file_says() {
        let peers = TestPeers::parse(PEERS).unwrap();
        let builder = &peers.peers[0];
        let [Message::TaskProgress { task_id, progress }] =
            &builder.answer(7, Some("slow-step")).unwrap()[..]
        else {
            panic!("progress for slow-step");
        };
        assert_eq!((*task_id, progress.text.as_str()), (7, "Running test"));
        assert_eq!(progress.phase, crate::protocol::Phase::Checking);
        let [Message::TaskProgress { progress, .. }] =
            &builder.answer(8, Some("other")).unwrap()[..]
        else {
            panic!("progress for another step");
        };
        assert_eq!(progress.text, "Working on it");
        let done = TestPeers::parse(
            r#"{ "peers": [{ "name": "w", "steps": { "s": { "result": { "output": "Added it" } } } }] }"#,
        )
        .unwrap();
        let [Message::TaskResult { ok, output, .. }] =
            &done.peers[0].answer(9, Some("s")).unwrap()[..]
        else {
            panic!("a result for s");
        };
        assert!(*ok);
        assert_eq!(output, "Added it");
        let rounds = TestPeers::parse(
            r#"{ "peers": [{ "name": "w", "steps": { "s": { "progress": [
                { "phase": "running", "text": "attempt 1", "log": { "attempt": 1, "started_ms": 1,
                  "lines": [{ "at_ms": 2, "kind": "check", "ok": false, "text": "check test failed" }] } },
                { "phase": "running", "text": "attempt 2", "log": { "attempt": 2, "started_ms": 3 } }
            ] } } }] }"#,
        )
        .unwrap();
        let answers = rounds.peers[0].answer(10, Some("s")).unwrap();
        let logs: Vec<(&str, Option<u32>, usize)> = answers
            .iter()
            .map(|answer| match answer {
                Message::TaskProgress { progress, .. } => {
                    let log = progress.log.as_deref().expect("its log");
                    (progress.text.as_str(), log.attempt, log.lines.len())
                }
                other => panic!("progress, not {other:?}"),
            })
            .collect();
        assert_eq!(logs, [("attempt 1", Some(1), 1), ("attempt 2", Some(2), 0)]);
    }
}
