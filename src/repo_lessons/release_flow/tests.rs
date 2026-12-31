use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::agents::Stands;
use super::*;
use crate::github::RepoStore;
use crate::pulls::approvals::Hub;
use crate::release_publish::{GitHub, Role};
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
    merged_at: Option<&'static str>,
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
    /// This write fails before GitHub makes it.
    rejected: Option<&'static str>,
    closed: bool,
    stopped: bool,
    no_runs: bool,
    /// The workflow runs GitHub lists for the merge commit, instead of windows's.
    runs: Option<Vec<Value>>,
    truncated: bool,
    restart_due: bool,
    /// The plan it drafts, instead of [`PLAN`].
    drafted: Option<&'static str>,
    /// The repository, instead of example/app.
    slug: Option<&'static str>,
    /// The name and the GraphQL id GitHub answers with for the linked name.
    resolved: Option<(&'static str, &'static str)>,
    /// What GitHub answers of a protected one, instead of [`role`]'s maintainer.
    role: Option<fn(&Fake) -> Value>,
    /// The owner turns the releases off during this call.
    turns_off: Option<(&'static str, Profile, Repo)>,
    /// The other agents on the boss's machine.
    agents: Mutex<Vec<agents::Seen>>,
}

#[async_trait]
impl Api for Fake {
    async fn graphql(&self, query: &str, vars: Value) -> Result<Reply> {
        let slug = self.slug();
        let (owner, name) = slug.split_once('/').unwrap();
        assert_eq!(vars["owner"], owner);
        assert_eq!(vars["name"], name);
        let repo = if query.contains("query ReleaseRepo") {
            self.calls.lock().unwrap().push("trigger".into());
            let (name, id) = self.resolved.unwrap_or((slug, "R_other"));
            json!({"id":id, "nameWithOwner":name, "defaultBranchRef":{"name":"main"},
                "latestRelease":{"tagName":"v1.2.3","tagCommit":{
                    "oid":"old","committedDate":"2026-01-01T00:00:00Z"}}})
        } else if query.contains("query ReleaseTarget") {
            assert_eq!(vars["tag"], "refs/tags/v1.2.4");
            let tagged = self.foreign_tag || self.called("tagged") > 0;
            let object = if self.foreign_tag {
                "someone-elses-tag"
            } else {
                OBJECT
            };
            json!({"id":"R_other","name":name,"nameWithOwner":slug,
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
                // The next one merged in the same second as the bump, but after it.
                for (number, title, day, commit) in [
                    (9, "Late", 3, "late"),
                    (17, "Bump", 4, SHA),
                    (18, "Next", 4, "next"),
                ] {
                    nodes.push(json!({"number":number,"title":title,
                        "mergedAt":format!("2026-01-0{day}T00:00:00Z"),
                        "mergeCommit":{"oid":commit}}));
                }
            }
            json!({"pullRequests":{"nodes":nodes,
                "pageInfo":{"hasNextPage":self.truncated,"endCursor":"next"}}})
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
        let path = self.path(endpoint);
        self.calls.lock().unwrap().push(path.to_owned());
        let status = if self.conclusion.is_some() {
            "completed"
        } else {
            "in_progress"
        };
        Ok(match path {
            "pulls/17" => json!({"merged":self.merged, "merged_at":self.merged_at,
                "state":if self.closed {"closed"} else {"open"},
                "base":{"ref":"main","repo":{"full_name":self.slug(),"default_branch":"main"}},
                "merge_commit_sha":SHA}),
            "rules/branches/main" if self.protected => json!([]),
            "branches/main/protection" if self.protected => json!({
                "required_status_checks":{"checks":[{"context":"tests","app_id":15368}]}
            }),
            p if p.starts_with("actions/runs?") => {
                assert!(p.contains(SHA));
                if let Some(runs) = &self.runs {
                    return Ok(json!({"workflow_runs":runs}));
                }
                let run = |branch: &str, sha: &str, id, status: &str, result: Option<&str>| {
                    json!({"name":"windows","head_branch":branch,"head_sha":sha,"event":"push",
                        "id":id,"run_number":id,"status":status,"conclusion":result,"check_suite_id":id})
                };
                let mut runs = vec![
                    run("topic", SHA, 8, "completed", Some("success")),
                    run("main", "other", 7, "completed", Some("success")),
                ];
                if !self.no_runs {
                    runs.push(run("main", SHA, 6, status, self.conclusion));
                    runs.push(run("main", SHA, 5, "completed", Some("success")));
                }
                json!({"workflow_runs":runs})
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
            format!(
                "https://github.com/{}/releases/download/v1.2.4/{name}",
                self.slug()
            )
        );
        self.calls.lock().unwrap().push(format!("public {name}"));
        ensure!(
            self.broken_upgrade != Some(name),
            "could not download {name}"
        );
        Ok(self.file(name))
    }

    fn attest(&self, repo: &str, bundles: &[u8]) -> Result<crate::upgrade::attestation::Attested> {
        assert_eq!(repo, self.slug());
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
        manifest: &str,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        assert_eq!(manifest, crate::evidence::sha256_hex(&self.file(FILES[0])));
        ensure!(self.rejected != Some("upgrade"), "its owner pinned it");
        self.off_at("upgrade");
        reserve()?;
        self.calls
            .lock()
            .unwrap()
            .push(format!("upgrade {version}"));
        Ok(())
    }

    fn machine_agents(&self, version: Version, _: u64, _: &[&str]) -> Vec<agents::Seen> {
        assert_eq!(version.to_string(), "1.2.4");
        self.agents.lock().unwrap().clone()
    }

    fn upgrade_agent(&self, id: &str) -> Result<()> {
        let call = format!("ask {id}");
        self.calls.lock().unwrap().push(call.clone());
        self.off_at(&call);
        ensure!(self.rejected != Some(call.as_str()), "connection lost");
        Ok(())
    }

    fn previous(&self, _: &Repo) -> Result<Option<String>> {
        Ok(Some(PLAN.replace("1.2.4", "1.2.3")))
    }

    fn admit_draft(&self) -> Option<Box<dyn Send>> {
        (!self.restart_due).then(|| Box::new(()) as Box<dyn Send>)
    }

    async fn draft(&self, ask: Ask) -> Result<String> {
        ask.validate()?;
        assert!(ask.plan().contains("1.2.3"));
        assert!(ask.note().contains("1.2.4"));
        self.calls.lock().unwrap().push("draft".into());
        self.off_at("draft");
        Ok(self.drafted.unwrap_or(PLAN).into())
    }

    async fn submit(&self, run: &str, plan: &str, bump: ReleaseBump) -> Result<u64> {
        assert!(!run.is_empty());
        assert_eq!(plan, self.drafted.unwrap_or(PLAN));
        assert_eq!(bump.signoff, "ok");
        assert_eq!(bump.repository.slug, self.slug());
        assert_eq!(bump.old.to_string(), "1.2.3");
        assert_eq!(bump.new.to_string(), "1.2.4");
        if let Some((profile, patch)) = &self.sign {
            bump.sign_test_bump(profile, plan, run, patch).await;
            self.calls.lock().unwrap().push("approved".into());
        }
        self.calls.lock().unwrap().push("submit".into());
        Ok(42)
    }

    fn progress(&self, run: &str) -> Result<Option<Progress>> {
        let started = self.calls.lock().unwrap().iter().any(|c| c == "submit");
        Ok(started.then(|| Progress {
            plan: 42,
            run: run.to_owned(),
            pull: (!self.stopped).then(|| PullRef {
                number: 17,
                url: format!("https://github.com/{}/pull/17", self.slug()),
            }),
            ended: self.stopped,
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
    fn slug(&self) -> &'static str {
        self.slug.unwrap_or("example/app")
    }

    fn path<'a>(&self, endpoint: &'a str) -> &'a str {
        let path = endpoint
            .strip_prefix("repos/")
            .and_then(|path| path.strip_prefix(self.slug()));
        path.and_then(|path| path.strip_prefix('/')).unwrap()
    }

    /// Agent `name` is on the boss's machine, on `version`, and stands so from now on.
    fn agent(&self, name: &str, version: &str, stands: Stands) {
        let mut agents = self.agents.lock().unwrap();
        agents.retain(|agent| agent.id != name);
        agents.push(agents::Seen {
            id: name.into(),
            name: name.into(),
            version: version.parse().ok(),
            stands,
        });
    }

    fn off_at(&self, call: &str) {
        if let Some((at, p, repo)) = &self.turns_off
            && *at == call
        {
            turn_off(p, repo);
        }
    }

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
                    format!("https://github.com/{}/releases/download/v1.2.4/{name}", self.slug())})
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
        if endpoint == format!("repos/{}", self.slug()) {
            assert!(self.slug.is_some(), "only a protected one costs a call");
            self.calls.lock().unwrap().push("role".into());
            let answer = self.role.unwrap_or(|_| role(7, PROTECTED, true));
            return Ok(answer(self));
        }
        let path = self.path(endpoint);
        let call = format!("{method} {path}");
        self.calls.lock().unwrap().push(call.clone());
        self.off_at(&call);
        ensure!(self.rejected != Some(call.as_str()), "connection lost");
        Ok(match (method, path) {
            ("GET", p) if p == format!("compare/{SHA}...main") => json!({"status":"ahead"}),
            ("GET", p) if p == format!("compare/old...{SHA}?per_page=100&page=1") => {
                json!({"total_commits":3,
                    "commits":[{"sha":"other"},{"sha":"late"},{"sha":SHA}]})
            }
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
                self.calls.lock().unwrap().push("tagged".into());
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
            ("GET", "releases/71" | "releases/latest" | "releases/tags/v1.2.4") => self.release(),
            _ => panic!("unexpected {method} {endpoint}"),
        })
    }

    async fn download(&self, endpoint: &str) -> Result<Vec<u8>> {
        let id: usize = self
            .path(endpoint)
            .strip_prefix("releases/assets/")
            .unwrap()
            .parse()?;
        let name = FILES[id];
        self.calls.lock().unwrap().push(format!("asset {name}"));
        self.off_at(&format!("asset {name}"));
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
    state.backlog_set = scheduler::Set::from([(1, "one".into()), (2, "two".into())]);
    for stage in [Stage::Trigger, Stage::Ready, Stage::Publish, Stage::Deploy] {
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
    switch(&p, &repo, false);
    switch(&p, &repo, true);
    reach(&p, &repo, &fake, Stage::Deploy).await;
    assert_eq!(fake.called("PATCH releases/71"), 1);
}

fn switch(p: &Profile, repo: &Repo, enabled: bool) {
    let change = Change {
        enabled: Some(enabled),
        ..Default::default()
    };
    let by = By {
        name: "owner".into(),
        id: "id".into(),
    };
    change.save(p, repo, &by, "test").unwrap();
}

fn hold(p: &Profile, repo: &Repo) -> String {
    let state = read(p, repo).unwrap().unwrap();
    state
        .hold
        .unwrap_or_else(|| panic!("not held at {:?}", state.stage))
}

fn ready() -> Fake {
    Fake {
        merged: true,
        conclusion: Some("success"),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_completed_backlog_set_waits_through_publication_until_the_boss_runs_its_release() {
    let (_root, profile, repo) = fixture(false);
    Change {
        trigger: Some(Trigger::AfterSet),
        ..Default::default()
    }
    .save(
        &profile,
        &repo,
        &By {
            name: "owner".into(),
            id: "id".into(),
        },
        "test",
    )
    .unwrap();
    let mut fake = Fake {
        ordinary: true,
        ..ready()
    };
    tick(&profile, &repo, &fake, &fake).await.unwrap();
    assert_eq!(
        read(&profile, &repo).unwrap().unwrap().stage,
        Stage::Trigger
    );
    scheduler::tests::finish_set(&profile).await;
    let set = scheduler::pending_set(&profile, &repo).unwrap();
    assert!(set.keys().eq(&[1, 2]));
    let other = scheduler::Set::from([(4, "other".into())]);
    scheduler::deployed(&profile, &repo, &other, "1.2.4").unwrap();
    assert_eq!(scheduler::pending_set(&profile, &repo).unwrap(), set);
    reach(&profile, &repo, &fake, Stage::Publish).await;
    let profile = profile.reload().unwrap();
    reach(&profile, &repo, &fake, Stage::Restart).await;
    assert_eq!(fake.called("PATCH releases/71"), 1);
    assert_eq!(scheduler::pending_set(&profile, &repo).unwrap(), set);
    let last_released = || {
        let saved = std::fs::read(profile.dir.join("backlogs.json")).unwrap();
        let saved: Value = serde_json::from_slice(&saved).unwrap();
        saved["github.com/example/app"]["last_released"].clone()
    };
    assert!(last_released().is_null());
    // Its agents hold up neither the count nor the next set.
    for (name, stands) in [
        ("busy", Stands::Busy("it upgrades once it is idle".into())),
        ("away", Stands::Away("not connected to the boss".into())),
        (
            "held",
            Stands::OnHold("its owner allows no upgrades".into()),
        ),
    ] {
        fake.agent(name, "1.2.3", stands);
    }
    fake.running = Some("1.2.4");
    reach(&profile, &repo, &fake, Stage::Deployed).await;
    assert!(scheduler::pending_set(&profile, &repo).unwrap().is_empty());
    let counted = json!({"version":"1.2.4", "items":[1, 2]});
    assert_eq!(last_released(), counted);
    scheduler::tests::start_next_set(&profile).await;
    // Looking again, also after a restart, counts neither that set again nor the next one.
    let profile = profile.reload().unwrap();
    for _ in 0..3 {
        tick(&profile, &repo, &fake, &fake).await.unwrap();
        assert!(due(&profile, &repo, &fake).is_empty());
    }
    assert_eq!(last_released(), counted);
    let saved = crate::backlog::Backlogs::load(&profile).unwrap();
    let (_, run) = saved.iter().next().unwrap();
    assert!(run.outcome(3).is_none() && run.run_id(3).is_some());

    let behind = || {
        let cards = cards(&profile).unwrap();
        let list = cards[0]["agents"]["list"].as_array().unwrap().clone();
        let mut left = Vec::new();
        for agent in list.into_iter().filter(|a| a["state"] != "upgraded") {
            left.push((agent["name"].clone(), agent["state"].clone()));
            assert!(!agent["why"].as_str().unwrap().is_empty());
        }
        left
    };
    let three = [
        (json!("away"), json!("away")),
        (json!("busy"), json!("busy")),
        (json!("held"), json!("on_hold")),
    ];
    assert_eq!(behind(), three);
    let node = std::process::Command::new("node")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/needs_you.test.cjs"))
        .arg("releaseAgents")
        .arg(serde_json::to_string(&cards(&profile).unwrap()).unwrap())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&node.stderr);
    assert!(node.status.success(), "{error}");
    for (left, name) in [(2, "busy"), (1, "away"), (0, "held")] {
        fake.agent(name, "1.2.4", Stands::Free);
        assert!(due(&profile, &repo, &fake).is_empty());
        let now = behind();
        assert_eq!(now.len(), left);
        assert!(now.iter().all(|agent| agent.0 != name));
    }
    assert_eq!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with("ask "))
            .count(),
        0
    );
}

/// Its owner finished an upgrade that was held or failed, or installed a later release.
#[tokio::test]
async fn a_set_counts_as_released_also_once_the_boss_was_upgraded_by_hand_or_past_its_release() {
    for (rejected, stage) in [(Some("upgrade"), Stage::Deploy), (None, Stage::Restart)] {
        for running in ["1.2.4", "1.2.5"] {
            let (_root, p, repo) = fixture(false);
            scheduler::tests::finish_set(&p).await;
            let mut fake = ready();
            fake.rejected = rejected;
            fake.agent("ada", "1.2.3", Stands::Free);
            reach(&p, &repo, &fake, stage).await;
            for _ in 0..2 {
                tick(&p, &repo, &fake, &fake).await.unwrap();
                assert!(!hold(&p, &repo).is_empty());
            }
            let set = scheduler::pending_set(&p, &repo).unwrap();
            assert!(set.keys().eq(&[1, 2]), "not before the boss runs it");
            fake.running = Some(running);
            tick(&p, &repo, &fake, &fake).await.unwrap();
            let state = read(&p, &repo).unwrap().unwrap();
            assert_eq!((state.stage, state.hold), (Stage::Deployed, None));
            assert!(scheduler::pending_set(&p, &repo).unwrap().is_empty());
            let installs = usize::from(stage == Stage::Restart);
            assert_eq!(fake.called("upgrade 1.2.4"), installs);
            // An agent still below the release follows the boss, also past it.
            let ada = due(&p, &repo, &fake);
            assert_eq!(ada, ["ada"], "{running}");
            let asked = agents::ask(&p, &repo, Ok(&fake), &fake, &ada).await;
            assert!(asked.unwrap());
            assert_eq!(fake.called("ask ada"), 1);
            fake.agent("ada", running, Stands::Free);
            assert!(due(&p, &repo, &fake).is_empty());
            assert!(said(&p, &repo).ends_with("ada upgraded"));
        }
    }
}

/// The agents that a look finds are to be asked to upgrade.
fn due(p: &Profile, repo: &Repo, fake: &Fake) -> Vec<String> {
    agents::refresh(p, repo, fake).unwrap()
}

/// A release that the boss runs, with `names` on its machine, still on the version before.
async fn released(names: &[&str], p: &Profile, repo: &Repo, fake: &mut Fake) {
    for name in names {
        fake.agent(name, "1.2.3", Stands::Free);
    }
    reach(p, repo, fake, Stage::Restart).await;
    assert!(due(p, repo, fake).is_empty(), "not before the boss runs it");
    fake.running = Some("1.2.4");
    reach(p, repo, fake, Stage::Deployed).await;
}

#[tokio::test]
async fn each_agent_of_the_machine_is_asked_once_also_when_the_boss_restarts_in_between() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    released(&["ada", "bob"], &p, &repo, &mut fake).await;
    let both = due(&p, &repo, &fake);
    assert_eq!(both, ["ada", "bob"]);
    assert!(
        said(&p, &repo)
            .contains("agents on this machine, to v1.2.4: ada not asked yet; bob not asked yet")
    );
    // The boss stops after it asked the first.
    assert!(
        agents::ask(&p, &repo, Ok(&fake), &fake, &both[..1])
            .await
            .unwrap()
    );
    let p = p.reload().unwrap();
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let left = due(&p, &repo, &fake);
    assert_eq!(left, ["bob"]);
    assert!(
        agents::ask(&p, &repo, Ok(&fake), &fake, &left)
            .await
            .unwrap()
    );
    fake.agent("ada", "1.2.4", Stands::Free);
    fake.agent("bob", "1.2.3", Stands::Upgrading("installing it".into()));
    assert!(due(&p, &repo, &fake).is_empty());
    assert!(said(&p, &repo).ends_with("ada upgraded; bob upgrading (installing it)"));
    // One that upgraded isn't asked again, whatever it runs later.
    fake.agent("ada", "1.2.3", Stands::Free);
    fake.agent("bob", "1.2.4", Stands::Free);
    assert!(due(&p, &repo, &fake).is_empty());
    assert!(said(&p, &repo).ends_with("ada upgraded; bob upgraded"));
    for call in [
        "ask ada",
        "ask bob",
        "POST git/refs",
        "PATCH releases/71",
        "upgrade 1.2.4",
    ] {
        assert_eq!(fake.called(call), 1, "{call}");
    }
    turn_off(&p, &repo);
    assert_eq!(status(&p, &repo).unwrap(), None);
}

#[tokio::test]
async fn an_agent_that_refused_or_could_not_be_asked_says_why_and_is_asked_again_later() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    fake.rejected = Some("ask bob");
    released(&["ada", "bob"], &p, &repo, &mut fake).await;
    let both = due(&p, &repo, &fake);
    assert!(
        agents::ask(&p, &repo, Ok(&fake), &fake, &both)
            .await
            .unwrap()
    );
    assert!(said(&p, &repo).ends_with("bob on hold (connection lost)"));
    let refused = |at_ms| Stands::Refused {
        why: "ada refused the upgrade: its owner pinned it".into(),
        at_ms,
    };
    let saved = |ago: u64| {
        Store::update(&p.dir, &repo, |store| {
            let agents = store.release_agents.take().unwrap();
            let mut agents = serde_json::to_value(agents).unwrap();
            for agent in agents["list"].as_array_mut().unwrap() {
                agent["asked_ms"] = json!(now_ms() - ago);
            }
            store.release_agents = Some(serde_json::from_value(agents).unwrap());
        })
        .unwrap();
    };
    fake.agent("ada", "1.2.3", refused(now_ms()));
    saved(61_000);
    assert_eq!(due(&p, &repo, &fake), ["bob"]);
    assert!(said(&p, &repo).contains("ada on hold (ada refused the upgrade: its owner pinned it)"));
    let six_hours = 6 * 60 * 60 * 1000;
    saved(six_hours);
    fake.agent("ada", "1.2.3", refused(now_ms() - six_hours));
    assert_eq!(due(&p, &repo, &fake), ["bob", "ada"]);
}

#[tokio::test]
async fn no_agent_is_asked_once_the_permission_to_release_is_gone() {
    type Change = fn(&mut Fake, &Profile, &Repo);
    let cases: [(&str, Change); 3] = [
        ("automatic releases are off", |fake, p, repo| {
            fake.turns_off = Some(("ask ada", p.clone(), repo.clone()));
        }),
        ("neither the admin nor the maintain role", |fake, _, _| {
            fake.role = Some(|fake| role(7, PROTECTED, fake.called("ask ada") == 0));
        }),
        (
            "not with the repository and name its owner allowed",
            |fake, _, _| {
                fake.role = Some(|fake| role(7 + fake.called("ask ada") as u64, PROTECTED, true));
            },
        ),
    ];
    for (why, change) in cases {
        let (_root, p, repo) = protected_fixture();
        let mut fake = protected_fake();
        released(&["ada", "bob", "cy"], &p, &repo, &mut fake).await;
        change(&mut fake, &p, &repo);
        let three = due(&p, &repo, &fake);
        assert_eq!(three.len(), 3);
        assert!(
            !agents::ask(&p, &repo, Ok(&fake), &fake, &three)
                .await
                .unwrap()
        );
        assert_eq!(fake.called("ask ada"), 1);
        assert_eq!(fake.called("ask bob") + fake.called("ask cy"), 0, "{why}");
        let left = due(&p, &repo, &fake);
        let said = said(&p, &repo);
        assert!(said.contains(why), "{said}");
        let off = !Settings::read(&p, &repo).unwrap().enabled;
        assert_eq!(left.is_empty(), off, "{why}");
        // It still notes which of them upgraded, and keeps the card until each has.
        fake.agent("bob", "1.2.4", Stands::Free);
        due(&p, &repo, &fake);
        assert_eq!(cards(&p).unwrap()[0]["enabled"], !off);
        assert_eq!(
            cards(&p).unwrap()[0]["agents"]["list"][1]["state"],
            "upgraded"
        );
    }

    // Nor by a boss that no longer runs the release.
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    released(&["ada"], &p, &repo, &mut fake).await;
    let ada = due(&p, &repo, &fake);
    fake.running = Some("1.2.3");
    assert!(
        !agents::ask(&p, &repo, Ok(&fake), &fake, &ada)
            .await
            .unwrap()
    );
    assert!(due(&p, &repo, &fake).is_empty());
    assert_eq!(fake.called("ask ada"), 0);
    assert!(said(&p, &repo).contains("the boss runs v1.2.3 now, not v1.2.4"));
}

#[tokio::test]
async fn a_set_that_finishes_during_a_release_is_in_it_only_if_the_bump_merged_later() {
    for (merged_at, included) in [
        ("2026-01-04T00:00:00Z", true),
        ("1970-01-01T00:01:00Z", false),
    ] {
        let (_root, profile, repo) = fixture(false);
        let mut fake = Fake::default();
        reach(&profile, &repo, &fake, Stage::Merge).await;
        scheduler::tests::finish_set(&profile).await;
        fake = Fake {
            merged_at: Some(merged_at),
            running: Some("1.2.4"),
            calls: fake.calls,
            ..ready()
        };
        reach(&profile, &repo, &fake, Stage::Deployed).await;
        let pending = scheduler::pending_set(&profile, &repo).unwrap();
        assert_eq!(pending.is_empty(), included, "{merged_at}: {pending:?}");
    }
}

#[tokio::test]
async fn a_lost_tag_or_release_edit_is_made_once_more_after_the_owner_resumes() {
    for (write, stage) in [
        ("POST git/refs", Stage::Publish),
        ("PATCH releases/71", Stage::Verify),
    ] {
        let (_root, p, repo) = fixture(false);
        let mut fake = ready();
        fake.rejected = Some(write);
        reach(&p, &repo, &fake, Stage::Ready).await;
        for _ in 0..4 {
            tick(&p, &repo, &fake, &fake).await.unwrap();
        }
        assert_eq!(read(&p, &repo).unwrap().unwrap().stage, stage);
        assert!(hold(&p, &repo).contains("connection lost"));
        assert_eq!(fake.called(write), 1, "not again by itself");
        // Turned off, the ordinary Latest poll still leaves this release alone.
        switch(&p, &repo, false);
        assert!(manages(&p, "example/app", "1.2.4".parse().unwrap()).unwrap());
        fake.rejected = None;
        switch(&p, &repo, true);
        reach(&p, &repo, &fake, Stage::Deploy).await;
        assert_eq!(fake.called(write), 2);
        assert_eq!(fake.called("tagged"), 1);
    }
}

#[tokio::test]
async fn a_lost_release_edit_never_overwrites_someone_elses() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    fake.rejected = Some("PATCH releases/71");
    reach(&p, &repo, &fake, Stage::Publish).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(hold(&p, &repo).contains("connection lost"));
    fake.rejected = None;
    *fake.published.lock().unwrap() = Some(json!({"name":"Mine","body":"By hand"}));
    switch(&p, &repo, false);
    switch(&p, &repo, true);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(hold(&p, &repo).contains("changed on GitHub"));
    assert_eq!(fake.called("PATCH releases/71"), 1);
}

#[tokio::test]
async fn an_abandoned_bump_is_replaced_once_the_owner_turns_releases_off_and_on() {
    for closed in [true, false] {
        let (_root, p, repo) = fixture(false);
        let mut fake = Fake {
            closed,
            stopped: !closed,
            ..Default::default()
        };
        reach(&p, &repo, &fake, Stage::Bump).await;
        for _ in 0..4 {
            tick(&p, &repo, &fake, &fake).await.unwrap();
        }
        let why = hold(&p, &repo);
        assert!(why.contains("without"), "{why}");
        switch(&p, &repo, false);
        switch(&p, &repo, true);
        let state = read(&p, &repo).unwrap().unwrap();
        assert_eq!(state.stage, Stage::Trigger);
        assert!(state.plan.is_none() && state.pull_request.is_none());
        let audit = crate::audit::AuditLog::read(&p.audit_path(), 10).unwrap();
        let origin = audit.last().unwrap().origin.as_deref().unwrap();
        assert!(origin.contains("giving up the untagged release v1.2.4"));
        fake.calls.lock().unwrap().clear();
        (fake.closed, fake.stopped) = (false, false);
        reach(&p, &repo, &fake, Stage::Merge).await;
        assert_eq!(fake.called("draft"), 1);
        // An open bump isn't abandoned.
        switch(&p, &repo, false);
        switch(&p, &repo, true);
        assert_eq!(read(&p, &repo).unwrap().unwrap().stage, Stage::Merge);
    }
}

#[tokio::test]
async fn a_required_workflow_that_never_runs_holds_after_ninety_minutes() {
    for protected in [false, true] {
        let (_root, p, repo) = fixture(protected);
        let mut fake = ready();
        (fake.protected, fake.no_runs) = (protected, true);
        reach(&p, &repo, &fake, Stage::Checks).await;
        tick(&p, &repo, &fake, &fake).await.unwrap();
        assert!(read(&p, &repo).unwrap().unwrap().hold.is_none());
        Store::update(&p.dir, &repo, |s| {
            s.release_flow.as_mut().unwrap().entered_ms -= WAIT.as_millis() as u64;
        })
        .unwrap();
        tick(&p, &repo, &fake, &fake).await.unwrap();
        let why = hold(&p, &repo);
        let name = if protected { "tests" } else { "windows" };
        assert!(why.contains(name) && why.contains(SHA) && why.contains("90 minutes"));
        fake.no_runs = false;
        tick(&p, &repo, &fake, &fake).await.unwrap();
        assert_eq!(read(&p, &repo).unwrap().unwrap().stage, Stage::Ready);
    }
}

#[tokio::test]
async fn skipped_and_neutral_pass_branch_protection_but_not_a_named_workflow() {
    for conclusion in ["skipped", "neutral"] {
        for protected in [true, false] {
            let (_root, p, repo) = fixture(protected);
            let mut fake = ready();
            (fake.protected, fake.conclusion) = (protected, Some(conclusion));
            reach(&p, &repo, &fake, Stage::Checks).await;
            tick(&p, &repo, &fake, &fake).await.unwrap();
            if protected {
                assert_eq!(read(&p, &repo).unwrap().unwrap().stage, Stage::Ready);
            } else {
                assert!(hold(&p, &repo).contains(conclusion));
            }
        }
    }
}

#[tokio::test]
async fn an_incomplete_history_holds_the_trigger_and_is_read_less_often() {
    let (_root, p, repo) = fixture(false);
    let mut fake = Fake {
        truncated: true,
        ..Default::default()
    };
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(hold(&p, &repo).contains("incomplete release notes"));
    assert_eq!(next_look(&p, &repo).unwrap(), Duration::from_secs(300));
    fake.truncated = false;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(read(&p, &repo).unwrap().unwrap().stage, Stage::Bump);
    assert_eq!(next_look(&p, &repo).unwrap(), Duration::from_secs(30));
}

#[tokio::test]
async fn a_draft_waits_while_the_boss_is_due_to_restart() {
    let (_root, p, repo) = fixture(false);
    let mut fake = Fake {
        restart_due: true,
        ..Default::default()
    };
    let due = reach(&p, &repo, &fake, Stage::Bump).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(read(&p, &repo).unwrap().unwrap(), due);
    assert_eq!(fake.called("draft"), 0);
    fake.restart_due = false;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(fake.called("draft"), 1);
}

#[tokio::test]
async fn a_setup_failure_is_the_cards_hold_until_it_ends() {
    let (_root, p, repo) = fixture(false);
    let error = anyhow::anyhow!("no GitHub account can read example/app");
    note_setup(&p, &repo, Some(&error)).unwrap();
    let held = cards(&p).unwrap();
    let why = held[0]["hold"].as_str().unwrap();
    assert!(why.contains("no GitHub account"));
    note_setup(&p, &repo, Some(&error)).unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    note_setup(&p, &repo, None).unwrap();
    assert!(cards(&p).unwrap()[0]["hold"].is_null());
    reach(&p, &repo, &Fake::default(), Stage::Bump).await;
}

#[test]
fn only_github_com_repositories_can_turn_automatic_releases_on() {
    let (_root, p, mut repo) = fixture(false);
    repo.host = "github.example.com".into();
    let change = Change {
        enabled: Some(true),
        ..Default::default()
    };
    let by = By {
        name: "owner".into(),
        id: "id".into(),
    };
    let error = change.save(&p, &repo, &by, "test").unwrap_err();
    assert!(error.to_string().contains("github.com"), "{error}");
    assert!(!Settings::read(&p, &repo).unwrap().enabled);
}

fn linked(slug: &str) -> (tempfile::TempDir, Profile, Repo) {
    let root = tempfile::tempdir().unwrap();
    let p = Profile::open_in(root.path(), "boss").unwrap();
    p.save().unwrap();
    let repo = Repo {
        name: "app".into(),
        slug: slug.into(),
        host: "github.com".into(),
        branch: "main".into(),
        path: root.path().join("app"),
    };
    RepoStore {
        repos: vec![repo.clone()],
    }
    .save(&p.repos_path())
    .unwrap();
    (root, p, repo)
}

fn owner() -> By {
    By {
        name: "owner".into(),
        id: "id".into(),
    }
}

fn fixture(protected: bool) -> (tempfile::TempDir, Profile, Repo) {
    let (root, p, repo) = linked("example/app");
    Change {
        enabled: Some(true),
        trigger: Some(Trigger::Urgent),
        workflows: (!protected).then(|| vec!["windows".into()]),
        ..Default::default()
    }
    .save(&p, &repo, &owner(), "test")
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
    let gate = Gate::of(&p, &repo).unwrap();
    for (trigger, github, starts) in [
        (Trigger::After(2.try_into().unwrap()), &fake, false),
        (Trigger::After(1.try_into().unwrap()), &ordinary, true),
        (Trigger::AfterSet, &ordinary, false),
        (Trigger::AfterSet, &fake, true),
        (Trigger::Urgent, &ordinary, false),
        (Trigger::Urgent, &fake, true),
    ] {
        let mut state = State::waiting_for_trigger();
        state.trigger(github, &gate, &repo, &trigger).await.unwrap();
        assert_eq!(state.stage == Stage::Bump, starts, "{trigger:?}");
    }
    let mut state = State::waiting_for_trigger();
    let schedule = Trigger::Schedule("every 2h".into());
    state.trigger(&fake, &gate, &repo, &schedule).await.unwrap();
    assert_eq!(state.stage, Stage::Trigger);
    state.scheduled_from_ms -= 7_201_000;
    state.trigger(&fake, &gate, &repo, &schedule).await.unwrap();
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

/// Issue #4620: a repository that keeps sign-offs and merges with its owner has its bump drafted
/// with `delegate: off` and `merge=owner`: the release starts it, and waits for its owner there.
#[tokio::test]
async fn a_bump_whose_sign_off_and_merge_stay_with_the_owner_still_starts() {
    let (_root, p, repo) = fixture(false);
    let kept = "delegate: off\n\
                bump @w:app Bump Cargo.toml and Cargo.lock to 1.2.4\n\
                ok after bump approve @me Check the two version lines\n\
                ship after ok pr @w:app merge=owner Bump to 1.2.4";
    let fake = Fake {
        drafted: Some(kept),
        ..Default::default()
    };
    let merge = reach(&p, &repo, &fake, Stage::Merge).await;
    assert_eq!(merge.plan.as_deref(), Some(kept));
    assert_eq!(fake.called("submit"), 1);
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

const PROTECTED: &str = "mcbelton/proofkin";

/// GitHub's answer about a repository and the account's role there.
fn role(id: u64, name: &str, maintain: bool) -> Value {
    json!({"id":id,"full_name":name,
        "permissions":{"admin":false,"maintain":maintain,"push":true}})
}

/// The owner turns the releases of a protected repository on.
fn allow(p: &Profile, repo: &Repo) {
    let role = Role {
        id: 7,
        repo: PROTECTED.into(),
        allowed: true,
    };
    Change {
        enabled: Some(true),
        trigger: Some(Trigger::Urgent),
        workflows: Some(vec!["windows".into()]),
        allow_protected: Some(true),
    }
    .save_with(Some(&role), p, repo, &owner(), "test")
    .unwrap();
}

pub(crate) fn turn_off(p: &Profile, repo: &Repo) {
    let off = Change {
        enabled: Some(false),
        ..Default::default()
    };
    off.save(p, repo, &owner(), "test").unwrap();
}

fn protected_fixture() -> (tempfile::TempDir, Profile, Repo) {
    let (root, p, repo) = linked(PROTECTED);
    allow(&p, &repo);
    (root, p, repo)
}

fn protected_fake() -> Fake {
    Fake {
        merged: true,
        conclusion: Some("success"),
        slug: Some(PROTECTED),
        ..Default::default()
    }
}

/// A protected repository whose release waits for its bump to merge.
pub(crate) async fn protected_bump() -> (tempfile::TempDir, Profile, Repo) {
    let (root, p, repo) = protected_fixture();
    let fake = Fake {
        merged: false,
        ..protected_fake()
    };
    reach(&p, &repo, &fake, Stage::Merge).await;
    (root, p, repo)
}

fn held(p: &Profile) -> String {
    let cards = cards(p).unwrap();
    cards[0]["hold"].as_str().unwrap_or_default().to_owned()
}

#[tokio::test]
async fn a_protected_release_goes_through_every_stage_and_is_confirmed_right_before_each_write() {
    let (root, p, repo) = protected_fixture();
    name_workflows(&p, &repo, &["ci", "windows", "ux"]);
    let file = root.path().join("notes.md");
    for (version, text) in [("v1.2.4", "# Faster\n\nBy hand: #8\n"), ("v1.2.5", "Later")] {
        std::fs::write(&file, text).unwrap();
        crate::release_notes::keep(&p.dir, &repo, version, &file).unwrap();
    }
    let mut fake = protected_fake();
    scheduler::tests::finish_set(&p).await;
    let backlogs = p.dir.join("backlogs.json");
    let set = std::fs::read_to_string(&backlogs).unwrap();
    std::fs::write(
        &backlogs,
        set.replace("github.com/example/app", "github.com/mcbelton/proofkin"),
    )
    .unwrap();
    let set = scheduler::pending_set(&p, &repo).unwrap();
    assert!(set.keys().eq(&[1, 2]));
    let mut runs = vec![passed_run("ci", 1), passed_run("windows", 2)];
    fake.runs = Some(runs.clone());
    reach(&p, &repo, &fake, Stage::Checks).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(said(&p, &repo).ends_with("waits for ux (no run yet)"));
    assert_eq!(fake.called("POST git/tags"), 0);
    runs.push(passed_run("ux", 3));
    fake.runs = Some(runs);
    released(&["ada"], &p, &repo, &mut fake).await;
    let published = fake.published.lock().unwrap().clone().unwrap();
    assert_eq!(
        published["body"],
        "# Faster\n\nBy hand: #8\n\n## Other merged pull requests\n\n\
         - `Late` ([#9](https://github.com/mcbelton/proofkin/pull/9))\n\
         - `Bump` ([#17](https://github.com/mcbelton/proofkin/pull/17))\n"
    );
    assert!(scheduler::pending_set(&p, &repo).unwrap().is_empty());
    let saved: Value = serde_json::from_slice(&std::fs::read(&backlogs).unwrap()).unwrap();
    assert_eq!(
        saved["github.com/mcbelton/proofkin"]["last_released"],
        json!({"version":"1.2.4", "items":[1, 2]})
    );
    let ada = due(&p, &repo, &fake);
    assert!(
        agents::ask(&p, &repo, Ok(&fake), &fake, &ada)
            .await
            .unwrap()
    );
    for call in [
        "draft",
        "submit",
        "POST git/tags",
        "POST git/refs",
        "PATCH releases/71",
        "upgrade 1.2.4",
        "ask ada",
    ] {
        assert_eq!(fake.called(call), 1, "{call}");
    }
    let calls = fake.calls.lock().unwrap();
    for write in [
        "POST git/tags",
        "POST git/refs",
        "PATCH releases/71",
        "ask ada",
    ] {
        let at = calls.iter().position(|call| call == write).unwrap();
        assert_eq!(calls[at - 1], "role", "{write}");
    }
}

/// Its permission was written into the profile's file, not given by its owner.
#[tokio::test]
async fn a_release_with_a_permission_nobody_gave_is_audited_once_however_often_it_looks() {
    let (_root, p, repo) = linked(PROTECTED);
    let permission = json!({"id": 7, "host": "github.com", "repo": PROTECTED, "by": "ada",
        "by_id": "id", "at_ms": 1});
    Store::update(&p.dir, &repo, |store| {
        store.release_auto = Settings {
            enabled: true,
            trigger: Trigger::Urgent,
            workflows: vec!["windows".into()],
        };
        store.release_permission = Some(serde_json::from_value(permission).unwrap());
    })
    .unwrap();
    let fake = Fake {
        merged: false,
        ..protected_fake()
    };
    reach(&p, &repo, &fake, Stage::Merge).await;
    for _ in 0..2 {
        let asked = fake.called("role");
        tick(&p, &repo, &fake, &fake).await.unwrap();
        assert!(fake.called("role") > asked);
        let log = crate::audit::AuditLog::read(&p.audit_path(), 20).unwrap();
        let unknown = "doesn't say that anyone allowed them: the profile's file names ada";
        let said = log
            .iter()
            .filter(|e| e.origin.as_deref().is_some_and(|o| o.contains(unknown)));
        assert_eq!(said.count(), 1);
    }
}

#[tokio::test]
async fn turning_a_protected_release_off_between_two_stages_stops_it_and_says_what_was_done() {
    for (stage, done, next) in [
        (Stage::Bump, "Nothing was done yet", Stage::Merge),
        (
            Stage::Merge,
            "Plan 42 was started for the version bump; pull request #17 was opened",
            Stage::Checks,
        ),
        (Stage::Ready, "it merged as commit aaaaaaa", Stage::Publish),
        (Stage::Publish, "tag v1.2.4 was made", Stage::Verify),
        (Stage::Deploy, "the release was published", Stage::Restart),
    ] {
        let (_root, p, repo) = protected_fixture();
        let fake = protected_fake();
        reach(&p, &repo, &fake, stage).await;
        turn_off(&p, &repo);
        let before = fake.calls.lock().unwrap().len();
        tick(&p, &repo, &fake, &fake).await.unwrap();
        assert_eq!(fake.calls.lock().unwrap().len(), before, "{stage:?}");
        let why = held(&p);
        assert!(
            why.starts_with("releases of mcbelton/proofkin are protected: its owner took"),
            "{why}"
        );
        assert!(why.ends_with(done), "{stage:?}: {why}");
        assert_eq!(cards(&p).unwrap()[0]["enabled"], false);
        // Allowed again, it goes on from there and makes nothing twice.
        allow(&p, &repo);
        assert!(held(&p).is_empty());
        assert_eq!(read(&p, &repo).unwrap().unwrap().stage, stage);
        assert_eq!(cards(&p).unwrap()[0]["enabled"], true);
        reach(&p, &repo, &fake, next).await;
        for write in ["submit", "POST git/refs", "PATCH releases/71"] {
            assert!(fake.called(write) <= 1, "{stage:?}: {write}");
        }
    }
}

#[tokio::test]
async fn taking_the_permission_back_while_a_stage_works_stops_its_next_write() {
    for (during, never, done) in [
        ("draft", "submit", "Nothing was done yet"),
        (
            "POST git/tags",
            "POST git/refs",
            "it merged as commit aaaaaaa",
        ),
        (
            "asset SHA256SUMS",
            "PATCH releases/71",
            "tag v1.2.4 was made",
        ),
        (
            "PATCH releases/71",
            "upgrade 1.2.4",
            "the release was published",
        ),
        ("upgrade", "upgrade 1.2.4", "the release was published"),
    ] {
        let (_root, p, repo) = protected_fixture();
        let fake = Fake {
            turns_off: Some((during, p.clone(), repo.clone())),
            ..protected_fake()
        };
        for _ in 0..12 {
            // One whose checkpoint wasn't kept says so, and stopped all the same.
            let _ = tick(&p, &repo, &fake, &fake).await;
        }
        let why = held(&p);
        assert!(why.contains("the release stopped"), "{during}: {why}");
        assert!(why.contains(done), "{during}: {why}");
        assert_eq!(fake.called(never), 0, "{during}");
        assert!(!Settings::read(&p, &repo).unwrap().enabled);
    }
}

#[tokio::test]
async fn an_account_that_lost_its_role_makes_no_tag_and_publishes_nothing() {
    let (_root, p, repo) = protected_fixture();
    let mut fake = protected_fake();
    reach(&p, &repo, &fake, Stage::Ready).await;
    fake.role = Some(|_| role(7, PROTECTED, false));
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let why = held(&p);
    assert!(why.starts_with("releases of mcbelton/proofkin are protected"));
    assert!(why.contains("neither the admin nor the maintain role"));
    assert_eq!(fake.called("POST git/tags"), 0);
    // Its role is asked again each time, not kept from an earlier stage.
    fake.role = None;
    reach(&p, &repo, &fake, Stage::Publish).await;
    fake.role = Some(|_| role(7, PROTECTED, false));
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let why = held(&p);
    assert!(why.contains("neither the admin nor the maintain role"));
    assert!(why.contains("tag v1.2.4 was made"), "{why}");
    assert_eq!(fake.called("PATCH releases/71"), 0);

    let (_root, p, repo) = protected_fixture();
    let fake = Fake {
        role: Some(|fake| role(7, PROTECTED, fake.called("POST git/tags") == 0)),
        ..protected_fake()
    };
    reach(&p, &repo, &fake, Stage::Ready).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(fake.called("POST git/refs"), 0);
    assert!(held(&p).contains("tag v1.2.4 isn't confirmed"));
}

#[tokio::test]
async fn a_renamed_repository_or_another_under_its_name_does_not_inherit_the_permission() {
    let answers: [fn(&Fake) -> Value; 2] = [
        |_| role(7, "mcbelton/renamed", true),
        |_| role(8, PROTECTED, true),
    ];
    for answer in answers {
        for (stage, write) in [
            (Stage::Ready, "POST git/tags"),
            (Stage::Publish, "PATCH releases/71"),
        ] {
            let (_root, p, repo) = protected_fixture();
            let mut fake = protected_fake();
            reach(&p, &repo, &fake, stage).await;
            fake.role = Some(answer);
            tick(&p, &repo, &fake, &fake).await.unwrap();
            let why = held(&p);
            assert!(
                why.contains("not with the repository and name its owner allowed"),
                "{why}"
            );
            assert_eq!(fake.called(write), 0);
        }
        // Its bump goes no further either, its plan's pull request included.
        for (stage, step) in [(Stage::Bump, "draft"), (Stage::Merge, "pulls/17")] {
            let (_root, p, repo) = protected_fixture();
            let mut fake = protected_fake();
            reach(&p, &repo, &fake, stage).await;
            fake.role = Some(answer);
            tick(&p, &repo, &fake, &fake).await.unwrap();
            let why = may_bump(&p, &repo.host, PROTECTED).unwrap_err().to_string();
            assert!(why.contains("not with the repository and name"), "{why}");
            assert_eq!((held(&p), fake.called(step)), (why, 0));
            // GitHub not answering changes nothing; its right answer lets it go on.
            fake.role = Some(|_| json!({}));
            tick(&p, &repo, &fake, &fake).await.unwrap();
            assert!(may_bump(&p, &repo.host, PROTECTED).is_err());
            fake.role = None;
            tick(&p, &repo, &fake, &fake).await.unwrap();
            assert!(held(&p).is_empty());
            may_bump(&p, &repo.host, PROTECTED).unwrap();
            assert_eq!(fake.called(step), 1);
        }
    }

    let (_root, p, repo) = protected_bump().await;
    let fake = Fake {
        role: Some(|_| json!({})),
        ..protected_fake()
    };
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(held(&p).contains("couldn't check the GitHub account's role"));
    may_bump(&p, &repo.host, PROTECTED).unwrap();
}

#[tokio::test]
async fn a_protected_releases_bump_may_go_on_only_while_its_owner_allows_it() {
    let (_root, p, repo) = protected_bump().await;
    may_bump(&p, &repo.host, PROTECTED).unwrap();
    turn_off(&p, &repo);
    let why = may_bump(&p, &repo.host, PROTECTED).unwrap_err().to_string();
    assert!(why.contains("the release stopped"), "{why}");
}

/// Renamed on GitHub and linked again under its new name, it has neither the permission nor the
/// stopped release that its old link has. Another repository on that boss releases as before.
#[tokio::test]
async fn a_releases_bump_goes_nowhere_that_no_release_of_is_under_way() {
    let (_root, p, mut repo) = protected_bump().await;
    turn_off(&p, &repo);
    repo.slug = "acme/other".into();
    RepoStore {
        repos: vec![repo.clone()],
    }
    .save(&p.repos_path())
    .unwrap();
    let why = may_bump(&p, &repo.host, &repo.slug).unwrap_err();
    let why = why.to_string();
    assert!(why.contains("release of acme/other is under way"), "{why}");

    switch(&p, &repo, true);
    let fake = Fake {
        merged: false,
        slug: Some("acme/other"),
        role: Some(|_| role(8, "acme/other", true)),
        ..protected_fake()
    };
    let urgent = Change {
        trigger: Some(Trigger::Urgent),
        ..Default::default()
    };
    urgent.save(&p, &repo, &owner(), "test").unwrap();
    assert!(may_bump(&p, &repo.host, &repo.slug).is_err());
    reach(&p, &repo, &fake, Stage::Merge).await;
    may_bump(&p, &repo.host, &repo.slug).unwrap();
}

/// Known by its id, also on a boss that never allowed it.
#[tokio::test]
async fn the_protected_repository_under_another_name_starts_no_bump() {
    use crate::release_publish::{PROTECTED_ID, PROTECTED_NODE};

    const RENAMED: &str = "acme/renamed";
    for (slug, name, why) in [
        ("acme/alias", PROTECTED, "repository changed"),
        (RENAMED, RENAMED, "releases of acme/renamed are protected"),
    ] {
        let (_root, p, repo) = linked(slug);
        switch(&p, &repo, true);
        let fake = Fake {
            slug: Some(slug),
            resolved: Some((name, PROTECTED_NODE)),
            ..Default::default()
        };
        for _ in 0..2 {
            tick(&p, &repo, &fake, &fake).await.unwrap();
            assert!(held(&p).contains(why), "{}", held(&p));
        }
        assert_eq!(fake.called("draft"), 0);
        if slug != RENAMED {
            continue;
        }
        // Its owner can allow it under its new name.
        let role = Role {
            id: PROTECTED_ID,
            repo: RENAMED.into(),
            allowed: true,
        };
        let on = Change {
            enabled: Some(true),
            allow_protected: Some(true),
            ..Default::default()
        };
        on.save_with(Some(&role), &p, &repo, &owner(), "test")
            .unwrap();
        reach(&p, &repo, &fake, Stage::Bump).await;
    }
}

/// Nothing a peer sends and nothing a plan says carries the permission: it is read from the
/// boss's own state, which only [`Change::save_with`] writes.
#[tokio::test]
async fn a_peers_message_or_a_plan_cannot_lift_the_refusal() {
    use crate::protocol::Message;

    let (_root, p, repo) = linked(PROTECTED);
    let lift = json!({"repo":PROTECTED,"enabled":true,"allow_protected":true});
    for kind in ["release_auto", "release_permission", "release_publish"] {
        let mut sent = lift.clone();
        sent["type"] = json!(kind);
        let read: Message = serde_json::from_value(sent).unwrap();
        assert_eq!(read, Message::Unknown, "{kind}");
    }
    let mut control = lift.clone();
    for (key, value) in [("type", "control_request"), ("state", "online")] {
        control[key] = json!(value);
    }
    control["request_id"] = json!(1);
    control["now"] = json!(true);
    let read: Message = serde_json::from_value(control).unwrap();
    let read = serde_json::to_string(&read).unwrap();
    assert!(!read.contains("allow_protected"), "{read}");

    let named = format!("allow-protected: {PROTECTED}\n{PLAN}");
    assert!(Plan::parse(&named).is_err());
    let why = may_bump(&p, &repo.host, PROTECTED).unwrap_err();
    assert_eq!(
        why.to_string(),
        "releases of mcbelton/proofkin are protected"
    );
    let on = Change {
        enabled: Some(true),
        ..Default::default()
    };
    assert!(on.save(&p, &repo, &owner(), "a peer").is_err());
    assert!(!Settings::read(&p, &repo).unwrap().enabled);
}

/// A run of `name`'s file that GitHub lists for the merge commit on main, as a push started it.
/// `windows.yml` sets a `run-name`, which GitHub gives as the run's name.
fn run_of(name: &str, id: u64, status: &str, conclusion: Option<&str>) -> Value {
    let title = match name {
        "windows" => "Windows tests: main",
        name => name,
    };
    json!({"name":title, "path":format!(".github/workflows/{name}.yml"), "head_branch":"main",
        "head_sha":SHA, "event":"push", "id":id, "run_attempt":1, "check_suite_id":id,
        "run_started_at":format!("2026-01-05T00:00:{id:02}Z"),
        "status":status, "conclusion":conclusion})
}

fn passed_run(name: &str, id: u64) -> Value {
    run_of(name, id, "completed", Some("success"))
}

fn name_workflows(p: &Profile, repo: &Repo, names: &[&str]) {
    let change = Change {
        workflows: Some(names.iter().map(|name| (*name).to_owned()).collect()),
        ..Default::default()
    };
    change.save(p, repo, &owner(), "test").unwrap();
}

/// A release at its checks that waits for `ci`, `windows` and `ux`.
async fn at_named_checks() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo) = fixture(false);
    name_workflows(&p, &repo, &["ci", "windows", "ux"]);
    let fake = ready();
    reach(&p, &repo, &fake, Stage::Checks).await;
    (root, p, repo, fake)
}

fn said(p: &Profile, repo: &Repo) -> String {
    status(p, repo).unwrap().unwrap()
}

#[tokio::test]
async fn a_named_workflow_passes_only_with_a_success_and_the_status_names_it_until_then() {
    let (_root, p, repo, mut fake) = at_named_checks().await;
    let with_ux = |ux: Option<Value>| {
        let mut runs = vec![passed_run("ci", 1), passed_run("windows", 2)];
        runs.extend(ux);
        Some(runs)
    };
    for (ux, how_far) in [
        (None, "ux (no run yet)"),
        (Some(run_of("ux", 3, "queued", None)), "ux (queued)"),
        (
            Some(run_of("ux", 3, "in_progress", None)),
            "ux (in progress)",
        ),
    ] {
        fake.runs = with_ux(ux);
        tick(&p, &repo, &fake, &fake).await.unwrap();
        let card = &cards(&p).unwrap()[0];
        assert_eq!(card["stage"], "checks");
        assert_eq!(card["waiting"], json!([how_far]));
        assert!(card["hold"].is_null());
        assert_eq!(
            said(&p, &repo),
            format!("v1.2.4, stage checks, waits for {how_far}")
        );
    }
    for conclusion in [
        "cancelled",
        "skipped",
        "neutral",
        "failure",
        "timed_out",
        "action_required",
        "stale",
    ] {
        fake.runs = with_ux(Some(run_of("ux", 3, "completed", Some(conclusion))));
        tick(&p, &repo, &fake, &fake).await.unwrap();
        let why = hold(&p, &repo);
        assert_eq!(
            why,
            format!("Workflow ux on commit {SHA} did not pass: {conclusion}")
        );
        let card = &cards(&p).unwrap()[0];
        assert_eq!(
            (&card["stage"], &card["waiting"]),
            (&json!("checks"), &json!([]))
        );
        assert!(said(&p, &repo).ends_with(&format!("on hold: {why}")));
    }
    // Every workflow that failed is named, not just the first.
    fake.runs = Some(vec![
        run_of("ci", 1, "completed", Some("cancelled")),
        passed_run("windows", 2),
        run_of("ux", 3, "completed", Some("failure")),
    ]);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let why = hold(&p, &repo);
    assert!(why.contains("ci on") && why.contains("ux on"), "{why}");
    assert_eq!(fake.called("POST git/tags"), 0);

    fake.runs = with_ux(Some(passed_run("ux", 3)));
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert!(said(&p, &repo).starts_with("v1.2.4, stage ready, waits for"));
    // One that runs again before the tag takes the release back to its checks.
    fake.runs = with_ux(Some(run_of("ux", 4, "in_progress", None)));
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(
        said(&p, &repo),
        "v1.2.4, stage checks, waits for ux (in progress)"
    );
    assert_eq!(fake.called("POST git/tags"), 0);
    fake.runs = with_ux(Some(passed_run("ux", 4)));
    reach(&p, &repo, &fake, Stage::Publish).await;
    assert_eq!(fake.called("POST git/refs"), 1);
}

#[tokio::test]
async fn a_named_workflow_that_passed_on_another_commit_or_branch_does_not_count() {
    let (_root, p, repo, mut fake) = at_named_checks().await;
    for (field, value) in [
        ("head_sha", "cccccccccccccccccccccccccccccccccccccccc"),
        ("head_branch", "p2p/boss/bump"),
        ("event", "pull_request"),
    ] {
        let mut elsewhere = passed_run("ux", 9);
        elsewhere[field] = json!(value);
        let mut runs = vec![passed_run("ci", 1), passed_run("windows", 2), elsewhere];
        fake.runs = Some(runs.clone());
        tick(&p, &repo, &fake, &fake).await.unwrap();
        assert_eq!(
            said(&p, &repo),
            "v1.2.4, stage checks, waits for ux (no run yet)",
            "{field}"
        );
        // Nor does it hide what the merge commit's own run says.
        runs.push(run_of("ux", 3, "in_progress", None));
        fake.runs = Some(runs);
        tick(&p, &repo, &fake, &fake).await.unwrap();
        assert!(said(&p, &repo).ends_with("ux (in progress)"), "{field}");
    }
    assert_eq!(fake.called("POST git/tags"), 0);
}

#[tokio::test]
async fn the_latest_attempt_of_a_named_workflow_decides_also_when_an_older_run_is_rerun() {
    let again = |id: u64, status: &str, conclusion: Option<&str>| {
        let mut run = run_of("ux", id, status, conclusion);
        run["run_attempt"] = json!(2);
        run["run_started_at"] = json!("2026-01-05T09:00:00Z");
        run
    };
    let failed = |id| run_of("ux", id, "completed", Some("failure"));
    let mut twin = failed(5);
    twin["path"] = json!(".github/workflows/ux-nightly.yml");
    for (ux, passes) in [
        (vec![failed(3), passed_run("ux", 4)], true),
        (vec![passed_run("ux", 3), failed(4)], false),
        (
            vec![passed_run("ux", 3), run_of("ux", 4, "queued", None)],
            false,
        ),
        // The older run, rerun after the newer one.
        (
            vec![again(3, "completed", Some("success")), failed(4)],
            true,
        ),
        (
            vec![again(3, "completed", Some("failure")), passed_run("ux", 4)],
            false,
        ),
        (
            vec![again(3, "in_progress", None), passed_run("ux", 4)],
            false,
        ),
        // Another workflow of that name: which of them the owner means can't be told.
        (vec![passed_run("ux", 6), twin], false),
    ] {
        let (_root, p, repo, mut fake) = at_named_checks().await;
        // GitHub's order doesn't matter.
        for reversed in [false, true] {
            let mut runs = ux.clone();
            if reversed {
                runs.reverse();
            }
            runs.extend([passed_run("ci", 1), passed_run("windows", 2)]);
            fake.runs = Some(runs);
            Store::update(&p.dir, &repo, |store| {
                store.release_flow.as_mut().unwrap().enter(Stage::Checks);
            })
            .unwrap();
            tick(&p, &repo, &fake, &fake).await.unwrap();
            let stage = read(&p, &repo).unwrap().unwrap().stage;
            assert_eq!(stage == Stage::Ready, passes, "{ux:?}");
            assert_eq!(said(&p, &repo).contains(" ux "), !passes, "{ux:?}");
        }
    }
}

#[tokio::test]
async fn a_repository_that_names_no_workflow_waits_only_for_its_branch_protection() {
    let (_root, p, repo) = fixture(true);
    let mut fake = Fake {
        merged: true,
        protected: true,
        ..Default::default()
    };
    let checks = reach(&p, &repo, &fake, Stage::Checks).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    // A look that finds them running changes nothing it saves.
    let saved = read(&p, &repo).unwrap().unwrap();
    assert_eq!(saved, checks);
    assert!(
        serde_json::to_value(&saved)
            .unwrap()
            .get("waiting")
            .is_none()
    );
    assert_eq!(cards(&p).unwrap()[0]["waiting"], json!([]));
    assert_eq!(
        said(&p, &repo),
        "v1.2.4, stage checks, waits for the required workflows on the merge commit"
    );
    // The protection requires only the job of windows, run 6.
    fake.conclusion = Some("success");
    fake.runs = Some(vec![
        passed_run("windows", 6),
        run_of("ux", 7, "completed", Some("failure")),
    ]);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(read(&p, &repo).unwrap().unwrap().stage, Stage::Ready);
    turn_off(&p, &repo);
    assert_eq!(status(&p, &repo).unwrap(), None);
}

/// What the boss saved for a release under way before it could say which workflows it waits for.
fn saved_before(stage: &str) -> Value {
    let mut state = json!({
        "stage": stage, "entered_ms": now_ms(), "version": "1.2.4", "branch": "main",
        "since": "v1.2.3", "plan": PLAN, "run": "run-1", "plan_id": 42,
        "pull_request": null, "commit": null, "hold": null, "held_ms": null,
        "abandoned": false, "drafting": false, "submitting": false, "scheduled_from_ms": 1
    });
    if stage != "bump" {
        state["pull_request"] =
            json!({"number": 17, "url": "https://github.com/example/app/pull/17"});
    }
    if !matches!(stage, "bump" | "merge") {
        state["commit"] = json!(SHA);
    }
    if stage == "publish" {
        state["publication"] = json!({
            "prepared": {"repo": "example/app", "branch": "main", "tag": "v1.2.4",
                "commit": SHA, "title": "App v1.2.4", "object": OBJECT},
            "notes": "- #17", "tagged": true, "checked": null
        });
    }
    state
}

#[tokio::test]
async fn a_release_saved_before_named_workflows_had_a_status_loads_and_goes_on_to_the_end() {
    for stage in ["bump", "merge", "checks", "ready", "publish"] {
        let (_root, p, repo) = linked("example/app");
        let settings = json!({"enabled": true, "trigger": "urgent", "workflows": ["ci", "ux"]});
        let state: State = serde_json::from_value(saved_before(stage)).unwrap();
        Store::update(&p.dir, &repo, |store| {
            store.release_auto = serde_json::from_value(settings).unwrap();
            store.release_flow = Some(state.clone());
        })
        .unwrap();
        // The bump's plan was submitted, and its notes list #17, before the upgrade.
        let mut done = vec!["submit".to_owned(), "pulls/17".into()];
        if stage == "publish" {
            done.push("tagged".into());
        }
        let mut fake = Fake {
            calls: Mutex::new(done),
            runs: Some(vec![passed_run("ci", 1)]),
            ..ready()
        };
        let p = p.reload().unwrap();
        assert_eq!(read(&p, &repo).unwrap().unwrap(), state);
        if stage != "publish" {
            for _ in 0..3 {
                tick(&p, &repo, &fake, &fake).await.unwrap();
            }
            assert_eq!(
                said(&p, &repo),
                "v1.2.4, stage checks, waits for ux (no run yet)",
                "{stage}"
            );
            assert_eq!(fake.called("POST git/tags"), 0);
        }
        fake.runs = Some(vec![passed_run("ci", 1), passed_run("ux", 3)]);
        reach(&p, &repo, &fake, Stage::Restart).await;
        fake.running = Some("1.2.4");
        reach(&p, &repo, &fake, Stage::Deployed).await;
        assert_eq!(fake.called("draft"), 0, "{stage}");
        assert_eq!(fake.called("submit"), 1, "{stage}");
        assert_eq!(fake.called("tagged"), 1, "{stage}");
        assert_eq!(fake.called("PATCH releases/71"), 1, "{stage}");
    }
}

/// The list of stages is what the flow does: a release enters each one from the one before it.
#[tokio::test]
async fn a_release_goes_through_the_stages_in_the_order_of_their_one_list() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    let mut stage = Stage::Trigger;
    let mut entered = vec![stage];
    for _ in 0..20 {
        tick(&p, &repo, &fake, &fake).await.unwrap();
        let now = read(&p, &repo).unwrap().unwrap().stage;
        if now != stage {
            assert!(now == stage.step().next, "{now:?} came after {stage:?}");
            stage = now;
            entered.push(now);
        }
        match stage {
            Stage::Restart => fake.running = Some("1.2.4"),
            Stage::Deployed => break,
            _ => {}
        }
    }
    let names = serde_json::to_value(&entered).unwrap();
    assert_eq!(
        names,
        json!([
            "trigger", "bump", "merge", "checks", "ready", "publish", "verify", "deploy",
            "restart", "deployed"
        ])
    );
    assert!(Stage::Deployed.step().next == Stage::Trigger);
}
