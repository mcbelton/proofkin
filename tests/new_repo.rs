//! New repository (#1155) against a fake GitHub: a fake `gh` (tests/fixtures/new_repo_gh.cjs)
//! answers GitHub's REST calls and makes each repository a bare Git repository under its
//! folder, where this test's Git configuration sends https://github.com/. Each test runs in
//! its own process, so the fake and its state are its own.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use proofkin::github::RepoStore;
use proofkin::idea::{Idea, Ideas, NewFlow};
use proofkin::profile::GithubAuth;
use proofkin::repo_access::{Own, Permissions, RepoAccess, RepoPermission};
use proofkin::repo_new::{
    self, CI_WORKFLOW, LinkAsk, LinkOnPeer, Linked, NewRepo, STARTERS, Starter, anywhere,
};
use proofkin::trust::GithubAccount;
use proofkin::ui::{self, UiInfo};
use proofkin::workers::{self, WorkerSpec};
use proofkin::{
    Access, Agent, AgentConfig, EndpointAddr, Executor, LlmTask, Network, Profile, Provider, Ran,
    SecretKey, TaskContext, TrustedPeer,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn with_fake_github(test: &str, run: impl AsyncFnOnce(&Path)) {
    const DIR: &str = "PROOFKIN_TEST_NEW_REPO_DIR";
    if let Some(dir) = std::env::var_os(DIR) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(Path::new(&dir)));
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let script = dir.join("fake-gh.cjs");
    fs::write(&script, include_str!("fixtures/new_repo_gh.cjs")).unwrap();
    let fake = dir.join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    let launcher = if cfg!(windows) {
        format!("@echo off\r\nnode \"{}\" %*\r\n", script.display())
    } else {
        format!("#!/bin/sh\nexec node '{}' \"$@\"\n", script.display())
    };
    fs::write(&fake, launcher).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let git_config = dir.join("test.gitconfig");
    let remotes = format!("{}/", dir.join("remotes").display());
    let status = Command::new("git")
        .args(["config", "--file"])
        .arg(&git_config)
        .args([&format!("url.{remotes}.insteadOf"), "https://github.com/"])
        .status()
        .unwrap();
    assert!(status.success());
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(DIR, dir)
        .env("PROOFKIN_GH", &fake)
        .env("PROOFKIN_TEST_GH_LOCKS", dir.join("gh-locks"))
        .env("PROOFKIN_HOME", dir.join("home"))
        .env("PROOFKIN_SECRET_STORE", "file")
        .env("GIT_CONFIG_GLOBAL", &git_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// Profile `owner`, signed in to the fake GitHub as `octo`.
fn owner(dir: &Path) -> Profile {
    let mut owner = Profile::open_in(&dir.join("profiles"), "owner").unwrap();
    owner.config.github = Some(GithubAuth::Gh {
        user: "octo".into(),
        host: "github.com".into(),
    });
    owner.save().unwrap();
    owner
}

/// `owner`'s digital worker `name`, on its allowlist.
fn worker(owner: &Profile, name: &str) -> Profile {
    let created = workers::create(
        owner,
        EndpointAddr::new(owner.identity().unwrap().public()),
        &owner.trust().unwrap(),
        &WorkerSpec {
            name: name.to_owned(),
            ..WorkerSpec::default()
        },
    )
    .unwrap();
    owner
        .update_trust(|trust| {
            trust.allow(created.entry);
            Ok(())
        })
        .unwrap();
    created.worker
}

fn new_repo(name: &str, starter: Starter) -> NewRepo {
    NewRepo {
        name: name.to_owned(),
        private: true,
        starter,
        ..NewRepo::default()
    }
}

fn calls(dir: &Path) -> String {
    fs::read_to_string(dir.join("calls.log")).unwrap_or_default()
}

fn requests(dir: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(dir.join("made.json")).unwrap()).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn remote(dir: &Path, slug: &str) -> PathBuf {
    dir.join("remotes").join(format!("{slug}.git"))
}

/// From each starter, `repo create` makes a private repository with the profile's account,
/// pushes the starter as its first commit on main (its files, its README naming its checks
/// and, for a stack, a CI workflow running them), and links it as a folder whose checks
/// are the starter's.
#[test]
fn every_starter_makes_a_repository_seeded_and_linked_with_its_checks() {
    with_fake_github(
        "every_starter_makes_a_repository_seeded_and_linked_with_its_checks",
        async |dir| {
            let owner = owner(dir);
            for starter in STARTERS {
                let name = format!("app-{}", starter.id());
                let wanted = new_repo(&name, starter);
                let planned = repo_new::plan(&owner, &wanted).await.unwrap();
                assert_eq!(planned.slug, format!("octo/{name}"));
                assert!(planned.summary.contains("private"), "{}", planned.summary);
                assert!(
                    !remote(dir, &planned.slug).exists(),
                    "the plan made nothing"
                );
                let made = repo_new::create(&owner, &wanted, Access::WorkspaceWrite, None)
                    .await
                    .unwrap();
                assert_eq!(made.slug, format!("octo/{name}"));
                assert_eq!(made.url, format!("https://github.com/octo/{name}"));
                assert_eq!(made.folder, name);
                assert_eq!(made.branch, "main");
                assert_eq!(made.checks, starter.checks(), "{starter:?}");

                // The first commit is on GitHub's main, by the account.
                let bare = remote(dir, &made.slug);
                let log = git(&bare, &["log", "--format=%an %s", "main"]);
                assert_eq!(log.lines().count(), 1, "{log}");
                assert!(log.starts_with("octo Start "), "{log}");

                // The clone the folder shares has the starter's files.
                for (path, text) in starter.files("github.com", "octo", &name) {
                    let got = fs::read_to_string(made.path.join(&path)).unwrap();
                    assert_eq!(got.replace("\r\n", "\n"), text, "{starter:?} {path}");
                }
                let readme = fs::read_to_string(made.path.join("README.md")).unwrap();
                assert!(readme.starts_with(&format!("# {name}\n")), "{readme}");
                let ci = made.path.join(CI_WORKFLOW);
                if starter == Starter::Empty {
                    assert!(made.checks.is_empty());
                    assert!(!ci.exists(), "the empty starter has no CI");
                    assert!(!made.path.join("LICENSE").exists());
                } else {
                    let ci = fs::read_to_string(ci).unwrap();
                    for (check, command) in starter.checks_for(false) {
                        assert!(
                            ci.contains(&format!("run: {command}")),
                            "{starter:?} {check}"
                        );
                        assert!(readme.contains(&format!("`{check}`")), "{readme}");
                    }
                }

                // Linked: the folder is shared with the starter's checks, in worktrees.
                let shares = owner.shares().unwrap();
                let share = shares.get(&name).unwrap();
                assert_eq!(share.checks, starter.checks(), "{starter:?}");
                assert!(share.worktrees);
                assert_eq!(share.max_access, Access::WorkspaceWrite);
                let repos = RepoStore::load(&owner.repos_path()).unwrap();
                assert!(
                    repos
                        .repos
                        .iter()
                        .any(|r| r.name == name && r.slug == made.slug)
                );
            }
            let requests = requests(dir);
            let requests = requests.as_array().unwrap();
            assert_eq!(requests.len(), STARTERS.len());
            for request in requests {
                assert_eq!(request["endpoint"], "user/repos");
                assert_eq!(request["private"], true);
                assert_eq!(request["auto_init"], false);
            }
        },
    );
}

/// A public repository owned by an organization is made there, with the license the
/// owner picked (its year and holder filled in) and the spec and design starters.
#[test]
fn an_organization_public_repository_gets_the_license_and_the_spec_starter() {
    with_fake_github(
        "an_organization_public_repository_gets_the_license_and_the_spec_starter",
        async |dir| {
            let owner = owner(dir);
            let wanted = NewRepo {
                name: "shop".into(),
                owner: Some("acme".into()),
                private: false,
                starter: Starter::Static,
                license: Some("MIT".into()),
                spec: true,
                folder: Some("acme-shop".into()),
            };
            let planned = repo_new::plan(&owner, &wanted).await.unwrap();
            assert!(
                planned.summary.starts_with(
                    "Create the public repository acme/shop on github.com, owned by acme"
                ),
                "{}",
                planned.summary
            );
            assert!(planned.files.iter().any(|f| f == "LICENSE"));
            assert!(planned.files.iter().any(|f| f == "spec/SPEC.md"));
            let made = repo_new::create(&owner, &wanted, Access::WorkspaceWrite, None)
                .await
                .unwrap();
            assert_eq!(made.slug, "acme/shop");
            assert_eq!(made.folder, "acme-shop");
            assert!(!made.private);
            let request = &requests(dir)[0];
            assert_eq!(request["endpoint"], "orgs/acme/repos");
            assert_eq!(request["private"], false);
            let license = fs::read_to_string(made.path.join("LICENSE")).unwrap();
            assert!(license.starts_with("MIT License"), "{license}");
            assert!(
                license.contains("acme") && !license.contains("[year]"),
                "{license}"
            );
            for path in [
                "spec/SPEC.md",
                "spec/openapi.json",
                "prototype/index.html",
                "evidence/claims.json",
                "ready/requirements.md",
                "index.html",
                CI_WORKFLOW,
            ] {
                assert!(made.path.join(path).is_file(), "{path}");
            }
            let readme = fs::read_to_string(made.path.join("README.md")).unwrap();
            assert!(readme.contains("## Spec and design"), "{readme}");

            // A license GitHub doesn't have is refused before anything is made.
            let unknown = NewRepo {
                name: "other".into(),
                license: Some("wtfpl".into()),
                ..NewRepo::default()
            };
            let error = repo_new::plan(&owner, &unknown).await.unwrap_err();
            assert!(
                format!("{error:#}").contains("no license 'wtfpl'"),
                "{error:#}"
            );
            assert!(!remote(dir, "octo/other").exists());
        },
    );
}

/// A name already taken on GitHub is refused when the owner asks, before anything is
/// made or linked: GitHub isn't asked to create it, and no folder appears.
#[test]
fn an_existing_name_is_refused_before_anything_is_made() {
    with_fake_github(
        "an_existing_name_is_refused_before_anything_is_made",
        async |dir| {
            let owner = owner(dir);
            fs::create_dir_all(remote(dir, "octo/taken")).unwrap();
            let wanted = new_repo("taken", Starter::Node);
            let error = repo_new::plan(&owner, &wanted).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "octo/taken already exists on github.com: pick another name"
            );
            let error = repo_new::create(&owner, &wanted, Access::WorkspaceWrite, None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("already exists"), "{error:#}");
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));
            assert!(owner.shares().unwrap().get("taken").is_none());
            assert!(
                RepoStore::load(&owner.repos_path())
                    .unwrap()
                    .repos
                    .is_empty()
            );

            // And so is a name GitHub wouldn't take, without asking GitHub.
            let before = calls(dir);
            let error = repo_new::plan(&owner, &new_repo("my app", Starter::Empty))
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("isn't a repository name"),
                "{error}"
            );
            assert_eq!(calls(dir), before);
        },
    );
}

/// #1047's New from an idea can choose a repository made this way: made for the owner's
/// digital worker, its folder takes the flow's pull request steps, runs the flow's test
/// and lint checks, and lets the owner do everything there, so the flow's first plan names
/// it. A second one by the same folder name is refused.
#[test]
fn the_idea_flow_can_choose_a_repository_made_for_a_digital_worker() {
    with_fake_github(
        "the_idea_flow_can_choose_a_repository_made_for_a_digital_worker",
        async |dir| {
            let owner = owner(dir);
            let owner_id = owner.identity().unwrap().public();
            worker(&owner, "builder");
            let wanted = NewRepo {
                folder: Some("wishlist".into()),
                ..new_repo("wishlist", Starter::Python)
            };
            let (worker, made) = repo_new::create_for_worker(&owner, owner_id, "builder", &wanted)
                .await
                .unwrap();
            assert_eq!(worker.name, "builder");
            assert_eq!(made.slug, "octo/wishlist");
            assert!(workers::folders(&worker).contains(&"wishlist".to_owned()));

            let ideas = Ideas::new(owner.dir.join("ideas"));
            let flow = ideas
                .create(NewFlow {
                    idea: Idea {
                        problem: "People forget what they want to buy".into(),
                        ..Idea::default()
                    },
                    peer: "builder".into(),
                    folder: made.folder.clone(),
                    ..NewFlow::default()
                })
                .unwrap();
            let shares = worker.shares().unwrap();
            let share = shares.get(&flow.folder).unwrap();
            assert!(share.checks.contains_key(&flow.test), "{:?}", share.checks);
            assert!(share.checks.contains_key(&flow.lint), "{:?}", share.checks);
            assert!(share.pull_requests && share.worktrees);
            let trust = worker.trust().unwrap();
            let me = trust.peers.iter().find(|p| p.id == owner_id).unwrap();
            assert!(me.shares.contains(&flow.folder), "{:?}", me.shares);
            assert_eq!(me.access, Access::Full);
            let plan = flow.plan_text(0, true).unwrap();
            assert!(plan.contains("@builder:wishlist"), "{plan}");

            let error = repo_new::create_for_worker(&owner, owner_id, "builder", &wanted)
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("already shares a folder 'wishlist'"),
                "{error}"
            );
            let error = repo_new::create_for_worker(&owner, owner_id, "owner", &wanted)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("isn't one"), "{error}");
            assert_eq!(requests(dir).as_array().unwrap().len(), 1);
        },
    );
}

/// `proofkin repo create --worker` and `repo unlink` beside the running worker (#4420): it lets
/// its owner use the new folder at once, and no longer one the owner unlinked, and its next save
/// of its allowlist keeps both. A worker that doesn't answer has to be restarted, and each
/// command says so.
#[test]
fn a_running_worker_takes_the_folders_the_cli_gives_and_takes_away() {
    with_fake_github(
        "a_running_worker_takes_the_folders_the_cli_gives_and_takes_away",
        async |dir| {
            let owner = owner(dir);
            for name in ["shop", "wiki"] {
                let wanted = new_repo(name, Starter::Empty);
                repo_new::create(&owner, &wanted, Access::WorkspaceWrite, None)
                    .await
                    .unwrap();
            }
            let spec = WorkerSpec {
                name: "builder".into(),
                folders: vec!["shop".into(), "wiki".into()],
                ..WorkerSpec::default()
            };
            let addr = EndpointAddr::new(owner.identity().unwrap().public());
            let created = workers::create(&owner, addr, &owner.trust().unwrap(), &spec).unwrap();
            let builder = created.worker;
            let _lock = builder.lock_instance().unwrap();
            let mut config = AgentConfig::new("builder", builder.identity().unwrap());
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config.trust = builder.trust().unwrap();
            config.pause_profile = Some(builder.clone());
            let (agent, _events) = Agent::bind(config).await.unwrap();
            agent.watch_peer_control_commands(builder.clone(), None);
            let cli = async |args: &str| {
                let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_proofkin"))
                    .args(args.split_whitespace())
                    .args(["--profile", "owner"])
                    .env("PROOFKIN_HOME", dir)
                    .stdin(std::process::Stdio::null())
                    .output()
                    .await
                    .unwrap();
                let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
                assert!(out.status.success(), "{args}: {said}");
                said
            };
            // Which of these folders the worker lets its owner use, live and as saved.
            let lets = || {
                let of = |trust: proofkin::trust::TrustStore| {
                    let entry = trust.get_by_name("owner").unwrap();
                    ["shop", "wiki", "app", "site"]
                        .into_iter()
                        .filter(|folder| entry.shares.iter().any(|share| share == folder))
                        .collect::<Vec<_>>()
                };
                let live = of(agent.trusted());
                (live, of(builder.trust().unwrap()))
            };
            let both = |folders: &[&'static str]| (folders.to_vec(), folders.to_vec());
            assert_eq!(lets(), both(&["shop", "wiki"]));

            let said = cli("repo create app --worker builder --yes").await;
            assert!(said.contains("next: start a flow on it"), "{said}");
            assert_eq!(lets(), both(&["shop", "wiki", "app"]));
            let entry = agent.trusted().get_by_name("owner").unwrap().clone();
            assert_eq!(entry.access, Access::Full);

            let said = cli("repo unlink shop").await;
            assert!(!said.contains("restart"), "{said}");
            assert_eq!(lets(), both(&["wiki", "app"]));

            agent.set_peer_paused(&builder, "owner", true).unwrap();
            assert_eq!(lets(), both(&["wiki", "app"]), "after the worker's save");

            // Its lock is still held, but nothing answers.
            agent.shutdown().await;
            let said = cli("repo create site --worker builder --yes").await;
            let restart = "next: restart builder so it lets you use the folder, then start a flow";
            assert!(said.contains(restart), "{said}");
            let said = cli("repo unlink wiki").await;
            let restart = "builder is running and didn't confirm that it uses what you may do on \
                           it now: restart it to apply that";
            assert!(said.contains(restart), "{said}");
            assert_eq!(lets().1, ["app", "site"]);
        },
    );
}

/// The owner's web UI page, on an agent of profile `owner` that checks other people's peers'
/// GitHub access with `repo_access`, if given: its port and session token.
async fn page(
    owner: Profile,
    repo_access: Option<Arc<RepoAccess>>,
) -> (Agent, u16, String, ui::UiServer) {
    let mut config = AgentConfig::new("owner", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.repo_access = repo_access;
    page_of(owner, config).await
}

/// The owner's web UI page, on an agent with `config`: its port and session token.
async fn page_of(owner: Profile, config: AgentConfig) -> (Agent, u16, String, ui::UiServer) {
    let (agent, events) = Agent::bind(config).await.unwrap();
    let workspace = owner.dir.clone();
    let info = UiInfo {
        profile: owner,
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace,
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
    let (port, token) = (port.parse().unwrap(), token.to_owned());
    (agent, port, token, server)
}

/// `POST path` with `body` on the page: its status and answer.
async fn post(port: u16, token: &str, path: &str, body: Value) -> (u16, Value) {
    let body = body.to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAuthorization: \
         Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").expect("HTTP response");
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// In the web UI, New repository first says what it would make (name, visibility, owner,
/// starter, checks and files) and makes nothing; only the owner's confirmation makes and
/// links it, as a folder this agent shares. New from an idea refuses a new repository the
/// owner didn't confirm, before asking GitHub to make anything.
#[test]
fn nothing_is_made_through_the_web_ui_before_the_owner_confirms() {
    with_fake_github(
        "nothing_is_made_through_the_web_ui_before_the_owner_confirms",
        async |dir| {
            let owner = owner(dir);
            worker(&owner, "builder");
            let (agent, port, token, _server) = page(owner.clone(), None).await;
            let wanted = json!({
                "name": "notes",
                "private": false,
                "starter": "go",
                "access": "workspace-write",
            });
            let (status, answer) = post(port, &token, "/api/new-repo", wanted.clone()).await;
            assert_eq!(status, 200, "{answer}");
            let plan = &answer["plan"];
            assert_eq!(plan["slug"], "octo/notes");
            assert_eq!(plan["visibility"], "public");
            assert_eq!(plan["owner"], "octo");
            assert_eq!(plan["starter"], "go");
            assert_eq!(plan["checks"]["test"], "go test ./...");
            assert!(
                plan["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f == CI_WORKFLOW)
            );
            let message = answer["message"].as_str().unwrap();
            assert!(
                message.ends_with("Nothing is created until you confirm."),
                "{message}"
            );
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));
            assert!(!remote(dir, "octo/notes").exists());
            assert!(agent.shares().get("notes").is_none());

            // New from an idea: an unconfirmed new repository is refused, nothing made.
            let idea = json!({
                "problem": "Notes get lost",
                "peer": "builder",
                "new_repo": "notes",
                "starter": "go",
            });
            let (status, answer) = post(port, &token, "/api/ideas", idea).await;
            assert_eq!(status, 400, "{answer}");
            let error = answer["error"].as_str().unwrap();
            assert!(
                error.starts_with("confirm the new repository's name, visibility and owner"),
                "{error}"
            );
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));

            let mut confirmed = wanted;
            confirmed["confirm"] = json!(true);
            let (status, answer) = post(port, &token, "/api/new-repo", confirmed).await;
            assert_eq!(status, 200, "{answer}");
            assert_eq!(answer["made"]["slug"], "octo/notes");
            assert!(remote(dir, "octo/notes").exists());
            let checks = agent.shares().get("notes").map(|s| s.checks.clone());
            assert_eq!(checks, Some(Starter::Go.checks()));
            assert_eq!(requests(dir)[0]["private"], false);
            agent.shutdown().await;
        },
    );
}

/// A fake GitHub's collaborator permissions on `octo/notes`: what each listed account may do
/// there (an account not listed, nothing).
struct Collaborators(Vec<(&'static str, RepoPermission)>);

#[async_trait::async_trait]
impl Permissions for Collaborators {
    async fn permission(&self, _: &str, slug: &str, who: &str) -> anyhow::Result<RepoPermission> {
        Ok(self
            .0
            .iter()
            .find(|(login, _)| slug == "octo/notes" && *login == who)
            .map_or(RepoPermission::None, |(_, permission)| *permission))
    }
}

/// A repository made through the web UI's API for allowlisted peers (`grant`) goes, as a
/// folder, only to those whose proven GitHub account a fake GitHub says can read it: a peer
/// whose account can't is named with why and doesn't get it, one whose account can only
/// read gets it read-only, and the owner's own machine isn't checked. Linking a repository
/// for a peer whose account can't read it is refused, saying why.
#[test]
fn a_new_repository_is_shared_only_with_peers_whose_github_account_can_read_it() {
    with_fake_github(
        "a_new_repository_is_shared_only_with_peers_whose_github_account_can_read_it",
        async |dir| {
            let owner = owner(dir);
            let [bob, carol, laptop] = [(); 3].map(|_| SecretKey::generate().public());
            owner
                .update_trust(|trust| {
                    for (name, id) in [("bob", bob), ("carol", carol), ("laptop", laptop)] {
                        trust.allow(TrustedPeer {
                            name: name.into(),
                            id,
                            addrs: Default::default(),
                            can_delegate: true,
                            can_upgrade: false,
                            can_control: false,
                            paused: false,
                            tasks_per_hour: 10,
                            access: Access::Full,
                            shares: vec!["data".into()],
                            m365: None,
                            // A machine of the owner's own, as `proofkin join` records it.
                            own: id == laptop,
                            github: None,
                            agents: Vec::new(),
                        });
                    }
                    for (id, login) in [(bob, "bob-gh"), (carol, "carol-gh")] {
                        let account = GithubAccount::parse(login).unwrap();
                        assert!(trust.prove(&id, &account, 1));
                    }
                    Ok(())
                })
                .unwrap();
            let github = Arc::new(Collaborators(vec![("carol-gh", RepoPermission::Read)]));
            let access = RepoAccess::new(owner.repo_access_path(), github, Own::default());
            let (agent, port, token, _server) = page(owner.clone(), Some(Arc::new(access))).await;
            let wanted = json!({
                "name": "notes",
                "grant": ["bob", "carol", "laptop"],
                "confirm": true,
            });
            let (status, answer) = post(port, &token, "/api/new-repo", wanted).await;
            assert_eq!(status, 200, "{answer}");
            assert!(remote(dir, "octo/notes").exists());
            let message = answer["message"].as_str().unwrap();
            assert!(
                message.ends_with(
                    ". bob's GitHub account bob-gh can't read octo/notes, so it can't have \
                     folder notes. carol's GitHub account carol-gh can only read octo/notes, \
                     so it gets folder notes read-only, without pull request steps."
                ),
                "{message}"
            );
            let trust = owner.trust().unwrap();
            let shares = |name: &str| trust.get_by_name(name).unwrap().shares.clone();
            assert_eq!(shares("bob"), ["data"]);
            assert_eq!(shares("carol"), ["data", "notes"]);
            assert_eq!(shares("laptop"), ["data", "notes"]);

            // Linking a repository for a peer whose account can't read it is refused before
            // anything is linked.
            let link = json!({ "repo": "octo/notes", "name": "notes-copy", "grant": ["bob"] });
            let (status, answer) = post(port, &token, "/api/repos", link).await;
            assert_eq!(status, 400, "{answer}");
            assert_eq!(
                answer["error"],
                "bob's GitHub account bob-gh can't read octo/notes, so it can't have folder \
                 notes-copy"
            );
            assert!(agent.shares().get("notes-copy").is_none());
            agent.shutdown().await;
        },
    );
}

/// Waits up to 20 s for `done`.
async fn wait_for(what: &str, done: impl Fn() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("timed out waiting until {what}");
}

/// `name` on an allowlist: it may delegate tasks with `access` to folder `data`, and with
/// `control`, set this agent's availability.
fn allowed(name: &str, id: proofkin::EndpointId, access: Access, control: bool) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: control,
        paused: false,
        tasks_per_hour: 10,
        access,
        shares: vec!["data".into()],
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

/// A model that takes coding tasks and never finishes one: an agent with it runs coding tasks,
/// as a flow's peer must (#1688), and a flow's step it is given waits until the agent stops.
struct Held;

#[async_trait::async_trait]
impl Executor for Held {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        std::future::pending().await
    }
}

/// From an idea's A new repository on a connected worker that isn't a digital worker of the
/// owner's (#1398's new repository on any worker): the page first says what would be made,
/// asking the worker whether it could link it, and makes nothing; once confirmed, the owner's
/// account makes it on GitHub and the worker's own agent, which lets the owner control it,
/// clones it with its own GitHub account and shares it at once as a folder with the starter's
/// checks and pull request steps, at the access its allowlist gives the owner (not more). The
/// flow is on that folder of that worker. A worker that is neither a digital worker nor
/// connected is refused before anything is made.
#[test]
fn an_ideas_new_repository_is_made_on_a_connected_worker_that_isnt_a_digital_worker() {
    with_fake_github(
        "an_ideas_new_repository_is_made_on_a_connected_worker_that_isnt_a_digital_worker",
        async |dir| {
            let owner = owner(dir);
            let owner_key = owner.identity().unwrap();
            // Another machine's agent of its own profile, signed in to GitHub itself.
            let mut office = Profile::open_in(&dir.join("profiles"), "office").unwrap();
            office.config.github = Some(GithubAuth::Gh {
                user: "octo".into(),
                host: "github.com".into(),
            });
            office.save().unwrap();
            let office_key = office.identity().unwrap();
            office
                .update_trust(|trust| {
                    let me = owner_key.public();
                    trust.allow(allowed("owner", me, Access::WorkspaceWrite, true));
                    Ok(())
                })
                .unwrap();
            let mut config = AgentConfig::new("office", office_key.clone());
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config.trust = office.trust().unwrap();
            config.shares = office.shares().unwrap();
            config.serve_checks = true;
            config.repos_path = Some(office.repos_path());
            config.repo_link_profile = Some(office.clone());
            // It runs coding tasks, as a flow's peer must.
            config.executor = Some(Arc::new(Held));
            let (worker, _worker_events) = Agent::bind(config).await.unwrap();

            let mut config = AgentConfig::new("owner", owner_key);
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            let office_id = office_key.public();
            let office_entry = allowed("office", office_id, Access::Full, false);
            config.trust.allow(office_entry);
            let (agent, port, token, _server) = page_of(owner.clone(), config).await;
            assert!(workers::worker_of(&owner, "office").is_err());
            agent.connect(worker.addr()).await.unwrap();
            wait_for("office says it links new repositories", || {
                agent.repo_link_peers().contains(&office_id)
                    && agent
                        .peers()
                        .iter()
                        .any(|p| p.id == office_id && p.can_control)
            })
            .await;

            // Nothing is made before the owner confirms, but office says it could link it.
            let wanted = json!({ "name": "wishlist", "starter": "python", "peer": "office" });
            let (status, answer) = post(port, &token, "/api/new-repo", wanted).await;
            assert_eq!(status, 200, "{answer}");
            let summary = answer["plan"]["summary"].as_str().unwrap();
            assert!(
                summary.contains("link it as folder wishlist on office"),
                "{summary}"
            );
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));
            assert!(
                RepoStore::load(&office.repos_path())
                    .unwrap()
                    .repos
                    .is_empty()
            );

            // Neither a digital worker nor connected: refused, nothing made.
            let idea = |peer: &str| {
                json!({
                    "problem": "People forget what they want to buy",
                    "peer": peer,
                    "new_repo": "wishlist",
                    "starter": "python",
                    "confirmed": true,
                })
            };
            let (status, answer) = post(port, &token, "/api/ideas", idea("nobody")).await;
            assert_eq!(status, 400, "{answer}");
            assert_eq!(
                answer["error"],
                "'nobody' isn't a digital worker of yours, and isn't connected: connect it, or \
                 link the repository on its agent"
            );
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));

            let (status, answer) = post(port, &token, "/api/ideas", idea("office")).await;
            assert_eq!(status, 200, "{answer}");
            let message = answer["message"].as_str().unwrap();
            assert!(
                message.contains(
                    "Made octo/wishlist as folder wishlist on office, which shares it with you"
                ),
                "{message}"
            );
            assert_eq!(requests(dir).as_array().unwrap().len(), 1);
            assert!(remote(dir, "octo/wishlist").exists());

            // Office cloned it with its own account, as its folder with the starter's checks
            // and pull request steps, and gave it to the owner at the access it had.
            let repos = RepoStore::load(&office.repos_path()).unwrap();
            let repo = repos.get("wishlist").unwrap();
            assert_eq!(repo.slug, "octo/wishlist");
            // The linked path is canonical, but the profile can be opened through a path alias.
            assert!(
                repo.path
                    .canonicalize()
                    .unwrap()
                    .starts_with(office.repos_dir().canonicalize().unwrap()),
                "{:?}",
                repo.path
            );
            assert!(
                repo.path.join("app").is_dir(),
                "the starter's files are in the clone"
            );
            let shares = office.shares().unwrap();
            let share = shares.get("wishlist").unwrap();
            assert_eq!(share.checks, Starter::Python.checks());
            assert!(share.pull_requests && share.worktrees);
            let trust = office.trust().unwrap();
            let me = trust.get(&owner.identity().unwrap().public()).unwrap();
            assert_eq!(me.shares, ["data", "wishlist"]);
            assert_eq!(me.access, Access::WorkspaceWrite);
            assert!(workers::worker_of(&owner, "office").is_err());

            // Office shares it with the owner at once: no restart.
            wait_for("the owner sees office's new folder", || {
                agent
                    .peers()
                    .iter()
                    .any(|p| p.id == office_id && p.shares.iter().any(|s| s.name == "wishlist"))
            })
            .await;
            let flows = Ideas::new(owner.dir.join("ideas")).list();
            assert_eq!(flows.len(), 1);
            assert_eq!(
                (flows[0].peer.as_str(), flows[0].folder.as_str()),
                ("office", "wishlist")
            );
            agent.shutdown().await;
            worker.shutdown().await;
        },
    );
}

/// The owner's agent with fake peers: each connected peer, and, for one whose agent links
/// repositories, its own profile, which links one as its agent would for the owner (see
/// [`repo_new::check_link`] and [`repo_new::link_for_peer`]).
struct FakePeers {
    owner: proofkin::EndpointId,
    peers: Vec<(anywhere::Peer, Option<Profile>)>,
}

#[async_trait::async_trait]
impl anywhere::Peers for FakePeers {
    fn connected(&self) -> Vec<anywhere::Peer> {
        self.peers.iter().map(|(peer, _)| peer.clone()).collect()
    }

    async fn link(&self, id: proofkin::EndpointId, ask: LinkAsk) -> anyhow::Result<Option<Linked>> {
        let (peer, profile) = self.peers.iter().find(|(p, _)| p.id == id).unwrap();
        let profile = profile.as_ref().unwrap();
        let refused = |e: anyhow::Error| anyhow::anyhow!("{} refused: {e:#}", peer.name);
        if ask.check {
            repo_new::check_link(profile, None, &self.owner, &ask)
                .await
                .map_err(refused)?;
            return Ok(None);
        }
        let (linked, _) = repo_new::link_for_peer(profile, None, &self.owner, &ask)
            .await
            .map_err(refused)?;
        Ok(Some(linked))
    }
}

/// #1688: a new repository can be made on any worker, not only a digital worker, and on a
/// squad (fake peers and a fake GitHub). The check says why a worker can't have one, in
/// words, before anything is made: it isn't connected, its agent is too old, it isn't signed
/// in to GitHub, the name is taken. On a connected peer that isn't a digital worker, the
/// owner's account makes it and the peer's own agent links it as its folder, with pull
/// request steps, giving it to the owner. On a squad, it is made once and linked on each
/// member that can have it (a digital worker and a peer here), the others left out saying
/// why, so the squad's steps run where it is.
#[test]
fn a_new_repository_is_made_on_any_worker_or_squad_and_says_why_one_cant_have_it() {
    with_fake_github(
        "a_new_repository_is_made_on_any_worker_or_squad_and_says_why_one_cant_have_it",
        async |dir| {
            let owner = owner(dir);
            let owner_id = owner.identity().unwrap().public();
            let builder = worker(&owner, "builder");
            // Machines of their own profiles: office signed in to GitHub, kiosk not.
            let peer_profile = |name: &str, signed_in: bool| {
                let mut profile = Profile::open_in(&dir.join("profiles"), name).unwrap();
                if signed_in {
                    profile.config.github = Some(GithubAuth::Gh {
                        user: "octo".into(),
                        host: "github.com".into(),
                    });
                }
                profile.save().unwrap();
                profile
                    .update_trust(|trust| {
                        trust.allow(allowed("owner", owner_id, Access::WorkspaceWrite, true));
                        Ok(())
                    })
                    .unwrap();
                profile
            };
            let office = peer_profile("office", true);
            let kiosk = peer_profile("kiosk", false);
            let peer = |name: &str, links_repos: bool| anywhere::Peer {
                id: SecretKey::generate().public(),
                name: name.into(),
                links_repos,
                can_control: true,
                folders: vec!["data".into()],
            };
            let peers = FakePeers {
                owner: owner_id,
                peers: vec![
                    (peer("office", true), Some(office.clone())),
                    (peer("kiosk", true), Some(kiosk)),
                    // An older release, which doesn't link new repositories.
                    (peer("laptop", false), None),
                ],
            };
            let mut squads = proofkin::plan::SquadStore::default();
            let members = ["builder", "office", "kiosk", "laptop", "desk"];
            squads
                .set("devboxes", members.map(str::to_owned).to_vec())
                .unwrap();
            let me = anywhere::Owner {
                profile: &owner,
                id: owner_id,
                squads: &squads,
                peers: &peers,
            };

            // Why a worker can't have one, at once and then with the repository's name.
            assert_eq!(
                anywhere::check(&me, "desk", None).await.as_deref(),
                Some(
                    "'desk' isn't a digital worker of yours, and isn't connected: connect it, \
                     or link the repository on its agent"
                )
            );
            assert_eq!(
                anywhere::check(&me, "laptop", None).await.as_deref(),
                Some(
                    "laptop runs a Proofkin release that doesn't link a new repository for \
                     you: upgrade it, or link the repository on its agent"
                )
            );
            assert_eq!(anywhere::check(&me, "office", None).await, None);
            assert_eq!(anywhere::check(&me, "kiosk", None).await, None);
            let wishlist = new_repo("wishlist", Starter::Python);
            let why = anywhere::check(&me, "kiosk", Some(&wishlist))
                .await
                .unwrap();
            assert!(
                why.starts_with(
                    "kiosk refused: kiosk isn't signed in to GitHub, so it can't clone \
                     octo/wishlist"
                ),
                "{why}"
            );
            made_elsewhere(dir, "octo/taken");
            let taken = new_repo("taken", Starter::Empty);
            assert_eq!(
                anywhere::check(&me, "office", Some(&taken))
                    .await
                    .as_deref(),
                Some("octo/taken already exists on github.com: pick another name")
            );
            assert_eq!(anywhere::check(&me, "office", Some(&wishlist)).await, None);
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));

            // On office, a connected peer that isn't a digital worker.
            assert!(workers::worker_of(&owner, "office").is_err());
            let on = anywhere::make(&me, "office", &wishlist).await.unwrap();
            assert_eq!(on.made.slug, "octo/wishlist");
            assert_eq!(on.names(), "office");
            assert!(on.linked[0].worker.is_none() && on.skipped.is_empty());
            assert_eq!(requests(dir).as_array().unwrap().len(), 1);
            let repos = RepoStore::load(&office.repos_path()).unwrap();
            assert_eq!(repos.get("wishlist").unwrap().slug, "octo/wishlist");
            let share = office.shares().unwrap().get("wishlist").cloned().unwrap();
            assert_eq!(share.checks, Starter::Python.checks());
            assert!(share.pull_requests);
            let trust = office.trust().unwrap();
            assert_eq!(trust.get(&owner_id).unwrap().shares, ["data", "wishlist"]);

            // On squad #devboxes: made once, linked on builder and office, the others left
            // out saying why.
            let shop = new_repo("shop", Starter::Node);
            let planned = anywhere::plan(&me, "#devboxes", &shop).await.unwrap();
            assert!(
                planned
                    .planned
                    .summary
                    .contains("link it as folder shop on builder, office (#devboxes)"),
                "{}",
                planned.planned.summary
            );
            let on = anywhere::make(&me, "#devboxes", &shop).await.unwrap();
            assert_eq!(on.names(), "builder, office");
            assert_eq!(
                on.linked[0].worker.as_ref().map(|w| w.name.as_str()),
                Some("builder")
            );
            let skipped: Vec<&str> = on
                .skipped
                .iter()
                .map(|s| s.split(':').next().unwrap())
                .collect();
            assert_eq!(
                skipped,
                [
                    "'desk' isn't a digital worker of yours, and isn't connected",
                    "laptop runs a Proofkin release that doesn't link a new repository for you",
                    "kiosk"
                ]
            );
            assert_eq!(requests(dir).as_array().unwrap().len(), 2);
            for linked in [&builder, &office] {
                let repos = RepoStore::load(&linked.repos_path()).unwrap();
                assert_eq!(
                    repos.get("shop").unwrap().slug,
                    "octo/shop",
                    "{}",
                    linked.name
                );
                let share = linked.shares().unwrap().get("shop").cloned().unwrap();
                assert!(share.pull_requests, "{}", linked.name);
                let trust = linked.trust().unwrap();
                let me = trust.get(&owner_id).unwrap();
                assert!(me.shares.iter().any(|s| s == "shop"), "{}", linked.name);
            }
            let trust = builder.trust().unwrap();
            assert_eq!(trust.get(&owner_id).unwrap().access, Access::Full);
        },
    );
}

/// A fake GitHub's collaborator permissions on the repositories made on it: what each listed
/// account may do in each (an account not listed, nothing). A repository not made yet has
/// none, as GitHub answers 404 for it.
struct OnMade {
    dir: PathBuf,
    permissions: Vec<(&'static str, &'static str, RepoPermission)>,
}

#[async_trait::async_trait]
impl Permissions for OnMade {
    async fn permission(&self, _: &str, slug: &str, who: &str) -> anyhow::Result<RepoPermission> {
        if !remote(&self.dir, slug).exists() {
            return Ok(RepoPermission::None);
        }
        Ok(self
            .permissions
            .iter()
            .find(|(repo, login, _)| *repo == slug && *login == who)
            .map_or(RepoPermission::None, |(_, _, permission)| *permission))
    }
}

/// Makes `slug` on the fake GitHub with a first commit on main, as another account would.
fn made_elsewhere(dir: &Path, slug: &str) {
    let bare = remote(dir, slug);
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "-q", "-b", "main"]);
    let seed = dir.join("seeds").join(slug);
    fs::create_dir_all(&seed).unwrap();
    fs::write(seed.join("README.md"), format!("# {slug}\n")).unwrap();
    let git_dir = format!("--git-dir={}", bare.display());
    let git_dir = git_dir.as_str();
    git(&seed, &[git_dir, "--work-tree=.", "add", "-A"]);
    let commit = [
        git_dir,
        "--work-tree=.",
        "-c",
        "user.name=acme",
        "-c",
        "user.email=acme@example.com",
        "commit",
        "-q",
        "-m",
        "Start",
    ];
    git(&seed, &commit);
}

/// Asks connected worker `.1` through agent `.0` to link a repository.
struct AskPeer<'a>(&'a Agent, proofkin::EndpointId);

#[async_trait::async_trait]
impl LinkOnPeer for AskPeer<'_> {
    async fn link(&self, ask: LinkAsk) -> anyhow::Result<Option<Linked>> {
        self.0.request_repo_link(self.1, ask).await
    }
}

/// A connected worker links a repository for a peer that may control it but is another
/// person's only as far as the GitHub account the peer proved may read it, as GitHub says
/// (#1207; a fake GitHub here). Asked whether it could, before the repository is made, it
/// refuses a peer that proved no account, so nothing is made. Once the peer proved one, an
/// existing repository its account can't read is refused before anything is cloned, and the
/// check is recorded; the new repository it makes is checked once made, and linked; and one
/// it can only read is linked read-only for it, without pull request steps.
#[test]
fn a_connected_worker_links_a_repository_for_another_persons_peer_only_if_its_account_can_read_it()
{
    with_fake_github(
        "a_connected_worker_links_a_repository_for_another_persons_peer_only_if_its_account_can_read_it",
        async |dir| {
            let owner = owner(dir);
            let owner_key = owner.identity().unwrap();
            let owner_id = owner_key.public();
            // Another person's machine, signed in to GitHub with its own account.
            let mut office = Profile::open_in(&dir.join("profiles"), "office").unwrap();
            office.config.github = Some(GithubAuth::Gh {
                user: "desk".into(),
                host: "github.com".into(),
            });
            office.save().unwrap();
            let office_key = office.identity().unwrap();
            office
                .update_trust(|trust| {
                    trust.allow(allowed("owner", owner_id, Access::WorkspaceWrite, true));
                    trust.set_other_person(owner_id, true);
                    Ok(())
                })
                .unwrap();
            made_elsewhere(dir, "acme/secret");
            made_elsewhere(dir, "acme/notes");
            let github = Arc::new(OnMade {
                dir: dir.to_owned(),
                permissions: vec![
                    ("octo/wishlist", "octo", RepoPermission::Write),
                    ("acme/notes", "octo", RepoPermission::Read),
                ],
            });
            let path = office.repo_access_path();
            let access = Arc::new(RepoAccess::new(path, github, Own::default()));
            let mut config = AgentConfig::new("office", office_key.clone());
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config.trust = office.trust().unwrap();
            config.shares = office.shares().unwrap();
            // It serves, as an agent that links repositories for peers does (`--serve`), so
            // it tells its peers the folders they may use.
            config.serve_checks = true;
            config.repos_path = Some(office.repos_path());
            config.repo_link_profile = Some(office.clone());
            config.repo_access = Some(access.clone());
            let (worker, _worker_events) = Agent::bind(config).await.unwrap();

            let mut config = AgentConfig::new("owner", owner_key);
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            let office_id = office_key.public();
            config
                .trust
                .allow(allowed("office", office_id, Access::Full, false));
            let (agent, _events) = Agent::bind(config).await.unwrap();
            agent.connect(worker.addr()).await.unwrap();
            wait_for("office says it links new repositories", || {
                agent.repo_link_peers().contains(&office_id)
            })
            .await;
            let link = AskPeer(&agent, office_id);
            let wishlist = new_repo("wishlist", Starter::Python);

            // No proven account: refused when asked whether it could, so nothing is made.
            let error = repo_new::create_on_peer(&owner, "office", &[], &wishlist, &link)
                .await
                .unwrap_err();
            assert_eq!(
                format!("{error:#}"),
                "office refused: owner has proven no GitHub account to read octo/wishlist \
                 with, so it can't have folder wishlist"
            );
            assert!(!calls(dir).contains("--method POST"), "{}", calls(dir));

            // Once it proved one: an existing repository its account can't read is refused
            // before anything is cloned, and the check is recorded.
            office
                .update_trust(|trust| {
                    let account = GithubAccount::parse("octo").unwrap();
                    assert!(trust.prove(&owner_id, &account, 1));
                    Ok(())
                })
                .unwrap();
            let ask = |slug: &str, folder: &str| LinkAsk {
                host: "github.com".into(),
                slug: slug.into(),
                folder: folder.into(),
                starter: Starter::Empty,
                check: false,
            };
            let error = agent
                .request_repo_link(office_id, ask("acme/secret", "secret"))
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "office refused: owner's GitHub account octo can't read acme/secret, so it \
                 can't have folder secret"
            );
            assert!(!office.repos_dir().join("secret").exists());
            let repos = RepoStore::load(&office.repos_path()).unwrap();
            assert!(repos.repos.iter().all(|r| r.name != "secret"));
            assert!(office.shares().unwrap().get("secret").is_none());
            assert_eq!(
                office.trust().unwrap().get(&owner_id).unwrap().shares,
                ["data"]
            );
            let checked = |slug: &str| {
                let checks = access.checks().checks;
                let check = checks.into_iter().find(|c| c.repo == slug)?;
                Some((check.login?, check.permission))
            };
            let octo = |permission| Some(("octo".to_owned(), permission));
            assert_eq!(checked("acme/secret"), octo(RepoPermission::None));

            // The repository it makes passes when asked whether it could, before it is made,
            // and is checked once made, and linked.
            let made = repo_new::create_on_peer(&owner, "office", &[], &wishlist, &link)
                .await
                .unwrap();
            assert_eq!(
                (made.slug.as_str(), made.folder.as_str()),
                ("octo/wishlist", "wishlist")
            );
            assert_eq!(checked("octo/wishlist"), octo(RepoPermission::Write));

            // One it can only read: linked, read-only for it, without pull request steps.
            let linked = agent
                .request_repo_link(office_id, ask("acme/notes", "notes"))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(linked.access, Access::ReadOnly);
            assert_eq!(checked("acme/notes"), octo(RepoPermission::Read));
            let trust = office.trust().unwrap();
            let me = trust.get(&owner_id).unwrap();
            assert_eq!(me.shares, ["data", "wishlist", "notes"]);
            assert_eq!(me.access, Access::WorkspaceWrite);
            wait_for(
                "the owner sees notes read-only, without pull request steps",
                || {
                    agent.peers().iter().any(|p| {
                        p.id == office_id
                            && p.shares.iter().any(|s| {
                                s.name == "notes"
                                    && s.access == Access::ReadOnly
                                    && !s.pull_requests
                            })
                    })
                },
            )
            .await;
            agent.shutdown().await;
            worker.shutdown().await;
        },
    );
}

/// The `proofkin repo` commands the CLI has, from `proofkin repo --help`.
fn repo_commands() -> std::collections::BTreeSet<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_proofkin"))
        .args(["repo", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|c| *c != "help")
        .map(str::to_owned)
        .collect()
}

/// The command reference's list of the CLI's commands (docs/commands.md) names every
/// `proofkin repo` command, and the README and the docs (the get-started guide among them) name
/// only commands the CLI has.
#[test]
fn the_docs_name_each_repo_command_the_cli_has() {
    let commands = repo_commands();
    assert!(commands.contains("connect"), "{commands:?}");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let reference = fs::read_to_string(root.join("docs/commands.md")).unwrap();
    let list = &reference[reference
        .find("\nSubcommands: ")
        .expect("the command reference lists subcommands")..];
    let listed = list
        .split("`proofkin repo ")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .expect("the subcommands name proofkin repo's");
    let listed: std::collections::BTreeSet<String> = listed.split('|').map(str::to_owned).collect();
    assert_eq!(listed, commands, "the command reference's subcommands");

    let mut docs = vec![root.join("README.md")];
    for entry in fs::read_dir(root.join("docs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "md") {
            docs.push(path);
        }
    }
    for doc in docs {
        let text = fs::read_to_string(&doc).unwrap();
        for named in text.split("proofkin repo ").skip(1) {
            let command: String = named
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            assert!(
                command.is_empty() || commands.contains(&command),
                "{} names proofkin repo {command}, which the CLI doesn't have",
                doc.display()
            );
        }
    }
    let guide = fs::read_to_string(root.join("docs/get-started.md")).unwrap();
    assert!(guide.contains("proofkin repo connect"));
}

/// The anchors a Markdown file's headings get on GitHub: lowercase, spaces as hyphens,
/// punctuation dropped, and -1, -2 for a heading that repeats an earlier one.
fn heading_anchors(text: &str) -> std::collections::BTreeSet<String> {
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    text.lines()
        .filter(|line| line.starts_with('#'))
        .map(|line| {
            let anchor: String = line
                .trim_start_matches('#')
                .trim()
                .to_lowercase()
                .chars()
                .filter_map(|c| match c {
                    ' ' => Some('-'),
                    c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
                    _ => None,
                })
                .collect();
            let count = seen.entry(anchor.clone()).or_default();
            *count += 1;
            if *count == 1 {
                anchor
            } else {
                format!("{anchor}-{}", *count - 1)
            }
        })
        .collect()
}

/// The get-started guide connects a GitHub or an Azure DevOps repository and links the Azure
/// DevOps page, which documents Azure Pipelines as CI and the permissions it needs; their links
/// to other documents, and to those documents' headings, resolve; and the options the Azure
/// DevOps page names are the CLI's.
#[test]
fn the_get_started_guide_covers_both_hosts_and_links_the_azure_devops_page() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let read = |path: &Path| fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let guide = read(&root.join("docs/get-started.md"));
    for said in [
        "https://github.com/owner/repo",
        "https://dev.azure.com/",
        "--gh-user",
        "--az-user",
        "az login",
        "](azure-devops.md)",
        "](azure-devops.md#azure-pipelines-as-ci)",
    ] {
        assert!(
            flat(&guide).contains(said),
            "the guide doesn't say {said:?}"
        );
    }
    let page = read(&root.join("docs/azure-devops.md"));
    for said in [
        "az login",
        "OS credential store",
        "Contribute to pull requests",
        "Create branch",
        "required reviewers",
        "Build validation",
        "## The boss's merge",
        "## Azure Pipelines as CI",
        "### Build validation runs are the pull request's checks",
        "### A failed run's log in the CI-fix round",
        "### Restarting a run that didn't start",
        "az repos pr policy queue",
        "View build pipeline",
        "View builds",
        "Queue builds",
    ] {
        assert!(
            flat(&page).contains(said),
            "docs/azure-devops.md doesn't say {said:?}"
        );
    }

    for doc in ["docs/get-started.md", "docs/azure-devops.md"] {
        let text = read(&root.join(doc));
        for link in text.split("](").skip(1) {
            let target = link.split(')').next().unwrap();
            if target.contains("://") {
                continue;
            }
            let (file, anchor) = target.split_once('#').unwrap_or((target, ""));
            let file = if file.is_empty() {
                root.join(doc)
            } else {
                root.join("docs").join(file)
            };
            assert!(file.is_file(), "{doc} links {target}, which doesn't exist");
            if !anchor.is_empty() {
                assert!(
                    heading_anchors(&read(&file)).contains(anchor),
                    "{doc} links {target}, whose heading doesn't exist"
                );
            }
        }
    }

    let help = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_proofkin"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "proofkin {args:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let connect = help(&["repo", "connect", "--help"]);
    let pull_requests = help(&["share", "pull-requests", "--help"]);
    for (option, help) in [
        ("--az-user", &connect),
        ("--token", &connect),
        ("--merge-without-ci", &pull_requests),
        ("--review-from", &pull_requests),
    ] {
        assert!(
            page.contains(option),
            "docs/azure-devops.md doesn't name {option}"
        );
        assert!(help.contains(option), "the CLI has no {option}");
    }
}
