//! The boss keeps the clones of its linked repositories current where it reads them (#1576).
//! Checking a plan or starting a run brings the clones of the plan's folders up to their
//! repository's latest commit first, as a task does before it starts, with no task in the
//! clone and no `proofkin repo sync`: their plan conventions and skills are the repository's
//! own. A clone that can't be brought up to date is read as it is, and the check says so and
//! why. A local bare repository stands in for GitHub, and a fake `gh` gives the profile's
//! token, as `PROOFKIN_GH` (see [`fake_gh`]).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};

use proofkin::audit::AuditLog;
use proofkin::github::clones::{Clones, Updated};
use proofkin::github::{Repo, RepoStore};
use proofkin::plan::conventions::Linked as Conventions;
use proofkin::plan::{Plan, SquadStore};
use proofkin::profile::GithubAuth;
use proofkin::project::{Project, ProjectStore};
use proofkin::schedule::Schedule;
use proofkin::ui::{self, UiInfo};
use proofkin::{Access, Agent, AgentConfig, Network, Profile, SecretKey, TrustedPeer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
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

/// The fake GitHub CLI, which gives every account the token `t0k3n`: `PROOFKIN_GH` of this
/// process while a test holds it (each [`Linked`] does).
fn fake_gh() -> Arc<tempfile::TempDir> {
    static GH: Mutex<Weak<tempfile::TempDir>> = Mutex::new(Weak::new());
    let mut held = GH.lock().unwrap();
    if let Some(dir) = held.upgrade() {
        return dir;
    }
    let dir = Arc::new(tempfile::tempdir().unwrap());
    let gh = dir.path().join(if cfg!(windows) { "gh.cmd" } else { "gh" });
    let script = if cfg!(windows) {
        "@echo off\r\nif not \"%~1\"==\"auth\" exit /b 1\r\nif not \"%~2\"==\"token\" exit /b 1\r\necho t0k3n\r\n"
    } else {
        "#!/bin/sh\n[ \"$1 $2\" = 'auth token' ] || exit 1\necho t0k3n\n"
    };
    std::fs::write(&gh, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // SAFETY: the tests of this binary set it only here, before they run any program, and
    // only while no test of this process holds the one set before.
    unsafe {
        std::env::set_var("PROOFKIN_GH", &gh);
        std::env::set_var("PROOFKIN_TEST_GH_LOCKS", dir.path().join("gh-locks"));
    }
    *held = Arc::downgrade(&dir);
    dir
}

/// GitHub's acme/app, a bare repository whose main has a commit, and the boss's clone of
/// it, linked as folder app of profile boss, which is signed in to GitHub as alice.
struct Linked {
    dir: tempfile::TempDir,
    profile: Profile,
    _gh: Arc<tempfile::TempDir>,
}

impl Linked {
    fn new() -> Self {
        let gh = fake_gh();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(
            root,
            &[
                "init",
                "-q",
                "--bare",
                "--initial-branch=main",
                "origin.git",
            ],
        );
        git(root, &["init", "-q", "--initial-branch=main", "seed"]);
        git(&root.join("seed"), &["config", "core.autocrlf", "false"]);
        let mut profile = Profile::open_in(&root.join("profiles"), "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let linked = Self {
            dir,
            profile,
            _gh: gh,
        };
        linked.push(&[("README.md", "app\n")], "init");
        let origin = linked.origin().to_string_lossy().into_owned();
        git(
            linked.dir.path(),
            &["clone", "-q", "-c", "core.autocrlf=false", &origin, "clone"],
        );
        RepoStore {
            repos: vec![Repo {
                name: "app".into(),
                slug: "acme/app".into(),
                host: "github.com".into(),
                path: linked.clone_path(),
                branch: "main".into(),
            }],
        }
        .save(&linked.profile.repos_path())
        .unwrap();
        linked
    }

    /// As [`Self::new`], but only peers hold acme/app, of project shop: the clone is the copy
    /// Connect a repository reads.
    fn held_by_peers() -> Self {
        let linked = Self::new();
        let reading = linked.profile.dir.join("repo-connect/reading");
        std::fs::create_dir_all(&reading).unwrap();
        std::fs::rename(linked.profile.repos_path(), reading.join("repos.json")).unwrap();
        ProjectStore::update(&linked.profile.projects_path(), |store| {
            store.set(Project::new("shop", &["acme/app".to_owned()], &[], None)?);
            Ok(())
        })
        .unwrap();
        linked
    }

    fn origin(&self) -> PathBuf {
        self.dir.path().join("origin.git")
    }

    fn seed(&self) -> PathBuf {
        self.dir.path().join("seed")
    }

    fn clone_path(&self) -> PathBuf {
        self.dir.path().join("clone")
    }

    /// Commits `files` on GitHub's main (after the boss's clone was made, but for the first).
    fn push(&self, files: &[(&str, &str)], message: &str) {
        let seed = self.seed();
        for (file, text) in files {
            let path = seed.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git(&seed, &["-c", "core.safecrlf=false", "add", "-A"]);
        git(
            &seed,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
        git(
            &seed,
            &["push", "-q", &self.origin().to_string_lossy(), "HEAD:main"],
        );
    }

    /// The commit `dir`'s HEAD is at.
    fn head(dir: &Path) -> String {
        git(dir, &["rev-parse", "HEAD"])
    }

    /// The boss's web UI, with `trust` on its allowlist.
    async fn boss(&self, trust: Vec<TrustedPeer>) -> Boss {
        let mut config = AgentConfig::new("boss", SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        for peer in trust {
            config.trust.allow(peer);
        }
        config.trust.save(&self.profile.trust_path()).unwrap();
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = ui::start(
            agent.clone(),
            events,
            UiInfo {
                profile: self.profile.clone(),
                network: Network::Local,
                serving: false,
                access: Access::ReadOnly,
                workspace: self.dir.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let (address, token) = server.url.split_once("/#t=").unwrap();
        Boss {
            agent,
            port: address.rsplit_once(':').unwrap().1.parse().unwrap(),
            token: token.into(),
        }
    }
}

struct Boss {
    agent: Agent,
    port: u16,
    token: String,
}

impl Boss {
    /// Its web UI's answer to `method path` with JSON `body`: the status and the JSON.
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\
             Authorization: Bearer {}\r\n",
            self.port, self.token
        );
        if !body.is_empty() {
            request += &format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            );
        }
        request += "\r\n";
        request += &body;
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).await.unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").expect("an HTTP response");
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    /// What the plan check (POST /api/plans/check) finds in plan `text`.
    async fn check(&self, text: &str) -> Vec<Value> {
        let (status, check) = self
            .call("POST", "/api/plans/check", Some(json!({ "text": text })))
            .await;
        assert_eq!(status, 200, "{check}");
        check["problems"].as_array().unwrap().clone()
    }
}

/// The problems of `problems` with code `code`.
fn coded<'a>(problems: &'a [Value], code: &str) -> Vec<&'a Value> {
    problems.iter().filter(|p| p["code"] == code).collect()
}

/// CLONE-1: the boss's clone of acme/app is behind GitHub, whose newer commit adds plan
/// conventions with `checks: ci`. Checking a plan whose checks run on the worker
/// (`checks: local`) brings the clone up to date first, with no task in it: the check warns
/// where the plan departs from the conventions, with their fix.
#[tokio::test]
async fn checking_a_plan_reads_the_plan_conventions_its_repository_added_since_the_clone() {
    let linked = Linked::new();
    linked.push(
        &[(
            ".proofkin/plan-conventions.md",
            "---\nchecks: ci\n---\nThe pull request's CI runs the whole suite.\n",
        )],
        "Plan conventions",
    );
    let clone = linked.clone_path();
    assert!(!clone.join(".proofkin").exists(), "the clone is behind");
    let boss = linked.boss(Vec::new()).await;

    let problems = boss
        .check("checks: local\nfix @w1:app Change src/parser.rs\nship after fix pr @w1:app")
        .await;
    let warned = coded(&problems, "plan_conventions");
    assert_eq!(warned.len(), 1, "{problems:#?}");
    let message = warned[0]["message"].as_str().unwrap();
    assert!(
        message.starts_with("the plan runs checks on the worker (checks: local), but the plan conventions of app (acme/app) run them")
            && message.ends_with("(checks: ci)"),
        "{message}"
    );
    assert_eq!(warned[0]["error"], false);
    assert_eq!(warned[0]["fixes"][0]["label"], "Set checks: ci");
    assert!(coded(&problems, "old_clone").is_empty(), "{problems:#?}");
    assert_eq!(
        Linked::head(&clone),
        Linked::head(&linked.origin()),
        "the check brought the clone up to GitHub's main"
    );

    // No task ran in it: the boss has none, and its audit no entry.
    let (_, state) = boss.call("GET", "/api/state", None).await;
    assert_eq!(state["tasks"], json!([]), "{state}");
    assert!(
        AuditLog::read(&linked.profile.audit_path(), 10)
            .unwrap_or_default()
            .is_empty()
    );
    boss.agent.shutdown().await;
}

/// CLONE-2: GitHub's acme/app adds skill app-review in `.proofkin/skills/` after the boss's
/// clone was made, and the profile has no skill of that name. A plan whose step in folder
/// app names it starts (POST /api/plans; the step waits for its peer w1, paused): the start
/// brought the clone up to date before `Plan::prepare` looked the skill up in it, with no
/// `proofkin repo sync`.
#[tokio::test]
async fn a_repository_skill_added_since_the_clone_was_made_resolves_when_a_run_starts() {
    let linked = Linked::new();
    linked.push(
        &[(
            ".proofkin/skills/app-review.md",
            "---\nname: app-review\ndescription: Reviewing app\n---\nReview every change.\n",
        )],
        "Skill app-review",
    );
    let skill = linked.clone_path().join(".proofkin/skills/app-review.md");
    assert!(!skill.exists(), "the clone is behind");
    assert!(
        linked.profile.skills().text("app-review").is_err(),
        "no profile skill has it"
    );
    let w1: TrustedPeer = serde_json::from_value(json!({
        "name": "w1",
        "id": SecretKey::generate().public().to_string(),
        "paused": true,
    }))
    .unwrap();
    let boss = linked.boss(vec![w1]).await;

    let text = "track: off\nreview @w1:app skill=app-review Review the parser";
    let (status, started) = boss
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(status, 200, "{started}");
    assert!(started["plan"].is_u64(), "{started}");
    assert!(skill.is_file(), "the start brought the clone up to date");
    assert_eq!(
        Linked::head(&linked.clone_path()),
        Linked::head(&linked.origin())
    );
    boss.agent.shutdown().await;
}

/// CLONE-3: the boss's clone of acme/app has a local change to README.md, which GitHub's
/// newer commit changes too, with plan conventions. Checking a plan in folder app keeps the
/// clone as it is, its commit and its change: each check warns that it reads an old copy,
/// which commit and how old, and why, and reads no conventions; the feed says so once.
#[tokio::test]
async fn a_clone_with_local_changes_is_kept_and_the_check_warns_it_reads_an_old_copy() {
    let linked = Linked::new();
    let clone = linked.clone_path();
    let short = git(&clone, &["rev-parse", "--short", "HEAD"]);
    std::fs::write(clone.join("README.md"), "my edit\n").unwrap();
    linked.push(
        &[
            ("README.md", "app v2\n"),
            (".proofkin/plan-conventions.md", "---\nchecks: ci\n---\n"),
        ],
        "v2",
    );
    let boss = linked.boss(Vec::new()).await;

    for _ in 0..2 {
        let problems = boss
            .check("checks: local\nfix @w1:app Change src/parser.rs")
            .await;
        let warned = coded(&problems, "old_clone");
        assert_eq!(warned.len(), 1, "{problems:#?}");
        assert_eq!(warned[0]["error"], false);
        assert!(warned[0]["step"].is_null());
        let message = warned[0]["message"].as_str().unwrap();
        assert!(
            message.starts_with("Reading an old copy of folder 'app' (acme/app): its clone in ")
                && message.contains(&format!(" stays at commit {short}, made "))
                && message.ends_with(
                    " ago, not brought up to date with its repository: the update would \
                     overwrite its local changes"
                ),
            "{message}"
        );
        assert!(
            coded(&problems, "plan_conventions").is_empty(),
            "{problems:#?}"
        );
    }
    assert_eq!(git(&clone, &["rev-parse", "--short", "HEAD"]), short);
    assert_eq!(
        std::fs::read_to_string(clone.join("README.md")).unwrap(),
        "my edit\n",
        "the local change stays"
    );
    let (_, state) = boss.call("GET", "/api/state", None).await;
    let said: Vec<&str> = state["feed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .filter(|text| text.starts_with("Reading an old copy of folder 'app'"))
        .collect();
    assert_eq!(said.len(), 1, "{said:#?}");
    assert!(said[0].ends_with("the update would overwrite its local changes"));
    boss.agent.shutdown().await;
}

/// Issue #4421: only peers hold acme/app, and the boss has the copy Connect a repository
/// reads, a commit behind GitHub, whose newer commit adds plan conventions. A draft for no
/// project leaves that copy alone; one for a project of acme/app brings it up to date first,
/// and so does the check of a plan in that project.
#[tokio::test]
async fn a_draft_for_a_project_brings_connects_copy_of_its_repository_up_to_date() {
    let linked = Linked::new();
    let reading = linked.profile.dir.join("repo-connect/reading");
    std::fs::create_dir_all(&reading).unwrap();
    std::fs::rename(linked.profile.repos_path(), reading.join("repos.json")).unwrap();
    linked.push(
        &[(".proofkin/plan-conventions.md", "---\nchecks: ci\n---\n")],
        "Plan conventions",
    );
    let shop = Project::new("shop", &["acme/app".to_owned()], &[], None).unwrap();
    let clones = Clones::of(&linked.profile);
    let old = Linked::head(&linked.clone_path());

    assert_eq!(clones.update_all(None).await, Updated::default());
    assert_eq!(Linked::head(&linked.clone_path()), old);

    let updated = clones.update_all(Some(&shop)).await;
    assert_eq!(updated.current, [linked.clone_path()], "{updated:?}");
    assert_eq!(
        Linked::head(&linked.clone_path()),
        Linked::head(&linked.seed())
    );

    ProjectStore::update(&linked.profile.projects_path(), |store| {
        store.set(shop.clone());
        Ok(())
    })
    .unwrap();
    for (project, current) in [("", vec![]), ("project: shop\n", vec![linked.clone_path()])] {
        let plan = Plan::parse(&format!("{project}fix @w1:app Fix the bug")).unwrap();
        let updated = clones.update_plan(&plan, &[], &SquadStore::default()).await;
        assert_eq!(updated.current, current, "{project}");
    }
}

/// Issue #4421: only peers hold acme/app, whose newer commit adds plan conventions. With no web
/// UI, the check `schedule add` makes of a plan in its project brings Connect's copy up to date
/// first, and warns where the plan departs from them; that of a plan in no project leaves the
/// copy as it is. The copy is brought up to date too when the plan's folder has another name
/// than it, as no peer is there to say which repository the folder is of.
#[tokio::test]
async fn scheduling_a_projects_plan_with_no_web_ui_reads_the_conventions_added_since() {
    for (project, folder, updated, warned) in [
        ("", "app", false, false),
        ("project: shop\n", "app", true, true),
        ("project: shop\n", "backend", true, false),
    ] {
        let linked = Linked::held_by_peers();
        linked.push(
            &[(".proofkin/plan-conventions.md", "---\nchecks: ci\n---\n")],
            "Plan conventions",
        );
        let old = Linked::head(&linked.clone_path());
        let new = Linked::head(&linked.seed());
        let head = if updated { new } else { old };
        let plan = format!("{project}track: off\nchecks: local\nfix @w1:{folder} Fix the bug");
        let schedule = Schedule::new("nightly", "daily 02:00", &plan, "test").unwrap();
        let said = ui::check_schedule_plan(&linked.profile, &schedule)
            .await
            .unwrap();
        assert_eq!(Linked::head(&linked.clone_path()), head, "{plan}");
        let departs = |line: &String| line.contains("the plan conventions of app (acme/app)");
        assert_eq!(
            said.warnings.iter().any(departs),
            warned,
            "{plan}: {:?}",
            said.warnings
        );
    }
}

/// Issue #4421: only peers hold acme/app, whose plan conventions change after a plan in its
/// project was scheduled. A scheduled run brings no clone up to date itself, so the boss's
/// regular update does Connect's copy too, once for the two projects it is of: the run then
/// forces the check, and gives its pull request the label, that the repository asks for now.
#[tokio::test]
async fn a_scheduled_run_follows_conventions_changed_after_its_plan_was_scheduled() {
    let linked = Linked::held_by_peers();
    ProjectStore::update(&linked.profile.projects_path(), |store| {
        store.set(Project::new("both", &["acme/app".to_owned()], &[], None)?);
        Ok(())
    })
    .unwrap();
    let text = "project: shop\ntrack: off\nfix @w1:app verify=e2e Fix the bug\n\
                ship after fix pr @w1:app";
    let schedule = Schedule::new("nightly", "daily 02:00", text, "test").unwrap();
    linked.push(
        &[(
            ".proofkin/plan-conventions.md",
            "---\nforce: e2e\npr_labels: windows-ci\n---\n",
        )],
        "Plan conventions",
    );
    let plan = Plan::parse(&schedule.plan).unwrap();
    let rules = || {
        let conventions = Conventions::of_plan(&linked.profile, &plan);
        let squads = SquadStore::default();
        (
            conventions.forced(&plan.steps[0], &[], &squads),
            conventions.pr_labels(&plan.steps[1], &[], &squads),
        )
    };
    assert_eq!(rules(), (Vec::new(), Vec::new()), "the copy is behind");

    let updated = Clones::of(&linked.profile).update_idle().await;
    assert_eq!(updated.current, [linked.clone_path()], "{updated:?}");
    assert_eq!(
        rules(),
        (vec!["e2e".to_owned()], vec!["windows-ci".to_owned()])
    );
}
