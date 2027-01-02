// The tests of linked repositories: connecting one, its fit, skill, plan conventions and
// development lessons, and its CI.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

/// A model that drafts a repository's skill when asked for one (`(draft N)` in the Nth), keeping
/// each draft's prompt and whether it ran read-only in an empty folder; it echoes other tasks.
#[derive(Default)]
struct RepoReader {
    drafts: Mutex<Vec<(String, bool)>>,
}

impl RepoReader {
    fn drafts(&self) -> Vec<(String, bool)> {
        self.drafts.lock().unwrap().clone()
    }
}

#[async_trait]
impl Executor for RepoReader {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        if !task.prompt.contains("## How to write the skill") {
            return Ok(Ran::new(format!("echo: {}", task.prompt), None));
        }
        let empty = std::fs::read_dir(&ctx.workspace)?.next().is_none();
        let n = {
            let mut drafts = self.drafts.lock().unwrap();
            drafts.push((task.prompt.clone(), ctx.access == Access::ReadOnly && empty));
            drafts.len()
        };
        Ok(Ran::new(
            format!(
                "Here it is.\n\n````markdown\n## Building and testing\nRun `make test` (draft {n}).\n````\n"
            ),
            None,
        ))
    }
}

/// What `owner`'s agent answers `boss`'s task in its folder app, whose step follows `skills`.
async fn app_task_output(boss: &Agent, owner: &Agent, skills: &[&str]) -> String {
    let mut task = LlmTask::new(Provider::Copilot, "Tell me about it").in_share("app");
    task.skills = skills.iter().map(|s| (*s).to_owned()).collect();
    let done = boss.delegate_verified(owner.id(), task).await.unwrap();
    assert!(done.ok && done.verified, "{done:?}");
    done.output
}

/// Learn this repository: the profile's model drafts a skill for a linked repository from its
/// docs and build files only (not its code), read-only in an empty folder. The draft is kept
/// for its owner to review and never used: the folder's tasks get no skill until the owner
/// saves one. The skill saved, as its owner edited it, goes with the folder's tasks, named by
/// its hash in their signed output, unless a task's step follows skills of its own (`skill=`).
/// Draft again starts from the saved skill, which stays in use until its owner saves again; a
/// draft can be discarded; the skill can also be committed as AGENTS.md on a new branch; an
/// empty skill is refused in the server's words; and Stop using takes it off the tasks.
#[tokio::test]
async fn a_drafted_repository_skill_is_used_only_once_its_owner_saves_it() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::repo_skill::FolderSkill;

    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    std::fs::write(
        repo.path().join("README.md"),
        "# App\nRun `make test` before you push.\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("Makefile"), "test:\n\tcargo test\n").unwrap();
    std::fs::create_dir(repo.path().join("src")).unwrap();
    std::fs::write(repo.path().join("src/main.rs"), "// SOURCE-CODE\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "app",
        ],
    );
    let dir = home.path().join("owner");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("profile.json"),
        r#"{"copilot": {"source": "token", "host": "github.com"}}"#,
    )
    .unwrap();
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let ((), shares) = profile
        .update_shares(|shares| shares.add("app", repo.path(), Access::ReadOnly).map(|_| ()))
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: shares.get("app").unwrap().path.clone(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();

    let reader = Arc::new(RepoReader::default());
    let executor: Arc<dyn Executor> = reader.clone();
    let boss_key = SecretKey::generate();
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        boss_key.public(),
        Access::ReadOnly,
    ));
    config.shares = shares;
    config.executor = Some(executor.clone());
    let (owner, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: profile.clone(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        owner.clone(),
        events,
        info,
        Some(executor),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let page = ChatPage {
        agent: owner.clone(),
        port,
        host: format!("127.0.0.1:{port}"),
        token: token.into(),
    };
    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config
        .trust
        .allow(signoff_peer_with("owner", owner.id(), Access::ReadOnly));
    let (boss, _boss_events) = Agent::bind(config).await.unwrap();
    boss.connect(owner.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the boss sees the owner's agent");
    let skill_of = |answer: &Value| answer["saved"]["text"].as_str().map(str::to_owned);

    // Nothing drafted or saved yet; a folder that isn't a linked repository has no skill.
    let shown = page.call("GET", "/api/repos/app/skill", None).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    assert_eq!(
        shown.json(),
        json!({
            "name": "app",
            "saved": null,
            "draft": null,
            "repository": { "skills": [], "left_out": [] },
        })
    );
    let unknown = page.call("GET", "/api/repos/nope/skill", None).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(unknown.json()["error"].is_string(), "{}", unknown.body);

    // The model reads the README and the Makefile, not the code, read-only in an empty folder.
    let drafted = page
        .call("POST", "/api/repos/app/skill/draft", Some(json!({})))
        .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(drafted["draft"]["files"], json!(["README.md", "Makefile"]));
    assert_eq!(
        drafted["draft"]["text"],
        "## Building and testing\nRun `make test` (draft 1)."
    );
    assert_eq!(drafted["saved"], Value::Null);
    let drafts = reader.drafts();
    assert_eq!(drafts.len(), 1);
    let (prompt, read_only) = &drafts[0];
    assert!(*read_only, "the draft ran read-only in an empty folder");
    assert!(
        prompt.contains("### README.md\n")
            && prompt.contains("Run `make test` before you push.")
            && prompt.contains("### Makefile\n")
            && prompt.contains("### The folder layout"),
        "{prompt}"
    );
    assert!(!prompt.contains("SOURCE-CODE"), "{prompt}");
    assert!(!prompt.contains("### src/main.rs"), "{prompt}");

    // An unsaved draft is never used: the folder's tasks get no skill.
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.starts_with("echo: Tell me about it"), "{output}");
    assert!(!output.contains("make test"), "{output}");
    assert!(!output.contains("**Skill**"), "{output}");
    let kept = page.call("GET", "/api/repos/app/skill", None).await.json();
    assert_eq!(kept["draft"]["text"], drafted["draft"]["text"]);
    assert_eq!(kept["saved"], Value::Null);
    assert!(
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .skill
            .is_none(),
        "a draft isn't kept with the share"
    );

    // Saved as its owner edited it: it goes with the folder's tasks, unless their step follows
    // skills of its own.
    let text = "## Building and testing\nRun `make check` before you finish.";
    let saved = page
        .call(
            "PUT",
            "/api/repos/app/skill",
            Some(json!({ "text": format!("\n{text}\n\n") })),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    assert_eq!(skill_of(&saved).as_deref(), Some(text));
    assert_eq!(saved["draft"], Value::Null);
    assert_eq!(saved["branch"], Value::Null);
    assert_eq!(
        profile
            .shares()
            .unwrap()
            .get("app")
            .unwrap()
            .skill
            .as_ref()
            .map(|s| s.text.as_str()),
        Some(text)
    );
    let summary = FolderSkill::new(text).unwrap().summary_line("app");
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(
        output.contains(&format!(
            "echo: Follow these instructions:\n\n\
             ### Skill: the repository's conventions (folder app)\n{text}\n\n---\nTell me about it"
        )),
        "{output}"
    );
    assert!(output.contains(summary.trim_end()), "{output}");
    let own = app_task_output(&boss, &owner, &["code-review"]).await;
    assert!(own.starts_with("echo: Tell me about it"), "{own}");
    assert!(
        !own.contains("make check") && !own.contains("**Skill**"),
        "{own}"
    );

    // Draft again starts from the saved skill, which stays in use until its owner saves again.
    let again = page
        .call("POST", "/api/repos/app/skill/draft", Some(json!({})))
        .await;
    assert_eq!(again.status, 200, "{}", again.body);
    let again = again.json();
    assert_eq!(again["draft"]["refresh"], true);
    assert_eq!(
        again["draft"]["text"],
        "## Building and testing\nRun `make test` (draft 2)."
    );
    assert_eq!(skill_of(&again).as_deref(), Some(text));
    let drafts = reader.drafts();
    let (prompt, read_only) = &drafts[1];
    assert!(*read_only);
    assert!(
        prompt.contains("### The skill its owner saved before") && prompt.contains(text),
        "{prompt}"
    );
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.contains(text), "{output}");
    assert!(!output.contains("(draft 2)"), "{output}");
    let discarded = page
        .call("DELETE", "/api/repos/app/skill/draft", None)
        .await;
    assert_eq!(discarded.status, 200, "{}", discarded.body);
    let discarded = discarded.json();
    assert_eq!(discarded["draft"], Value::Null);
    assert_eq!(skill_of(&discarded).as_deref(), Some(text));

    // Also committed as AGENTS.md, on a new branch for a pull request.
    let committed = page
        .call(
            "PUT",
            "/api/repos/app/skill",
            Some(json!({ "text": text, "agents_md": true })),
        )
        .await;
    assert_eq!(committed.status, 200, "{}", committed.body);
    let committed = committed.json();
    let branch = committed["branch"].as_str().unwrap().to_owned();
    assert!(branch.starts_with("p2p/owner/agents-md-"), "{branch}");
    assert_eq!(committed["saved"]["agents_md"], branch.as_str());
    assert_eq!(committed["unchanged"], false);
    let shown = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["show", &format!("{branch}:AGENTS.md")])
        .output()
        .unwrap();
    assert!(shown.status.success(), "{shown:?}");
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).replace("\r\n", "\n"),
        format!("{text}\n")
    );

    // An empty skill is refused in the server's words, and keeps the one saved.
    let empty = page
        .call(
            "PUT",
            "/api/repos/app/skill",
            Some(json!({ "text": "  \n" })),
        )
        .await;
    assert_eq!(empty.status, 400, "{}", empty.body);
    assert_eq!(
        empty.json()["error"],
        "the skill is empty: write it, or stop using it"
    );
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.contains(text), "{output}");

    // Stop using: the folder's tasks get no skill again.
    let stopped = page.call("DELETE", "/api/repos/app/skill", None).await;
    assert_eq!(stopped.status, 200, "{}", stopped.body);
    assert_eq!(stopped.json()["saved"], Value::Null);
    let output = app_task_output(&boss, &owner, &[]).await;
    assert!(output.starts_with("echo: Tell me about it"), "{output}");
    assert!(!output.contains("**Skill**"), "{output}");

    // The repository's own skill: listed as its clone has it, drafted from its file with its
    // front matter kept, and proposed by pull request, which says first what is wrong with it.
    let kept = "---\nname: app-dev\ndescription: How to change app\n---\nRun `make old`.\n";
    std::fs::create_dir_all(repo.path().join(".proofkin/skills")).unwrap();
    std::fs::write(repo.path().join(".proofkin/skills/app-dev.md"), kept).unwrap();
    let listed = page.call("GET", "/api/repos/app/skill", None).await.json();
    assert_eq!(
        listed["repository"],
        json!({
            "skills": [{ "name": "app-dev", "file": ".proofkin/skills/app-dev.md", "text": kept }],
            "left_out": [],
        })
    );
    let drafted = page
        .call(
            "POST",
            "/api/repos/app/skill/draft",
            Some(json!({ "repository": "app-dev" })),
        )
        .await;
    assert_eq!(drafted.status, 200, "{}", drafted.body);
    let drafted = drafted.json();
    assert_eq!(
        drafted["draft"]["text"],
        "---\nname: app-dev\ndescription: How to change app\n---\n\n\
         ## Building and testing\nRun `make test` (draft 3)."
    );
    assert_eq!(drafted["draft"]["repository"], "app-dev");
    assert_eq!(drafted["draft"]["updates"], ".proofkin/skills/app-dev.md");
    let drafts = reader.drafts();
    let (prompt, read_only) = &drafts[2];
    assert!(*read_only);
    assert!(
        prompt.contains("### The skill the repository keeps (.proofkin/skills/app-dev.md)")
            && prompt.contains("Run `make old`."),
        "{prompt}"
    );
    let unusable = page
        .call(
            "POST",
            "/api/repos/app/skill/draft",
            Some(json!({ "repository": "../app" })),
        )
        .await;
    assert_eq!(unusable.status, 400, "{}", unusable.body);
    assert_eq!(
        reader.drafts().len(),
        3,
        "no model drafts for a name that can't be one"
    );
    let propose = |text: &str| {
        let body = json!({ "text": text, "repository": "app-dev" });
        page.call("POST", "/api/repos/app/skill/pull-request", Some(body))
    };
    let other = propose("---\nname: other\n---\nRun it.").await;
    assert_eq!(other.status, 400, "{}", other.body);
    assert_eq!(
        other.json()["error"],
        "its front matter names the skill 'other', not 'app-dev'"
    );
    let unsigned = propose(drafted["draft"]["text"].as_str().unwrap()).await;
    assert_eq!(unsigned.status, 400, "{}", unsigned.body);
    assert!(
        unsigned.json()["error"]
            .as_str()
            .unwrap()
            .starts_with("profile 'owner' is not signed in to GitHub"),
        "{}",
        unsigned.body
    );
    let kept_draft = page.call("GET", "/api/repos/app/skill", None).await.json();
    assert_eq!(kept_draft["draft"]["text"], drafted["draft"]["text"]);
    assert_eq!(kept_draft["saved"], Value::Null, "the folder saves nothing");
    boss.shutdown().await;
    owner.shutdown().await;
}

/// Learn this repository's dialog drafts and proposes the repository's own skill: "Where the
/// skill goes" picks the folder (as before) or the repository, whose skill name says whether
/// the pull request updates the file the repository keeps it in or adds
/// `.proofkin/skills/<name>.md`; the box gets what that place has, unless its owner typed in
/// it, and the diff compares with it; Draft drafts the skill named, and a draft for it picks
/// the repository when the dialog opens; Open the pull request sends the text and the name,
/// says "Opening…" meanwhile, shows a refusal inline in the server's words keeping the text,
/// and closes once it opened; a name that can't be one is refused before anything is sent
/// (tests/repo_skill.test.cjs, run in node).
#[test]
fn learn_this_repository_drafts_the_repositorys_skill_and_opens_its_pull_request() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repo_skill.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Learn this repository tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1550: the GitHub card's Lessons on a linked repository shows its development lessons
/// as GET /api/repos/{name}/lessons answers: those waiting (and what they wait for), those in
/// the open lessons pull request, linked to it in a new tab, and those rejected (where and
/// why, linked only when its address is a web address), each with its evidence (pull request,
/// round and commit). Lesson text and evidence show as plain text, never markup or Markdown.
/// The switch, named by its setting, reads out its state, why and what each choice does; it
/// sends PUT with the other state, says "Saving…" while disabled, shows a refusal inline in
/// the server's words keeping its state, and a toast once the dialog is closed. Loading says
/// so, a failed load shows the server's words, an empty list says what fills it, and Escape
/// or Close goes back to the button. Issue #2462: its merge setting, labeled above with its
/// hint below, sends PUT with the mode picked, says "Saving…" while disabled, and shows a
/// refusal inline going back to what is saved; the open pull request says why its merge waits.
/// Issue #2889: its repair setting (Automatic, Ask me or Off) does the same with PUT repairs.
/// Issue #3995: while its repair waits for its owner, the pull request's row and worker picker
/// name Address now… first and marking a peer yours second, and say no worker can repair it only
/// when none can run even a confirmed round; right after Approve merge…, the row says only that
/// it is approved, at that commit. Issue #4460: a compaction's row says why the boss doesn't
/// follow it, with Follow it only when its branch is this boss's; then it says the boss follows
/// it, or why it can't. Issue #4732: the dialog says how many attempts to make room in the
/// development skill failed, the last reason and when the next may start, and nothing when none
/// failed (tests/repo_lessons.test.cjs, run in node).
#[test]
fn a_linked_repositorys_development_lessons_show_by_state_with_their_evidence_and_their_switch() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repo_lessons.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the development lessons tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1396: Connect a repository in the web UI. A URL's accounts are the ones the agent
/// offers for its host (a host it doesn't take is refused inline, in the server's words), with the
/// account the repository keeps offered first; a submit before they show connects nothing. The
/// account is connected with its secret beside it, then each stage (clone, checks, skill, CI,
/// first plan) says what it found and waits for the OK: the checks' OK saves just the checks
/// kept, as edited, a refusal keeps them, a skipped or unconfirmed stage sends nothing that
/// changes anything, and a failed stage can be tried again. An Azure DevOps URL offers the
/// Azure CLI's signed-in account or a token, and connects with the one picked. Its CI stage
/// (#1894) asks before adding the starter pipeline the account may add, shows its YAML, and links
/// to it once added; Skip adds nothing; when the account may not, it says why and offers nothing.
/// Its checks stage shows the repository's git hook setups as one line (#2523): those it has,
/// none, or that they couldn't be read (tests/repo_connect.test.cjs, run in node).
#[test]
fn connect_a_repository_offers_its_hosts_accounts_and_changes_only_what_each_stage_is_confirmed_for()
 {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repo_connect.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Connect a repository tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1893: Connect a repository's last stage shows the fit report of
/// `GET /api/repos/{folder}/fit` for the folder the clone stage found: a row each for Host,
/// Tracker, CI, Merge rules and Workers, in order, with its status in words (Works fully, Works
/// partly, Needs a person or Missing) beside its colour, why, and its fix with a link to the doc
/// or the setting. It sends nothing that changes anything, Close works while it loads, and a
/// report that can't be loaded is said inline in the server's words while Connect still finishes
/// (tests/repo_fit_stage.test.cjs, run in node).
#[test]
fn connect_a_repositorys_last_stage_shows_each_fit_row_with_its_status_in_words_and_its_fix() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/repo_fit_stage.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the fit report stage's tests");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #1153: a shared folder whose linked repository has no CI workflow says so, and Add CI
/// offers the workflow that runs the folder's checks with its stack's toolchain, saying what
/// the owner confirms before anything is pushed; once the repository has a workflow, nothing
/// is offered. The owner may let the boss merge the folder's pull requests there on this
/// agent's checks: off by default, kept when left out, and cleared when the folder stops
/// taking pull request steps.
#[tokio::test]
async fn a_linked_repository_without_ci_is_offered_add_ci_and_merging_on_this_agents_checks() {
    use proofkin::github::{Repo, RepoStore};

    async fn shown(page: &ChatPage) -> Value {
        let state = page.call("GET", "/api/state", None).await.json();
        let app = state["me"]["shares"]
            .as_array()
            .and_then(|shares| shares.iter().find(|s| s["name"] == "app"))
            .cloned();
        app.unwrap_or_else(|| panic!("no folder app in {state}"))
    }
    async fn pull_requests(page: &ChatPage, body: Value) -> Value {
        let set = page
            .call("PUT", "/api/shares/app/pull-requests", Some(body))
            .await;
        assert_eq!(set.status, 200, "{}", set.body);
        set.json()
    }

    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    std::fs::write(repo.path().join("package.json"), "{\"name\": \"app\"}\n").unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let checks: std::collections::BTreeMap<String, String> =
        [("test".to_owned(), "npm test".to_owned())].into();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add_with("app", repo.path(), Access::Full, checks.clone(), true)?;
            Ok(())
        })
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: shares.get("app").unwrap().path.clone(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    agent.set_shares(shares);
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };

    // No workflow: the folder says so, and Add CI offers one that runs its checks.
    assert_eq!(shown(&page).await["no_ci"], true);
    let offered = page.call("GET", "/api/repos/app/add-ci", None).await;
    assert_eq!(offered.status, 200, "{}", offered.body);
    let offered = offered.json();
    let offer = &offered["offer"];
    assert_eq!(offer["path"], ".github/workflows/proofkin-checks.yml");
    assert_eq!(offer["runs_on"], "ubuntu-latest");
    assert_eq!(offer["toolchains"], json!(["Node.js"]));
    assert_eq!(offer["checks"], json!({ "test": "npm test" }));
    let workflow = offer["workflow"].as_str().unwrap();
    for text in [
        "    branches: [\"main\", \"proofkin/queue/**\"]\n  pull_request:\n",
        "      - uses: actions/setup-node@v4\n",
        "node-version: lts/*\n",
        "        run: |\n          npm test\n",
    ] {
        assert!(workflow.contains(text), "missing {text:?} in {workflow}");
    }
    let summary = offered["summary"].as_str().unwrap();
    assert!(
        summary.starts_with("'app' has no CI workflow. Add CI opens a pull request that adds")
            && summary.contains("runs the checks test on pull requests"),
        "{summary}"
    );
    // Asking writes nothing.
    assert!(!repo.path().join(".github").exists());

    // Merging on this agent's checks is off by default ...
    let on = pull_requests(&page, json!({ "on": true })).await;
    assert_eq!(on["merge_without_ci"], false, "{on}");
    // ... until the owner opts in, which stays when left out ...
    let opt_in = json!({ "on": true, "merge_without_ci": true });
    let opted = pull_requests(&page, opt_in).await;
    assert_eq!(opted["merge_without_ci"], true, "{opted}");
    let kept = pull_requests(&page, json!({ "on": true, "approval": true })).await;
    assert_eq!(kept["merge_without_ci"], true, "{kept}");
    assert_eq!(shown(&page).await["merge_without_ci"], true);
    // ... and goes with the folder's pull request steps.
    let off = pull_requests(&page, json!({ "on": false })).await;
    assert_eq!(off["merge_without_ci"], false, "{off}");
    assert!(shown(&page).await.get("merge_without_ci").is_none());
    let saved = profile.shares().unwrap();
    assert!(!saved.get("app").unwrap().merge_without_ci);

    // With a workflow, nothing is offered.
    let workflows = repo.path().join(".github").join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(workflows.join("ci.yml"), "on: push\n").unwrap();
    assert_eq!(shown(&page).await["no_ci"], false);
    let none = page.call("GET", "/api/repos/app/add-ci", None).await;
    assert_eq!(none.status, 200, "{}", none.body);
    assert_eq!(none.json(), json!({ "offer": null, "summary": null }));
    // A folder that isn't a linked repository is refused in the server's words.
    let unknown = page.call("GET", "/api/repos/nope/add-ci", None).await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    assert!(
        unknown.json()["error"]
            .as_str()
            .unwrap()
            .contains("no linked repository 'nope'"),
        "{}",
        unknown.body
    );
    page.agent.shutdown().await;
}

/// #1893: GET /api/repos/{name}/fit answers the fit report of a linked repository, its five
/// rows from what Connect and doctor kept, and `proofkin repo show` prints the same rows.
/// Neither changes anything; a folder that isn't a linked repository is refused in the
/// server's words.
#[tokio::test]
async fn the_fit_report_of_a_linked_repository_is_served_and_printed_without_changing_anything() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::repo_account::RepoRef;
    use proofkin::repo_fit::{CiSeen, RulesSeen};

    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let (agent, port, token) = ui_of(&profiles, "owner").await;
    let profile = Profile::open_in(&profiles, "owner").unwrap();
    profile.save().unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: home.path().join("app"),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let repo = RepoRef {
        host: "github.com".into(),
        slug: "acme/app".into(),
    };
    // Connect's CI stage found no workflow; doctor read 2 required reviewers.
    proofkin::repo_fit::keep_ci(&profile.dir, &repo, CiSeen::default(), None).unwrap();
    let rules = RulesSeen {
        branch: "main".into(),
        reviewers: 2,
        ..RulesSeen::default()
    };
    proofkin::repo_fit::keep_rules(&profile.dir, &repo, rules).unwrap();
    let kept = std::fs::read(proofkin::repo_fit::Saved::path(&profile.dir)).unwrap();
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };

    let fit = page.call("GET", "/api/repos/app/fit", None).await;
    assert_eq!(fit.status, 200, "{}", fit.body);
    let fit = fit.json();
    assert_eq!(fit["folder"], "app");
    assert_eq!(fit["repo"], "github.com/acme/app");
    assert_eq!(fit["url"], "https://github.com/acme/app");
    let rows: Vec<(&str, &str)> = fit["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["area"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(
        rows,
        [
            ("host", "works_fully"),
            ("tracker", "missing"),
            ("ci", "missing"),
            ("merge_rules", "needs_a_person"),
            ("workers", "missing"),
        ]
    );
    let merge = &fit["rows"][3];
    assert_eq!(merge["title"], "Merge rules");
    assert_eq!(merge["status_label"], "Needs a person");
    assert_eq!(
        merge["why"],
        "2 required reviewers: pull requests wait for people"
    );
    assert_eq!(
        merge["fix"]["link"],
        "https://github.com/acme/app/settings/rules"
    );
    assert_eq!(fit["rows"][0]["fix"], Value::Null);

    let unknown = page.call("GET", "/api/repos/nope/fit", None).await;
    assert_eq!(unknown.status, 400, "{}", unknown.body);
    assert!(
        unknown.json()["error"]
            .as_str()
            .unwrap()
            .contains("there is no linked repository 'nope'"),
        "{}",
        unknown.body
    );
    page.agent.shutdown().await;

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["repo", "show", "app", "--profile", "owner"])
        .env("PROOFKIN_HOME", home.path())
        .env("PROOFKIN_SECRET_STORE", "file")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert!(
        out.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(lines[0], "app (github.com/acme/app):");
    assert!(
        lines[1].starts_with("  Host         Works fully     GitHub (github.com)"),
        "{said}"
    );
    assert!(
        lines.contains(
            &"  Merge rules  Needs a person  2 required reviewers: pull requests wait for people"
        ),
        "{said}"
    );
    assert!(
        said.contains("fix: Add CI: proofkin repo add-ci app, or let the boss merge"),
        "{said}"
    );
    assert_eq!(
        std::fs::read(proofkin::repo_fit::Saved::path(&profile.dir)).unwrap(),
        kept,
        "showing the report changed what was kept"
    );
}

/// Get started's Set up more reads whether a linked folder's repository keeps plan
/// conventions from the agent's state: none, kept, with why each key left out is, or a file the
/// drafter leaves out, with why.
/// A shared folder that isn't a linked repository says nothing of them.
#[tokio::test]
async fn a_linked_folders_state_says_whether_its_repository_keeps_plan_conventions() {
    use proofkin::github::{Repo, RepoStore};

    async fn folder(page: &ChatPage, name: &str) -> Value {
        let state = page.call("GET", "/api/state", None).await.json();
        let found = state["me"]["shares"]
            .as_array()
            .and_then(|shares| shares.iter().find(|s| s["name"] == name))
            .cloned();
        found.unwrap_or_else(|| panic!("no folder {name} in {state}"))
    }

    let home = tempfile::tempdir().unwrap();
    let repo = git_repo();
    let other = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    let (_, shares) = profile
        .update_shares(|shares| {
            shares.add_with("app", repo.path(), Access::Full, Default::default(), true)?;
            shares.add_with(
                "notes",
                other.path(),
                Access::Full,
                Default::default(),
                false,
            )?;
            Ok(())
        })
        .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: shares.get("app").unwrap().path.clone(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    agent.set_shares(shares);
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };

    assert_eq!(
        folder(&page, "app").await["plan_conventions"],
        json!({ "kept": false })
    );
    assert!(
        folder(&page, "notes")
            .await
            .get("plan_conventions")
            .is_none()
    );

    let file = repo.path().join(".proofkin").join("plan-conventions.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "---\nverify: test, lint\ncolour: blue\nsquad: a b\n---\n- One area a step.\n",
    )
    .unwrap();
    let kept = folder(&page, "app").await["plan_conventions"].clone();
    assert_eq!(kept["kept"], true, "{kept}");
    let skipped = kept["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 2, "{kept}");
    for (note, why) in skipped.iter().zip([
        "`colour:` isn't known to this agent",
        "squad: \"a b\" isn't a squad's name",
    ]) {
        let note = note.as_str().unwrap();
        assert!(note.starts_with(why), "{note}");
        assert!(note.ends_with(": it is left out"), "{note}");
    }
    // The conventions it keeps give the folder's defaults (#2551).
    assert_eq!(
        folder(&page, "app").await["conventions"],
        json!({ "squad": null, "verify": ["test", "lint"], "checks": null })
    );
    assert!(folder(&page, "notes").await.get("conventions").is_none());

    std::fs::write(&file, "---\nverify: test, lint\n---\n").unwrap();
    assert_eq!(
        folder(&page, "app").await["plan_conventions"],
        json!({ "kept": true })
    );

    std::fs::write(&file, "---\nchecks: sometimes\n---\n").unwrap();
    let left_out = folder(&page, "app").await["plan_conventions"].clone();
    assert_eq!(left_out["kept"], false, "{left_out}");
    assert!(folder(&page, "app").await.get("conventions").is_none());
    assert!(
        left_out["error"]
            .as_str()
            .unwrap()
            .contains("checks: takes local, ci or auto"),
        "{left_out}"
    );
    page.agent.shutdown().await;
}

/// Issue #1550: the web API lists a linked repository's development lessons with their
/// state, and reads and sets their switch: on by default, with no lessons yet. Its owner turns
/// them off and on again with the token the other repository settings take, and each change
/// is audited with who made it and where; a request without the token, a folder that isn't a
/// linked repository and a body that isn't a switch are refused in the server's words.
#[tokio::test]
async fn a_linked_repositorys_development_lessons_are_listed_and_switched_through_the_api() {
    use proofkin::github::{Repo, RepoStore};

    let home = tempfile::tempdir().unwrap();
    let clone = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let profile = Profile::open_in(home.path(), "owner").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.path().to_path_buf(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };
    let listed = |on: bool| {
        json!({
            "name": "app",
            "repository": "acme/app",
            "on": on,
            "merge": "ask",
            "repairs": "automatic",
            "skills": false,
            "pull_request": null,
            "lessons": [],
        })
    };

    let shown = page.call("GET", "/api/repos/app/lessons", None).await;
    assert_eq!(shown.status, 200, "{}", shown.body);
    assert_eq!(shown.json(), listed(true));
    let anonymous = request(
        port,
        "GET",
        "/api/repos/app/lessons",
        &page.host,
        None,
        None,
    )
    .await;
    assert_eq!(anonymous.status, 401, "{}", anonymous.body);
    let unknown = page.call("GET", "/api/repos/nope/lessons", None).await;
    assert_eq!(unknown.status, 404, "{}", unknown.body);
    assert!(unknown.json()["error"].is_string(), "{}", unknown.body);
    let bad = page
        .call(
            "PUT",
            "/api/repos/app/lessons",
            Some(json!({ "on": "yes" })),
        )
        .await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert!(bad.json()["error"].is_string(), "{}", bad.body);

    let off = page
        .call(
            "PUT",
            "/api/repos/app/lessons",
            Some(json!({ "on": false })),
        )
        .await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert_eq!(off.json(), listed(false));
    let shown = page.call("GET", "/api/repos/app/lessons", None).await;
    assert_eq!(shown.json(), listed(false));
    let on = page
        .call("PUT", "/api/repos/app/lessons", Some(json!({ "on": true })))
        .await;
    assert_eq!(on.json(), listed(true));
    let audited: Vec<_> = AuditLog::read(&profile.audit_path(), 10)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.peer, entry.origin))
        .collect();
    let by = |what: &str| {
        (
            "owner".to_owned(),
            Some(format!(
                "development lessons of acme/app turned {what} by owner from the web UI"
            )),
        )
    };
    assert_eq!(audited, [by("off"), by("on")]);
    page.agent.shutdown().await;
}

/// Issue #2462: a linked repository's lessons merge setting is ask by default, and its owner
/// sets it through the web API and the command line, each change audited with who made it and
/// where. A body that says neither on nor merge, or a mode that isn't one, is refused in the
/// server's words; approving a merge the boss hasn't asked for, or holding a lessons pull
/// request that isn't open, is refused too; and the Merging card's list of open lessons pull
/// requests answers empty when none is open.
#[tokio::test]
async fn a_linked_repositorys_lessons_merge_setting_is_set_through_the_api_and_the_command_line() {
    use proofkin::github::{Repo, RepoStore};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("profiles");
    let clone = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(&home, "owner").await;
    let profile = Profile::open_in(&home, "owner").unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.path().to_path_buf(),
            branch: "main".into(),
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let page = ChatPage {
        agent,
        port,
        host: format!("127.0.0.1:{port}"),
        token,
    };

    let shown = page.call("GET", "/api/repos/app/lessons", None).await;
    assert_eq!(shown.json()["merge"], "ask", "{}", shown.body);
    for body in [json!({}), json!({ "merge": "sometimes" })] {
        let bad = page.call("PUT", "/api/repos/app/lessons", Some(body)).await;
        assert_eq!(bad.status, 400, "{}", bad.body);
        assert!(bad.json()["error"].is_string(), "{}", bad.body);
    }
    let off = page
        .call(
            "PUT",
            "/api/repos/app/lessons",
            Some(json!({ "merge": "off" })),
        )
        .await;
    assert_eq!(off.status, 200, "{}", off.body);
    assert_eq!(off.json()["merge"], "off", "{}", off.body);
    assert_eq!(off.json()["on"], true, "{}", off.body);
    let approve = page
        .call(
            "POST",
            "/api/repos/app/lessons/approve",
            Some(json!({ "head": "a1".repeat(20) })),
        )
        .await;
    assert_eq!(approve.status, 409, "{}", approve.body);
    assert_eq!(
        approve.json()["error"],
        "no lessons pull request of acme/app asks for its merge to be approved"
    );
    let hold = page
        .call(
            "PUT",
            "/api/repos/app/lessons/hold",
            Some(json!({ "held": true })),
        )
        .await;
    assert_eq!(hold.status, 409, "{}", hold.body);
    assert_eq!(
        hold.json()["error"],
        "acme/app has no lessons pull request open"
    );
    let pulls = page.call("GET", "/api/lessons/pulls", None).await;
    assert_eq!(pulls.status, 200, "{}", pulls.body);
    assert_eq!(
        pulls.json(),
        json!({ "pulls": [], "repair": { "rounds": 5, "tries": 2 } })
    );
    page.agent.shutdown().await;

    let proofkin = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(args)
            .args(["--repo", "app", "--profile", "owner"])
            .env("PROOFKIN_HOME", root.path())
            .env("PROOFKIN_SECRET_STORE", "file")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.success(), said, err)
    };
    let (ok, said, err) = proofkin(&["repo", "lessons", "merge", "auto"]);
    assert!(ok, "{said}{err}");
    assert_eq!(
        said.trim(),
        "profile 'owner': development lessons merge of acme/app is auto: the boss merges a ready \
         lessons pull request once it has been ready for an hour, unless you hold or close it"
    );
    let (ok, said, err) = proofkin(&["repo", "lessons"]);
    assert!(ok, "{said}{err}");
    assert!(
        said.starts_with("development lessons of acme/app: on, merge auto\n"),
        "{said}"
    );
    let (ok, _, err) = proofkin(&["repo", "lessons", "merge"]);
    assert!(!ok && err.contains("<MODE>"), "{err}");
    let (ok, _, err) = proofkin(&["repo", "lessons", "on", "ask"]);
    assert!(
        !ok && err.contains("only merge takes auto, ask or off"),
        "{err}"
    );

    let set: Vec<String> = AuditLog::read(&profile.audit_path(), 10)
        .unwrap()
        .into_iter()
        .filter_map(|entry| entry.origin)
        .collect();
    assert_eq!(
        set,
        [
            "development lessons merge of acme/app set to off by owner from the web UI",
            "development lessons merge of acme/app set to auto by owner from the command line",
        ]
    );
}
