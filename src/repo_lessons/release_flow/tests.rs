use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::*;
use crate::github::RepoStore;
use crate::pulls::approvals::Hub;
use crate::release_publish::GitHub;
use crate::repo_lessons::{By, release_auto::Change};
use crate::tracker::{Api, Reply};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PLAN: &str = "bump @w:app Bump Cargo.toml and Cargo.lock to 1.2.4\n\
                    ok after bump approve @me Check the two version lines\n\
                    ship after ok pr @w:app Bump to 1.2.4";

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    merged: bool,
    conclusion: Option<&'static str>,
    protected: bool,
    failed_job: bool,
    ordinary: bool,
    sign: Option<(Profile, String)>,
    published: Mutex<Option<Value>>,
    missing: Option<&'static str>,
    broken: Option<&'static str>,
    broken_upgrade: Option<&'static str>,
    foreign_tag: bool,
    building: bool,
    running: Option<&'static str>,
}

#[async_trait]
impl Api for Fake {
    async fn graphql(&self, query: &str, vars: Value) -> Result<Reply> {
        assert_eq!(vars["owner"], "example");
        assert_eq!(vars["name"], "app");
        let repo = if query.contains("query ReleaseRepo") {
            self.calls.lock().unwrap().push("trigger".into());
            json!({"nameWithOwner":"example/app", "defaultBranchRef":{"name":"main"},
                "latestRelease":{"tagName":"v1.2.3","tagCommit":{
                    "oid":"old","committedDate":"2026-01-01T00:00:00Z"}}})
        } else if query.contains("query ReleaseTarget") {
            assert_eq!(vars["tag"], "refs/tags/v1.2.4");
            let tagged = self.foreign_tag || self.called("POST git/refs") > 0;
            let object = if self.foreign_tag {
                "someone-elses-tag"
            } else {
                OBJECT
            };
            json!({"name":"app","nameWithOwner":"example/app",
                "defaultBranchRef":{"name":"main","target":{"oid":"newer"}},
                "ref":tagged.then(|| json!({"target":{"oid":object,"target":{"oid":SHA}}}))})
        } else if query.contains("query ReleaseCommit") {
            assert_eq!(vars["rev"], SHA);
            json!({"object":{"oid":SHA,"statusCheckRollup":{"state":"SUCCESS"}},"ux":null})
        } else {
            assert!(query.contains("query MergedPulls"));
            let mut nodes = vec![json!({"number":8,"title":"Fix",
                "mergedAt":"2026-01-02T00:00:00Z","mergeCommit":{"oid":"other"},
                "closingIssuesReferences":{"nodes":[{"number":4,"title":"Broken",
                    "labels":{"nodes":[{"name":if self.ordinary {"P2"} else {"P1"}}]},
                    "milestone":{"state":if self.ordinary {"OPEN"} else {"CLOSED"}}}]}})];
            if self.called("pulls/17") > 0 {
                for (number, title, day) in [(9, "Late", 3), (17, "Bump", 4), (18, "Next", 5)] {
                    nodes.push(json!({"number":number,"title":title,
                        "mergedAt":format!("2026-01-0{day}T00:00:00Z")}));
                }
            }
            json!({"pullRequests":{"nodes":nodes}})
        };
        Ok(Reply {
            data: json!({"repository":repo}),
            ..Default::default()
        })
    }
}

#[async_trait]
impl Hub for Fake {
    async fn graphql(&self, query: &str, vars: Value) -> Result<Reply> {
        Api::graphql(self, query, vars).await
    }

    async fn post(&self, endpoint: &str, _: Value) -> Result<()> {
        panic!("unexpected write to {endpoint}")
    }

    async fn get(&self, endpoint: &str) -> Result<Value> {
        let path = endpoint.strip_prefix("repos/example/app/").unwrap();
        self.calls.lock().unwrap().push(path.to_owned());
        let status = if self.conclusion.is_some() {
            "completed"
        } else {
            "in_progress"
        };
        Ok(match path {
            "pulls/17" => json!({"merged":self.merged, "state":"open",
                "base":{"ref":"main","repo":{"full_name":"example/app","default_branch":"main"}},
                "merge_commit_sha":SHA}),
            "rules/branches/main" if self.protected => json!([]),
            "branches/main/protection" if self.protected => json!({
                "required_status_checks":{"checks":[{"context":"tests","app_id":15368}]}
            }),
            p if p.starts_with("actions/runs?") => {
                assert!(p.contains(SHA));
                let run = |branch: &str, sha: &str, id, status: &str, result: Option<&str>| {
                    json!({"name":"windows","head_branch":branch,"head_sha":sha,"event":"push",
                        "id":id,"run_number":id,"status":status,"conclusion":result,"check_suite_id":id})
                };
                json!({"workflow_runs":[
                    run("topic", SHA, 8, "completed", Some("success")),
                    run("main", "other", 7, "completed", Some("success")),
                    run("main", SHA, 6, status, self.conclusion),
                    run("main", SHA, 5, "completed", Some("success"))
                ]})
            }
            p if p.starts_with(&format!("commits/{SHA}/check-runs?")) && self.protected => {
                let (status, conclusion) = if self.failed_job {
                    ("completed", Some("failure"))
                } else {
                    (status, self.conclusion)
                };
                json!({"check_runs":[{"name":"tests","head_sha":SHA,"id":8,"app":{"id":15368},
                    "check_suite":{"id":6},"status":status,"conclusion":conclusion}]})
            }
            _ => panic!("unexpected read {endpoint}"),
        })
    }
}

#[async_trait]
impl Boss for Fake {
    async fn upgrade_file(&self, name: &str, url: &str) -> Result<Vec<u8>> {
        assert_eq!(
            url,
            format!("https://github.com/example/app/releases/download/v1.2.4/{name}")
        );
        self.calls.lock().unwrap().push(format!("public {name}"));
        ensure!(
            self.broken_upgrade != Some(name),
            "could not download {name}"
        );
        Ok(self.file(name))
    }

    fn attest(&self, repo: &str, bundles: &[u8]) -> Result<crate::upgrade::attestation::Attested> {
        assert_eq!(repo, "example/app");
        assert_eq!(bundles, b"ATTESTATIONS.jsonl");
        Ok(crate::upgrade::attestation::Attested::for_test(
            "1.2.4".parse()?,
            FILES[4..]
                .iter()
                .map(|n| crate::evidence::sha256_hex(n.as_bytes()))
                .collect(),
        ))
    }

    fn running(&self, _: &Repo) -> Result<Version> {
        self.running.unwrap_or("1.2.3").parse()
    }

    async fn upgrade(
        &self,
        version: Version,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        reserve()?;
        self.calls
            .lock()
            .unwrap()
            .push(format!("upgrade {version}"));
        Ok(())
    }

    fn previous(&self, _: &Repo) -> Result<Option<String>> {
        Ok(Some(PLAN.replace("1.2.4", "1.2.3")))
    }

    async fn draft(&self, ask: Ask) -> Result<String> {
        ask.validate()?;
        assert!(ask.plan().contains("1.2.3"));
        assert!(ask.note().contains("1.2.4"));
        self.calls.lock().unwrap().push("draft".into());
        Ok(PLAN.into())
    }

    async fn submit(&self, run: &str, plan: &str, bump: ReleaseBump) -> Result<u64> {
        assert!(!run.is_empty());
        assert_eq!(plan, PLAN);
        assert_eq!(bump.signoff, "ok");
        assert_eq!(bump.repository.slug, "example/app");
        assert_eq!(bump.old.to_string(), "1.2.3");
        assert_eq!(bump.new.to_string(), "1.2.4");
        if let Some((profile, patch)) = &self.sign {
            bump.sign_test_bump(profile, plan, run, patch).await;
            self.calls.lock().unwrap().push("approved".into());
        }
        self.calls.lock().unwrap().push("submit".into());
        Ok(42)
    }

    fn progress(&self, _: &str) -> Result<Option<Progress>> {
        let started = self.calls.lock().unwrap().iter().any(|c| c == "submit");
        Ok(started.then(|| Progress {
            plan: 42,
            pull: Some(PullRef {
                number: 17,
                url: "https://github.com/example/app/pull/17".into(),
            }),
        }))
    }
}

const OBJECT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const FILES: &[&str] = &[
    "SHA256SUMS",
    "ATTESTATIONS.jsonl",
    "install.sh",
    "install.ps1",
    "proofkin-aarch64-apple-darwin.tar.gz",
    "proofkin-x86_64-unknown-linux-gnu.tar.gz",
    "proofkin-aarch64-unknown-linux-gnu.tar.gz",
    "proofkin-x86_64-pc-windows-msvc.zip",
    "proofkin-aarch64-pc-windows-msvc.zip",
    "proofkin-x86_64-pc-windows-msvc-symbols.zip",
    "proofkin-aarch64-pc-windows-msvc-symbols.zip",
];

impl Fake {
    fn called(&self, what: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| *c == what)
            .count()
    }

    fn file(&self, name: &str) -> Vec<u8> {
        if name != "SHA256SUMS" {
            return name.as_bytes().to_vec();
        }
        FILES[1..]
            .iter()
            .filter(|n| Some(**n) != self.missing)
            .map(|n| format!("{}  {n}\n", crate::evidence::sha256_hex(n.as_bytes())))
            .collect::<String>()
            .into_bytes()
    }

    fn release(&self) -> Value {
        let assets: Vec<_> = FILES
            .iter()
            .enumerate()
            .filter(|(_, n)| Some(**n) != self.missing)
            .map(|(id, name)| {
                json!({"id":id,"name":name,"browser_download_url":
                    format!("https://github.com/example/app/releases/download/v1.2.4/{name}")})
            })
            .collect();
        let mut release = self.published.lock().unwrap().clone().unwrap_or(json!({}));
        release["assets"] = json!(assets);
        release["id"] = json!(71);
        release["tag_name"] = json!("v1.2.4");
        release
    }
}

#[async_trait]
impl GitHub for Fake {
    async fn rest(&self, method: &str, endpoint: &str, body: Option<Value>) -> Result<Value> {
        let path = endpoint.strip_prefix("repos/example/app/").unwrap();
        self.calls.lock().unwrap().push(format!("{method} {path}"));
        Ok(match (method, path) {
            ("GET", p) if p == format!("compare/{SHA}...main") => json!({"status":"ahead"}),
            ("POST", "git/tags") => {
                let body = body.unwrap();
                assert_eq!(body["object"], SHA);
                assert_eq!(body["tag"], "v1.2.4");
                json!({"sha":OBJECT})
            }
            ("POST", "git/refs") => {
                assert_eq!(
                    body.unwrap(),
                    json!({"ref":"refs/tags/v1.2.4","sha":OBJECT})
                );
                json!({"ref":"refs/tags/v1.2.4"})
            }
            ("GET", p) if p.starts_with("actions/runs?event=push") => {
                assert!(p.contains(SHA));
                let status = if self.building {
                    "in_progress"
                } else {
                    "completed"
                };
                json!({"workflow_runs":[{"head_branch":"v1.2.4","head_sha":SHA,"name":"release",
                        "path":".github/workflows/release.yml","status":status,"conclusion":"success"}]})
            }
            ("GET", "releases?per_page=30") => json!([self.release()]),
            ("PATCH", "releases/71") => {
                let body = body.unwrap();
                assert_eq!(body["make_latest"], "true");
                *self.published.lock().unwrap() = Some(body);
                self.release()
            }
            ("GET", "releases/latest" | "releases/tags/v1.2.4") => self.release(),
            _ => panic!("unexpected {method} {endpoint}"),
        })
    }

    async fn download(&self, endpoint: &str) -> Result<Vec<u8>> {
        let id: usize = endpoint
            .strip_prefix("repos/example/app/releases/assets/")
            .unwrap()
            .parse()?;
        let name = FILES[id];
        self.calls.lock().unwrap().push(format!("asset {name}"));
        Ok(if self.broken == Some(name) {
            vec![0]
        } else {
            self.file(name)
        })
    }
}

/// A local repository without a remote. Sign Git's actual patch, as a worker does.
async fn bump_patch(repo: &Repo) -> String {
    use crate::repo_lessons::tests::run_git;

    let dir = &repo.path;
    std::fs::create_dir(dir).unwrap();
    run_git(dir, &["init", "-b", "main"]).await;
    for version in ["1.2.3", "1.2.4"] {
        let package = format!("name = \"app\"\nversion = \"{version}\"\n");
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\n{package}edition = \"2024\"\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("Cargo.lock"),
            format!("version = 4\n\n[[package]]\n{package}"),
        )
        .unwrap();
        run_git(dir, &["add", "Cargo.toml", "Cargo.lock"]).await;
        run_git(dir, &["commit", "--no-gpg-sign", "-m", version]).await;
    }
    crate::repo_lessons::git(dir, &["diff", "--binary", "HEAD^..HEAD"])
        .await
        .unwrap()
}

#[tokio::test]
async fn release_resumes_from_failed_checks_through_publish_and_verified_boss_restart() {
    let (root, p, repo) = fixture(false);
    let mut fake = Fake {
        sign: Some((p.clone(), bump_patch(&repo).await)),
        merged: true,
        conclusion: Some("failure"),
        ..Default::default()
    };
    reach(&p, &repo, &fake, Stage::Checks).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let held = cards(&p).unwrap();
    let why = held[0]["hold"].as_str().unwrap();
    assert!(why.contains("windows") && why.contains(SHA));
    assert_eq!(fake.called("approved"), 1);
    assert_eq!(fake.called("POST git/tags"), 0);

    let p = Profile::open_in(root.path(), "boss").unwrap();
    let repo = RepoStore::load(&p.repos_path()).unwrap().repos.remove(0);
    let before = fake.calls.lock().unwrap().len();
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    let calls = fake.calls.lock().unwrap()[before..].to_vec();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with(&format!("actions/runs?head_sha={SHA}")));
    let node = std::process::Command::new("node")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/needs_you.test.cjs"))
        .arg("releaseHold")
        .arg(serde_json::to_string(&held).unwrap())
        .output()
        .unwrap();
    assert!(
        node.status.success(),
        "{}",
        String::from_utf8_lossy(&node.stderr)
    );

    fake.conclusion = Some("success");
    fake.building = true;
    reach(&p.reload().unwrap(), &repo, &fake, Stage::Publish).await;
    tick(&p.reload().unwrap(), &repo, &fake, &fake)
        .await
        .unwrap();
    assert_eq!(fake.called("GET releases?per_page=30"), 0);
    assert!(manages(&p, "example/app", "1.2.4".parse().unwrap()).unwrap());
    assert!(!manages(&p, "example/another", "1.2.4".parse().unwrap()).unwrap());
    fake.building = false;
    for _ in 0..12 {
        tick(&p.reload().unwrap(), &repo, &fake, &fake)
            .await
            .unwrap();
        let state = read(&p, &repo).unwrap().unwrap();
        assert!(state.hold.is_none(), "{state:?}");
        if fake.called("upgrade 1.2.4") == 1 {
            break;
        }
    }
    assert_eq!(fake.called("POST git/refs"), 1);
    let published = fake.published.lock().unwrap().clone().unwrap();
    let notes = published["body"].as_str().unwrap();
    for pr in ["#8", "#9", "#17"] {
        assert_eq!(notes.matches(pr).count(), 1, "{notes}");
    }
    assert!(!notes.contains("#18"));
    for name in FILES {
        assert_eq!(fake.called(&format!("asset {name}")), 1, "{name}");
        if !name.starts_with("install.") {
            assert_eq!(fake.called(&format!("public {name}")), 1, "{name}");
        }
    }
    assert_eq!(fake.called("GET releases/tags/v1.2.4"), 1);
    assert_eq!(fake.called("GET releases/latest"), 1);
    assert_eq!(fake.called("upgrade 1.2.4"), 1);
    tick(&p.reload().unwrap(), &repo, &fake, &fake)
        .await
        .unwrap();
    let held = cards(&p).unwrap();
    assert!(held[0]["hold"].as_str().unwrap().contains("1.2.4"));
    fake.running = Some("1.2.4");
    tick(&p.reload().unwrap(), &repo, &fake, &fake)
        .await
        .unwrap();
    let finished = cards(&p).unwrap();
    assert_eq!(finished[0]["stage"], "deployed");
    assert!(finished[0]["hold"].is_null());
    for call in [
        "draft",
        "submit",
        "POST git/tags",
        "POST git/refs",
        "PATCH releases/71",
        "upgrade 1.2.4",
    ] {
        assert_eq!(fake.called(call), 1, "{call}");
    }
}

#[tokio::test]
async fn a_saved_ready_release_rechecks_workflows_before_creating_a_tag() {
    let (_root, p, repo) = fixture(false);
    let mut fake = Fake {
        merged: true,
        conclusion: Some("success"),
        ..Default::default()
    };
    reach(&p, &repo, &fake, Stage::Ready).await;
    fake.conclusion = Some("failure");
    tick(&p.reload().unwrap(), &repo, &fake, &fake)
        .await
        .unwrap();
    let held = cards(&p).unwrap();
    assert_eq!(held[0]["stage"], "checks");
    assert!(held[0]["hold"].as_str().unwrap().contains("windows"));
    assert_eq!(fake.called("POST git/tags"), 0);
    fake.conclusion = None;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    fake.conclusion = Some("success");
    reach(&p, &repo, &fake, Stage::Publish).await;
    assert_eq!(fake.called("POST git/refs"), 1);
}

#[tokio::test]
async fn protected_repositories_cannot_be_enabled_or_resume_release_writes() {
    let (_root, p, mut repo) = fixture(false);
    let fake = Fake {
        merged: true,
        conclusion: Some("success"),
        ..Default::default()
    };
    let mut state = reach(&p, &repo, &fake, Stage::Deploy).await;
    repo.slug = "McBelton/Proofkin".into();
    let change = Change {
        enabled: Some(true),
        ..Default::default()
    };
    let by = By {
        name: "owner".into(),
        id: "id".into(),
    };
    assert!(change.save(&p, &repo, &by, "test").is_err());
    assert!(!Settings::read(&p, &repo).unwrap().enabled);
    fake.calls.lock().unwrap().clear();
    for stage in [Stage::Ready, Stage::Publish, Stage::Deploy] {
        state.stage = stage;
        Store::update(&p.dir, &repo, |store| {
            store.release_auto.enabled = true;
            store.release_flow = Some(state.clone());
        })
        .unwrap();
        let error = tick(&p, &repo, &fake, &fake).await.unwrap_err();
        assert!(error.to_string().contains("protected"));
    }
    assert!(fake.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_preexisting_or_replaced_tag_is_never_adopted_even_on_the_right_commit() {
    for existing in [true, false] {
        let (_root, p, repo) = fixture(false);
        let mut fake = Fake {
            merged: true,
            conclusion: Some("success"),
            ..Default::default()
        };
        let stage = if existing {
            Stage::Ready
        } else {
            Stage::Publish
        };
        reach(&p, &repo, &fake, stage).await;
        fake.foreign_tag = true;
        tick(&p.reload().unwrap(), &repo, &fake, &fake)
            .await
            .unwrap();
        let held = cards(&p).unwrap();
        assert!(held[0]["hold"].as_str().unwrap().contains("tag"));
        assert_eq!(fake.called("POST git/refs"), usize::from(!existing));
        assert_eq!(fake.called("PATCH releases/71"), 0);
    }
}

#[tokio::test]
async fn missing_or_corrupt_assets_hold_the_tag_without_republishing_or_installing() {
    for (missing, broken) in [
        (Some(FILES[4]), None),
        (Some(FILES[0]), None),
        (None, Some("install.sh")),
    ] {
        let (_root, p, repo) = fixture(false);
        let fake = Fake {
            merged: true,
            conclusion: Some("success"),
            missing,
            broken,
            ..Default::default()
        };
        reach(&p, &repo, &fake, Stage::Ready).await;
        for _ in 0..6 {
            tick(&p.reload().unwrap(), &repo, &fake, &fake)
                .await
                .unwrap();
        }
        let held = cards(&p).unwrap();
        assert!(
            held[0]["hold"]
                .as_str()
                .unwrap()
                .contains(missing.or(broken).unwrap()),
            "{held:?}"
        );
        assert_eq!(fake.called("POST git/refs"), 1);
        assert_eq!(fake.called("PATCH releases/71"), 0);
        assert_eq!(fake.called("upgrade 1.2.4"), 0);
    }
}

#[tokio::test]
async fn a_failed_public_upgrade_download_holds_the_published_release_across_restart() {
    let (_root, p, repo) = fixture(false);
    let name = FILES[7];
    let mut fake = Fake {
        merged: true,
        conclusion: Some("success"),
        broken_upgrade: Some(name),
        ..Default::default()
    };
    reach(&p, &repo, &fake, Stage::Verify).await;
    for _ in 0..3 {
        tick(&p.reload().unwrap(), &repo, &fake, &fake)
            .await
            .unwrap();
    }
    let held = cards(&p).unwrap();
    assert!(held[0]["hold"].as_str().unwrap().contains(name));
    assert_eq!(fake.called("POST git/refs"), 1);
    assert_eq!(fake.called("PATCH releases/71"), 1);
    assert_eq!(fake.called("upgrade 1.2.4"), 0);
    fake.broken_upgrade = None;
    for enabled in [false, true] {
        Change {
            enabled: Some(enabled),
            ..Default::default()
        }
        .save(
            &p,
            &repo,
            &By {
                name: "owner".into(),
                id: "id".into(),
            },
            "test",
        )
        .unwrap();
    }
    reach(&p, &repo, &fake, Stage::Deploy).await;
    assert_eq!(fake.called("PATCH releases/71"), 1);
}

fn fixture(protected: bool) -> (tempfile::TempDir, Profile, Repo) {
    let root = tempfile::tempdir().unwrap();
    let p = Profile::open_in(root.path(), "boss").unwrap();
    p.save().unwrap();
    let repo = Repo {
        name: "app".into(),
        slug: "example/app".into(),
        host: "github.com".into(),
        branch: "main".into(),
        path: root.path().join("app"),
    };
    RepoStore {
        repos: vec![repo.clone()],
    }
    .save(&p.repos_path())
    .unwrap();
    Change {
        enabled: Some(true),
        trigger: Some(Trigger::Urgent),
        workflows: (!protected).then(|| vec!["windows".into()]),
    }
    .save(
        &p,
        &repo,
        &By {
            name: "owner".into(),
            id: "id".into(),
        },
        "test",
    )
    .unwrap();
    (root, p, repo)
}

async fn reach(p: &Profile, repo: &Repo, fake: &Fake, target: Stage) -> State {
    for _ in 0..10 {
        tick(p, repo, fake, fake).await.unwrap();
        let state = read(p, repo).unwrap().unwrap();
        if state.stage == target {
            return state;
        }
        assert!(state.hold.is_none(), "{state:?}");
    }
    panic!("didn't reach {target:?}")
}

#[tokio::test]
async fn failed_workflow_holds_the_merge_commit_in_needs_you_without_rerunning() {
    let (_root, p, repo) = fixture(false);
    let mut fake = Fake {
        merged: true,
        conclusion: Some("failure"),
        ..Default::default()
    };
    let checks = reach(&p, &repo, &fake, Stage::Checks).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let held = cards(&p).unwrap();
    let why = held[0]["hold"].as_str().unwrap();
    assert!(why.contains("windows") && why.contains(SHA) && why.contains("failure"));
    assert_eq!(held[0]["plan_id"], 42);
    assert_eq!(held[0]["entered_ms"], checks.entered_ms);
    assert!(held[0]["held_ms"].is_number());
    tick(&p.reload().unwrap(), &repo, &fake, &fake)
        .await
        .unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    fake.conclusion = Some("success");
    reach(&p, &repo, &fake, Stage::Ready).await;
    assert!(cards(&p).unwrap()[0]["hold"].is_null());
}

#[tokio::test]
async fn restart_follows_the_saved_pull_then_only_the_protected_checks_on_its_merge() {
    let (_root, p, repo) = fixture(true);
    let fake = Fake::default();
    let merge = reach(&p, &repo, &fake, Stage::Merge).await;
    assert_eq!(merge.pull_request.as_ref().unwrap().number, 17);
    assert_eq!(merge.plan.as_deref(), Some(PLAN));
    assert_eq!(merge.version.as_deref(), Some("1.2.4"));
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(read(&p, &repo).unwrap().unwrap(), merge);
    let mut restarted = Fake {
        merged: true,
        protected: true,
        ..Default::default()
    };
    let p = p.reload().unwrap();
    let checks = reach(&p, &repo, &restarted, Stage::Checks).await;
    assert_eq!(checks.commit.as_deref(), Some(SHA));
    assert_eq!(checks.run, merge.run);
    restarted.calls.lock().unwrap().clear();
    tick(&p, &repo, &restarted, &restarted).await.unwrap();
    assert_eq!(read(&p, &repo).unwrap().unwrap(), checks);
    // A required job can fail while other jobs in its workflow still run.
    restarted.failed_job = true;
    tick(&p, &repo, &restarted, &restarted).await.unwrap();
    let held = cards(&p).unwrap();
    let why = held[0]["hold"].as_str().unwrap();
    assert!(why.contains("windows / tests") && why.contains("failure"));
    restarted.failed_job = false;
    restarted.conclusion = Some("success");
    reach(&p.reload().unwrap(), &repo, &restarted, Stage::Ready).await;
    let calls = restarted.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .all(|c| c.contains(SHA) || c.ends_with("/main") || c.ends_with("/protection"))
    );
    assert!(calls.iter().any(|c| c.contains("check-runs")));
}

#[tokio::test]
async fn only_the_selected_trigger_starts_a_bump_and_disabled_repositories_do_nothing() {
    let (_root, p, repo) = fixture(false);
    let fake = Fake::default();
    let ordinary = Fake {
        ordinary: true,
        ..Default::default()
    };
    for (trigger, github, starts) in [
        (Trigger::After(2.try_into().unwrap()), &fake, false),
        (Trigger::After(1.try_into().unwrap()), &ordinary, true),
        (Trigger::AfterSet, &ordinary, false),
        (Trigger::AfterSet, &fake, true),
        (Trigger::Urgent, &ordinary, false),
        (Trigger::Urgent, &fake, true),
    ] {
        let mut state = State::waiting_for_trigger();
        state.trigger(github, &repo, &trigger).await.unwrap();
        assert_eq!(state.stage == Stage::Bump, starts, "{trigger:?}");
    }
    let mut state = State::waiting_for_trigger();
    let schedule = Trigger::Schedule("every 2h".into());
    state.trigger(&fake, &repo, &schedule).await.unwrap();
    assert_eq!(state.stage, Stage::Trigger);
    state.scheduled_from_ms -= 7_201_000;
    state.trigger(&fake, &repo, &schedule).await.unwrap();
    assert_eq!(state.stage, Stage::Bump);
    assert!(
        state
            .policy(&repo, &PLAN.replace("after ok", "after bump"))
            .is_err()
    );
    assert!(
        state
            .policy(&repo, &PLAN.replace(":app", ":other"))
            .is_err()
    );
    Store::update(&p.dir, &repo, |s| s.release_auto.enabled = false).unwrap();
    fake.calls.lock().unwrap().clear();
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(fake.calls.lock().unwrap().is_empty());
    assert!(cards(&p).unwrap().is_empty());
}

#[tokio::test]
async fn restart_keeps_the_draft_and_never_submits_an_acknowledged_plan_again() {
    let (_root, p, repo) = fixture(false);
    let first = Fake::default();
    reach(&p, &repo, &first, Stage::Bump).await;
    tick(&p, &repo, &first, &first).await.unwrap();
    let draft = read(&p, &repo).unwrap().unwrap();
    assert_eq!(draft.plan.as_deref(), Some(PLAN));
    let second = Fake::default();
    tick(&p.reload().unwrap(), &repo, &second, &second)
        .await
        .unwrap();
    assert_eq!(second.calls.lock().unwrap().as_slice(), ["submit"]);
    let submitted = read(&p, &repo).unwrap().unwrap();
    assert_eq!(submitted.run, draft.run);
    assert_eq!(submitted.entered_ms, draft.entered_ms);
    assert_eq!(submitted.plan_id, Some(42));
    // Power loss after the runner took the plan but before the engine got its id.
    Store::update(&p.dir, &repo, |s| {
        let state = s.release_flow.as_mut().unwrap();
        state.plan_id = None;
        state.submitting = true;
    })
    .unwrap();
    let missing = Fake::default();
    tick(&p.reload().unwrap(), &repo, &missing, &missing)
        .await
        .unwrap();
    assert!(missing.calls.lock().unwrap().is_empty());
    assert!(
        read(&p, &repo)
            .unwrap()
            .unwrap()
            .hold
            .unwrap()
            .contains("missing")
    );
    reach(&p, &repo, &second, Stage::Merge).await;
    assert_eq!(second.calls.lock().unwrap().as_slice(), ["submit"]);
}
