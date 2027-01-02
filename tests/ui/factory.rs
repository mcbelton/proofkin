// The tests of the agent factory: its API, drafting, improving, evaluating and deleting agents,
// and its page.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// The agent factory's Deployments tab says why it can't deploy before anything is sent:
/// with no folder to offer and a release that names none, it says to share one and Deploy is
/// disabled; with folders offered, none ticked and a release that names none, it refuses
/// before it sends; its hint says where a deployment works (the folders ticked, else those
/// its release names); and the route's refusal shows in its words. Evaluate shows how the
/// last evaluation ended until another starts, with the way to its report, and approving a
/// release there redraws Deployments at once. The cases (tests/factory.test.cjs) run in
/// node, which loads ui/factory.js as the page does, on a fake page.
#[test]
fn the_deploy_form_says_why_it_cant_deploy_before_it_sends() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs the factory's actual views in the Node page harness, including both Configure
/// modes, the import and confirmation dialogs, Find an agent and New agent's offer of the
/// agents that fit, and light and dark text colors.
#[test]
fn factory_views_have_accessible_names_roles_focus_and_text_contrast() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--accessibility")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Agent factory card keeps its title on one line, with New agent (primary), Find an
/// agent and From peers (with its count) on a row under it. Each agent is one button that
/// opens it, named by its name and state, with no separate Open; its line says only what
/// needs attention (a failed evaluation, blueprint errors) or, when all is well, its release
/// and recommended model, never "No problems". Retired agents are collapsed under Retired
/// (N), after the others, and a redraw or a closed dialog keeps focus on the agent it was on,
/// opening Retired if it went there. A failed draft has Dismiss, one being written has not; a
/// canary's progress leaves what the owner chose under Evaluate; and a read overtaken by a
/// newer one leaves its catch-up to it. The cases (tests/factory.test.cjs --list) run in node
/// on a fake page.
#[test]
fn the_factory_list_opens_each_agent_with_one_button_and_says_what_needs_attention() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--list")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Agent factory's From peers opens Agents from peers: Published to you keeps what peers
/// publish (what each is for, the access it asks, its evaluation on its publisher's accounts,
/// Import after its report choice), and Shared by you lists your agents published to peers,
/// with their releases and to whom, each with Change sharing, which opens it at Share. The
/// empty states say how an agent gets there (a peer chooses Share on it while connected) and
/// how to share yours. The keyboard starts at Close, and a redraw keeps focus on the agent
/// it was on. The cases (tests/factory.test.cjs --catalog) run in node on a fake page.
#[test]
fn agents_from_peers_lists_what_peers_publish_and_what_you_share() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--catalog")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Agent factory shows each agent's watch status, and failure monitoring's budget impact
/// before it turns on (Cancel sends nothing). Its observed failures show their evidence (a
/// drift run opens under Evaluations) and drafted regression cases, and ticked ones go with
/// an improvement. A proposal shows its evaluation next to the active release's, case by
/// case. Declining it keeps what runs and leaves its evaluation out of the release form, and
/// sending it on only picks its evaluation in the release form: nothing is released, deployed
/// or rolled back by itself. The cases (tests/factory.test.cjs --improve) run in node on a
/// fake page.
#[test]
fn the_factory_shows_watch_status_observed_failures_and_proposals_to_decline_or_release() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--improve")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Find an agent and New agent show the agents that already fit a goal, best first: each
/// release with how it stands here (usable, or an import that needs the owner's sign-off or
/// an evaluation here), how much of the goal it covers and by what, what it lacks and why, and
/// the evaluation behind it; and the releases passed over, with why. An exact, ambiguous or
/// missing result each says so in a line. New agent drafts nothing while agents fit: its
/// Create draft becomes Create as a variant, which sends variant only for the goal offered.
/// The cases (tests/factory.test.cjs --reuse) run in node on a fake page.
#[test]
fn factory_find_and_new_agent_offer_the_agents_that_fit_before_a_duplicate() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--reuse")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Under Releases, the work a release did in the window the owner picks (#3049): the active
/// release's last 7 days first, another release or window asked for on its own, and dates
/// that can't be a window refused before it asks. Timed out and Lost contact are rows of their
/// own, what can't be told reads unknown, each count opens the records it counts, and time saved
/// names its baseline, unknown without one. Baselines are entered, measured from picked work
/// done without the agent (its median shown), and cleared after a confirmation; a refusal shows
/// in the server's words, keeping what was typed. The cases (tests/factory.test.cjs --work) run
/// in node on a fake page.
#[test]
fn factory_work_shows_a_releases_work_by_window_with_unknowns_evidence_and_baselines() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--work")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// An agent never released (a draft, or an import never made active) has Delete in its
/// Lifecycle, one with a release has none. Delete asks nothing: the dialog closes, the list row
/// becomes its Undo in the same place, with focus, and the toast names who deleted it; Undo
/// restores it, its row back with focus, and the Undo goes once the trash stops keeping it. A
/// refusal shows by Delete in the server's words. An agent deleted on another page or from the
/// command line leaves the list on the factory's event, and its open dialog closes, the card
/// saying so; an action answering "has no draft" does the same. A retired agent with no
/// deletion date gets one, 90 days on, after a confirm. The cases (tests/factory.test.cjs
/// --delete) run in node on a fake page (#3357).
#[test]
fn factory_agents_never_released_are_deleted_with_undo_and_open_pages_follow() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg("--delete")
        .output()
        .expect("node must be installed to run the agent factory's page tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// #3046: before a new draft, the web UI's factory API offers the agents that already fit
/// its goal (its template's requirements and its description's sentences): an exact match
/// is offered for reuse and nothing is drafted, an ambiguous goal lists its candidates, a
/// goal nothing fits is drafted at once, and a variant asked for on purpose is drafted even
/// though a match exists. POST /api/factory/matches answers any goal alike, and every
/// answer fits the factory's contract.
#[tokio::test]
async fn new_factory_drafts_offer_the_agents_that_already_fit_unless_a_variant_is_asked_for() {
    use proofkin::factory::blueprint::{Catalog, from_value};
    use proofkin::factory::release::{Asked, ReleaseState};
    use proofkin::factory::store::{Draft, Provenance};
    use proofkin::factory::{FactoryStore, build, release, templates};

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("boss");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("profile.json"), r#"{"codex":{"source":"login"}}"#).unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let store = FactoryStore::of(&profile);
    // ask: a researcher this owner released, from a report its agent signed.
    let key = SecretKey::generate();
    let catalog = Catalog {
        providers: [Provider::Codex].into(),
        ..Catalog::default()
    };
    let mut blueprint = templates::instantiate("researcher", "ask", &catalog).unwrap();
    blueprint["approvers"] = json!([]);
    let draft = Draft {
        blueprint: blueprint.clone(),
        provenance: Provenance {
            source: "template".into(),
            template: Some("researcher".into()),
            at: "2026-11-24T09:00:00Z".into(),
            ..Provenance::default()
        },
        tries: 0,
    };
    store.save_draft("ask", &draft, "boss", "drafted").unwrap();
    let bp = from_value(&blueprint).unwrap();
    let built = build::build(&bp, &profile.skills()).unwrap();
    store.save_build(&built).unwrap();
    let evaluation = factory_fixture::passed(&store, &bp, &built.hash, &key, 1);
    let asked = Asked {
        evaluation: evaluation.id.clone(),
        version: None,
        note: None,
        by: "boss".into(),
        dir: None,
        commit: None,
    };
    let made = release::request(&store, "boss", &key, "ask", &asked).unwrap();
    assert_eq!(made.state, ReleaseState::Released);
    let version = made.manifest.version.clone();

    let mut config = AgentConfig::new("boss", key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let contract: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/agent-factory/spec/openapi.json"),
        )
        .unwrap(),
    )
    .unwrap();
    // Posts `body` to `path` (the operation at `path` itself); asserts its status is `code`,
    // one its contract lists, with a body that fits that response's schema.
    let call = |path: &'static str, body: Value, code: u16| {
        let (host, contract) = (host.clone(), contract.clone());
        async move {
            let sent = body.to_string();
            let got = request(port, "POST", path, &host, Some(token), Some(&sent)).await;
            assert_eq!(got.status, code, "POST {path} {sent}: {}", got.body);
            let value = got.json();
            let response = &contract["paths"][path]["post"]["responses"][code.to_string()];
            assert!(!response.is_null(), "POST {path} lists no {code}");
            let response = match response["$ref"].as_str() {
                Some(r) => contract.pointer(r.strip_prefix('#').unwrap()).unwrap(),
                None => response,
            };
            let schema = &response["content"]["application/json"]["schema"];
            let wrong = proofkin::spec::contract_mismatches(&value, schema, &contract);
            assert!(wrong.is_empty(), "POST {path} {code}: {wrong:?}\n{value:#}");
            value
        }
    };
    let names = |found: &Value| -> Vec<String> {
        found["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                format!(
                    "{}@{}",
                    m["agent"].as_str().unwrap(),
                    m["version"].as_str().unwrap()
                )
            })
            .collect()
    };
    let ask = format!("ask@{version}");
    let drafted = |name: &str| store.draft(name).unwrap().is_some();

    // The matches of a goal: exact, ambiguous or missing, with the evidence of each.
    let matches = "/api/factory/matches";
    let goal = "Answers the question first, in a few sentences. Cites the file and line, \
                or the section, behind every claim";
    let exact = call(matches, json!({ "goal": goal }), 200).await;
    assert_eq!(exact["outcome"], "exact", "{exact:#}");
    assert_eq!(
        exact["picked"],
        json!({ "agent": "ask", "version": &version })
    );
    assert_eq!(exact["matches"][0]["standing"], "usable");
    assert_eq!(exact["matches"][0]["evidence"]["evaluation"], evaluation.id);
    assert_eq!(exact["matches"][0]["evidence"]["here"], true);
    assert!(
        exact["offer"]
            .as_str()
            .unwrap()
            .contains(&format!("use agent=ask@{version}")),
        "{exact:#}"
    );
    let partly = call(
        matches,
        json!({ "goal": goal, "needs": ["access:full"] }),
        200,
    )
    .await;
    assert_eq!(partly["outcome"], "ambiguous", "{partly:#}");
    assert!(partly.get("picked").is_none(), "{partly:#}");
    assert_eq!(names(&partly), [ask.as_str()]);
    assert_eq!(
        partly["matches"][0]["gaps"][0]["why"],
        "it asks for read-only access, less than full access"
    );
    let none = call(
        matches,
        json!({ "goal": "Triage support tickets by urgency" }),
        200,
    )
    .await;
    assert_eq!(none["outcome"], "missing", "{none:#}");
    assert_eq!(none["matches"], json!([]));
    let refused = call(matches, json!({ "goal": "", "needs": [] }), 400).await;
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("say what the agent should do"),
        "{refused}"
    );
    call(matches, json!({ "needs": ["access:root"] }), 400).await;

    // A new researcher: ask already is one, so it is offered for reuse and nothing is drafted.
    let drafts = "/api/factory/drafts";
    let offered = call(
        drafts,
        json!({ "template": "researcher", "name": "ask2" }),
        200,
    )
    .await;
    assert_eq!(offered["outcome"], "exact", "{offered:#}");
    assert_eq!(offered["picked"]["agent"], "ask");
    assert!(
        !drafted("ask2"),
        "nothing is drafted while a match is offered"
    );

    // With words ask doesn't say, it is a candidate to choose from; the model isn't asked.
    let candidates = call(
        drafts,
        json!({
            "template": "researcher",
            "description": "Answer in French",
            "name": "ask-fr",
        }),
        200,
    )
    .await;
    assert_eq!(candidates["outcome"], "ambiguous", "{candidates:#}");
    assert_eq!(names(&candidates), [ask.as_str()]);
    assert!(
        !candidates["matches"][0]["gaps"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!drafted("ask-fr"));

    // Nothing here triages support requests: drafting starts at once.
    let started = call(
        drafts,
        json!({ "template": "support-triage", "name": "triage" }),
        202,
    )
    .await;
    assert_eq!(started, json!({ "name": "triage", "state": "drafting" }));
    let triage = ready_factory_draft(port, token, "triage").await;
    assert_eq!(triage["blueprint"]["name"], "triage");
    assert!(drafted("triage"));

    // A variant on purpose is drafted even though ask fits.
    let started = call(
        drafts,
        json!({ "template": "researcher", "name": "ask2", "variant": true }),
        202,
    )
    .await;
    assert_eq!(started, json!({ "name": "ask2", "state": "drafting" }));
    let variant = ready_factory_draft(port, token, "ask2").await;
    assert_eq!(variant["blueprint"]["name"], "ask2");
    assert_eq!(variant["provenance"]["template"], "researcher");
    assert!(drafted("ask2"));
    agent.shutdown().await;
}

async fn ready_factory_draft(port: u16, token: &str, name: &str) -> Value {
    let host = format!("127.0.0.1:{port}");
    let path = format!("/api/factory/drafts/{name}");
    tokio::time::timeout(wait(), async {
        loop {
            let got = request(port, "GET", &path, &host, Some(token), None).await;
            assert_eq!(got.status, 200, "{}", got.body);
            let draft = got.json();
            if draft["state"] != "drafting" {
                assert_eq!(draft["state"], "ready", "{draft}");
                return draft;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the factory finished drafting")
}

struct FactoryWriter {
    calls: AtomicUsize,
    release: Semaphore,
}

#[async_trait]
impl Executor for FactoryWriter {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if task.prompt.contains("Simulate a model failure") {
            anyhow::bail!("the model is unavailable");
        }
        let _permit = self.release.acquire().await.unwrap();
        let mut blueprint = proofkin::factory::templates::get("researcher")?;
        blueprint["model"]["providers"] = json!(["copilot"]);
        blueprint["instructions"] = json!("Cite the source of every fact.");
        Ok(Ran::new(blueprint.to_string(), None))
    }
}

async fn factory_draft_page(home: &std::path::Path) -> (ChatPage, Arc<FactoryWriter>) {
    let writer = Arc::new(FactoryWriter {
        calls: AtomicUsize::new(0),
        release: Semaphore::new(0),
    });
    let (_, agent, port, token) = plan_draft_ui(home, writer.clone()).await;
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };
    (page, writer)
}

const FACTORY_DRAFTS: &str = "/api/factory/drafts";
const FACTORY_ASK: &str = "/api/factory/drafts/ask";

async fn start_factory_draft(page: &ChatPage, description: &str) {
    let body = json!({
        "name": "ask", "description": description, "template": "researcher", "variant": true
    });
    let answer = tokio::time::timeout(wait(), page.call("POST", FACTORY_DRAFTS, Some(body)))
        .await
        .expect("the POST must not wait for the model");
    assert_eq!(answer.status, 202, "{}", answer.body);
    assert_eq!(answer.json(), json!({ "name": "ask", "state": "drafting" }));
}

async fn draft_event(events: &mut Lines<BufReader<TcpStream>>, state: &str) -> Value {
    let event = event_where(events, |e| {
        e["type"] == "factory" && e["draft"] == "ask" && e["state"].is_string()
    })
    .await;
    assert_eq!(event["agent"], "ask");
    assert_eq!(event["state"], state, "{event}");
    assert!(event["seq"].is_number());
    event
}

#[tokio::test]
async fn factory_drafting_outlives_the_post_and_reports_ready_to_a_reconnected_page() {
    use std::io::Write;

    let home = tempfile::tempdir().unwrap();
    let (page, writer) = factory_draft_page(home.path()).await;
    let mut events = page.events("/api/events").await;
    start_factory_draft(&page, "Research release notes").await;
    draft_event(&mut events, "drafting").await;
    // The POST's socket is closed (Connection: close). Even the event stream goes away
    // for longer than the browser's ten-minute limit before a page comes back.
    drop(events);
    wait_until("the model is writing the draft", || {
        writer.calls.load(Ordering::SeqCst) > 0
    })
    .await;
    let elapsed = Duration::from_secs(601);
    tokio::time::pause();
    tokio::time::advance(elapsed).await;
    tokio::time::resume();
    let mut events = page.events("/api/events").await;
    let pending = page.call("GET", FACTORY_ASK, None).await;
    assert_eq!(pending.status, 200);
    assert_eq!(
        pending.json(),
        json!({ "name": "ask", "state": "drafting" })
    );
    let list = page.call("GET", "/api/factory/agents", None).await.json();
    assert_eq!(list["agents"][0]["state"], "drafting");
    let again = json!({ "name": "ask", "description": "Another draft" });
    let conflict = page.call("POST", FACTORY_DRAFTS, Some(again)).await;
    assert_eq!(conflict.status, 409, "{}", conflict.body);
    assert!(conflict.body.contains("already drafting"));
    writer.release.add_permits(1);
    let event = draft_event(&mut events, "ready").await;
    let draft = page.call("GET", FACTORY_ASK, None).await.json();
    assert_eq!(draft["state"], "ready");
    assert_eq!(draft["blueprint"]["name"], "ask");
    assert_eq!(draft["provenance"]["source"], "model");
    assert_eq!(writer.calls.load(Ordering::SeqCst), 1);
    // Replay the actual responses and ready event through the page, not hand-made rows.
    let input = json!({
        "elapsed": elapsed.as_millis(),
        "pending": list,
        "event": event,
        "ready": page.call("GET", "/api/factory/agents", None).await.json(),
        "agent": page.call("GET", "/api/factory/agents/ask", None).await.json(),
        "draft": draft,
    });
    let mut node = std::process::Command::new("node")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/factory.test.cjs"))
        .arg("--background")
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    node.stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = node.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    page.agent.shutdown().await;
}

#[tokio::test]
async fn a_failed_factory_draft_keeps_and_publishes_the_model_error_and_can_be_retried() {
    let home = tempfile::tempdir().unwrap();
    let (page, writer) = factory_draft_page(home.path()).await;
    let mut events = page.events("/api/events").await;
    start_factory_draft(&page, "Simulate a model failure").await;
    draft_event(&mut events, "drafting").await;
    let failed = draft_event(&mut events, "failed").await;
    assert!(
        failed["reason"]
            .as_str()
            .unwrap()
            .contains("the model is unavailable")
    );
    let got = page.call("GET", FACTORY_ASK, None).await;
    assert_eq!(got.status, 200);
    assert_eq!(got.json()["state"], "failed");
    assert_eq!(got.json()["reason"], failed["reason"]);
    let list = page.call("GET", "/api/factory/agents", None).await.json();
    assert_eq!(list["agents"][0]["reason"], failed["reason"]);
    // The name is free to try again, and a failure its owner gives up on is dismissed.
    start_factory_draft(&page, "Simulate a model failure").await;
    draft_event(&mut events, "drafting").await;
    draft_event(&mut events, "failed").await;
    let dismissed = page.call("DELETE", FACTORY_ASK, None).await;
    assert_eq!(dismissed.status, 200, "{}", dismissed.body);
    let dismissed = dismissed.json();
    assert_eq!(
        (&dismissed["undo_ms"], &dismissed["undo_until"]),
        (&json!(0), &Value::Null)
    );
    // Open pages read the list again.
    let listed = |e: &Value| e["type"] == "factory" && e["agent"].is_null();
    event_where(&mut events, listed).await;
    let list = page.call("GET", "/api/factory/agents", None).await.json();
    assert_eq!(list["agents"], json!([]));
    assert_eq!(page.call("DELETE", FACTORY_ASK, None).await.status, 404);
    start_factory_draft(&page, "Research release notes").await;
    writer.release.add_permits(1);
    ready_factory_draft(page.port, &page.token, "ask").await;
    page.agent.shutdown().await;
}

/// A result that can't be saved at once (its file is damaged here, as a lock held too long
/// refuses it) is saved once it can be, and only then published: nothing stays drafting or
/// improving until the boss restarts.
#[tokio::test]
async fn a_factory_result_that_cant_be_saved_at_once_is_saved_and_published_later() {
    let home = tempfile::tempdir().unwrap();
    let (page, model) = factory_draft_page(home.path()).await;
    let factory = home.path().join("owner").join("factory");
    let mut events = page.events("/api/events").await;
    let trying = |e: &Value| {
        e["item"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("trying again"))
    };

    start_factory_draft(&page, "Research release notes").await;
    draft_event(&mut events, "drafting").await;
    let status = factory.join("drafts").join("ask.status");
    let drafting = std::fs::read(&status).unwrap();
    std::fs::write(&status, "{").unwrap();
    model.release.add_permits(1);
    event_where(&mut events, trying).await;
    std::fs::write(&status, drafting).unwrap();
    draft_event(&mut events, "ready").await;
    let draft = page.call("GET", FACTORY_ASK, None).await.json();
    assert_eq!(
        draft["blueprint"]["instructions"],
        "Cite the source of every fact."
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);

    // The draft gave its permit back: the model waits again.
    assert_eq!(model.release.forget_permits(1), 1);
    let body = json!({ "note": "Cite every fact", "evaluate": false });
    let started = page.call("POST", IMPROVE_ASK, Some(body)).await;
    assert_eq!(started.status, 202, "{}", started.body);
    let state = factory.join("agents").join("ask").join("state.json");
    let improving = std::fs::read(&state).unwrap();
    std::fs::write(&state, "{").unwrap();
    model.release.add_permits(1);
    event_where(&mut events, trying).await;
    std::fs::write(&state, improving).unwrap();
    // The proposal couldn't be kept in the damaged file either.
    event_where(&mut events, |e| {
        e["improvement"] == "ask" && e["state"] == "failed"
    })
    .await;
    assert_eq!(page.call("DELETE", FACTORY_ASK, None).await.status, 200);
    page.agent.shutdown().await;
}

#[test]
fn restarting_the_boss_marks_an_interrupted_factory_draft_failed() {
    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    runtime().block_on(async {
        let (page, _) = factory_draft_page(&profiles).await;
        start_factory_draft(&page, "Research release notes").await;
    });
    runtime().block_on(async {
        let (page, _) = factory_draft_page(&profiles).await;
        let got = page.call("GET", FACTORY_ASK, None).await;
        assert_eq!(got.status, 200);
        assert_eq!(got.json()["state"], "failed");
        assert!(got.body.contains("boss restarted while drafting"));
        // The CLI still creates the draft synchronously, replacing the failed web job.
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .env("PROOFKIN_HOME", home.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .args([
                "factory",
                "new",
                "ask",
                "--template",
                "researcher",
                "--profile",
                "owner",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let draft = page.call("GET", FACTORY_ASK, None).await.json();
        assert_eq!(draft["state"], "ready");
        assert_eq!(draft["blueprint"]["name"], "ask");
        assert_eq!(draft["provenance"]["source"], "template");
        page.agent.shutdown().await;
    });
}

#[tokio::test]
async fn a_factory_draft_that_times_out_says_how_long_the_boss_waited() {
    let home = tempfile::tempdir().unwrap();
    let (page, _) = factory_draft_page(home.path()).await;
    let mut events = page.events("/api/events").await;
    start_factory_draft(&page, "Research release notes").await;
    event_where(&mut events, |e| {
        e["draft"] == "ask" && e["progress"].is_string()
    })
    .await;
    drop(events);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(2 * 60 * 60 + 1)).await;
    tokio::time::resume();
    let got = page.call("GET", FACTORY_ASK, None).await;
    assert_eq!(got.status, 200);
    assert_eq!(got.json()["state"], "failed");
    assert!(got.body.contains("draft took longer than 2 hours"));
    page.agent.shutdown().await;
}

const IMPROVE_ASK: &str = "/api/factory/agents/ask/improvements";
const EVALUATE_ASK: &str = "/api/factory/agents/ask/evaluations";

async fn factory_template(page: &ChatPage) {
    let body = json!({ "name": "ask", "template": "researcher", "variant": true });
    let started = page.call("POST", FACTORY_DRAFTS, Some(body)).await;
    assert_eq!(started.status, 202, "{}", started.body);
    ready_factory_draft(page.port, &page.token, "ask").await;
}

#[tokio::test]
async fn a_factory_improvement_outlives_the_post_and_publishes_its_proposal() {
    let home = tempfile::tempdir().unwrap();
    let (page, model) = factory_draft_page(home.path()).await;
    factory_template(&page).await;
    let mut events = page.events("/api/events").await;
    let body = json!({ "note": "Cite every fact", "evaluate": false });
    let started = tokio::time::timeout(wait(), page.call("POST", IMPROVE_ASK, Some(body.clone())))
        .await
        .expect("the POST must not wait for the model");
    assert_eq!(started.status, 202, "{}", started.body);
    assert_eq!(started.json(), json!({"name": "ask", "state": "improving"}));
    let event = event_where(&mut events, |e| e["improvement"] == "ask").await;
    assert_eq!(event["type"], "factory");
    assert_eq!(event["state"], "improving");
    assert_eq!(event["agent"], "ask");
    drop(events);
    wait_until("the proposal is being written", || {
        model.calls.load(Ordering::SeqCst) > 0
    })
    .await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(601)).await;
    tokio::time::resume();
    let mut events = page.events("/api/events").await;
    let pending = page.call("GET", IMPROVE_ASK, None).await;
    assert_eq!(pending.json(), started.json());
    let agent = page
        .call("GET", "/api/factory/agents/ask", None)
        .await
        .json();
    assert_eq!(agent["activity"], "improving");
    assert_eq!(page.call("POST", IMPROVE_ASK, Some(body)).await.status, 409);
    let mut edit = page.call("GET", FACTORY_ASK, None).await.json()["blueprint"].clone();
    edit["title"] = json!("Don't lose my edit");
    assert_eq!(page.call("PUT", FACTORY_ASK, Some(edit)).await.status, 409);
    assert_eq!(page.call("DELETE", FACTORY_ASK, None).await.status, 409);
    model.release.add_permits(1);
    let event = event_where(&mut events, |e| {
        e["improvement"] == "ask" && e["state"].is_string()
    })
    .await;
    assert_eq!(event["state"], "ready", "{event}");
    assert!(event["seq"].is_number());
    let result = page.call("GET", IMPROVE_ASK, None).await.json();
    assert_eq!(result["state"], "ready");
    assert_eq!(result["proposal"]["id"], event["proposal_id"]);
    assert!(result["proposal"]["id"].is_string());
    let draft = page.call("GET", FACTORY_ASK, None).await.json();
    assert_eq!(
        draft["blueprint"]["instructions"],
        "Cite the source of every fact."
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    page.agent.shutdown().await;
}

#[tokio::test]
async fn a_factory_improvement_publishes_the_model_error_and_can_be_retried() {
    let home = tempfile::tempdir().unwrap();
    let (page, writer) = factory_draft_page(home.path()).await;
    factory_template(&page).await;
    let mut events = page.events("/api/events").await;
    let body = json!({ "note": "Simulate a model failure" });
    assert_eq!(page.call("POST", IMPROVE_ASK, Some(body)).await.status, 202);
    let failed = event_where(&mut events, |e| {
        e["improvement"] == "ask" && e["state"] == "failed"
    })
    .await;
    let got = page.call("GET", IMPROVE_ASK, None).await;
    assert_eq!(got.json()["state"], "failed");
    assert_eq!(got.json()["reason"], failed["reason"]);
    assert!(got.body.contains("the model is unavailable"));
    writer.release.add_permits(1);
    let retry = json!({ "note": "Cite sources" });
    assert_eq!(
        page.call("POST", IMPROVE_ASK, Some(retry)).await.status,
        202
    );
    let ready = event_where(&mut events, |e| {
        e["improvement"] == "ask" && e["state"] == "ready"
    })
    .await;
    // No supervisor: failure to start the optional evaluation doesn't lose the proposal.
    assert!(ready["evaluation_error"].is_string(), "{ready}");
    let got = page.call("GET", IMPROVE_ASK, None).await.json();
    assert_eq!(got["evaluation_error"], ready["evaluation_error"]);
    page.agent.shutdown().await;
}

/// A real evaluation worker on loopback with a model held until the test releases it.
async fn evaluating_page(
    home: &std::path::Path,
) -> (
    ChatPage,
    Agent,
    proofkin::profile::InstanceLock,
    Arc<FactoryWriter>,
) {
    use proofkin::factory::runner;
    use proofkin::workers::{Launch, Supervisor};

    let dir = home.join("owner");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{"copilot":{"source":"token","host":"github.com"}}"#,
    )
    .unwrap();
    let profile = Profile::open_in(home, "owner").unwrap();
    let mut config = AgentConfig::new("owner", profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let eval = runner::eval_worker(
        &profile,
        agent.addr(),
        &agent.trusted(),
        &[Provider::Copilot],
    )
    .unwrap();
    agent.allow(eval.entry.unwrap());
    let lock = eval.profile.lock_instance().unwrap();
    let writer = Arc::new(FactoryWriter {
        calls: AtomicUsize::new(0),
        release: Semaphore::new(0),
    });
    let mut config = AgentConfig::new("owner-eval", eval.profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust = eval.profile.trust().unwrap();
    config.owner_id = Some(agent.id());
    config.executor = Some(writer.clone());
    config.shares = eval.profile.shares().unwrap();
    let (worker, _events) = Agent::bind(config).await.unwrap();
    worker.watch_shares(
        eval.profile.shares_path(),
        eval.profile.data_folder(),
        Duration::from_millis(20),
    );
    agent.connect(worker.addr()).await.unwrap();
    wait_until("the evaluation worker connects", || {
        !agent.peers().is_empty()
    })
    .await;
    let supervisor = Supervisor::new(
        profile.clone(),
        agent.clone(),
        Launch {
            exe: home.join("unused"),
            network: Network::Local,
            ip: None,
            bridge: None,
        },
    );
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: Some(supervisor),
    };
    let proposer = Arc::new(FactoryWriter {
        calls: AtomicUsize::new(0),
        release: Semaphore::new(1),
    });
    let server = ui::start(
        agent.clone(),
        events,
        info,
        Some(proposer),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let (host, token) = server
        .url
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#t=")
        .unwrap();
    let page = ChatPage {
        agent,
        port: host.rsplit_once(':').unwrap().1.parse().unwrap(),
        host: host.into(),
        token: token.into(),
    };
    factory_template(&page).await;
    (page, worker, lock, writer)
}

#[tokio::test]
async fn a_factory_evaluation_outlives_the_post_and_publishes_its_signed_result() {
    let home = tempfile::tempdir().unwrap();
    let (page, worker, _lock, model) = evaluating_page(home.path()).await;
    let mut events = page.events("/api/events").await;
    let body = json!({ "confirm": true, "repetitions": 1 });
    let started = tokio::time::timeout(wait(), page.call("POST", EVALUATE_ASK, Some(body.clone())))
        .await
        .expect("the POST must not wait for any case");
    assert_eq!(started.status, 202, "{}", started.body);
    let started = started.json();
    assert_eq!(started["state"], "evaluating");
    let id = started["id"].as_str().unwrap();
    let event = event_where(&mut events, |e| e["evaluation"] == id).await;
    assert_eq!(event["type"], "factory");
    assert_eq!(event["state"], "evaluating");
    assert_eq!(event["agent"], "ask");
    drop(events);
    wait_until("the worker is running a case", || {
        model.calls.load(Ordering::SeqCst) > 0
    })
    .await;
    let path = format!("/api/factory/evaluations/{id}");
    let pending = page.call("GET", &path, None).await.json();
    assert_eq!(pending["state"], "evaluating");
    assert_eq!(pending["running"], true);
    let agent = page
        .call("GET", "/api/factory/agents/ask", None)
        .await
        .json();
    assert_eq!(agent["activity"], "evaluating");
    assert_eq!(
        page.call("POST", EVALUATE_ASK, Some(body)).await.status,
        409
    );
    let mut events = page.events("/api/events").await;
    model.release.add_permits(1);
    // This model returns a blueprint, not the answers the suite expects.
    let event = event_where(&mut events, |e| {
        e["evaluation"] == id && e["state"] != "evaluating"
    })
    .await;
    assert_eq!(event["state"], "failed", "{event}");
    assert!(event["seq"].is_number());
    let report = page.call("GET", &path, None).await.json();
    assert_eq!(report["verified"], true);
    assert_eq!(report["state"], "failed");
    assert_eq!(report["reason"], event["reason"]);
    assert!(report["reason"].is_string());
    assert_eq!(report["done"], started["total"]);
    assert_eq!(report["running"], false);
    worker.shutdown().await;
    page.agent.shutdown().await;
}

/// An evaluation whose report can't be saved ends all the same: its failure is published and
/// its agent is free again without a restart.
#[tokio::test]
async fn a_factory_evaluation_whose_report_cant_be_saved_releases_its_agent() {
    let home = tempfile::tempdir().unwrap();
    let (page, worker, _lock, model) = evaluating_page(home.path()).await;
    let mut events = page.events("/api/events").await;
    let body = json!({ "confirm": true, "repetitions": 1 });
    let started = page.call("POST", EVALUATE_ASK, Some(body)).await;
    assert_eq!(started.status, 202, "{}", started.body);
    let id = started.json()["id"].as_str().unwrap().to_owned();
    wait_until("the worker is running a case", || {
        model.calls.load(Ordering::SeqCst) > 0
    })
    .await;
    // A folder in its place can be neither read as the report nor replaced by it.
    let owner = Profile::open_in(home.path(), "owner").unwrap();
    let report = proofkin::factory::FactoryStore::of(&owner)
        .agent_dir("ask")
        .join("evaluations")
        .join(format!("{id}.json"));
    std::fs::remove_file(&report).unwrap();
    std::fs::create_dir(&report).unwrap();
    model.release.add_permits(1);
    let event = event_where(&mut events, |e| {
        e["evaluation"] == id.as_str() && e["state"] != "evaluating"
    })
    .await;
    assert_eq!(event["state"], "failed", "{event}");
    assert!(event["reason"].is_string(), "{event}");
    std::fs::remove_dir(&report).unwrap();
    let agent = page
        .call("GET", "/api/factory/agents/ask", None)
        .await
        .json();
    assert!(agent["activity"].is_null(), "{agent}");
    let deleted = page.call("DELETE", FACTORY_ASK, None).await;
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    worker.shutdown().await;
    page.agent.shutdown().await;
}

#[tokio::test]
async fn cancelling_an_improvements_evaluation_keeps_the_proposal_and_releases_the_agent() {
    let home = tempfile::tempdir().unwrap();
    let (page, worker, _lock, model) = evaluating_page(home.path()).await;
    let mut events = page.events("/api/events").await;
    let body = json!({ "note": "Cite every fact" });
    let started = page.call("POST", IMPROVE_ASK, Some(body)).await;
    assert_eq!(started.status, 202, "{}", started.body);
    let ready = event_where(&mut events, |e| {
        e["improvement"] == "ask" && e["state"] == "ready"
    })
    .await;
    let id = ready["evaluation_id"].as_str().expect("evaluation started");
    wait_until("the worker is running a case", || {
        model.calls.load(Ordering::SeqCst) > 0
    })
    .await;
    let path = format!("/api/factory/evaluations/{id}");
    let cancelled = page.call("DELETE", &path, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(cancelled.json()["state"], "cancelled");
    assert_eq!(cancelled.json()["verified"], true);
    event_where(&mut events, |e| {
        e["evaluation"] == id && e["state"] == "cancelled"
    })
    .await;
    let result = page.call("GET", IMPROVE_ASK, None).await.json();
    assert_eq!(result["proposal"]["id"], ready["proposal_id"]);
    assert_eq!(result["proposal"]["evaluation"]["state"], "cancelled");
    assert_eq!(page.call("DELETE", FACTORY_ASK, None).await.status, 200);
    worker.shutdown().await;
    page.agent.shutdown().await;
}

#[test]
fn restarting_the_boss_fails_interrupted_web_evaluations_and_improvements() {
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let home = tempfile::tempdir().unwrap();
    let path = runtime().block_on(async {
        let (page, _worker, _lock, model) = evaluating_page(home.path()).await;
        let body = json!({ "confirm": true, "repetitions": 1 });
        let started = page.call("POST", EVALUATE_ASK, Some(body)).await;
        assert_eq!(started.status, 202, "{}", started.body);
        wait_until("the worker is running a case", || {
            model.calls.load(Ordering::SeqCst) > 0
        })
        .await;
        format!(
            "/api/factory/evaluations/{}",
            started.json()["id"].as_str().unwrap()
        )
    });
    runtime().block_on(async {
        let (page, _) = factory_draft_page(home.path()).await;
        let report = page.call("GET", &path, None).await.json();
        assert_eq!(report["state"], "failed", "{report}");
        assert_eq!(report["verified"], true);
        let worker = Profile::open_in(home.path(), "owner-eval").unwrap();
        assert!(
            worker
                .shares()
                .unwrap()
                .get(proofkin::factory::runner::SHARE)
                .is_none()
        );
        assert!(
            report["reason"]
                .as_str()
                .unwrap()
                .contains("boss restarted while evaluating")
        );
        let body = json!({ "note": "Cite every fact" });
        let started = page.call("POST", IMPROVE_ASK, Some(body)).await;
        assert_eq!(started.status, 202, "{}", started.body);
    });
    runtime().block_on(async {
        let (page, _) = factory_draft_page(home.path()).await;
        let result = page.call("GET", IMPROVE_ASK, None).await;
        assert_eq!(result.json()["state"], "failed");
        assert!(result.body.contains("boss restarted while improving"));
        page.agent.shutdown().await;
    });
}

/// #3357: an agent with no release is deleted through the web UI's API to the factory's
/// trash and restored unchanged; one with releases is refused with the retire hint, an
/// unknown one with 404, and a restore when its name is taken again with 409. Each deletion
/// and restoration adds a system line and an audit line naming who did it, answers who for
/// the toast and sends the factory event; an agent deleted by `proofkin factory delete` while
/// the agent runs sends that event too. A retired agent kept for good is given its deletion
/// date through the lifecycle route.
#[tokio::test]
async fn unreleased_factory_agents_are_deleted_and_restored_and_every_page_hears_of_it() {
    use proofkin::factory::blueprint::{Catalog, from_value};
    use proofkin::factory::release::{Asked, ReleaseState};
    use proofkin::factory::store::{Draft, Provenance};
    use proofkin::factory::{FactoryStore, build, release, templates};

    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("boss");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("profile.json"), r#"{"codex":{"source":"login"}}"#).unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let store = FactoryStore::of(&profile);
    let catalog = Catalog {
        providers: [Provider::Codex].into(),
        ..Catalog::default()
    };
    let draft_of = |name: &str| {
        let mut blueprint = templates::instantiate("researcher", name, &catalog).unwrap();
        blueprint["approvers"] = json!([]);
        Draft {
            blueprint,
            provenance: Provenance {
                source: "template".into(),
                template: Some("researcher".into()),
                at: "2026-12-19T09:00:00Z".into(),
                ..Provenance::default()
            },
            tries: 0,
        }
    };
    // ask: released; scratch and gone: drafts.
    let key = SecretKey::generate();
    let ask = draft_of("ask");
    store.save_draft("ask", &ask, "boss", "drafted").unwrap();
    let bp = from_value(&ask.blueprint).unwrap();
    let built = build::build(&bp, &profile.skills()).unwrap();
    store.save_build(&built).unwrap();
    let evaluation = factory_fixture::passed(&store, &bp, &built.hash, &key, 1);
    let asked = Asked {
        evaluation: evaluation.id.clone(),
        version: None,
        note: None,
        by: "boss".into(),
        dir: None,
        commit: None,
    };
    let made = release::request(&store, "boss", &key, "ask", &asked).unwrap();
    assert_eq!(made.state, ReleaseState::Released);
    for name in ["scratch", "gone"] {
        store
            .save_draft(name, &draft_of(name), "boss", "drafted")
            .unwrap();
    }

    let mut config = AgentConfig::new("boss", key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let contract: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/agent-factory/spec/openapi.json"),
        )
        .unwrap(),
    )
    .unwrap();
    // Calls `method path`; asserts its status is `code`, one its contract (the operation at
    // `template`) lists, with a body that fits that response's schema.
    let call = |method: &'static str,
                path: &'static str,
                template: &'static str,
                body: Option<Value>,
                code: u16| {
        let (host, contract) = (host.clone(), contract.clone());
        async move {
            let sent = body.map(|b| b.to_string());
            let got = request(port, method, path, &host, Some(token), sent.as_deref()).await;
            assert_eq!(got.status, code, "{method} {path}: {}", got.body);
            let value = got.json();
            let response = &contract["paths"][template][method.to_ascii_lowercase()]["responses"]
                [code.to_string()];
            assert!(!response.is_null(), "{method} {template} lists no {code}");
            let response = match response["$ref"].as_str() {
                Some(r) => contract.pointer(r.strip_prefix('#').unwrap()).unwrap(),
                None => response,
            };
            let schema = &response["content"]["application/json"]["schema"];
            let wrong = proofkin::spec::contract_mismatches(&value, schema, &contract);
            assert!(
                wrong.is_empty(),
                "{method} {path} {code}: {wrong:?}\n{value:#}"
            );
            value
        }
    };
    let one = "/api/factory/drafts/{name}";
    let restore = "/api/factory/drafts/{name}/restore";
    for (method, path) in [
        ("DELETE", "/api/factory/drafts/scratch"),
        ("POST", "/api/factory/drafts/scratch/restore"),
    ] {
        let got = request(port, method, path, &host, None, None).await;
        assert_eq!(got.status, 401, "{method} {path}");
    }
    let mut page = ui_events(port, "/api/events", token).await;
    let before = call("GET", "/api/factory/drafts/scratch", one, None, 200).await;

    // Deleted: the toast names who, Undo's time is said, and every page hears of it.
    let deleted = call("DELETE", "/api/factory/drafts/scratch", one, None, 200).await;
    assert_eq!(
        (&deleted["name"], &deleted["by"], &deleted["undo_ms"]),
        (&json!("scratch"), &json!("boss"), &json!(600_000))
    );
    let line = event_where(&mut page, |e| {
        e["item"]["kind"] == "system" && e["item"]["text"].as_str().unwrap().contains("scratch")
    })
    .await;
    assert_eq!(
        line["item"]["text"],
        "boss deleted scratch: Undo brings it back for 10 minutes"
    );
    let told = event_where(&mut page, |e| {
        e["type"] == "factory" && e["deleted"] == true
    })
    .await;
    assert_eq!(
        (&told["agent"], &told["deleted"], &told["by"]),
        (&json!("scratch"), &json!(true), &json!("boss"))
    );
    call("GET", "/api/factory/drafts/scratch", one, None, 404).await;
    let listed = call(
        "GET",
        "/api/factory/agents",
        "/api/factory/agents",
        None,
        200,
    )
    .await;
    assert!(
        !listed.to_string().contains("\"scratch\""),
        "the list drops it: {listed}"
    );

    // Undo brings it back as it was.
    let restored = call(
        "POST",
        "/api/factory/drafts/scratch/restore",
        restore,
        None,
        200,
    )
    .await;
    assert_eq!(
        (
            &restored["by"],
            &restored["deleted_by"],
            &restored["deleted_at"]
        ),
        (&json!("boss"), &json!("boss"), &deleted["at"])
    );
    let line = event_where(&mut page, |e| {
        e["item"]["kind"] == "system" && e["item"]["text"].as_str().unwrap().contains("scratch")
    })
    .await;
    assert_eq!(line["item"]["text"], "boss restored scratch");
    let told = event_where(&mut page, |e| {
        e["type"] == "factory" && e["restored"] == true
    })
    .await;
    assert_eq!(
        (&told["agent"], &told["restored"], &told["by"]),
        (&json!("scratch"), &json!(true), &json!("boss"))
    );
    let after = call("GET", "/api/factory/drafts/scratch", one, None, 200).await;
    assert_eq!(after, before, "unchanged");
    let audit = store.audit_lines(Some("scratch")).unwrap();
    for what in ["deleted; it can be restored for 10 minutes", "restored"] {
        assert!(
            audit
                .iter()
                .any(|l| l.by == "boss" && l.what.starts_with(what)),
            "{what}: {audit:?}"
        );
    }
    call(
        "POST",
        "/api/factory/drafts/scratch/restore",
        restore,
        None,
        404,
    )
    .await;

    // Its name taken again, the one deleted isn't restored over it.
    call("DELETE", "/api/factory/drafts/scratch", one, None, 200).await;
    store
        .save_draft("scratch", &draft_of("scratch"), "boss", "drafted")
        .unwrap();
    let taken = call(
        "POST",
        "/api/factory/drafts/scratch/restore",
        restore,
        None,
        409,
    )
    .await;
    assert!(
        taken["error"].as_str().unwrap().contains("again"),
        "{taken}"
    );

    // Released: retired instead. Unknown: not found.
    let released = call("DELETE", "/api/factory/drafts/ask", one, None, 409).await;
    assert_eq!(
        released["error"],
        "'ask' has releases (1.0.0): retire it instead, so its records are kept"
    );
    assert!(store.state("ask").unwrap().is_some());
    let unknown = call("DELETE", "/api/factory/drafts/nope", one, None, 404).await;
    assert_eq!(unknown["error"], "the factory has no agent 'nope'");

    // Deleted by `proofkin factory delete` while the agent runs: the pages hear of it too.
    assert!(store.delete("gone").unwrap());
    let told = event_where(&mut page, |e| {
        e["type"] == "factory" && e["agent"] == "gone"
    })
    .await;
    assert_eq!(told["deleted"], true);

    // Retired and kept for good, then given its deletion date.
    let lifecycle = "/api/factory/agents/{name}/lifecycle";
    let path = "/api/factory/agents/ask/lifecycle";
    let retired = call(
        "POST",
        path,
        lifecycle,
        Some(json!({ "state": "retired", "reason": "Replaced" })),
        200,
    )
    .await;
    assert_eq!(retired["purge_after"], Value::Null);
    let purging = call(
        "POST",
        path,
        lifecycle,
        Some(json!({ "state": "retired", "reason": "Audit done", "purge": true })),
        200,
    )
    .await;
    assert_eq!(purging["state"], "retired");
    let after = purging["purge_after"].as_str().unwrap();
    let line = event_where(&mut page, |e| {
        e["item"]["kind"] == "system"
            && e["item"]["text"]
                .as_str()
                .is_some_and(|t| t.contains("go after"))
    })
    .await;
    assert_eq!(
        line["item"]["text"],
        format!("ask's releases, reports and builds go after {after}")
    );
    assert!(
        store.release_dir("ask", "1.0.0").exists(),
        "nothing goes now"
    );
    agent.shutdown().await;
}

/// The agent factory's API (docs/agent-factory/spec/openapi.json): each operation answers
/// with the status codes its contract lists and a body that fits its schema, and nothing
/// works without the web UI's token (TM-11).
#[tokio::test]
async fn the_factory_api_answers_as_its_contract_says() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("solo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{"codex": {"source": "login"}}"#,
    )
    .unwrap();
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let contract: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("docs/agent-factory/spec/openapi.json"),
        )
        .unwrap(),
    )
    .unwrap();
    // Calls `method path` with `body`; asserts its status is `code`, one its contract
    // (operation `op` at `template`) lists, with a body that fits that response's schema.
    let call = |method: &'static str,
                path: String,
                template: &'static str,
                body: Option<Value>,
                code: u16| {
        let (host, contract) = (host.clone(), contract.clone());
        async move {
            let sent = body.map(|b| b.to_string());
            let got = request(port, method, &path, &host, Some(token), sent.as_deref()).await;
            assert_eq!(got.status, code, "{method} {path}: {}", got.body);
            let value = got.json();
            let response = &contract["paths"][template][method.to_ascii_lowercase()]["responses"]
                [code.to_string()];
            assert!(!response.is_null(), "{method} {template} lists no {code}");
            let response = match response["$ref"].as_str() {
                Some(r) => contract.pointer(r.strip_prefix('#').unwrap()).unwrap(),
                None => response,
            };
            let schema = &response["content"]["application/json"]["schema"];
            let wrong = proofkin::spec::contract_mismatches(&value, schema, &contract);
            assert!(
                wrong.is_empty(),
                "{method} {path} {code}: {wrong:?}\n{value:#}"
            );
            value
        }
    };

    // Nothing without the web UI's token.
    for (method, path) in [
        ("GET", "/api/factory/templates"),
        ("POST", "/api/factory/drafts"),
        ("GET", "/api/factory/drafts/x"),
        ("GET", "/api/factory/agents"),
        ("POST", "/api/factory/agents/x/evaluations"),
        ("GET", "/api/factory/evaluations/ev-20261124-091500-x"),
        ("DELETE", "/api/factory/evaluations/ev-20261124-091500-x"),
    ] {
        let got = request(port, method, path, &host, None, Some("{}")).await;
        assert_eq!(got.status, 401, "{method} {path}");
    }

    let templates = call(
        "GET",
        "/api/factory/templates".into(),
        "/api/factory/templates",
        None,
        200,
    )
    .await;
    assert!(
        templates["templates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "researcher")
    );
    let implementer = templates["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "implementer")
        .unwrap();
    assert_eq!(
        implementer["needs"],
        "needs a deploy folder whose test check runs node --test"
    );

    // Drafts: from a template (no model), refused when they can't be one.
    let drafts = "/api/factory/drafts";
    let started = call(
        "POST",
        drafts.into(),
        drafts,
        Some(serde_json::json!({ "template": "researcher", "name": "ask" })),
        202,
    )
    .await;
    assert_eq!(started, json!({ "name": "ask", "state": "drafting" }));
    let draft = ready_factory_draft(port, token, "ask").await;
    assert_eq!(draft["provenance"]["source"], "template");
    assert_eq!(
        draft["blueprint"]["model"]["providers"],
        serde_json::json!(["codex"])
    );
    assert_eq!(draft["problems"], serde_json::json!([]));
    // Its cases' files, from the template, are in its fixtures folder.
    let fixtures = dir.join("factory/agents/ask/fixtures");
    for file in ["README.md", "src/main.py", "config.ini"] {
        assert!(fixtures.join(file).is_file(), "{file}");
    }
    let taken = call(
        "POST",
        drafts.into(),
        drafts,
        Some(serde_json::json!({ "template": "researcher", "name": "ask" })),
        409,
    )
    .await;
    assert!(
        taken["error"]
            .as_str()
            .unwrap()
            .contains("'ask' is already"),
        "{taken}"
    );
    for (body, why) in [
        (
            serde_json::json!({ "name": "x", "description": "   " }),
            "the description is empty",
        ),
        (
            serde_json::json!({ "name": "x", "template": "nope" }),
            "there is no template 'nope'",
        ),
        (
            serde_json::json!({ "name": "x" }),
            "describe what the agent should do, or start from a template",
        ),
        (
            serde_json::json!({ "name": "../x", "template": "researcher" }),
            "can't name an agent",
        ),
    ] {
        let refused = call("POST", drafts.into(), drafts, Some(body), 400).await;
        assert!(
            refused["error"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }

    let one = "/api/factory/drafts/{name}";
    let got = call("GET", "/api/factory/drafts/ask".into(), one, None, 200).await;
    assert_eq!(got["blueprint"], draft["blueprint"]);
    call("GET", "/api/factory/drafts/nope".into(), one, None, 404).await;
    let mut blueprint = draft["blueprint"].clone();
    blueprint["title"] = "Asker".into();
    let saved = call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(blueprint.clone()),
        200,
    )
    .await;
    assert_eq!(
        (saved["passed"].clone(), saved["increases"].clone()),
        (true.into(), serde_json::json!([]))
    );
    let mut renamed = blueprint.clone();
    renamed["name"] = "other".into();
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(renamed),
        400,
    )
    .await;
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(serde_json::json!({ "name": "ask" })),
        400,
    )
    .await;
    let checked = call(
        "POST",
        "/api/factory/drafts/ask/check".into(),
        "/api/factory/drafts/{name}/check",
        Some(serde_json::json!({ "folders": ["nowhere"] })),
        200,
    )
    .await;
    assert_eq!(checked["passed"], false);
    assert!(
        checked["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["code"] == "unknown_folder"),
        "{checked}"
    );

    let agents = call(
        "GET",
        "/api/factory/agents".into(),
        "/api/factory/agents",
        None,
        200,
    )
    .await;
    assert_eq!(agents["agents"][0]["name"], "ask");
    assert_eq!(agents["agents"][0]["title"], "Asker");
    let shown = call(
        "GET",
        "/api/factory/agents/ask".into(),
        "/api/factory/agents/{name}",
        None,
        200,
    )
    .await;
    assert_eq!(shown["state"], "draft");
    assert_eq!(shown["candidates"][0]["provider"], "codex");
    call(
        "GET",
        "/api/factory/agents/nope".into(),
        "/api/factory/agents/{name}",
        None,
        404,
    )
    .await;
    assert_eq!(shown["watch_status"]["state"], "unwatched");
    assert_eq!(shown["monitoring"]["enabled"], false);

    // Failure monitoring: its budget impact first, and it stays off until confirmed.
    let monitoring = "/api/factory/agents/{name}/monitoring";
    let asked = call(
        "PUT",
        "/api/factory/agents/ask/monitoring".into(),
        monitoring,
        Some(serde_json::json!({ "enabled": true })),
        200,
    )
    .await;
    assert_eq!(
        (
            asked["enabled"].clone(),
            asked["confirm_needed"].clone(),
            asked["estimate"]["model_calls"].clone()
        ),
        (false.into(), true.into(), 0.into())
    );
    assert!(!dir.join("factory/agents/ask/monitoring.json").exists());
    // A confirm without the estimate it was shown only shows it.
    let unseen = call(
        "PUT",
        "/api/factory/agents/ask/monitoring".into(),
        monitoring,
        Some(serde_json::json!({ "enabled": true, "confirm": true })),
        200,
    )
    .await;
    assert_eq!(
        (unseen["enabled"].clone(), unseen["confirm_needed"].clone()),
        (false.into(), true.into())
    );
    assert!(!dir.join("factory/agents/ask/monitoring.json").exists());
    let on = call(
        "PUT",
        "/api/factory/agents/ask/monitoring".into(),
        monitoring,
        Some(serde_json::json!({
            "enabled": true,
            "confirm": true,
            "estimate": asked["estimate"].clone()
        })),
        200,
    )
    .await;
    assert_eq!(
        (on["enabled"].clone(), on["watch_status"]["state"].clone()),
        (true.into(), "watching".into())
    );
    let shown_on = call(
        "GET",
        "/api/factory/agents/ask".into(),
        "/api/factory/agents/{name}",
        None,
        200,
    )
    .await;
    assert_eq!(shown_on["monitoring"]["enabled"], true);
    assert_eq!(shown_on["monitoring"]["accepted"]["model_calls"], 0);
    let off = call(
        "PUT",
        "/api/factory/agents/ask/monitoring".into(),
        monitoring,
        Some(serde_json::json!({ "enabled": false })),
        200,
    )
    .await;
    assert_eq!(off["watch_status"]["state"], "unwatched");
    call(
        "PUT",
        "/api/factory/agents/nope/monitoring".into(),
        monitoring,
        Some(serde_json::json!({ "enabled": true })),
        404,
    )
    .await;

    // An evaluation: its estimate first, and nothing runs.
    let evaluations = "/api/factory/agents/{name}/evaluations";
    let estimate = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        200,
    )
    .await;
    assert_eq!(
        (
            estimate["cases"].clone(),
            estimate["repetitions"].clone(),
            estimate["candidates"].clone(),
            estimate["runs"].clone()
        ),
        (10.into(), 3.into(), 1.into(), 30.into())
    );
    let fewer = call("POST", "/api/factory/agents/ask/evaluations".into(), evaluations,
        Some(serde_json::json!({ "confirm": false, "repetitions": 1, "candidates": [{ "provider": "codex", "model": "gpt-5", "effort": "high" }] })), 200).await;
    assert_eq!(
        (
            fewer["runs"].clone(),
            fewer["candidate_routes"][0]["model"].clone()
        ),
        (10.into(), "gpt-5".into())
    );
    assert!(
        !home.path().join("solo-eval").exists(),
        "nothing ran: no evaluation worker"
    );
    call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false, "peer": "someone" })),
        400,
    )
    .await;
    call(
        "POST",
        "/api/factory/agents/nope/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        404,
    )
    .await;
    // Without a way to run its evaluation worker, it can't be confirmed.
    let refused = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": true })),
        409,
    )
    .await;
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("can't run your evaluation worker"),
        "{refused}"
    );
    // A suite that doesn't prove R2 is the request's problem; other errors the draft's.
    let mut unproven = blueprint.clone();
    unproven["evals"]["cases"]
        .as_array_mut()
        .unwrap()
        .retain(|c| c["requirement"] != "R2");
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(unproven),
        200,
    )
    .await;
    let invalid = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        400,
    )
    .await;
    assert!(
        invalid["error"].as_str().unwrap().contains("R2"),
        "{invalid}"
    );
    let mut broken = blueprint.clone();
    broken["skills"] = serde_json::json!(["no-such-skill"]);
    call(
        "PUT",
        "/api/factory/drafts/ask".into(),
        one,
        Some(broken),
        200,
    )
    .await;
    let errors = call(
        "POST",
        "/api/factory/agents/ask/evaluations".into(),
        evaluations,
        Some(serde_json::json!({ "confirm": false })),
        409,
    )
    .await;
    assert_eq!(
        errors["error"],
        "the draft has 1 error: fix it, then evaluate"
    );

    let id = "/api/factory/evaluations/{id}";
    call(
        "GET",
        "/api/factory/evaluations/ev-20261124-091500-ask".into(),
        id,
        None,
        404,
    )
    .await;
    call(
        "GET",
        "/api/factory/evaluations/not-an-id".into(),
        id,
        None,
        404,
    )
    .await;
    call(
        "DELETE",
        "/api/factory/evaluations/ev-20261124-091500-ask".into(),
        id,
        None,
        404,
    )
    .await;
    agent.shutdown().await;
}
