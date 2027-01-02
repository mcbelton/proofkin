//! `proofkin plan draft` end to end: the binary, against a profiles home of its own whose
//! profile is signed in to Claude, with a stand-in bridge (tests/fixtures/plan_bridge.mjs)
//! as its model. The drafting defaults, and how a draft is stopped, bounded and timed (#4403),
//! are tested through the web UI's API, with a fake model that keeps what each draft asked it
//! for and can hang until its run is ended.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use proofkin::mcp::McpServer;
use proofkin::models::{self, Models, Offered};
use proofkin::shares::ShareStore;
use proofkin::ui::{self, UiInfo};
use proofkin::{
    Access, Agent, AgentConfig, EndpointId, Executor, LlmTask, Network, Profile, Provider, Ran,
    SecretKey, TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

use proofkin::profile::GithubAuth;
use proofkin::project::{Project, ProjectStore};
use proofkin::repo_account::{Connected, RepoAccount, RepoAccounts, RepoRef};
use proofkin::tracker::{RepoTrackers, TrackerConfig, TrackerRef};

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");

/// The route of the drafting defaults.
const DEFAULTS: &str = "/api/plans/draft/defaults";

/// The route that stops a draft.
const CANCEL: &str = "/api/plans/draft/cancel";

/// What a draft ran at.
type Asked = (Provider, Option<String>, Option<String>);

/// How a run of [`FakeModel`] goes, other than writing its plan.
#[derive(Clone, Copy)]
enum Goes {
    /// It never answers: it runs until it is ended.
    Hangs,
    /// It writes a plan with an error, so the draft asks again.
    Wrong,
    /// It writes this answer.
    Writes(&'static str),
    /// It writes the answer this makes of the prompt it got.
    Reads(fn(&str) -> String),
    Fails,
}

/// A fake model that writes the same plan each time, unless `next` says otherwise, and keeps
/// what it ran at. As the real executor does, it refuses an effort the profile doesn't allow,
/// then fits the allowed one to its model. Copilot lists its models, of which `plain` takes no
/// reasoning effort, and `small` none over medium.
#[derive(Default)]
struct FakeModel {
    /// The profile's models, as it started with them.
    allowed: Models,
    asked: Mutex<Vec<Asked>>,
    /// The prompt of each run.
    prompts: Mutex<Vec<String>>,
    /// How its next runs go, one each.
    next: Mutex<VecDeque<Goes>>,
    /// Listing its models never answers.
    lists_hang: AtomicBool,
    /// Told as a run, or a listing, hangs.
    hangs: Notify,
    /// How many hanging runs were ended.
    ended: AtomicUsize,
}

impl FakeModel {
    fn goes(&self, next: &[Goes]) {
        self.asked.lock().unwrap().clear();
        self.next.lock().unwrap().extend(next);
        self.ended.store(0, Ordering::SeqCst);
    }

    /// Waits until it hangs.
    async fn hanging(&self) {
        let wait = Duration::from_secs(60);
        tokio::time::timeout(wait, self.hangs.notified())
            .await
            .expect("the model hangs");
    }

    /// How many runs started, and how many hanging ones were ended, a moment from now: by then
    /// a run that wrongly follows would have started.
    async fn runs(&self) -> (usize, usize) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = self.asked.lock().unwrap().len();
        (started, self.ended.load(Ordering::SeqCst))
    }
}

/// Counts a hanging run of [`FakeModel`] as ended once it is.
struct Ends<'a>(&'a AtomicUsize);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl Executor for FakeModel {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot, Provider::Claude]
    }

    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        if self.lists_hang.load(Ordering::SeqCst) {
            self.hangs.notify_one();
            std::future::pending::<()>().await;
        }
        let model = |id: &str, efforts: &[&str]| Offered {
            id: id.into(),
            name: id.into(),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
            ..Default::default()
        };
        Ok(match provider {
            Provider::Copilot => vec![
                model("tasks", &["low", "medium", "high", "max"]),
                model("deep", &["low", "medium", "high", "max"]),
                model("plain", &[]),
                model("small", &["low", "medium"]),
            ],
            _ => Vec::new(),
        })
    }

    async fn execute(&self, task: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
        let allowed = models::choice(&self.allowed, task.provider);
        let mut effort = allowed.pick_effort(task.effort.as_deref())?;
        let listed = self.list_models(task.provider).await?;
        let model = listed.iter().find(|m| Some(&m.id) == task.model.as_ref());
        if let (Some(allowed), Some(model)) = (&effort, model) {
            effort = models::fit_effort(allowed, &model.efforts);
        }
        let asked = (task.provider, task.model.clone(), effort.clone());
        self.asked.lock().unwrap().push(asked);
        self.prompts.lock().unwrap().push(task.prompt.clone());
        let goes = self.next.lock().unwrap().pop_front();
        let read;
        let answer = match goes {
            None => "```plan\nclaim: C-1 It ships\nok approve @me claims=C-1 Ship it?\n```",
            Some(Goes::Wrong) => "```plan\nclaim: C-1 It ships\nfix @ghost:app Fix it\n```",
            Some(Goes::Writes(answer)) => answer,
            Some(Goes::Reads(answer)) => {
                read = answer(&task.prompt);
                &read
            }
            Some(Goes::Fails) => anyhow::bail!("the model is out of order"),
            Some(Goes::Hangs) => {
                let _ends = Ends(&self.ended);
                self.hangs.notify_one();
                std::future::pending().await
            }
        };
        let ran = Ran::new(answer.to_owned(), task.model.clone());
        Ok(ran.with_effort(effort))
    }
}

/// The web UI of profile planner in `home`, with a [`FakeModel`].
struct DraftUi {
    agent: Agent,
    model: Arc<FakeModel>,
    port: u16,
    token: String,
}

impl DraftUi {
    async fn start(home: &Path) -> Self {
        let profile = Profile::open_in(home, "planner").unwrap();
        let mut config = AgentConfig::new("planner", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.models = profile.models();
        let model = Arc::new(FakeModel {
            allowed: profile.models(),
            ..Default::default()
        });
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::ReadOnly,
            workspace: home.to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let address = "127.0.0.1:0".parse().unwrap();
        let server = ui::start(agent.clone(), events, info, Some(model.clone()), address)
            .await
            .unwrap();
        let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, token) = rest.split_once("/#t=").unwrap();
        Self {
            agent,
            model,
            port: port.parse().unwrap(),
            token: token.into(),
        }
    }

    /// The status and body of `method path`, sent with `token`.
    async fn send(&self, method: &str, path: &str, token: &str, body: &str) -> (u16, String) {
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\
             Authorization: Bearer {token}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            self.port,
            body.len()
        );
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", self.port))
            .await
            .unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").expect("an HTTP response");
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, body.to_owned())
    }

    async fn defaults(&self) -> Value {
        let (status, body) = self.send("GET", DEFAULTS, &self.token, "").await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    async fn save(&self, defaults: Value) -> (u16, Value) {
        let body = defaults.to_string();
        let (status, body) = self.send("POST", DEFAULTS, &self.token, &body).await;
        (status, serde_json::from_str(&body).unwrap())
    }

    /// The status and answer of a draft asked with `more` besides its goal.
    async fn ask(&self, more: Value) -> (u16, Value) {
        let mut ask = more;
        ask["goal"] = json!("Ship the release notes");
        self.ask_for(ask).await
    }

    /// The status and answer of the draft `ask` asks for.
    async fn ask_for(&self, ask: Value) -> (u16, Value) {
        let (status, body) = self
            .send("POST", "/api/plans/draft", &self.token, &ask.to_string())
            .await;
        (status, serde_json::from_str(&body).unwrap())
    }

    /// The status and answer of stopping the draft `body` names.
    async fn cancel(&self, body: Value) -> (u16, Value) {
        let (status, body) = self
            .send("POST", CANCEL, &self.token, &body.to_string())
            .await;
        (status, serde_json::from_str(&body).unwrap())
    }

    /// The provider, model and effort each try of a draft with `choice` ran at, which the
    /// answer names too.
    async fn draft(&self, choice: Value) -> Asked {
        self.model.asked.lock().unwrap().clear();
        let (status, drafted) = self.ask(choice).await;
        assert_eq!(status, 200, "{drafted}");
        let asked = self.model.asked.lock().unwrap().clone();
        let first = asked.first().expect("the model was asked").clone();
        assert!(asked.iter().all(|one| *one == first), "{asked:?}");
        assert_eq!(drafted["model"], json!(first.1), "{drafted}");
        assert_eq!(drafted["effort"], json!(first.2), "{drafted}");
        first
    }
}

fn on(provider: Provider, model: Option<&str>, effort: Option<&str>) -> Asked {
    (provider, model.map(Into::into), effort.map(Into::into))
}

/// The drafting defaults as the route answers them for [`drafting_profile`], with no usual times
/// yet: `model` and `effort` on Copilot, which its drafts run on, and Claude's own model at
/// `claude`.
fn answered(model: Option<&str>, effort: &str, claude: &str) -> Value {
    json!({
        "model": model,
        "effort": effort,
        "providers": [
            { "provider": "copilot", "model": model, "effort": effort },
            { "provider": "claude", "model": null, "effort": claude },
        ],
        "usual": [],
    })
}

/// Writes the profile of [`DraftUi`] as a release before #4403 kept it: signed in to Copilot
/// and Claude, with `copilot` as its Copilot models. Returns its file.
fn drafting_profile(home: &Path, copilot: Value) -> PathBuf {
    let dir = home.join("planner");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("profile.json");
    let profile = json!({
        "copilot": { "source": "token", "host": "github.com" },
        "claude": { "source": "api-key" },
        "models": { "copilot": copilot },
    });
    std::fs::write(&file, profile.to_string()).unwrap();
    file
}

/// `name`, whose agent is `id`, on an allowlist, granted `folders`.
fn trusted(name: &str, id: EndpointId, folders: &[&str]) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: folders.iter().map(|&folder| folder.to_owned()).collect(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

/// Connects an agent that says it is planner's digital worker `name` to `ui`, sharing `folder`
/// with MCP server `server`. It is one of planner's only when `hired`: its profile is then in
/// planner's `home`. Returns it with its events, which it needs while it runs.
async fn worker(
    ui: &DraftUi,
    home: &Path,
    (name, folder, server): (&str, &str, &str),
    hired: bool,
) -> (Agent, impl Sized + use<>) {
    let key = if hired {
        let mut profile = Profile::open_in(home, name).unwrap();
        profile.config.owner = Some("planner".into());
        profile.save().unwrap();
        profile.identity().unwrap()
    } else {
        SecretKey::generate()
    };
    let path = home.join("folders").join(name);
    std::fs::create_dir_all(&path).unwrap();
    let mut offered = McpServer::local("mcp-server", Vec::new());
    offered.access = Access::ReadOnly;
    let mut config = AgentConfig::new(name, key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.owner = Some("planner".into());
    config.owner_id = Some(ui.agent.id());
    config.shares = ShareStore::default();
    config.shares.add(folder, &path, Access::ReadOnly).unwrap();
    config.shares.add_mcp(folder, server, offered).unwrap();
    config
        .trust
        .allow(trusted("planner", ui.agent.id(), &[folder]));
    connected(ui, config).await
}

/// Connects agent `name` to `ui`, sharing folder site with full access and `checks`, which are
/// never run.
async fn checking_worker(
    ui: &DraftUi,
    home: &Path,
    name: &str,
    checks: &[&str],
) -> (Agent, impl Sized + use<>) {
    let path = home.join("folders").join(name);
    std::fs::create_dir_all(&path).unwrap();
    let mut config = AgentConfig::new(name, SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = ShareStore::default();
    let checks = checks.iter().map(|&check| (check.into(), "exit 1".into()));
    config
        .shares
        .add_with("site", &path, Access::Full, checks.collect(), false)
        .unwrap();
    config.trust.allow(TrustedPeer {
        access: Access::Full,
        ..trusted("planner", ui.agent.id(), &["site"])
    });
    connected(ui, config).await
}

/// Starts the agent of `config`, with a [`FakeModel`], and connects it to `ui`, which then
/// knows its folders. Returns it with its events.
async fn connected(ui: &DraftUi, mut config: AgentConfig) -> (Agent, impl Sized + use<>) {
    let name = config.name.clone();
    config.executor = Some(Arc::new(FakeModel::default()));
    let (agent, events) = Agent::bind(config).await.unwrap();
    ui.agent.allow(trusted(&name, agent.id(), &[]));
    ui.agent.connect(agent.addr()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        let shared = || {
            let peers = ui.agent.peers();
            peers.iter().any(|p| p.name == name && !p.shares.is_empty())
        };
        while !shared() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker connects");
    (agent, events)
}

/// What `prompt` lists for peer `name`: its line and its folders'.
fn listed<'a>(prompt: &'a str, name: &str) -> &'a str {
    let at = prompt.find(&format!("\n- @{name}")).expect("it is listed") + 1;
    let rest = &prompt[at..];
    let end = rest.find("\n- ").or_else(|| rest.find("\n\n"));
    &rest[..end.unwrap_or(rest.len())]
}

/// The digital workers `prompt` says are the agent's own, by name, sorted.
fn own_workers(prompt: &str) -> Vec<&str> {
    let named = prompt
        .split_once("This agent's own digital workers connected now: ")
        .and_then(|(_, rest)| rest.split_once(". "))
        .map_or("", |(named, _)| named);
    let mut names: Vec<&str> = named
        .split(", ")
        .filter_map(|name| name.strip_prefix('@'))
        .collect();
    names.sort_unstable();
    names
}

/// What a model that goes by its prompt alone writes for [`HERE`]: a step on the agent's own
/// digital worker that has folder site and MCP server browser, with a question that names them
/// when several do. It pins the step there if it is told to. Told of none, it writes the step
/// on the agent itself.
fn opens_the_page(prompt: &str) -> String {
    let fit: Vec<&str> = own_workers(prompt)
        .into_iter()
        .filter(|name| {
            let listed = listed(prompt, name);
            listed.contains("- folder site:") && listed.contains("MCP servers browser")
        })
        .collect();
    let target = fit.first().unwrap_or(&"me");
    let pinned = prompt.contains("write `pin=strict` on each model step you put there");
    let pin = if pinned { "pin=strict " } else { "" };
    let mut answer = format!(
        "```plan\n\
         claim: C-1 The start page opens\n\
         open @{target}:site {pin}mcp=browser Open the start page and say what it shows\n\
         ok after open approve @me claims=C-1 Does the start page open?\n\
         ```\n"
    );
    if fit.len() > 1 {
        let names: Vec<String> = fit.iter().map(|name| format!("@{name}")).collect();
        let names = names.join(" or ");
        answer += &format!("\n```questions\n- Which one opens the page: {names}?\n```\n");
    }
    answer
}

/// A goal that asks for the agent itself.
const HERE: &str = "This agent itself opens the start page in its browser and says what it shows";

/// Asserts that `drafted` is a plan the plan check finds no error in, whose step runs on
/// digital worker `name`, pinned there.
fn assert_opens_on(drafted: &Value, name: &str) {
    let plan = drafted["plan"].as_str().unwrap();
    let step = format!("open @{name}:site pin=strict mcp=browser Open the start page");
    assert!(plan.contains(&step), "{plan}");
    assert!(!plan.contains("@me:"), "{plan}");
    let problems = drafted["problems"].as_array().unwrap();
    let errors: Vec<_> = problems.iter().filter(|p| p["error"] == true).collect();
    assert!(errors.is_empty(), "{errors:?}");
}

/// Issue #5195: a draft asked for through the web UI checks a step that changes the page with
/// `e2e` when one of the connected workers it can go to offers that check, and leaves the step
/// on `#any` and its other checks as they were. A step that only reads the page gets none.
#[tokio::test]
async fn a_draft_on_any_gets_e2e_when_one_connected_worker_offers_it() {
    const WRITTEN: &str = "```plan\n\
        claim: C-1 The page is readable\n\
        page #any:site verify=test Change ui/app.css so the page is readable\n\
        docs after page #any:site verify=test Change docs/page.md, see ui/app.css\n\
        ok after docs approve @me claims=C-1 Is the page readable?\n\
        ```\n";
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    let _plain = checking_worker(&ui, home.path(), "plain", &["test"]).await;
    let draft = async || {
        ui.model.goes(&[Goes::Writes(WRITTEN); 4]);
        let (status, drafted) = ui
            .ask_for(json!({ "goal": "Make the page readable" }))
            .await;
        assert_eq!(status, 200, "{drafted}");
        ui.model.next.lock().unwrap().clear();
        let prompt = ui.model.prompts.lock().unwrap().last().unwrap().clone();
        (drafted["plan"].as_str().unwrap().to_owned(), prompt)
    };

    let (plan, prompt) = draft().await;
    assert!(plan.contains("page #any:site verify=test Change"), "{plan}");
    assert!(!prompt.contains("## Browser tests"), "{prompt}");

    let _browser = checking_worker(&ui, home.path(), "browser", &["test", "e2e"]).await;
    let (plan, prompt) = draft().await;
    assert!(
        plan.contains("page #any:site verify=test,e2e Change"),
        "{plan}"
    );
    assert!(
        plan.contains("docs after page #any:site verify=test Change"),
        "{plan}"
    );
    assert!(
        prompt.contains("These offer it: `@browser:site`."),
        "{prompt}"
    );
}

/// #4488: the prompt names the agent's own digital workers, each listed once with its folder
/// and MCP server, and not a peer that only says it is one. It says that `@me` only approves,
/// and lists the agent's own folders by name, as ones no step can run in.
#[tokio::test]
async fn the_prompt_names_the_agents_digital_workers_and_says_no_step_runs_on_me() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let notes = home.path().join("folders").join("private-place");
    std::fs::create_dir_all(&notes).unwrap();
    let planner = Profile::open_in(home.path(), "planner").unwrap();
    planner
        .update_shares(|shares| shares.add("notes", &notes, Access::Full).map(|_| ()))
        .unwrap();
    let ui = DraftUi::start(home.path()).await;
    let site = ("site-helper", "site", "browser");
    let docs = ("docs-helper", "docs", "search");
    let guest = ("guest", "site", "browser");
    let (site, _site) = worker(&ui, home.path(), site, true).await;
    let (docs, _docs) = worker(&ui, home.path(), docs, true).await;
    let (guest, _guest) = worker(&ui, home.path(), guest, false).await;
    let (status, drafted) = ui.ask_for(json!({ "goal": HERE })).await;
    assert_eq!(status, 200, "{drafted}");

    let prompt = ui.model.prompts.lock().unwrap()[0].clone();
    assert_eq!(own_workers(&prompt), ["docs-helper", "site-helper"]);
    for (name, folder, server) in [
        ("site-helper", "site", "browser"),
        ("docs-helper", "docs", "search"),
    ] {
        let listed = listed(&prompt, name);
        assert!(listed.contains(&format!("- folder {folder}:")), "{listed}");
        let servers = format!("MCP servers {server}");
        assert!(listed.contains(&servers), "{listed}");
        let marked = format!("\n- @{name}, a digital worker of planner");
        assert_eq!(prompt.matches(&marked).count(), 1, "{prompt}");
    }
    for said in [
        "it only approves (`approve @me`)",
        "Never write `@me:FOLDER` as a step's target",
        "\n- folder notes: not runnable by steps\n",
    ] {
        assert!(prompt.contains(said), "{said:?} in {prompt}");
    }
    assert!(!prompt.contains("- folder data: not runnable"), "{prompt}");
    assert!(!prompt.contains("private-place"), "the folder's name only");
    for agent in [&site, &docs, &guest, &ui.agent] {
        agent.shutdown().await;
    }
}

/// #4488: a goal that asks for this agent itself gets a step on its digital worker with the
/// folder and the MCP server the work needs, and the plan check takes the draft.
#[tokio::test]
async fn a_goal_for_this_agent_itself_drafts_a_step_on_its_digital_worker() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    let docs = ("docs-helper", "docs", "search");
    let site = ("site-helper", "site", "browser");
    let (docs, _docs) = worker(&ui, home.path(), docs, true).await;
    let (site, _site) = worker(&ui, home.path(), site, true).await;
    ui.model.goes(&[Goes::Reads(opens_the_page); 4]);
    let (status, drafted) = ui.ask_for(json!({ "goal": HERE })).await;
    assert_eq!(status, 200, "{drafted}");
    assert_opens_on(&drafted, "site-helper");
    assert_eq!(drafted["questions"], json!([]));
    for agent in [&docs, &site, &ui.agent] {
        agent.shutdown().await;
    }
}

/// #4488: when several of the agent's digital workers could do what the goal asks of the agent
/// itself, the draft asks the owner which one, naming them.
#[tokio::test]
async fn a_goal_for_this_agent_itself_asks_which_digital_worker_when_several_fit() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    let first = ("page-helper", "site", "browser");
    let second = ("site-helper", "site", "browser");
    let (first, _first) = worker(&ui, home.path(), first, true).await;
    let (second, _second) = worker(&ui, home.path(), second, true).await;
    ui.model.goes(&[Goes::Reads(opens_the_page); 4]);
    let (status, drafted) = ui.ask_for(json!({ "goal": HERE })).await;
    assert_eq!(status, 200, "{drafted}");
    assert_opens_on(&drafted, "page-helper");
    assert_eq!(
        drafted["questions"],
        json!(["Which one opens the page: @page-helper or @site-helper?"])
    );
    let prompt = ui.model.prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("naming each one that could"), "{prompt}");
    for agent in [&first, &second, &ui.agent] {
        agent.shutdown().await;
    }
}

/// #4488: with no digital worker connected, the prompt still says that `@me` only approves, and
/// names no worker.
#[tokio::test]
async fn the_prompt_names_no_digital_worker_when_the_agent_has_none() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    let (status, drafted) = ui.ask_for(json!({ "goal": HERE })).await;
    assert_eq!(status, 200, "{drafted}");
    let prompt = ui.model.prompts.lock().unwrap()[0].clone();
    for said in [
        "it only approves (`approve @me`)",
        "No digital worker of this agent's own is connected.",
    ] {
        assert!(prompt.contains(said), "{said:?} in {prompt}");
    }
    assert!(own_workers(&prompt).is_empty(), "{prompt}");
    assert!(!prompt.contains("a digital worker of"), "{prompt}");
    ui.agent.shutdown().await;
}

/// What a model writes that takes every plan to need claims and a sign-off.
const WITH_CLAIMS: &str = "```plan
about: Triage the new issues
// The plan check requires at least one claim, so C-1 is here.
claim: C-1 The new issues are triaged
read @alice:app Read the new issues
ok after read approve @me claims=C-1 Label them?
label after ok @alice:app verify=test claims=C-1 Label them
```

```questions
- The plan check requires claims: is C-1 right?
- Which label do they get?
```";

/// Asserts that `ask`, whose model writes [`WITH_CLAIMS`] each time, drafts a plan without
/// claims, sign-offs and words that the plan check requires claims, its steps still in order.
async fn assert_drafted_for_a_schedule(ask: Value) {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    ui.model.goes(&[Goes::Writes(WITH_CLAIMS); 4]);
    let (status, drafted) = ui.ask_for(ask).await;
    assert_eq!(status, 200, "{drafted}");
    let plan = drafted["plan"].as_str().unwrap();
    assert!(
        plan.ends_with(
            "\nabout: Triage the new issues\n\
             read @alice:app Read the new issues\n\
             label after read @alice:app verify=test Label them\n"
        ),
        "{plan}"
    );
    assert!(!plan.contains("plan check"), "{plan}");
    assert_eq!(drafted["questions"], json!(["Which label do they get?"]));
    let problems = drafted["problems"].to_string();
    assert!(!problems.contains("no_claims"), "{problems}");
    ui.agent.shutdown().await;
}

/// #4486: a goal that says its plan is for a schedule gets no sign-off, no claims and no note
/// that the plan check requires claims, though the model writes them each time it is asked.
#[tokio::test]
async fn a_goal_for_a_schedule_drafts_no_signoff_no_claims_and_no_note_that_they_are_required() {
    let goal = "Triage the new issues, for a schedule that runs every 30 minutes";
    assert_drafted_for_a_schedule(json!({ "goal": goal })).await;
}

/// #4486: `for_schedule` does the same with a goal that doesn't mention a schedule.
#[tokio::test]
async fn a_draft_asked_for_a_schedule_gets_no_signoff_and_no_claims_whatever_its_goal_says() {
    let ask = json!({ "goal": "Triage the new issues", "for_schedule": true });
    assert_drafted_for_a_schedule(ask).await;
}

/// #4486: a goal that only changes the schedule code isn't for a schedule: its draft keeps its
/// claims and its sign-off.
#[tokio::test]
async fn a_goal_about_the_schedule_code_keeps_its_claims() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    ui.model.goes(&[Goes::Writes(WITH_CLAIMS); 4]);
    let goal = "Fix src/schedule.rs: a schedule that runs every 30 minutes skips a slot";
    let (status, drafted) = ui.ask_for(json!({ "goal": goal })).await;
    assert_eq!(status, 200, "{drafted}");
    let plan = drafted["plan"].as_str().unwrap();
    for line in [
        "claim: C-1 The new issues are triaged",
        "ok after read approve @me claims=C-1 Label them?",
        "label after ok @alice:app verify=test claims=C-1 Label them",
    ] {
        assert!(plan.lines().any(|l| l == line), "{line:?} in {plan}");
    }
    ui.agent.shutdown().await;
}

/// #4403: with nothing saved, as in an older profile, a draft is written at high effort by the
/// agent's default model, whatever effort its tasks run at.
#[tokio::test]
async fn drafts_default_to_high_effort_and_the_agents_default_model() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks", "effort": "low" }));
    let ui = DraftUi::start(home.path()).await;
    assert_eq!(ui.defaults().await, answered(None, "high", "high"));
    assert_eq!(
        ui.draft(json!({})).await,
        on(Provider::Copilot, Some("tasks"), Some("high"))
    );
    ui.agent.shutdown().await;
}

/// #4403: saved drafting defaults fill in what a request doesn't name, also after a restart,
/// and what it names wins, such as the effort the autopilot asks for. The tasks' defaults stay.
#[tokio::test]
async fn saved_drafting_defaults_survive_a_restart_and_a_requests_own_choice_wins() {
    let home = tempfile::tempdir().unwrap();
    let tasks = json!({ "default": "tasks", "effort": "low" });
    let file = drafting_profile(home.path(), tasks.clone());
    let ui = DraftUi::start(home.path()).await;
    let saved = answered(Some("deep"), "max", "max");
    assert_eq!(
        ui.save(json!({ "model": "deep", "effort": "max" })).await,
        (200, saved.clone())
    );
    ui.agent.shutdown().await;

    let ui = DraftUi::start(home.path()).await;
    assert_eq!(ui.defaults().await, saved);
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept["models"]["copilot"], tasks);
    for (choice, model, effort) in [
        (json!({}), "deep", "max"),
        (json!({ "effort": "medium" }), "deep", "medium"),
        (json!({ "model": "tasks" }), "tasks", "max"),
        (json!({ "model": "tasks", "effort": "low" }), "tasks", "low"),
    ] {
        assert_eq!(
            ui.draft(choice.clone()).await,
            on(Provider::Copilot, Some(model), Some(effort)),
            "{choice}"
        );
    }

    // Null gives drafting the agent's default model back.
    assert_eq!(
        ui.save(json!({ "model": null, "effort": "medium" })).await,
        (200, answered(None, "medium", "medium"))
    );
    assert_eq!(
        ui.draft(json!({})).await,
        on(Provider::Copilot, Some("tasks"), Some("medium"))
    );
    ui.agent.shutdown().await;
}

/// #4403: an unknown effort, or a model or effort the profile doesn't allow, is refused with
/// the reason, and so is a request without the page's token; none of them saves anything.
#[tokio::test]
async fn bad_drafting_defaults_are_refused_and_save_nothing() {
    let home = tempfile::tempdir().unwrap();
    let file = drafting_profile(
        home.path(),
        json!({ "allowed": ["tasks", "deep"], "efforts": ["low", "medium"] }),
    );
    let ui = DraftUi::start(home.path()).await;
    let (status, saved) = ui.save(json!({ "model": "deep", "effort": "low" })).await;
    assert_eq!(status, 200, "{saved}");
    let before = std::fs::read(&file).unwrap();
    for (body, why) in [
        (
            json!({ "model": "tasks", "effort": "turbo" }),
            "isn't a reasoning effort: use one of",
        ),
        (
            json!({ "model": "tasks", "effort": "high" }),
            "high isn't a reasoning effort allowed here: low, medium",
        ),
        (
            json!({ "model": "other", "effort": "medium" }),
            "other isn't a model allowed here: tasks, deep",
        ),
        (json!({ "model": "tasks" }), "missing field `effort`"),
    ] {
        let (status, refused) = ui.save(body.clone()).await;
        assert_eq!(status, 400, "{body}: {refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains(why), "{body}: {error}");
    }
    let body = json!({ "model": "tasks", "effort": "medium" }).to_string();
    assert_eq!(ui.send("POST", DEFAULTS, "wrong", &body).await.0, 401);
    assert_eq!(ui.send("GET", DEFAULTS, "wrong", "").await.0, 401);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(ui.defaults().await, saved);
    ui.agent.shutdown().await;
}

/// #4403: the drafting defaults give way to what the model and the profile take: no effort for
/// a model that takes none, no Copilot model for a draft on Claude, and, once the owner allows
/// less, an allowed model and the nearest allowed effort.
#[tokio::test]
async fn drafting_defaults_fit_the_model_the_provider_and_the_allowed_choices() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    let saved = ui.save(json!({ "model": "plain", "effort": "high" })).await;
    assert_eq!(saved, (200, answered(Some("plain"), "high", "high")));
    for choice in [json!({}), json!({ "effort": "low" })] {
        assert_eq!(
            ui.draft(choice).await,
            on(Provider::Copilot, Some("plain"), None)
        );
    }
    assert_eq!(
        ui.draft(json!({ "provider": "claude" })).await,
        on(Provider::Claude, None, Some("high"))
    );

    let mut profile = Profile::open_in(home.path(), "planner").unwrap();
    let copilot = profile.config.models.get_mut(&Provider::Copilot).unwrap();
    copilot.allowed = vec!["tasks".into()];
    copilot.efforts = vec!["low".into(), "medium".into()];
    profile.save().unwrap();
    assert_eq!(ui.defaults().await, answered(None, "medium", "high"));
    assert_eq!(
        ui.draft(json!({})).await,
        on(Provider::Copilot, Some("tasks"), Some("medium"))
    );
    ui.agent.shutdown().await;
}

/// #4403: a model that takes none of the efforts the profile allows still drafts: the draft asks
/// for the allowed effort, runs at the nearest its model takes, and says so.
#[tokio::test]
async fn a_draft_whose_model_takes_no_allowed_effort_runs_at_the_nearest_it_takes() {
    let home = tempfile::tempdir().unwrap();
    let copilot = json!({ "default": "small", "efforts": ["high"] });
    drafting_profile(home.path(), copilot);
    let ui = DraftUi::start(home.path()).await;
    for choice in [json!({}), json!({ "effort": "high" })] {
        assert_eq!(
            ui.draft(choice).await,
            on(Provider::Copilot, Some("small"), Some("medium"))
        );
    }
    ui.agent.shutdown().await;
}

/// What a draft that was stopped answers.
fn stopped() -> (u16, Value) {
    let answer = json!({ "error": "The draft was stopped.", "cancelled": true });
    (409, answer)
}

/// Bounds each try of the drafts of `home`'s profile at `secs` seconds.
fn bound_tries(home: &Path, secs: u64) {
    let mut profile = Profile::open_in(home, "planner").unwrap();
    profile.config.plan_drafting.try_secs = std::num::NonZeroU64::new(secs);
    profile.save().unwrap();
}

/// #4403: stopping a draft by its id ends its model's run, here its second try, and no other
/// starts; the draft answers that it was stopped. Meanwhile a second draft with its id is
/// refused and leaves it running. Once it ended, its id stops nothing and is free again.
#[tokio::test]
async fn stopping_a_draft_ends_its_models_run_and_starts_no_other_try() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    let not_running = (200, json!({ "cancelled": false }));
    let id = json!({ "id": "page-1" });
    assert_eq!(ui.cancel(id.clone()).await, not_running);

    ui.model.goes(&[Goes::Wrong, Goes::Hangs]);
    let (drafted, ()) = tokio::join!(ui.ask(id.clone()), async {
        ui.model.hanging().await;
        let (status, refused) = ui.ask(id.clone()).await;
        assert_eq!(status, 409, "{refused}");
        let why = refused["error"].as_str().unwrap();
        assert!(why.contains("id is already running"), "{why}");
        assert_eq!(refused["cancelled"], Value::Null, "{refused}");
        assert_eq!(ui.cancel(json!({ "id": "page-2" })).await, not_running);
        let body = id.to_string();
        assert_eq!(ui.send("POST", CANCEL, "wrong", &body).await.0, 401);
        assert_eq!(ui.model.runs().await, (2, 0));
        let stops = (200, json!({ "cancelled": true }));
        assert_eq!(ui.cancel(id.clone()).await, stops);
    });
    assert_eq!(drafted, stopped());
    assert_eq!(ui.model.runs().await, (2, 1));
    assert_eq!(ui.cancel(id.clone()).await, not_running);

    let (status, drafted) = ui.ask(id.clone()).await;
    assert_eq!(status, 200, "{drafted}");
    assert_eq!(ui.cancel(id).await, not_running);
    for bad in [json!({}), json!({ "id": 7 }), json!({ "id": " " })] {
        assert_eq!(ui.cancel(bad.clone()).await.0, 400, "{bad}");
    }
    assert_eq!(ui.ask(json!({ "id": 7 })).await.0, 400);
    ui.agent.shutdown().await;
}

/// #4403: a draft can be stopped before its model is asked, here while the models that take
/// its image are listed. The model is then never asked.
#[tokio::test]
async fn a_draft_stopped_while_its_context_is_gathered_never_asks_the_model() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    ui.model.lists_hang.store(true, Ordering::SeqCst);
    let image = json!({ "name": "shot.png", "data": "iVBORw0KGgo=" });
    let ask = json!({ "id": "early", "images": [image] });
    let (drafted, ()) = tokio::join!(ui.ask(ask), async {
        ui.model.hanging().await;
        let (status, answer) = ui.cancel(json!({ "id": "early" })).await;
        assert_eq!((status, answer), (200, json!({ "cancelled": true })));
    });
    assert_eq!(drafted, stopped());
    assert_eq!(ui.model.runs().await, (0, 0));
    ui.agent.shutdown().await;
}

/// #4403: a try past its bound is ended, no other starts, and the draft answers 504, saying what
/// to try instead, or, once an earlier try wrote a plan, that plan with a warning. Saving the
/// drafting defaults keeps the bound.
#[tokio::test]
async fn a_try_past_its_bound_is_ended_and_the_draft_answers_that_it_ran_too_long() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    bound_tries(home.path(), 1);
    let ui = DraftUi::start(home.path()).await;
    let (status, saved) = ui.save(json!({ "model": null, "effort": "low" })).await;
    assert_eq!(status, 200, "{saved}");
    let error = "The draft ran past its 1 second and was stopped. Try lower reasoning or a \
                 smaller goal.";
    ui.model.goes(&[Goes::Hangs]);
    assert_eq!(
        ui.ask(json!({ "id": "slow" })).await,
        (504, json!({ "error": error }))
    );
    assert_eq!(ui.model.runs().await, (1, 1));

    ui.model.goes(&[Goes::Wrong, Goes::Hangs]);
    let (status, drafted) = ui.ask(json!({ "id": "slow" })).await;
    assert_eq!((status, &drafted["tries"]), (200, &json!(2)), "{drafted}");
    let plan = drafted["plan"].as_str().unwrap();
    assert!(plan.contains("fix @ghost:app"), "{plan}");
    let problems = drafted["problems"].as_array().unwrap();
    assert!(problems.iter().any(|p| p["error"] == true), "{drafted}");
    let warned = |p: &Value| p["code"] == "draft_cut_off" && p["error"] == false;
    assert!(problems.iter().any(warned), "{drafted}");
    assert_eq!(ui.model.runs().await, (2, 1));
    let gone = ui.cancel(json!({ "id": "slow" })).await;
    assert_eq!(gone, (200, json!({ "cancelled": false })));
    ui.agent.shutdown().await;
}

/// #4403: the usual time of an effort comes from its finished drafts only, not from ones that
/// were stopped, failed or had a try run too long, and survives a restart. The profile keeps the
/// efforts and times, nothing of the goal or the plan.
#[tokio::test]
async fn the_usual_draft_time_counts_only_finished_drafts_and_survives_a_restart() {
    let home = tempfile::tempdir().unwrap();
    drafting_profile(home.path(), json!({ "default": "tasks" }));
    let ui = DraftUi::start(home.path()).await;
    for effort in ["high", "high", "low"] {
        ui.draft(json!({ "effort": effort })).await;
    }
    ui.model.goes(&[Goes::Fails]);
    let (status, failed) = ui.ask(json!({})).await;
    assert_eq!(status, 500, "{failed}");
    ui.model.goes(&[Goes::Hangs]);
    let id = json!({ "id": "stop" });
    let (drafted, _) = tokio::join!(ui.ask(id.clone()), async {
        ui.model.hanging().await;
        ui.cancel(id.clone()).await
    });
    assert_eq!(drafted, stopped());
    bound_tries(home.path(), 1);
    ui.model.goes(&[Goes::Hangs]);
    assert_eq!(ui.ask(json!({})).await.0, 504);
    ui.model.goes(&[Goes::Wrong, Goes::Hangs]);
    assert_eq!(ui.ask(json!({})).await.0, 200);
    assert_eq!(ui.defaults().await["usual"], json!([]));

    ui.draft(json!({})).await;
    let usual = ui.defaults().await["usual"].clone();
    let one = &usual[0];
    assert_eq!(usual.as_array().unwrap().len(), 1, "{usual}");
    assert_eq!(
        (&one["effort"], &one["drafts"]),
        (&json!("high"), &json!(3))
    );
    let (from, to) = (one["from_secs"].as_u64(), one["to_secs"].as_u64());
    assert!(from.unwrap() < to.unwrap(), "{usual}");
    ui.agent.shutdown().await;

    let kept = std::fs::read(home.path().join("planner").join("draft-times.json")).unwrap();
    let kept: std::collections::BTreeMap<String, Vec<u64>> = serde_json::from_slice(&kept).unwrap();
    let counts: Vec<_> = kept.iter().map(|(e, t)| (e.as_str(), t.len())).collect();
    assert_eq!(counts, [("high", 3), ("low", 1)]);
    let ui = DraftUi::start(home.path()).await;
    assert_eq!(ui.defaults().await["usual"], usual);
    ui.agent.shutdown().await;
}

struct Drafted {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `proofkin plan draft <args>` for profile planner in `home`, on Claude.
fn draft(home: &Path, args: &[&str]) -> Drafted {
    draft_with(home, args, &[])
}

/// [`draft`] with the environment variables `env` too.
fn draft_with(home: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> Drafted {
    let bridge = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plan_bridge.mjs");
    let out = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("PROOFKIN_BRIDGE", bridge)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .args(["plan", "draft"])
        .args(args)
        .args(["--using", "claude", "--wait", "0", "--profile", "planner"])
        .output()
        .unwrap();
    Drafted {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn planner_profile(home: &Path) -> PathBuf {
    let dir = home.join("profiles").join("planner");
    std::fs::create_dir_all(dir.join("secrets")).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{
            "claude": {"source": "api-key"},
            "models": {"claude": {
                "allowed": ["fake-planner", "claude-sonnet-5.5"], "efforts": ["low", "medium"]
            }}
        }"#,
    )
    .unwrap();
    std::fs::write(dir.join("secrets").join("claude"), "sk-ant-test-key").unwrap();
    dir
}

/// The profile's model writes the plan: `plan draft` prints it (the prose around its fenced
/// block dropped), then its problems, and exits 1 while errors remain; `--out` writes it to
/// a file, and `--from` with `--note` has it changed. Each draft is in the audit, and none
/// starts a task or a run.
#[test]
fn plan_draft_prints_the_plan_then_its_problems_and_fails_while_errors_remain() {
    let home = tempfile::tempdir().unwrap();
    let dir = planner_profile(home.path());
    let ok = draft(home.path(), &["Ship the release notes"]);
    assert_eq!(ok.code, Some(0), "{}{}", ok.stdout, ok.stderr);
    assert_eq!(
        ok.stdout,
        "// Drafted by claude (fake-planner): Ship the release notes\nok approve @me Ship it?\n"
    );
    assert!(ok.stderr.contains("is writing the plan"), "{}", ok.stderr);
    assert!(!ok.stderr.contains("error:"), "{}", ok.stderr);
    assert!(
        !ok.stderr.contains("The draft doesn't track"),
        "{}",
        ok.stderr
    );

    let bad = draft(home.path(), &["Fix the bug on ghost's app"]);
    assert_eq!(bad.code, Some(1), "{}{}", bad.stdout, bad.stderr);
    assert_eq!(
        bad.stdout,
        "// Drafted by claude (fake-planner): Fix the bug on ghost's app\nfix @ghost:app Fix the bug\n"
    );
    assert!(bad.stderr.contains("try 3 of 3: fixing"), "{}", bad.stderr);
    assert!(
        bad.stderr
            .contains("error: step fix: ghost is not connected"),
        "{}",
        bad.stderr
    );

    let file = home.path().join("notes.plan");
    let file_arg = file.to_str().unwrap();
    let out = draft(home.path(), &["Ship the release notes", "--out", file_arg]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, "");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ok.stdout);
    let changed = draft(
        home.path(),
        &[
            "--from",
            file_arg,
            "--note",
            "add a second sign-off after it",
            "--out",
            file_arg,
        ],
    );
    assert_eq!(changed.code, Some(0), "{}", changed.stderr);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "// Drafted by claude (fake-planner): Ship the release notes\nok approve @me Ship it?\n\
         again after ok approve @me Ship it, really?\n"
    );

    let none = draft(home.path(), &[]);
    assert_ne!(none.code, Some(0));
    assert!(
        none.stderr.contains("say what the plan should do"),
        "{}",
        none.stderr
    );

    let audit = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
    let drafts: Vec<serde_json::Value> = audit
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|e: &serde_json::Value| e["origin"] == "a plan draft")
        .collect();
    assert_eq!(drafts.len(), 4, "{audit}");
    assert!(!audit.contains("Ship the release notes"), "{audit}");
    assert!(!dir.join("tasks.json").exists(), "drafting starts no task");
    assert!(
        !dir.join("runs").exists()
            || std::fs::read_dir(dir.join("runs"))
                .unwrap()
                .next()
                .is_none(),
        "drafting starts no run"
    );
}

#[test]
fn plan_draft_prints_the_untracked_notice_without_changing_the_plan() {
    let home = tempfile::tempdir().unwrap();
    planner_profile(home.path());
    let out = draft(home.path(), &["Keep this run off GitHub"]);
    assert_eq!(out.code, Some(0), "{}{}", out.stdout, out.stderr);
    assert_eq!(
        out.stdout,
        "// Drafted by claude (fake-planner): Keep this run off GitHub\n\
         // Not tracked: the owner asked.\ntrack: off\nok approve @me Ship it?\n"
    );
    let notice = "The draft doesn't track the run on GitHub (track: off): no issues, and no \
                  results there. To track it, pick New issue under Track on GitHub.";
    assert!(
        out.stderr.lines().any(|line| line == notice),
        "{}",
        out.stderr
    );
}

/// The address of corp.ghe.com's issue 497.
const ADDRESS: &str = "https://corp.ghe.com/acme/app/issues/497";
/// The titles of issue 497 of acme/app on each host (tests/fixtures/issue_hosts_gh.cjs).
const PUBLIC: &str = "Cache the public pages";
const CORP: &str = "Rotate the corp signing keys";

fn corp_app() -> RepoRef {
    RepoRef {
        host: "corp.ghe.com".into(),
        slug: "acme/app".into(),
    }
}

/// Profile planner, signed in to github.com as alice, whose tracker is the public acme/app
/// there, and with corp.ghe.com's private acme/app connected as alice_corp. Its gh is
/// [`two_hosts_gh`].
fn two_hosts_profile(home: &Path) -> Profile {
    planner_profile(home);
    write_two_hosts_gh(home);
    let mut profile = Profile::open_in(&home.join("profiles"), "planner").unwrap();
    profile.config.github = Some(GithubAuth::Gh {
        user: "alice".into(),
        host: "github.com".into(),
    });
    profile.save().unwrap();
    let tracker = serde_json::json!({ "repo": "acme/app", "host": "github.com" });
    let tracker: TrackerConfig = serde_json::from_value(tracker).unwrap();
    tracker.save(&profile.tracker_path()).unwrap();
    let accounts = RepoAccounts {
        accounts: vec![Connected {
            repo: corp_app(),
            account: RepoAccount::GhAuth {
                user: "alice_corp".into(),
            },
        }],
    };
    let accounts = serde_json::to_vec(&accounts).unwrap();
    std::fs::write(RepoAccounts::path(&profile.dir), accounts).unwrap();
    profile
}

/// Saves project `name` of `repos`, which names no tracker.
fn save_project(profile: &Profile, name: &str, repos: &[&str]) {
    let repos: Vec<String> = repos.iter().map(|repo| (*repo).to_owned()).collect();
    let project = Project::new(name, &repos, &[], None).unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        store.set(project);
        Ok(())
    })
    .unwrap();
}

/// The program in `home` that runs tests/fixtures/issue_hosts_gh.cjs as gh.
fn two_hosts_gh(home: &Path) -> PathBuf {
    home.join(if cfg!(windows) { "gh.cmd" } else { "gh" })
}

/// Writes [`two_hosts_gh`]: once for a home, since a gh that a draft asked for a token can
/// outlive it, and Linux refuses to write a program that runs (#4670).
fn write_two_hosts_gh(home: &Path) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/issue_hosts_gh.cjs");
    let (script, log) = (script.display(), home.join("gh.log"));
    let log = log.display();
    let body = if cfg!(windows) {
        format!("@node \"{script}\" \"{log}\" %*\r\n")
    } else {
        format!("#!/bin/sh\nexec node \"{script}\" \"{log}\" \"$@\"\n")
    };
    let launcher = two_hosts_gh(home);
    std::fs::write(&launcher, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Drafts with `args` in `home` of [`two_hosts_profile`], where the model writes `plan`. Gives
/// what the drafter printed and every prompt it gave a model, if any.
fn draft_for_issue(home: &Path, args: &[&str], plan: &str) -> (Drafted, Option<String>) {
    let (gh, prompts) = (two_hosts_gh(home), home.join("prompts.txt"));
    let locks = home.join("gh-locks");
    let _ = std::fs::remove_file(&prompts);
    let env = [
        ("PROOFKIN_GH", gh.as_os_str()),
        ("PROOFKIN_TEST_GH_LOCKS", locks.as_os_str()),
        ("PLAN_BRIDGE_PLAN", OsStr::new(plan)),
        ("PLAN_BRIDGE_PROMPTS", prompts.as_os_str()),
    ];
    let drafted = draft_with(home, args, &env);
    (drafted, std::fs::read_to_string(prompts).ok())
}

/// A drafted plan's lines without the one that says who drafted it.
fn plan_lines(drafted: &Drafted) -> Vec<&str> {
    drafted
        .stdout
        .lines()
        .filter(|line| !line.starts_with("// Drafted by"))
        .collect()
}

/// The requests the hosts got: each one's host and the token it was asked with.
fn requests(home: &Path) -> Vec<(String, String)> {
    let log = std::fs::read_to_string(home.join("gh.log")).unwrap_or_default();
    log.lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|call| !call["query"].is_null())
        .map(|call| (call["host"].clone(), call["token"].clone()))
        .map(|(host, token)| {
            (
                host.as_str().unwrap().into(),
                token.as_str().unwrap().into(),
            )
        })
        .collect()
}

/// However the issue is named, with or without a project, the model reads the one of that host
/// (never the other host's of the same repository and number), and the plan names that same one
/// in `track:` or `issue=`, whichever way the model wrote it. Each host is asked with its own
/// account. No copy of the project's repository is here, so a draft for the project first says
/// that its plan conventions weren't read.
#[test]
fn a_draft_reads_its_issue_where_it_is_and_its_plan_names_that_one() {
    let home = tempfile::tempdir().unwrap();
    let profile = two_hosts_profile(home.path());
    save_project(&profile, "shop", &["corp.ghe.com/acme/app"]);
    let short = "corp.ghe.com/acme/app#497";
    let unread = "// Drafted without the plan conventions of acme/app, which weren't read: no clone \
                  of it is linked here, and Connect a repository has no copy of it";
    for (issue, in_shop, corp) in [
        (ADDRESS, false, true),
        (short, false, true),
        (ADDRESS, true, true),
        (short, true, true),
        ("acme/app#497", true, true),
        ("#497", true, true),
        ("acme/app#497", false, false),
        ("#497", false, false),
    ] {
        let mut args = vec!["--issue", issue];
        let mut project = Vec::new();
        if in_shop {
            args.extend(["--project", "shop"]);
            project.push("project: shop".to_owned());
        }
        let (title, other) = if corp { (CORP, PUBLIC) } else { (PUBLIC, CORP) };
        let check = |body: &str, code: i32, lines: &[String]| {
            let plan = [&project[..], &[body.to_owned()]].concat().join("\n");
            let (drafted, prompts) = draft_for_issue(home.path(), &args, &plan);
            let at = format!("{issue} {in_shop} {body}\n{}", drafted.stderr);
            assert_eq!(drafted.code, Some(code), "{at}");
            let first: Vec<String> = in_shop.then(|| unread.to_owned()).into_iter().collect();
            let expected = [&first[..], &project[..], lines].concat();
            assert_eq!(plan_lines(&drafted), expected, "{at}");
            let prompts = prompts.expect("a model ran");
            assert!(prompts.contains(title), "{at}");
            assert!(!prompts.contains(other), "{at}");
        };

        let named = if corp { short } else { "acme/app#497" };
        let sign_off = "ok approve @me Ship it?";
        check(
            &format!("track: acme/app#497\n{sign_off}"),
            0,
            &[format!("track: {named}"), sign_off.to_owned()],
        );
        for written in ["acme/app#497", "#497"] {
            // The tracker without a project is github.com's acme/app, where both name its issue.
            let named = if corp { short } else { written };
            let tracker = (corp && !in_shop).then(|| "tracker: corp.ghe.com/acme/app".to_owned());
            let step = format!("fix @ghost:app issue={named} Fix it");
            let lines: Vec<String> = tracker.into_iter().chain([step]).collect();
            // ghost isn't connected: the plan's only error a draft can't fix.
            check(&format!("fix @ghost:app issue={written} Fix it"), 1, &lines);
        }
    }
    let asked = requests(home.path());
    assert!(!asked.is_empty());
    for (host, token) in asked {
        let own = match host.as_str() {
            "corp.ghe.com" => "corp-token",
            _ => "gh-token",
        };
        assert_eq!(token, own, "{host}");
    }
}

/// An issue that could be in several of the project's repositories is asked about, each one
/// listed as the reference to write, before a model runs or a host is asked.
#[test]
fn a_draft_asks_which_issue_when_its_project_doesnt_settle_it() {
    let home = tempfile::tempdir().unwrap();
    let profile = two_hosts_profile(home.path());
    save_project(&profile, "pair", &["corp.ghe.com/acme/app", "acme/site"]);
    let both = ["corp.ghe.com/acme/app", "github.com/acme/app"];
    save_project(&profile, "twins", &both);
    let hosts = ["corp.ghe.com/acme/app#497", "github.com/acme/app#497"];
    for (project, issue, options) in [
        (
            "pair",
            "#497",
            ["corp.ghe.com/acme/app#497", "acme/site#497"],
        ),
        ("twins", "#497", hosts),
        ("twins", "acme/app#497", hosts),
    ] {
        let args = ["--issue", issue, "--project", project];
        let (drafted, prompts) = draft_for_issue(home.path(), &args, "ok approve @me Ship it?");
        let said = &drafted.stderr;
        assert_ne!(drafted.code, Some(0), "{project} {issue}: {said}");
        assert_eq!(drafted.stdout, "", "{project} {issue}");
        assert!(said.contains("write which issue you mean"), "{said}");
        for option in options {
            assert!(said.contains(option), "{project} {issue}: {said}");
        }
        assert_eq!(prompts, None, "{project} {issue}: a model ran");
    }
    assert_eq!(requests(home.path()), []);
}

/// The plan for a private issue isn't tracked in the profile's public tracker, though the model
/// says so: it goes to the issue's own repository, on another host or on the tracker's.
#[test]
fn a_private_issues_plan_is_never_tracked_in_a_public_repository() {
    let home = tempfile::tempdir().unwrap();
    two_hosts_profile(home.path());
    let hosts = serde_json::json!({
        "github.com": { "accounts": { "alice": "gh-token" }, "repos": {
            "acme/app": { "visibility": "PUBLIC", "issues": {} },
            "acme/secret": { "visibility": "PRIVATE", "issues": {
                "497": { "title": "Move the vault" },
            } },
        } },
        "corp.ghe.com": { "accounts": { "alice_corp": "corp-token" }, "repos": {
            "acme/app": { "visibility": "PRIVATE", "issues": { "497": { "title": CORP } } },
        } },
    });
    std::fs::write(home.path().join("hosts.json"), hosts.to_string()).unwrap();
    for repo in ["corp.ghe.com/acme/app", "acme/secret"] {
        let issue = format!("{repo}#497");
        let args = ["--issue", issue.as_str()];
        let run = format!("tracker: acme/app\ntrack: {issue}\nok approve @me Ship it?");
        let (drafted, _) = draft_for_issue(home.path(), &args, &run);
        assert_eq!(drafted.code, Some(0), "{issue}: {}", drafted.stderr);
        assert_eq!(
            plan_lines(&drafted),
            [
                format!("track: {issue}").as_str(),
                "ok approve @me Ship it?"
            ]
        );

        let step = format!("fix @ghost:app issue={issue} Fix it");
        let plan = format!("tracker: acme/app\n{step}");
        let (drafted, _) = draft_for_issue(home.path(), &args, &plan);
        assert_eq!(
            plan_lines(&drafted),
            [format!("tracker: {repo}"), step],
            "{}",
            drafted.stderr
        );
    }
}

/// When the owner mapped the private issue's repository to no tracker, its plan isn't tracked,
/// and says which issue it is for and why.
#[test]
fn a_private_issues_plan_that_no_tracker_may_have_says_why_it_isnt_tracked() {
    let home = tempfile::tempdir().unwrap();
    let profile = two_hosts_profile(home.path());
    RepoTrackers::update(&profile, |trackers| {
        trackers.map(corp_app(), TrackerRef::Off, None);
        Ok(())
    })
    .unwrap();
    let plan = "tracker: acme/app\ntrack: acme/app#497\nok approve @me Ship it?";
    let (drafted, _) = draft_for_issue(home.path(), &["--issue", ADDRESS], plan);
    assert_eq!(drafted.code, Some(0), "{}", drafted.stderr);
    assert_eq!(
        plan_lines(&drafted),
        [
            "// Not tracked on GitHub: the plan is for corp.ghe.com/acme/app#497, and the owner \
             mapped corp.ghe.com/acme/app to no tracker (off)",
            "track: off",
            "ok approve @me Ship it?",
        ]
    );

    // A step for a member says which work repository's issue its words may tell of, by which
    // the plan check and the run keep it on managed machines.
    let unnamed = "put issue=corp.ghe.com/acme/app#497 on the step that does its work";
    for (issue, missing) in [("", true), ("issue=acme/app#497 ", false)] {
        let plan = format!("track: off\nfix @ghost:app {issue}Rotate the corp keys");
        let plan = format!("// Not tracked on GitHub: the owner mapped it to off\n{plan}");
        let (drafted, prompts) = draft_for_issue(home.path(), &["--issue", ADDRESS], &plan);
        assert_eq!(
            drafted.stderr.contains(unnamed) || drafted.stdout.contains(unnamed),
            missing,
            "{}{}",
            drafted.stdout,
            drafted.stderr
        );
        let told = "corp.ghe.com/acme/app is a work repository, and any step's words may tell";
        assert!(prompts.unwrap().contains(told));
    }
}

#[test]
fn plan_draft_passes_the_model_and_effort_flags_to_the_bridge_and_refuses_bad_values() {
    let home = tempfile::tempdir().unwrap();
    let dir = planner_profile(home.path());
    let goal = "Ship the release notes";
    let ok = draft(
        home.path(),
        &[goal, "--model", "claude-sonnet-5.5", "--effort", "medium"],
    );
    assert_eq!(ok.code, Some(0), "{}{}", ok.stdout, ok.stderr);
    assert_eq!(
        ok.stdout.lines().next(),
        Some("// Drafted by claude (claude-sonnet-5.5): Ship the release notes")
    );
    let audit = proofkin::audit::AuditLog::read(&dir.join("audit.jsonl"), 10).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0].model.as_deref(),
        Some("claude-sonnet-5.5 (medium reasoning)")
    );

    for (flag, value, message) in [
        (
            "--model",
            "not-allowed",
            "not-allowed isn't a model allowed here: fake-planner, claude-sonnet-5.5",
        ),
        ("--effort", "turbo", "isn't a reasoning effort: use one of"),
    ] {
        // Even when an issue is named, the choice is refused before looking it up.
        let refused = draft(home.path(), &["--issue", "42", flag, value]);
        assert_ne!(refused.code, Some(0));
        assert!(refused.stderr.contains(message), "{}", refused.stderr);
    }
}

#[test]
fn plans_keep_awake_round_trips_the_profile_setting() {
    use proofkin::profile::KeepAwake;

    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    profile.set_auto_resume(false).unwrap();
    assert_eq!(
        profile.reload().unwrap().config.keep_awake,
        KeepAwake::PluggedIn
    );
    for (setting, mode) in [
        ("always", KeepAwake::Always),
        ("off", KeepAwake::Off),
        ("plugged-in", KeepAwake::PluggedIn),
    ] {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .args(["plans", "keep-awake", setting, "--profile", "boss"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let saved = profile.reload().unwrap().config;
        assert_eq!(saved.keep_awake, mode);
        assert!(
            saved.auto_resume_off,
            "the CLI preserves other profile settings"
        );
    }
}

#[test]
fn plans_auto_resume_changes_the_live_profile_setting() {
    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "boss").unwrap();
    profile.save().unwrap();
    assert!(!profile.config.auto_resume_off);
    for (setting, off) in [("off", true), ("on", false)] {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .args(["plans", "auto-resume", setting, "--profile", "boss"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(profile.reload().unwrap().config.auto_resume_off, off);
    }
}

#[test]
fn plans_retro_toggles_the_profile_and_kb_remove_can_delete_one_lesson() {
    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "planner").unwrap();
    profile.save().unwrap();
    let command = |args: &[&str]| {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .args(args)
            .args(["--profile", "planner"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    for (setting, off) in [("off", true), ("on", false)] {
        command(&["plans", "retro", setting]);
        let settings: serde_json::Value =
            serde_json::from_slice(&std::fs::read(profile.dir.join("plan-retro.json")).unwrap())
                .unwrap();
        assert_eq!(settings["off"], off);
    }
    let kb = profile.knowledge();
    let lines = concat!(
        "- Split large work. (run `r1`, 2026-11-28 00:00:00 UTC) <!-- lesson:id -->\n",
        "- Use quick checks. (run `r2`, 2026-11-28 01:00:00 UTC) <!-- lesson:id -->\n",
    );
    kb.write(proofkin::retro::TOPIC, lines, "").unwrap();
    let id = proofkin::retro::lessons(lines).next().unwrap().id;
    command(&["kb", "remove", proofkin::retro::TOPIC, "--lesson", &id]);
    let text = kb.read(proofkin::retro::TOPIC).unwrap();
    assert_eq!(
        proofkin::retro::lessons(&text)
            .map(|row| row.text)
            .collect::<Vec<_>>(),
        ["Use quick checks."]
    );
}

/// `proofkin kb lesson` gives the owner's say on plan-lessons in the terminal: list shows each
/// lesson's id, counts, the owner's marks and whether the drafter reads it; add takes a
/// lesson in the owner's words (creating the topic) and refuses an empty or repeated one;
/// useful, not-useful, unmark, pin and unpin change one lesson, and an unknown id fails.
#[test]
fn kb_lesson_lists_counts_and_adds_marks_and_pins_lessons() {
    let home = tempfile::tempdir().unwrap();
    let profile = proofkin::Profile::open_in(&home.path().join("profiles"), "planner").unwrap();
    profile.save().unwrap();
    let command = |args: &[&str]| {
        let output = Command::new(EXE)
            .envs([("PROOFKIN_HOME", home.path())])
            .arg("kb")
            .arg("lesson")
            .args(args)
            .args(["--profile", "planner"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.success(), stdout, stderr)
    };
    let ok = |args: &[&str]| {
        let (ok, stdout, stderr) = command(args);
        assert!(ok, "kb lesson {args:?}: {stderr}");
        stdout
    };
    assert!(ok(&["list"]).contains("no planning lessons yet"));
    let added = ok(&["add", "Give", "UI", "steps", "an", "hour."]);
    let id = added
        .trim()
        .strip_prefix("profile 'planner': added lesson ")
        .unwrap_or_else(|| panic!("{added}"))
        .to_owned();
    let (done, _, stderr) = command(&["add", "give ui steps an hour"]);
    assert!(
        !done && stderr.contains("That lesson is already in plan-lessons."),
        "{stderr}"
    );
    let (done, _, stderr) = command(&["add", " "]);
    assert!(
        !done && stderr.contains("Write the lesson in a few words first."),
        "{stderr}"
    );

    let kb = profile.knowledge();
    let lines = kb.read(proofkin::retro::TOPIC).unwrap()
        + "- Use one big step. (run `r2`, 2026-11-28 01:00:00 UTC) \
           <!-- lesson:id confirmed:1 contradicted:3 -->\n";
    kb.write(proofkin::retro::TOPIC, &lines, "").unwrap();
    let big = proofkin::retro::lessons(&lines)
        .find(|row| row.text == "Use one big step.")
        .unwrap()
        .id;
    let listed = ok(&["list"]);
    let mine = format!("{id}  Give UI steps an hour.\n    confirmed 0, contradicted 0; ");
    assert!(listed.contains(&mine), "{listed}");
    assert!(
        listed.contains("the drafter reads it (added by you, "),
        "{listed}"
    );
    let said = format!(
        "{big}  Use one big step.\n    confirmed 1, contradicted 3; the drafter doesn't read \
         it: contradicted more often than confirmed (run r2, 2026-11-28 01:00:00 UTC)"
    );
    assert!(listed.contains(&said), "{listed}");

    let marked = ok(&["useful", &big]);
    assert_eq!(
        marked.trim(),
        format!("profile 'planner': lesson {big} is marked useful")
    );
    assert!(ok(&["list"]).contains("contradicted 3, useful; the drafter reads it (run r2"));
    ok(&["not-useful", &id]);
    let listed = ok(&["list"]);
    assert!(
        listed.contains("not useful; the drafter doesn't read it: not useful (added by you"),
        "{listed}"
    );
    ok(&["pin", &id]);
    assert!(ok(&["list"]).contains("contradicted 0, pinned; the drafter reads it first"));
    ok(&["unpin", &id]);
    ok(&["unmark", &big]);
    let listed = ok(&["list"]);
    assert!(
        listed.contains("contradicted 0; the drafter reads it (added"),
        "{listed}"
    );
    assert!(
        listed.contains("contradicted 3; the drafter doesn't read it"),
        "{listed}"
    );
    let (done, _, stderr) = command(&["pin", "0000000000000000"]);
    assert!(!done, "an unknown id fails");
    assert!(
        stderr.contains("there is no lesson '0000000000000000' in plan-lessons"),
        "{stderr}"
    );
}

/// Runs git in `dir`, and answers what it printed.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "core.autocrlf=false", "-c", "core.safecrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Links acme/app, acme/web and acme/docs to profile planner, as folders app, web and docs.
/// The first two have plan conventions, whose text says CONVENTIONS-OF-APP and
/// CONVENTIONS-OF-WEB. Project shop is of acme/app, and project site of acme/docs.
/// Answers the line a draft's header has for app's conventions, then for web's.
fn linked_with_projects(home: &Path) -> [String; 2] {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::project::{Project, ProjectStore};

    planner_profile(home);
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "planner").unwrap();
    let link = |name: &str, conventions: Option<&str>| {
        let path = home.join("clones").join(name);
        std::fs::create_dir_all(path.join(".proofkin")).unwrap();
        std::fs::write(path.join("README.md"), name).unwrap();
        if let Some(text) = conventions {
            std::fs::write(path.join(proofkin::plan::conventions::FILE), text).unwrap();
        }
        git(&path, &["init", "-q"]);
        git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&path, &["add", "-A"]);
        git(&path, &["commit", "-q", "-m", "Start"]);
        Repo {
            name: name.into(),
            slug: format!("acme/{name}"),
            host: "github.com".into(),
            path,
            branch: "main".into(),
        }
    };
    let app = link(
        "app",
        Some("---\nchecks: ci\nverify: fmt\n---\nCONVENTIONS-OF-APP\n"),
    );
    let web = link("web", Some("---\nverify: lint\n---\nCONVENTIONS-OF-WEB\n"));
    let header = [&app, &web].map(|repo| {
        let commit = git(&repo.path, &["rev-parse", "HEAD"]);
        format!(
            "// Drafted with the plan conventions of {} at {} (main)\n",
            repo.slug,
            &commit[..7]
        )
    });
    RepoStore {
        repos: vec![app, web, link("docs", None)],
    }
    .save(&profile.repos_path())
    .unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        for (name, repo) in [("shop", "acme/app"), ("site", "acme/docs")] {
            store.set(Project::new(name, &[repo.to_owned()], &[], None)?);
        }
        Ok(())
    })
    .unwrap();
    header
}

const GHOST_GOAL: &str = "Fix the bug on ghost's app";
const GHOST_FIRST: &str = "// Drafted by claude (fake-planner): Fix the bug on ghost's app\n";
const APP_APPLIED: &str =
    "// Plan conventions of app (acme/app, .proofkin/plan-conventions.md) applied\n";

/// Issue #4421: the profile links repositories with plan conventions, and the draft is for a
/// project of another, which has none. Neither the prompt, the draft's first lines nor its
/// steps have anything of theirs, though the step's folder has the name of one of them. Nor
/// when only the plan to change names the project, whose line the draft keeps.
#[test]
fn a_draft_for_a_project_without_conventions_has_none_of_the_other_linked_repositories() {
    let home = tempfile::tempdir().unwrap();
    linked_with_projects(home.path());
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "site"]);
    assert_eq!(
        drafted.stdout,
        format!("{GHOST_FIRST}project: site\nfix @ghost:app Fix the bug\n"),
        "{}",
        drafted.stderr
    );

    let file = home.path().join("site.plan");
    std::fs::write(&file, "project: site\nfix @ghost:app Fix the bug\n").unwrap();
    let file = file.to_str().unwrap();
    let changed = draft(
        home.path(),
        &[GHOST_GOAL, "--from", file, "--note", "Say it shorter"],
    );
    assert_eq!(
        changed.stdout,
        format!("{GHOST_FIRST}project: site\nfix @ghost:app Fix the bug\n"),
        "{}",
        changed.stderr
    );
}

/// Issue #4421: a note that asks to drop the plan's project gets a plan in no project, drafted
/// with every linked repository's plan conventions, and no warning that the line went.
#[test]
fn a_redraft_told_to_drop_its_project_is_drafted_in_none() {
    let home = tempfile::tempdir().unwrap();
    let [app, web] = linked_with_projects(home.path());
    let file = home.path().join("site.plan");
    std::fs::write(&file, "project: site\nfix @ghost:app Fix the bug\n").unwrap();
    let file = file.to_str().unwrap();
    let note = "Drop the project line";
    let changed = draft(home.path(), &[GHOST_GOAL, "--from", file, "--note", note]);
    assert_eq!(
        changed.stdout,
        format!(
            "{GHOST_FIRST}{app}{web}// told CONVENTIONS-OF-APP\n// told CONVENTIONS-OF-WEB\n\
             {APP_APPLIED}checks: ci\nfix @ghost:app verify=fmt Fix the bug\n"
        ),
        "{}",
        changed.stderr
    );
    assert!(
        !changed.stderr.contains("The redraft dropped"),
        "{}",
        changed.stderr
    );
}

/// Issue #4421: a draft for a project whose repository has plan conventions follows those,
/// and has none of the other linked repository's.
#[test]
fn a_draft_for_a_project_follows_the_conventions_of_its_own_repository_only() {
    let home = tempfile::tempdir().unwrap();
    let [app, _] = linked_with_projects(home.path());
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "shop"]);
    assert_eq!(
        drafted.stdout,
        format!(
            "{GHOST_FIRST}{app}project: shop\n// told CONVENTIONS-OF-APP\n\
             {APP_APPLIED}checks: ci\nfix @ghost:app verify=fmt Fix the bug\n"
        ),
        "{}",
        drafted.stderr
    );
}

/// Issue #4421: a draft for no project is told every linked repository's plan conventions, as
/// before, though the profile has projects.
#[test]
fn a_draft_for_no_project_is_told_the_conventions_of_every_linked_repository() {
    let home = tempfile::tempdir().unwrap();
    let [app, web] = linked_with_projects(home.path());
    let drafted = draft(home.path(), &[GHOST_GOAL]);
    assert_eq!(
        drafted.stdout,
        format!(
            "{GHOST_FIRST}{app}{web}// told CONVENTIONS-OF-APP\n// told CONVENTIONS-OF-WEB\n\
             {APP_APPLIED}checks: ci\nfix @ghost:app verify=fmt Fix the bug\n"
        ),
        "{}",
        drafted.stderr
    );
}

/// Adds project far, of acme/far on `host`, which only peers hold: profile planner links no
/// clone of it (see [`linked_with_projects`] for those it links).
fn with_far_project(home: &Path, host: &str) {
    use proofkin::project::{Project, ProjectStore};

    linked_with_projects(home);
    let profile = proofkin::Profile::open_in(&home.join("profiles"), "planner").unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        store.set(Project::new(
            "far",
            &[format!("{host}/acme/far")],
            &[],
            None,
        )?);
        Ok(())
    })
    .unwrap();
}

/// Connect a repository's own copy of acme/far on `host`, as folder app, with plan
/// `conventions` on origin's main only: its working copy is a commit behind, and has none.
/// Answers the commit origin's main is at.
fn far_copy(home: &Path, host: &str, conventions: Option<&str>) -> String {
    use proofkin::github::{Repo, RepoStore};

    let reading = home.join("profiles/planner/repo-connect/reading");
    let path = reading.join("repos").join("app");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("README.md"), "far").unwrap();
    git(&path, &["init", "-q"]);
    git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-q", "-m", "Start"]);
    if let Some(text) = conventions {
        std::fs::create_dir_all(path.join(".proofkin")).unwrap();
        std::fs::write(path.join(proofkin::plan::conventions::FILE), text).unwrap();
        git(&path, &["add", "-A"]);
        git(&path, &["commit", "-q", "-m", "Conventions"]);
    }
    let commit = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["update-ref", "refs/remotes/origin/main", &commit]);
    if conventions.is_some() {
        git(&path, &["reset", "-q", "--hard", "HEAD~1"]);
    }
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/far".into(),
            host: host.into(),
            path,
            branch: "main".into(),
        }],
    }
    .save(&reading.join("repos.json"))
    .unwrap();
    commit
}

const FAR_UNREAD: &str =
    "// Drafted without the plan conventions of acme/far, which weren't read: ";

/// Issue #4421: only peers hold the project's repository. The draft follows the plan
/// conventions of the copy Connect a repository reads, at origin's commit, which its first
/// lines name. The same draft for no project has nothing of that copy, as before.
#[test]
fn a_draft_for_a_repository_only_peers_hold_follows_the_conventions_of_connects_copy() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    let commit = far_copy(
        home.path(),
        "github.com",
        Some("---\nverify: spell\n---\nCONVENTIONS-OF-FAR\n"),
    );
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(
        drafted.stdout,
        format!(
            "{GHOST_FIRST}// Drafted with the plan conventions of acme/far at {} (origin/main)\n\
             project: far\n// told CONVENTIONS-OF-FAR\n\
             // Plan conventions of app (acme/far, .proofkin/plan-conventions.md) applied\n\
             fix @ghost:app verify=spell Fix the bug\n",
            &commit[..7]
        ),
        "{}",
        drafted.stderr
    );

    let none = draft(home.path(), &[GHOST_GOAL]);
    assert!(
        none.stdout.contains("CONVENTIONS-OF-APP") && !none.stdout.contains("acme/far"),
        "{}",
        none.stdout
    );
    assert!(!none.stderr.contains("acme/far"), "{}", none.stderr);
}

/// Issue #4421: Connect's copy of the repository only peers hold was read and has no plan
/// conventions. The draft has none, of the linked repositories' neither, and doesn't say that
/// any weren't read.
#[test]
fn a_draft_for_a_repository_only_peers_hold_that_has_no_conventions_says_nothing_of_them() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    far_copy(home.path(), "github.com", None);
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(
        drafted.stdout,
        format!("{GHOST_FIRST}project: far\nfix @ghost:app Fix the bug\n"),
        "{}",
        drafted.stderr
    );
}

/// Issue #4421: with no copy to read of the repository only peers hold, the draft goes on and
/// its first lines say its plan conventions weren't read, and why; so when Connect's folder of
/// it is gone. A draft that changes that plan says it once, not twice.
#[test]
fn a_draft_for_a_repository_only_peers_hold_says_when_there_was_no_copy_to_read() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    let no_copy = format!(
        "{GHOST_FIRST}{FAR_UNREAD}no clone of it is linked here, and Connect a repository has \
         no copy of it\nproject: far\nfix @ghost:app Fix the bug\n"
    );
    let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(drafted.stdout, no_copy, "{}", drafted.stderr);

    far_copy(home.path(), "github.com", None);
    let copy = home
        .path()
        .join("profiles/planner/repo-connect/reading/repos/app");
    std::fs::rename(&copy, home.path().join("moved")).unwrap();
    let gone = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
    assert_eq!(gone.stdout, no_copy, "{}", gone.stderr);

    let file = home.path().join("far.plan");
    std::fs::write(&file, &drafted.stdout).unwrap();
    let file = file.to_str().unwrap();
    let changed = draft(
        home.path(),
        &[GHOST_GOAL, "--from", file, "--note", "Say it shorter"],
    );
    assert_eq!(
        changed.stdout.matches(FAR_UNREAD).count(),
        1,
        "{}{}",
        changed.stdout,
        changed.stderr
    );
}

/// Issue #4421: plan conventions that are there but can't be used, and a work repository's copy
/// on a personal machine, which no one may read there (#2311), aren't taken for none: the
/// draft's first lines say they weren't read, and its warnings say why in full.
#[test]
fn a_draft_says_when_connects_copy_of_a_repository_only_peers_hold_couldnt_be_read() {
    for (host, conventions, said, warned) in [
        (
            "github.com",
            "---\nchecks: sometimes\n---\nCONVENTIONS-OF-FAR\n",
            "its .proofkin/plan-conventions.md can't be used",
            "Plan conventions left out: app (acme/far): .proofkin/plan-conventions.md: checks:",
        ),
        (
            "corp.ghe.com",
            "---\nverify: spell\n---\nCONVENTIONS-OF-FAR\n",
            "Connect a repository's copy of it can't be read on this machine",
            "Plan conventions left out: corp.ghe.com/acme/far is a work repository",
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        with_far_project(home.path(), host);
        proofkin::Profile::open_in(&home.path().join("profiles"), "planner")
            .unwrap()
            .set_device(Some(proofkin::device::Management::Personal))
            .unwrap();
        far_copy(home.path(), host, Some(conventions));
        let drafted = draft(home.path(), &[GHOST_GOAL, "--project", "far"]);
        assert_eq!(
            drafted.stdout,
            format!("{GHOST_FIRST}{FAR_UNREAD}{said}\nproject: far\nfix @ghost:app Fix the bug\n"),
            "{}",
            drafted.stderr
        );
        assert!(drafted.stderr.contains(warned), "{}", drafted.stderr);
    }
}

/// What the check of `plan` says of it, as `schedule add` runs it with no web UI.
fn checked(home: &Path, plan: &str) -> String {
    let file = home.join("checked.plan");
    std::fs::write(&file, plan).unwrap();
    let out = Command::new(EXE)
        .env("PROOFKIN_HOME", home)
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(Stdio::null())
        .args(["schedule", "add", "nightly", "--when", "daily 02:00"])
        .args(["--plan", file.to_str().unwrap(), "--profile", "planner"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("ghost"), "the plan is checked: {stderr}");
    stderr
}

/// Issue #4421: the plan check holds a plan in a project to the plan conventions of that
/// project's repositories only: none for site, and app's for shop, as for the same plan in no
/// project.
#[test]
fn the_check_of_a_plan_uses_the_conventions_of_its_projects_repositories_only() {
    let home = tempfile::tempdir().unwrap();
    linked_with_projects(home.path());
    let warned = |project: &str| {
        let plan = format!("{project}track: off\nchecks: local\nfix @ghost:app Fix the bug\n");
        checked(home.path(), &plan).contains("the plan conventions of app (acme/app)")
    };
    assert!(warned(""), "a plan in no project");
    assert!(warned("project: shop\n"), "a plan in acme/app's project");
    assert!(!warned("project: site\n"), "a plan in another's project");
}

/// Issue #4421: the plan check warns of each repository of the plan's project whose plan
/// conventions weren't read, and why, as a draft's first lines do: with no copy of it, and with
/// a copy whose conventions can't be used, whose error it gives too. It says nothing of them for
/// a plan in no project, nor of a repository that was read and has none.
#[test]
fn the_check_of_a_plan_names_its_projects_repositories_whose_conventions_werent_read() {
    const UNREAD: &str =
        "Warning: Checked without the plan conventions of acme/far, which weren't read: ";
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    let check = |project: &str| {
        let plan = format!("{project}track: off\nfix @ghost:app Fix the bug\n");
        checked(home.path(), &plan)
    };
    let said = check("project: far\n");
    let no_copy = format!(
        "{UNREAD}no clone of it is linked here, and Connect a repository has no copy of it\n"
    );
    assert_eq!(said.matches(&no_copy).count(), 1, "{said}");
    for project in ["", "project: site\n"] {
        let said = check(project);
        assert!(!said.contains("weren't read"), "{project}{said}");
    }

    far_copy(
        home.path(),
        "github.com",
        Some("---\nchecks: sometimes\n---\n"),
    );
    let copy = home
        .path()
        .join("profiles/planner/repo-connect/reading/repos/app");
    git(&copy, &["reset", "-q", "--hard", "origin/main"]);
    let said = check("project: far\n");
    let unusable = format!("{UNREAD}its .proofkin/plan-conventions.md can't be used\n");
    assert_eq!(said.matches(&unusable).count(), 1, "{said}");
    let why = "Warning: Plan conventions left out: app (acme/far): \
               .proofkin/plan-conventions.md: checks:";
    assert_eq!(said.matches(why).count(), 1, "{said}");
    let said = check("");
    assert!(!said.contains("Plan conventions left out"), "{said}");
}

/// Issue #4421: the plan check of a project whose repository only peers hold reads the shared
/// docs of Connect's copy too: it warns of a step that changes the CHANGELOG.md that
/// repository doesn't have, as for a linked one (#2487).
#[test]
fn the_check_of_a_plan_warns_of_shared_docs_a_repository_only_peers_hold_doesnt_have() {
    let home = tempfile::tempdir().unwrap();
    with_far_project(home.path(), "github.com");
    far_copy(
        home.path(),
        "github.com",
        Some("---\nchecks: local\n---\nCONVENTIONS-OF-FAR\n"),
    );
    let copy = home
        .path()
        .join("profiles/planner/repo-connect/reading/repos/app");
    git(&copy, &["reset", "-q", "--hard", "origin/main"]);
    let said = checked(
        home.path(),
        "project: far\ntrack: off\nfix @ghost:app Add an entry to CHANGELOG.md\n",
    );
    assert!(
        said.contains("changes CHANGELOG.md, which acme/far's branch doesn't have"),
        "{said}"
    );
}
