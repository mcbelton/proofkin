use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::agents::Stands;
use super::paused::{Failed, Fixer, FixerKind, fix_is_in, pause_for_fix};
use super::*;
use crate::fix_main;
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
pub(super) struct Fake {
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
    pub(super) running: Option<&'static str>,
    /// The release was downloaded, but its binary doesn't run here.
    pub(super) doesnt_run: Option<&'static str>,
    pub(super) fails_check: Option<&'static str>,
    /// This write fails before GitHub makes it.
    pub(super) rejected: Option<&'static str>,
    closed: bool,
    stopped: bool,
    /// The bump's plan stopped with its pull request open.
    left_open: bool,
    no_runs: bool,
    /// The workflow runs GitHub lists for the merge commit, instead of windows's.
    runs: Option<Vec<Value>>,
    truncated: bool,
    restart_due: bool,
    /// The plan it drafts, instead of adapting [`PLAN`] to the wanted version.
    drafted: Option<&'static str>,
    /// The repository, instead of example/app.
    slug: Option<&'static str>,
    /// The name and the GraphQL id GitHub answers with for the linked name.
    resolved: Option<(&'static str, &'static str)>,
    /// What GitHub answers of a protected one, instead of [`role`]'s maintainer.
    role: Option<fn(&Fake) -> Value>,
    /// The owner turns the releases off during this call.
    turns_off: Option<(&'static str, Profile, Repo)>,
    /// The owner pauses it once this call is made.
    pause_at: Option<(Profile, Repo, &'static str)>,
    /// GitHub makes this write, but its answer never arrives.
    lost: Option<&'static str>,
    /// The commit the release must tag, when it isn't the bump's merge commit.
    releases: Option<&'static str>,
    /// The version main has and the one the bump makes, when they aren't 1.2.3 and 1.2.4.
    versions: Option<(&'static str, &'static str)>,
    /// The tag's workflow made no release.
    unreleased: bool,
    /// The provenance doesn't check, is of another version or leaves an archive out.
    provenance: Option<Provenance>,
    /// The other agents on the boss's machine.
    agents: Mutex<Vec<agents::Seen>>,
    remote: Mutex<Remote>,
}

#[derive(Clone, Copy, Debug)]
enum Provenance {
    Invalid,
    OfAnotherVersion,
    WithoutAnArchive,
}

/// The bump's first head, and main once a fix is in it.
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const FIXED_MAIN: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
/// Commits main got after [`FIXED_MAIN`].
const LATER: &str = "ffffffffffffffffffffffffffffffffffffffff";
const NEWEST: &str = "9999999999999999999999999999999999999999";
const RERUN: &str = "POST actions/runs/100/rerun-failed-jobs";
const TAG_RERUN: &str = "POST actions/runs/200/rerun-failed-jobs";
const UPDATE: &str = "PUT pulls/17/update-branch";
const JOBS: &str = "GET actions/runs/100/jobs?filter=latest&per_page=100";

/// A workflow run on a pull request, on main or on a tag, and how each of its attempts ended.
struct Checked {
    id: u64,
    workflow: &'static str,
    job: &'static str,
    head: String,
    tag: Option<String>,
    attempts: Vec<Option<&'static str>>,
    /// What GitHub calls the run, when its workflow sets a `run-name`.
    title: Option<&'static str>,
    /// When its latest attempt began.
    started: Option<&'static str>,
}

impl Checked {
    fn attempt(&self, number: usize) -> Value {
        let ended = self.attempts[number - 1];
        let on_main = [SHA, FIXED_MAIN, LATER, NEWEST].contains(&self.head.as_str());
        let (event, branch) = if let Some(tag) = &self.tag {
            ("push", tag.as_str())
        } else if on_main {
            ("push", "main")
        } else {
            ("pull_request", "p2p/boss/1")
        };
        json!({"id":self.id, "workflow_id":self.workflow.len(),
            "name":self.title.unwrap_or(self.workflow), "run_started_at":self.started,
            "event":event, "head_sha":self.head, "head_branch":branch, "check_suite_id":self.id,
            "path":format!(".github/workflows/{}.yml", self.workflow),
            "status":if ended.is_some() {"completed"} else {"in_progress"},
            "conclusion":ended, "run_attempt":number})
    }
}

/// What a repair reads and changes: the bump's pull request, its runs, and the issues.
struct Remote {
    head: String,
    has_fix: Vec<String>,
    runs: Vec<Checked>,
    /// The commits whose required job was skipped, in a run that ended as it says.
    skips: Vec<&'static str>,
    /// What main got after the bump's merge commit, newest first: each commit and its version.
    main: Vec<(&'static str, &'static str)>,
    issues: BTreeMap<u64, Value>,
    /// The plan of the fix ended.
    fix_ended: bool,
    /// The releases of tags whose workflow failed, by id.
    unfinished: BTreeMap<u64, Value>,
    /// Every call that writes a tag, with the tag or ref and what it is on.
    tag_writes: Vec<String>,
}

impl Default for Remote {
    fn default() -> Self {
        Self {
            head: HEAD.into(),
            has_fix: Vec::new(),
            runs: Vec::new(),
            skips: Vec::new(),
            main: Vec::new(),
            issues: BTreeMap::new(),
            fix_ended: false,
            unfinished: BTreeMap::new(),
            tag_writes: Vec::new(),
        }
    }
}

impl Remote {
    fn issue(&mut self, number: u64, title: &Value, body: &Value, author: &str) -> Value {
        let kind = if author.ends_with("[bot]") {
            "Bot"
        } else {
            "User"
        };
        let issue = json!({"number":number, "title":title, "body":body, "state":"open",
            "html_url":format!("https://github.com/example/app/issues/{number}"),
            "labels":[{"name":"P0"}], "user":{"login":author, "type":kind}});
        self.issues.insert(number, issue.clone());
        issue
    }

    fn run(&mut self, id: &str) -> &mut Checked {
        let id: u64 = id.parse().unwrap();
        self.runs.iter_mut().find(|run| run.id == id).unwrap()
    }

    /// Main's commits as GitHub lists them. The newest merged a branch, whose own commit is
    /// listed too but was never main.
    fn commits(&self) -> Value {
        let mut line: Vec<_> = self.main.iter().map(|(sha, _)| *sha).collect();
        line.extend([SHA, "old"]);
        let mut rows: Vec<_> = line
            .windows(2)
            .map(|pair| json!({"sha":pair[0], "parents":[{"sha":pair[1]}]}))
            .collect();
        rows[0]["parents"]
            .as_array_mut()
            .unwrap()
            .push(json!({"sha":"side"}));
        rows.insert(1, json!({"sha":"side", "parents":[{"sha":SHA}]}));
        rows.push(json!({"sha":"old", "parents":[]}));
        json!(rows)
    }

    /// Cargo.toml of a commit of main, as GitHub gives a file: base64 in lines.
    fn manifest(&self, commit: &str) -> Value {
        let known = self.main.iter().find(|(sha, _)| *sha == commit);
        let (_, version) = known.unwrap_or_else(|| panic!("read {commit}, which isn't new"));
        let text = format!(
            "[workspace.dependencies.other]\nversion = \"9.9.9\"\n\n[package] # the app\n\
             name = \"app\"\nversion = \"{version}\"\n\n[dependencies.last]\nversion = \"8.8.8\"\n"
        );
        let encoded = data_encoding::BASE64.encode(text.as_bytes());
        let (first, rest) = encoded.split_at(60);
        json!({"encoding":"base64", "content":format!("{first}\n{rest}\n")})
    }

    fn answer(&mut self, method: &str, path: &str, body: Option<&Value>) -> Option<Value> {
        let parts: Vec<_> = path.split('/').collect();
        Some(match (method, parts.as_slice()) {
            ("GET", ["actions", "runs", id]) if !id.contains('?') => {
                let run = self.run(id);
                run.attempt(run.attempts.len())
            }
            ("GET", ["actions", "runs", id, "attempts", number]) => {
                self.run(id).attempt(number.parse().unwrap())
            }
            ("GET", ["actions", "runs", id, "jobs?filter=latest&per_page=100"]) => {
                let run = self.run(id);
                json!({"total_count":2, "jobs":[
                    {"id":1, "name":run.job, "conclusion":run.attempts.last().unwrap()},
                    {"id":2, "name":"fmt", "conclusion":"success"}]})
            }
            ("POST", ["actions", "runs", id, "rerun-failed-jobs"]) => {
                self.run(id).attempts.push(None);
                json!({})
            }
            ("GET", ["issues?labels=P0&state=open&per_page=100"]) => {
                let open = self.issues.values().filter(|i| i["state"] == "open");
                json!(open.collect::<Vec<_>>())
            }
            ("POST", ["issues"]) => {
                let body = body.unwrap();
                assert_eq!(body["labels"], json!(["P0"]));
                let number = self
                    .issues
                    .keys()
                    .last()
                    .map_or(90, |last| last + 1)
                    .max(90);
                self.issue(number, &body["title"], &body["body"], "boss")
            }
            ("GET", ["issues", number]) => self.issues[&number.parse().unwrap()].clone(),
            ("POST", ["releases"]) => {
                let mut release = body.unwrap().clone();
                release["id"] = json!(72);
                assert!(self.unfinished.insert(72, release.clone()).is_none());
                release
            }
            ("PATCH", ["releases", id]) if self.unfinished.contains_key(&id.parse().unwrap()) => {
                let release = self.unfinished.get_mut(&id.parse().unwrap()).unwrap();
                for (field, to) in body.unwrap().as_object().unwrap() {
                    release[field] = to.clone();
                }
                release.clone()
            }
            ("GET", ["git", "ref", "heads", "main"]) => json!({"object":{"sha":FIXED_MAIN}}),
            ("PUT", ["pulls", "17", "update-branch"]) => {
                assert_eq!(body.unwrap()["expected_head_sha"], self.head.as_str());
                self.head = format!("d{:039}", self.has_fix.len());
                self.has_fix.push(self.head.clone());
                json!({})
            }
            ("GET", ["compare", between])
                if between.starts_with(FIXED_MAIN) && between.ends_with("?per_page=1") =>
            {
                let head = between
                    .strip_prefix(&format!("{FIXED_MAIN}..."))
                    .and_then(|rest| rest.strip_suffix("?per_page=1"))
                    .unwrap();
                let has = self.has_fix.iter().any(|fixed| fixed == head);
                json!({"status":if has {"ahead"} else {"diverged"}})
            }
            _ => return None,
        })
    }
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
            assert_eq!(vars["tag"], format!("refs/tags/v{}", self.wanted()));
            let tagged = self.foreign_tag || self.called("tagged") > 0;
            let object = if self.foreign_tag {
                "someone-elses-tag"
            } else {
                OBJECT
            };
            let sha = self.released();
            json!({"id":"R_other","name":name,"nameWithOwner":slug,
                "defaultBranchRef":{"name":"main","target":{"oid":"newer"}},
                "ref":tagged.then(|| json!({"target":{"oid":object,"target":{"oid":sha}}}))})
        } else if query.contains("query ReleaseCommit") {
            let sha = self.released();
            assert_eq!(vars["rev"], sha);
            json!({"object":{"oid":sha,"statusCheckRollup":{"state":"SUCCESS"}},"ux":null})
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
                    (17, "Bump", 4, self.bumped()),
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
                "head":{"sha":self.remote.lock().unwrap().head},
                "merge_commit_sha":self.bumped()}),
            "rules/branches/main" if self.protected => json!([]),
            "branches/main/protection" if self.protected => json!({
                "required_status_checks":{"checks":[{"context":"tests","app_id":15368}]}
            }),
            p if p.starts_with("commits?sha=main&") => self.remote.lock().unwrap().commits(),
            p if p.starts_with("contents/Cargo.toml?ref=") => {
                let (_, commit) = p.split_once("?ref=").unwrap();
                self.remote.lock().unwrap().manifest(commit)
            }
            p if p.starts_with("actions/runs?head_sha=")
                && (!p.contains(SHA) || self.main_run().is_some()) =>
            {
                let remote = self.remote.lock().unwrap();
                let of = |run: &&Checked| p.contains(&run.head);
                let latest = |run: &Checked| run.attempt(run.attempts.len());
                let runs: Vec<_> = remote.runs.iter().filter(of).map(latest).collect();
                json!({"total_count":runs.len(), "workflow_runs":runs})
            }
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
                let run = self.main_run();
                let (suite, status, conclusion) = if self.failed_job {
                    (json!(6), json!("completed"), json!("failure"))
                } else if let Some(run) = run {
                    (
                        run["id"].clone(),
                        run["status"].clone(),
                        run["conclusion"].clone(),
                    )
                } else {
                    (json!(6), json!(status), json!(self.conclusion))
                };
                json!({"check_runs":[{"name":"tests","head_sha":SHA,"id":8,"app":{"id":15368},
                    "check_suite":{"id":suite},"status":status,"conclusion":conclusion}]})
            }
            p if p.contains("/check-runs?") && self.protected => {
                let remote = self.remote.lock().unwrap();
                let run = remote.runs.iter().find(|run| p.contains(&run.head));
                let run = run.unwrap();
                let latest = run.attempt(run.attempts.len());
                let skipped = remote.skips.iter().any(|head| *head == run.head);
                let conclusion = if skipped {
                    json!("skipped")
                } else {
                    latest["conclusion"].clone()
                };
                json!({"check_runs":[{"name":"tests","head_sha":run.head,"id":8,"app":{"id":15368},
                    "check_suite":{"id":run.id},"status":latest["status"],"conclusion":conclusion}]})
            }
            _ => panic!("unexpected read {endpoint}"),
        })
    }
}

#[async_trait]
impl Boss for Fake {
    fn me(&self) -> By {
        By {
            name: "boss".into(),
            id: "boss-id".into(),
        }
    }

    async fn upgrade_file(&self, name: &str, url: &str) -> Result<Vec<u8>> {
        assert_eq!(
            url,
            format!(
                "https://github.com/{}/releases/download/v{}/{name}",
                self.slug(),
                self.wanted()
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
        let (version, archives) = match self.provenance {
            None => (self.wanted(), 4),
            Some(Provenance::OfAnotherVersion) => ("9.9.9", 4),
            Some(Provenance::WithoutAnArchive) => (self.wanted(), 5),
            Some(Provenance::Invalid) => anyhow::bail!("its signature is wrong"),
        };
        Ok(crate::upgrade::attestation::Attested::for_test(
            version.parse()?,
            FILES[archives..]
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
        match self.doesnt_run {
            Some(why) => Err(crate::upgrade::DoesntRun(why.into()).into()),
            None => Ok(()),
        }
    }

    async fn check(&self, _: &Repo) -> Result<()> {
        match self.fails_check {
            Some(why) => bail!("{why}"),
            None => Ok(()),
        }
    }

    async fn go_back(&self, from: Version, to: Version) -> Result<()> {
        let call = format!("go back {from} to {to}");
        self.calls.lock().unwrap().push(call);
        Ok(())
    }

    fn machine_agents(&self, version: Version, _: u64, _: &[&str]) -> Vec<agents::Seen> {
        assert_eq!(version.to_string(), self.wanted());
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
        Ok(Some(PLAN.replace("1.2.4", self.old())))
    }

    fn admit_draft(&self) -> Option<Box<dyn Send>> {
        (!self.restart_due).then(|| Box::new(()) as Box<dyn Send>)
    }

    async fn draft(&self, ask: Ask) -> Result<String> {
        ask.validate()?;
        assert!(ask.plan().contains(self.old()));
        assert!(ask.note().contains(self.wanted()));
        self.calls.lock().unwrap().push("draft".into());
        self.pause_during("draft");
        self.off_at("draft");
        Ok(self.drafted_plan())
    }

    async fn submit(&self, run: &str, plan: &str, bump: ReleaseBump) -> Result<u64> {
        assert!(!run.is_empty());
        assert_eq!(plan, self.drafted_plan());
        assert_eq!(bump.signoff, "ok");
        assert_eq!(bump.repository.slug, self.slug());
        assert_eq!(bump.old.to_string(), self.old());
        assert_eq!(bump.new.to_string(), self.wanted());
        if let Some((profile, patch)) = &self.sign {
            bump.sign_test_bump(profile, plan, run, patch).await;
            self.calls.lock().unwrap().push("approved".into());
        }
        self.calls.lock().unwrap().push("submit".into());
        Ok(42)
    }

    fn progress(&self, run: &str) -> Result<Option<Progress>> {
        if run == FIX_RUN {
            return Ok(Some(Progress {
                plan: 9,
                run: run.to_owned(),
                pull: None,
                ended: self.remote.lock().unwrap().fix_ended,
            }));
        }
        self.pause_during("progress");
        let started = self.calls.lock().unwrap().iter().any(|c| c == "submit");
        Ok(started.then(|| Progress {
            plan: 42,
            run: run.to_owned(),
            pull: (!self.stopped).then(|| PullRef {
                number: 17,
                url: format!("https://github.com/{}/pull/17", self.slug()),
            }),
            ended: self.stopped || self.left_open,
        }))
    }
}

/// The run of the plan that fixes main.
const FIX_RUN: &str = "fix-run";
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
    fn pause_during(&self, call: &str) {
        if let Some((profile, repo, at)) = &self.pause_at
            && *at == call
        {
            pause(profile, repo, &owner(), "test").unwrap();
        }
    }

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

    pub(super) fn called(&self, what: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| *c == what)
            .count()
    }

    fn released(&self) -> &'static str {
        self.releases.unwrap_or(SHA)
    }

    fn old(&self) -> &'static str {
        self.versions.map_or("1.2.3", |(old, _)| old)
    }

    fn wanted(&self) -> &'static str {
        self.versions.map_or("1.2.4", |(_, wanted)| wanted)
    }

    fn drafted_plan(&self) -> String {
        self.drafted
            .map_or_else(|| PLAN.replace("1.2.4", self.wanted()), str::to_owned)
    }

    /// The bump's merge commit.
    fn bumped(&self) -> &'static str {
        self.versions.map_or(SHA, |_| self.released())
    }

    /// The same GitHub for version 1.2.5, whose bump from 1.2.4 merges as [`FIXED_MAIN`].
    fn next(self) -> Self {
        let mut remote = self.remote.into_inner().unwrap();
        remote.runs.retain(|run| run.id != 300);
        let next = Self {
            versions: Some(("1.2.4", "1.2.5")),
            releases: Some(FIXED_MAIN),
            remote: Mutex::new(remote),
            ..ready()
        };
        next.starts_on(FIXED_MAIN, 300, "windows", Some("success"));
        next
    }

    /// The first run a test started on the bump's merge commit, in place of `conclusion`.
    fn main_run(&self) -> Option<Value> {
        let remote = self.remote.lock().unwrap();
        let on_main = |run: &&Checked| run.head == SHA && run.tag.is_none();
        let run = remote.runs.iter().find(on_main)?;
        Some(run.attempt(run.attempts.len()))
    }

    /// Run `id` of `workflow`, of the bump's pull request as it is now.
    fn starts(&self, id: u64, workflow: &'static str, ended: Option<&'static str>) {
        let head = self.remote.lock().unwrap().head.clone();
        self.starts_on(&head, id, workflow, ended);
    }

    /// GitHub calls run `id`, of `windows.yml`, *Windows tests: main*. Its latest attempt began at
    /// this hour.
    fn titled(&self, id: u64, started: &'static str) {
        let mut remote = self.remote.lock().unwrap();
        let run = remote.run(&id.to_string());
        run.title = Some("Windows tests: main");
        run.started = Some(started);
    }

    /// GitHub's answer about one of [`Fake::runs`]. A re-run of it shows only once a test lists it.
    fn listed(&self, method: &str, path: &str) -> Option<Value> {
        let mut parts = path.strip_prefix("actions/runs/")?.split('/');
        let id: u64 = parts.next()?.parse().ok()?;
        let mut run = self
            .runs
            .as_ref()?
            .iter()
            .find(|run| run["id"] == id)?
            .clone();
        Some(match (method, parts.next()) {
            ("POST", Some("rerun-failed-jobs")) => json!({}),
            ("GET", None) => run,
            ("GET", Some("attempts")) => {
                run["run_attempt"] = json!(parts.next()?.parse::<u32>().ok()?);
                run
            }
            _ => return None,
        })
    }

    fn starts_on(&self, head: &str, id: u64, workflow: &'static str, ended: Option<&'static str>) {
        self.remote.lock().unwrap().runs.push(Checked {
            id,
            workflow,
            job: "test",
            head: head.to_owned(),
            tag: None,
            attempts: vec![ended],
            title: None,
            started: None,
        });
    }

    /// Run `id` of the `release` workflow, which the tag started.
    fn starts_on_tag(&self, id: u64, ended: Option<&'static str>) {
        self.remote.lock().unwrap().runs.push(Checked {
            id,
            workflow: "release",
            job: "build",
            head: self.released().to_owned(),
            tag: Some(format!("v{}", self.wanted())),
            attempts: vec![ended],
            title: None,
            started: None,
        });
    }

    fn tag_writes(&self) -> Vec<String> {
        self.remote.lock().unwrap().tag_writes.clone()
    }

    /// Someone else than the boss re-ran it.
    fn runs_again(&self, id: u64, ended: Option<&'static str>) {
        let mut remote = self.remote.lock().unwrap();
        remote.run(&id.to_string()).attempts.push(ended);
    }

    /// Main gets `commit`, whose Cargo.toml has `version`.
    fn main_gets(&self, commit: &'static str, version: &'static str) {
        self.remote
            .lock()
            .unwrap()
            .main
            .insert(0, (commit, version));
    }

    fn ends(&self, id: u64, how: &'static str) {
        let mut remote = self.remote.lock().unwrap();
        *remote.run(&id.to_string()).attempts.last_mut().unwrap() = Some(how);
    }

    pub(super) fn issue(&self, number: u64) -> Value {
        self.remote.lock().unwrap().issues[&number].clone()
    }

    /// `author` opened P0 issue `number`.
    pub(super) fn opened(&self, number: u64, title: &Value, body: &Value, author: &str) {
        let mut remote = self.remote.lock().unwrap();
        remote.issue(number, title, body, author);
    }

    pub(super) fn closes(&self, issue: u64, reason: &str) {
        let mut remote = self.remote.lock().unwrap();
        let issue = remote.issues.get_mut(&issue).unwrap();
        issue["state"] = json!("closed");
        issue["state_reason"] = json!(reason);
    }

    /// What it asked GitHub to change, in order.
    fn writes(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        let asked = |call: &&String| {
            ["POST ", "PUT ", "PATCH "]
                .iter()
                .any(|m| call.starts_with(m))
        };
        calls.iter().filter(asked).cloned().collect()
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
                    format!("https://github.com/{}/releases/download/v{}/{name}",
                        self.slug(), self.wanted())})
            })
            .collect();
        let mut release = self.published.lock().unwrap().clone().unwrap_or(json!({}));
        release["assets"] = json!(assets);
        release["id"] = json!(71);
        release["tag_name"] = json!(format!("v{}", self.wanted()));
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
        if endpoint == "user" {
            return Ok(json!({"login":"Boss"}));
        }
        let path = self.path(endpoint);
        let call = format!("{method} {path}");
        self.calls.lock().unwrap().push(call.clone());
        if method != "GET" && path.starts_with("git/") {
            let sent = body.clone().unwrap_or_default();
            let text = |key: &str| sent[key].as_str().unwrap_or_default().to_owned();
            let (what, on) = (text("tag") + &text("ref"), text("object") + &text("sha"));
            let written = format!("{call} {what} on {on}");
            self.remote.lock().unwrap().tag_writes.push(written);
        }
        self.pause_during(&call);
        self.off_at(&call);
        ensure!(self.rejected != Some(call.as_str()), "connection lost");
        if let Some(answer) = self.listed(method, path) {
            return Ok(answer);
        }
        let answered = (self.remote.lock().unwrap()).answer(method, path, body.as_ref());
        if let Some(answer) = answered {
            ensure!(self.lost != Some(call.as_str()), "connection lost");
            return Ok(answer);
        }
        let sha = self.released();
        let tag = format!("v{}", self.wanted());
        Ok(match (method, path) {
            ("GET", p) if p == format!("compare/{sha}...main") => json!({"status":"ahead"}),
            ("GET", p) if p == format!("compare/old...{sha}?per_page=100&page=1") => {
                let mut commits = vec!["other", "late", SHA];
                commits.extend(self.releases);
                let commits: Vec<_> = commits.iter().map(|sha| json!({"sha":sha})).collect();
                json!({"total_commits":commits.len(), "commits":commits})
            }
            ("POST", "git/tags") => {
                let body = body.unwrap();
                assert_eq!(body["object"], sha);
                assert_eq!(body["tag"], tag);
                json!({"sha":OBJECT})
            }
            ("POST", "git/refs") => {
                assert_eq!(
                    body.unwrap(),
                    json!({"ref":format!("refs/tags/{tag}"),"sha":OBJECT})
                );
                self.calls.lock().unwrap().push("tagged".into());
                json!({"ref":format!("refs/tags/{tag}")})
            }
            ("GET", p) if p.starts_with("actions/runs?event=push") => {
                assert!(p.contains(sha));
                let remote = self.remote.lock().unwrap();
                let of_tag = remote
                    .runs
                    .iter()
                    .filter(|run| run.tag.as_ref() == Some(&tag));
                let runs: Vec<_> = of_tag.map(|run| run.attempt(run.attempts.len())).collect();
                if !runs.is_empty() {
                    return Ok(json!({"workflow_runs":runs}));
                }
                let status = if self.building {
                    "in_progress"
                } else {
                    "completed"
                };
                json!({"workflow_runs":[{"head_branch":tag,"head_sha":sha,"name":"release",
                        "path":".github/workflows/release.yml","status":status,"conclusion":"success"}]})
            }
            ("GET", "releases?per_page=30") => {
                let made = (!self.unreleased).then(|| self.release());
                let mut releases = Vec::from_iter(made);
                releases.extend(self.remote.lock().unwrap().unfinished.values().cloned());
                json!(releases)
            }
            ("PATCH", "releases/71") => {
                let body = body.unwrap();
                assert_eq!(body["make_latest"], "true");
                *self.published.lock().unwrap() = Some(body);
                self.release()
            }
            ("GET", "releases/71" | "releases/latest") => self.release(),
            ("GET", p) if p == format!("releases/tags/{tag}") => self.release(),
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
        ..Default::default()
    };
    p.set_fix_main_first(false).unwrap();
    reach(&p, &repo, &fake, Stage::Checks).await;
    fails_twice(&p, &repo, &fake).await;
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
    assert_eq!(calls.len(), 2);
    assert!(calls[0].starts_with("commits?sha=main&"));
    assert!(calls[1].starts_with(&format!("actions/runs?head_sha={SHA}")));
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

    fake.runs_again(100, Some("success"));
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
    p.set_fix_main_first(false).unwrap();
    let fake = ready();
    reach(&p, &repo, &fake, Stage::Ready).await;
    fails_twice(&p.reload().unwrap(), &repo, &fake).await;
    let held = cards(&p).unwrap();
    assert_eq!(held[0]["stage"], "checks");
    assert!(held[0]["hold"].as_str().unwrap().contains("windows"));
    assert_eq!(fake.called("POST git/tags"), 0);
    // Its owner re-runs it: what held it isn't settled until that passes.
    fake.runs_again(100, None);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    fake.ends(100, "success");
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

pub(super) fn switch(p: &Profile, repo: &Repo, enabled: bool) {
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

pub(super) fn hold(p: &Profile, repo: &Repo) -> String {
    let state = read(p, repo).unwrap().unwrap();
    state
        .hold
        .unwrap_or_else(|| panic!("not held at {:?}", state.stage))
}

pub(super) fn ready() -> Fake {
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

/// The boss asked each agent this long ago, and one that refused did so then.
fn asked_ago(p: &Profile, repo: &Repo, ago: u64) {
    Store::update(&p.dir, repo, |store| {
        let agents = store.release_agents.take().unwrap();
        let mut agents = serde_json::to_value(agents).unwrap();
        for agent in agents["list"].as_array_mut().unwrap() {
            agent["asked_ms"] = json!(now_ms() - ago);
            if agent["refused"].is_object() {
                agent["refused"]["at_ms"] = json!(now_ms() - ago);
            }
        }
        store.release_agents = Some(serde_json::from_value(agents).unwrap());
    })
    .unwrap();
}

async fn asks(p: &Profile, repo: &Repo, fake: &Fake, due: &[String]) -> bool {
    agents::ask(p, repo, Ok(fake), fake, due).await.unwrap()
}

/// The boss runs the version, but as long as it may go back, nobody has the release.
#[tokio::test]
async fn a_version_is_released_and_offered_to_agents_only_once_it_passed_its_check() {
    for works in [false, true] {
        let (_root, p, repo) = fixture(false);
        scheduler::tests::finish_set(&p).await;
        let mut fake = ready();
        fake.agent("ada", "1.2.3", Stands::Free);
        reach(&p, &repo, &fake, Stage::Restart).await;
        fake.running = Some("1.2.4");
        fake.fails_check = (!works).then_some("the web UI doesn't answer");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(fake.called("go back 1.2.4 to 1.2.3"), usize::from(!works));
        if !works {
            assert!(due(&p, &repo, &fake).is_empty());
            fake.running = None;
            fake.fails_check = None;
            looks(&p, &repo, &fake, 2).await;
        }
        let set = scheduler::pending_set(&p, &repo).unwrap();
        assert_eq!(set.is_empty(), works);
        assert_eq!(due(&p, &repo, &fake).len(), usize::from(works));
        let shown = card(&p);
        assert_eq!(shown["stage"], if works { "deployed" } else { "restart" });
        assert_eq!(shown["agents"].is_null(), !works, "{shown}");
    }
}

#[tokio::test]
async fn a_newer_version_installed_by_hand_must_pass_the_check_too() {
    let (_root, p, repo) = fixture(false);
    scheduler::tests::finish_set(&p).await;
    let mut fake = ready();
    reach(&p, &repo, &fake, Stage::Restart).await;
    fake.running = Some("1.2.5");
    fake.fails_check = Some("the web UI doesn't answer");
    looks(&p, &repo, &fake, 1).await;
    let why = hold(&p, &repo);
    assert!(
        why.contains("v1.2.5 runs, but failed its check: the web UI doesn't answer"),
        "{why}"
    );
    assert_eq!(card(&p)["stage"], "restart");
    assert!(!scheduler::pending_set(&p, &repo).unwrap().is_empty());
    let back = "go back 1.2.5 to 1.2.4";
    assert_eq!(fake.called(back), 0, "its owner chose that version");
    fake.fails_check = None;
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["stage"], "deployed");
    assert!(scheduler::pending_set(&p, &repo).unwrap().is_empty());
}

#[tokio::test]
async fn no_agent_is_asked_for_the_last_release_while_the_boss_still_checks_the_next() {
    use crate::upgrade::deploys;

    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    released(&["ada"], &p, &repo, &mut fake).await;
    let ada = due(&p, &repo, &fake);
    assert_eq!(ada, ["ada"]);
    let [old, new] = ["1.2.4", "1.2.5"].map(|version| version.parse().unwrap());
    deploys::try_version(&p, new, old).unwrap();
    fake.running = Some("1.2.5");
    assert!(!asks(&p, &repo, &fake, &ada).await);
    assert!(due(&p, &repo, &fake).is_empty());
    assert_eq!(fake.called("ask ada"), 0);
    let why = "the boss still has to check v1.2.5, which it runs now";
    assert!(said(&p, &repo).contains(why), "{}", said(&p, &repo));
    deploys::confirmed(&p, new).unwrap();
    assert!(asks(&p, &repo, &fake, &due(&p, &repo, &fake)).await);
    assert_eq!(fake.called("ask ada"), 1);
}

#[tokio::test]
async fn an_agent_that_missed_three_requests_is_asked_again_only_after_an_hour() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    released(&["ada"], &p, &repo, &mut fake).await;
    let minute = 61_000;
    for _ in 0..3 {
        let ada = due(&p, &repo, &fake);
        assert_eq!(ada, ["ada"]);
        assert!(asks(&p, &repo, &fake, &ada).await);
        asked_ago(&p, &repo, minute);
    }
    let p = p.reload().unwrap();
    assert!(due(&p, &repo, &fake).is_empty());
    let why = "ada on hold (it didn't answer 3 requests";
    assert!(said(&p, &repo).contains(why), "{}", said(&p, &repo));
    asked_ago(&p, &repo, 60 * 60 * 1000);
    assert_eq!(due(&p, &repo, &fake), ["ada"]);
    // Once it answers, its misses count from zero.
    fake.agent("ada", "1.2.3", Stands::Busy("a task runs".into()));
    assert!(due(&p, &repo, &fake).is_empty());
    fake.agent("ada", "1.2.3", Stands::Free);
    asked_ago(&p, &repo, minute);
    assert_eq!(due(&p, &repo, &fake), ["ada"]);
}

#[tokio::test]
async fn a_refusal_holds_for_six_hours_also_once_the_boss_forgot_the_answer() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    released(&["ada"], &p, &repo, &mut fake).await;
    let ada = due(&p, &repo, &fake);
    assert!(asks(&p, &repo, &fake, &ada).await);
    let refused = Stands::Refused {
        why: "its owner pinned it".into(),
        at_ms: now_ms(),
    };
    fake.agent("ada", "1.2.3", refused);
    assert!(due(&p, &repo, &fake).is_empty());
    fake.agent("ada", "1.2.3", Stands::Free);
    let p = p.reload().unwrap();
    asked_ago(&p, &repo, 60 * 60 * 1000);
    assert!(due(&p, &repo, &fake).is_empty());
    assert!(said(&p, &repo).ends_with("ada on hold (its owner pinned it)"));
    asked_ago(&p, &repo, 6 * 60 * 60 * 1000);
    assert_eq!(due(&p, &repo, &fake), ["ada"]);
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
    fake.agent("ada", "1.2.3", refused(now_ms()));
    asked_ago(&p, &repo, 61_000);
    assert_eq!(due(&p, &repo, &fake), ["bob"]);
    assert!(said(&p, &repo).contains("ada on hold (ada refused the upgrade: its owner pinned it)"));
    let six_hours = 6 * 60 * 60 * 1000;
    asked_ago(&p, &repo, six_hours);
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
    note_setup(&p, &repo, &owner(), Some(&error)).unwrap();
    let held = cards(&p).unwrap();
    let why = held[0]["hold"].as_str().unwrap();
    assert!(why.contains("no GitHub account"));
    note_setup(&p, &repo, &owner(), Some(&error)).unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    note_setup(&p, &repo, &owner(), None).unwrap();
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

pub(super) fn fixture(protected: bool) -> (tempfile::TempDir, Profile, Repo) {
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

pub(super) async fn reach(p: &Profile, repo: &Repo, fake: &Fake, target: Stage) -> State {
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

/// `windows` run 100 fails on the bump's merge commit, and again on the boss's one re-run.
async fn fails_twice(p: &Profile, repo: &Repo, fake: &Fake) {
    fake.starts_on(SHA, 100, "windows", Some("failure"));
    tick(p, repo, fake, fake).await.unwrap();
    let shown = card(p);
    assert_eq!(shown["stage"], "checks");
    assert!(shown["hold"].is_null(), "{shown}");
    assert_eq!(fake.writes(), [RERUN]);
    fake.ends(100, "failure");
    tick(p, repo, fake, fake).await.unwrap();
}

#[tokio::test]
async fn a_workflow_that_failed_again_holds_the_merge_commit_when_nothing_plans_its_fix() {
    let (_root, p, repo) = fixture(false);
    p.set_fix_main_first(false).unwrap();
    let fake = Fake {
        merged: true,
        ..Default::default()
    };
    let checks = reach(&p, &repo, &fake, Stage::Checks).await;
    fails_twice(&p, &repo, &fake).await;
    let held = cards(&p).unwrap();
    let why = held[0]["hold"].as_str().unwrap();
    for part in ["windows (run 100) failed", SHA, "Fix main first is off"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert_eq!(held[0]["plan_id"], 42);
    assert_eq!(held[0]["entered_ms"], checks.entered_ms);
    assert!(held[0]["held_ms"].is_number());
    tick(&p.reload().unwrap(), &repo, &fake, &fake)
        .await
        .unwrap();
    assert_eq!(cards(&p).unwrap(), held);
    assert_eq!(fake.writes(), [RERUN]);
    fake.runs_again(100, Some("success"));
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
    // A required job can fail while other jobs in its workflow still run. GitHub re-runs it
    // only once they ended.
    restarted.failed_job = true;
    tick(&p, &repo, &restarted, &restarted).await.unwrap();
    assert_eq!(read(&p, &repo).unwrap().unwrap(), checks);
    assert!(restarted.writes().is_empty());
    restarted.failed_job = false;
    restarted.starts_on(SHA, 100, "windows", Some("failure"));
    tick(&p, &repo, &restarted, &restarted).await.unwrap();
    assert_eq!(restarted.writes(), [RERUN]);
    restarted.ends(100, "success");
    reach(&p.reload().unwrap(), &repo, &restarted, Stage::Ready).await;
    let calls = restarted.calls.lock().unwrap();
    assert!(
        calls.iter().all(|c| c.contains(SHA)
            || c.ends_with("/main")
            || c.ends_with("/protection")
            || c.contains("actions/runs/100")),
        "{calls:?}"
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

/// The checks failed, and pull request 88 is to fix them.
fn being_fixed(p: &Profile, repo: &Repo) {
    let failed = Failed {
        what: "windows failed on the merge commit".into(),
        fixed_by: Some(Fixer {
            kind: FixerKind::PullRequest,
            number: 88,
            url: Some("https://github.com/example/app/pull/88".into()),
        }),
        waits_for: "pull request #88 to merge".into(),
        failed_jobs_rerun: true,
        repairs: 1,
        tried: vec!["re-ran the failed jobs".into()],
    };
    pause_for_fix(p, repo, &owner(), failed).unwrap();
}

fn pause_now(p: &Profile, repo: &Repo) -> Answer {
    pause(p, repo, &owner(), "test").unwrap()
}

fn resume_now(p: &Profile, repo: &Repo, confirmed: Option<&str>) -> Answer {
    resume(p, repo, &owner(), "test", confirmed).unwrap()
}

fn confirm(answer: Answer) -> Confirm {
    match answer {
        Answer::Confirm(confirm) => confirm,
        other => panic!("{other:?}"),
    }
}

pub(super) fn card(p: &Profile) -> Value {
    cards(p).unwrap().remove(0)
}

fn origins(p: &Profile) -> Vec<String> {
    crate::audit::AuditLog::read(&p.audit_path(), 100)
        .unwrap()
        .into_iter()
        .filter_map(|entry| entry.origin)
        .collect()
}

#[tokio::test]
async fn a_release_pauses_and_resumes_by_hand_at_each_stage_before_its_tag() {
    for stage in [
        Stage::Trigger,
        Stage::Bump,
        Stage::Merge,
        Stage::Checks,
        Stage::Ready,
    ] {
        let (_root, p, repo) = fixture(false);
        let fake = ready();
        if stage != Stage::Trigger {
            reach(&p, &repo, &fake, stage).await;
        }
        let label = json!(stage).as_str().unwrap().to_owned();
        assert!(matches!(pause_now(&p, &repo), Answer::Done(_)), "{label}");
        let shown = card(&p);
        assert_eq!(shown["stage"], label.as_str());
        assert_eq!(shown["status"], "paused_by_hand");
        assert_eq!(shown["paused_by_hand"]["by"], "owner");
        assert_eq!(shown["paused_by_hand"]["from"], "test");
        assert!(shown["paused_for_fix"].is_null() && shown["resume_confirm"].is_null());
        assert!(shown["hold"].is_null() && shown["resume_refused"].is_null());
        assert!(matches!(pause_now(&p, &repo), Answer::Refused(why) if why.contains("already")));

        let calls = fake.calls.lock().unwrap().len();
        let saved = read(&p, &repo).unwrap();
        for _ in 0..2 {
            tick(&p, &repo, &fake, &fake).await.unwrap();
        }
        assert_eq!(fake.calls.lock().unwrap().len(), calls, "{label}");
        assert_eq!(read(&p, &repo).unwrap(), saved);
        assert_eq!(next_look(&p, &repo).unwrap(), Duration::from_secs(30));

        assert!(matches!(resume_now(&p, &repo, None), Answer::Done(_)));
        assert_eq!(card(&p)["status"], "running");
        assert!(
            matches!(resume_now(&p, &repo, None), Answer::Refused(why) if why.contains("isn't paused"))
        );
        let audited = origins(&p);
        for said in ["paused by hand at", "resumed by hand at"] {
            let said = format!("{said} {label} by owner from test");
            assert_eq!(
                audited.iter().filter(|o| o.contains(&said)).count(),
                1,
                "{audited:?}"
            );
        }
        reach(&p, &repo, &fake, Stage::Publish).await;
        assert_eq!(fake.called("POST git/refs"), 1);
    }
}

#[tokio::test]
async fn a_release_past_its_tag_refuses_a_pause_and_a_resume_by_hand() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    for stage in [
        Stage::Publish,
        Stage::Verify,
        Stage::Deploy,
        Stage::Restart,
        Stage::Deployed,
    ] {
        if stage == Stage::Deployed {
            fake.running = Some("1.2.4");
        }
        reach(&p, &repo, &fake, stage).await;
        let saved = read(&p, &repo).unwrap();
        let audited = origins(&p);
        for answer in [pause_now(&p, &repo), resume_now(&p, &repo, None)] {
            let Answer::Refused(why) = answer else {
                panic!("{answer:?}")
            };
            assert!(
                why.contains("v1.2.4") && why.contains("past its tag"),
                "{why}"
            );
            assert!(why.contains(json!(stage).as_str().unwrap()), "{why}");
            assert_eq!(card(&p)["pause_refused"], why);
            assert_eq!(card(&p)["resume_refused"], why);
        }
        assert_eq!(read(&p, &repo).unwrap(), saved);
        assert_eq!(origins(&p), audited);
    }
    switch(&p, &repo, false);
    assert!(matches!(pause_now(&p, &repo), Answer::Refused(why) if why.contains("are off")));
}

#[tokio::test]
async fn a_release_being_fixed_leaves_needs_you_and_its_card_says_what_it_waits_for() {
    let (_root, p, repo) = fixture(false);
    let mut fake = ready();
    // Someone cancelled it, which isn't a failure to repair.
    fake.conclusion = Some("cancelled");
    reach(&p, &repo, &fake, Stage::Checks).await;
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(card(&p)["status"], "needs_you");
    assert!(fake.writes().is_empty());
    being_fixed(&p, &repo);
    // Without GitHub it can't see that the fix is in, which its owner can end.
    let error = anyhow::anyhow!("no GitHub account can read example/app");
    note_setup(&p, &repo, &owner(), Some(&error)).unwrap();
    let shown = card(&p);
    assert_eq!(shown["status"], "needs_you");
    assert!(
        shown["hold"]
            .as_str()
            .unwrap()
            .contains("no GitHub account")
    );
    assert!(shown["held_ms"].is_u64() && shown["paused_for_fix"].is_object());
    note_setup(&p, &repo, &owner(), None).unwrap();
    let shown = card(&p);
    assert_eq!(shown["status"], "paused_for_fix");
    assert!(shown["hold"].is_null() && shown["held_ms"].is_null());
    let fix = &shown["paused_for_fix"];
    assert_eq!(fix["stage"], "checks");
    assert_eq!(fix["what"], "windows failed on the merge commit");
    assert_eq!(fix["fixed_by"]["kind"], "pull_request");
    assert_eq!(fix["fixed_by"]["number"], 88);
    assert_eq!(fix["waits_for"], "pull request #88 to merge");
    assert_eq!(shown["failed_jobs_rerun"], true);
    assert_eq!(shown["repairs"], 1);
    assert_eq!(shown["tried"], json!(["re-ran the failed jobs"]));
    assert!(shown["paused_by_hand"].is_null());
    let said = shown["resume_confirm"]["text"].as_str().unwrap();
    for part in [
        "v1.2.4",
        "windows failed",
        "isn't fixed yet",
        "#88",
        "run again",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    let audited = origins(&p).join("\n");
    for part in [
        "went from trigger (running) to bump (running)",
        "went from checks (running) to checks (needs you): ",
        "paused at checks while this is being fixed: windows failed",
    ] {
        assert!(audited.contains(part), "{part}: {audited}");
    }
}

#[tokio::test]
async fn a_fix_that_is_in_ends_only_its_own_pause() {
    for by_hand in [false, true] {
        let (_root, p, repo) = fixture(false);
        let fake = ready();
        reach(&p, &repo, &fake, Stage::Checks).await;
        being_fixed(&p, &repo);
        if by_hand {
            pause_now(&p, &repo);
            assert_eq!(card(&p)["status"], "paused_by_hand");
            assert!(card(&p)["paused_for_fix"].is_object(), "two facts");
        }
        fix_is_in(&p, &repo, &owner()).unwrap();
        let shown = card(&p);
        assert!(shown["paused_for_fix"].is_null() && shown["check_again"].is_null());
        assert_eq!(shown["repairs"], 1, "what was tried is kept");
        assert_eq!(shown["paused_by_hand"].is_object(), by_hand);
        assert!(origins(&p).last().unwrap().contains("the fix is in"));
        tick(&p, &repo, &fake, &fake).await.unwrap();
        let stage = read(&p, &repo).unwrap().unwrap().stage;
        assert_eq!(stage, if by_hand { Stage::Checks } else { Stage::Ready });
        if by_hand {
            assert!(matches!(resume_now(&p, &repo, None), Answer::Done(_)));
            reach(&p, &repo, &fake, Stage::Ready).await;
        }
    }
}

#[tokio::test]
async fn an_unconfirmed_resume_changes_nothing_and_a_confirmed_one_ends_both_pauses() {
    let (_root, p, repo) = fixture(false);
    let fake = ready();
    reach(&p, &repo, &fake, Stage::Checks).await;
    being_fixed(&p, &repo);
    pause_now(&p, &repo);
    let saved = read(&p, &repo).unwrap();
    let audited = origins(&p);
    let old = confirm(resume_now(&p, &repo, None));
    assert_eq!(card(&p)["resume_confirm"], json!(old));
    assert_eq!(confirm(resume_now(&p, &repo, Some("yes"))), old);
    assert_eq!(read(&p, &repo).unwrap(), saved);
    assert_eq!(origins(&p), audited);

    // Confirming an older failure doesn't confirm this one.
    let failed = Failed {
        what: "tests failed too".into(),
        fixed_by: None,
        waits_for: "someone to fix it".into(),
        failed_jobs_rerun: true,
        repairs: 2,
        tried: vec![],
    };
    pause_for_fix(&p, &repo, &owner(), failed).unwrap();
    let new = confirm(resume_now(&p, &repo, Some(&old.token)));
    assert!(new.text.contains("tests failed too") && new.text.contains("nothing is fixing it"));
    assert!(card(&p)["paused_by_hand"].is_object());

    assert!(matches!(
        resume_now(&p, &repo, Some(&new.token)),
        Answer::Done(_)
    ));
    let shown = card(&p);
    assert!(shown["paused_by_hand"].is_null() && shown["paused_for_fix"].is_null());
    assert_eq!(shown["status"], "check_again");
    assert_eq!(shown["check_again"]["stage"], "checks");
    assert_eq!(shown["check_again"]["what"], "tests failed too");
    let last = origins(&p).pop().unwrap();
    assert!(
        last.contains("without its fix") && last.contains("must run again"),
        "{last}"
    );

    // GitHub's answer about the earlier run neither passes nor skips the check: it runs again.
    fake.starts_on(SHA, 100, "windows", Some("failure"));
    let p = p.reload().unwrap();
    for _ in 0..3 {
        tick(&p, &repo, &fake, &fake).await.unwrap();
    }
    assert_eq!(card(&p)["status"], "check_again");
    assert_eq!(card(&p)["check_again"], shown["check_again"]);
    assert_eq!(fake.writes(), [RERUN]);
    fake.ends(100, "success");
    reach(&p, &repo, &fake, Stage::Publish).await;
    assert!(card(&p)["check_again"].is_null());
}

#[tokio::test]
async fn a_paused_release_stays_paused_across_a_restart_and_a_change_of_settings() {
    let (root, p, repo) = fixture(false);
    let fake = ready();
    reach(&p, &repo, &fake, Stage::Checks).await;
    being_fixed(&p, &repo);
    pause_now(&p, &repo);
    let shown = card(&p);
    let calls = fake.calls.lock().unwrap().len();
    drop(p);
    let p = Profile::open_in(root.path(), "boss").unwrap();
    let repo = RepoStore::load(&p.repos_path()).unwrap().repos.remove(0);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(card(&p), shown);
    switch(&p, &repo, false);
    switch(&p, &repo, true);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(card(&p), shown);
    assert_eq!(fake.calls.lock().unwrap().len(), calls);
}

#[tokio::test]
async fn giving_up_a_release_keeps_its_owners_pause_but_never_one_being_fixed() {
    let (_root, p, repo) = fixture(false);
    let fake = Fake {
        stopped: true,
        ..Default::default()
    };
    reach(&p, &repo, &fake, Stage::Bump).await;
    for _ in 0..4 {
        tick(&p, &repo, &fake, &fake).await.unwrap();
    }
    assert!(read(&p, &repo).unwrap().unwrap().abandoned);
    being_fixed(&p, &repo);
    switch(&p, &repo, false);
    switch(&p, &repo, true);
    assert_eq!(card(&p)["status"], "paused_for_fix");
    assert_eq!(card(&p)["version"], "1.2.4");
    fix_is_in(&p, &repo, &owner()).unwrap();
    pause_now(&p, &repo);
    switch(&p, &repo, false);
    switch(&p, &repo, true);
    let shown = card(&p);
    assert_eq!(shown["stage"], "trigger");
    assert_eq!(shown["status"], "paused_by_hand");
}

#[tokio::test]
async fn a_pause_during_a_look_keeps_its_work_and_starts_nothing_more() {
    let compare: &'static str = format!("GET compare/{SHA}...main").leak();
    for (stage, at, never) in [
        (Stage::Bump, "draft", "submit"),
        (Stage::Bump, "progress", "submit"),
        // The tag is its ref: the object made first for it is nothing anyone sees.
        (Stage::Ready, compare, "POST git/refs"),
    ] {
        let (_root, p, repo) = fixture(false);
        let mut fake = ready();
        reach(&p, &repo, &fake, stage).await;
        if at == "progress" {
            tick(&p, &repo, &fake, &fake).await.unwrap();
        }
        fake.pause_at = Some((p.clone(), repo.clone(), at));
        for _ in 0..3 {
            tick(&p, &repo, &fake, &fake).await.unwrap();
        }
        let state = read(&p, &repo).unwrap().unwrap();
        assert_eq!(state.stage, stage, "{at}");
        assert!(state.hold.is_none(), "{state:?}");
        assert_eq!(state.plan.as_deref(), Some(PLAN), "the draft is kept");
        assert_eq!(card(&p)["status"], "paused_by_hand");
        assert_eq!(fake.called(never), 0, "{at}");
        fake.pause_at = None;
        resume_now(&p, &repo, None);
        reach(&p, &repo, &fake, Stage::Publish).await;
        assert_eq!((fake.called("draft"), fake.called(never)), (1, 1), "{at}");
    }
}

#[tokio::test]
async fn a_record_from_before_pauses_loads_and_goes_on() {
    let (_root, p, repo) = fixture(false);
    let fake = ready();
    let state = reach(&p, &repo, &fake, Stage::Checks).await;
    let old = serde_json::to_value(&state).unwrap();
    assert!(old.get("paused").is_none(), "{old}");
    assert_eq!(serde_json::from_value::<State>(old).unwrap(), state);
    let shown = card(&p);
    assert_eq!(shown["status"], "running");
    assert_eq!(shown["failed_jobs_rerun"], false);
    assert_eq!(shown["repairs"], 0);
    assert_eq!(shown["tried"], json!([]));
    for field in [
        "paused_by_hand",
        "paused_for_fix",
        "check_again",
        "succeeded_by",
        "replaces",
        "pause_refused",
        "resume_confirm",
    ] {
        assert_eq!(shown.get(field), Some(&Value::Null), "{field}");
    }
    // A record that kept only some of the fields loads too.
    let mut partly = serde_json::to_value(&state).unwrap();
    partly["paused"] = json!({"succeeded_by":"1.2.5","replaces":"1.2.3"});
    let partly: State = serde_json::from_value(partly).unwrap();
    let fields = partly.pause_fields(&repo);
    assert_eq!(fields["succeeded_by"], "1.2.5");
    assert_eq!(fields["replaces"], "1.2.3");
    assert_eq!(fields["status"], "running");
    reach(&p, &repo, &fake, Stage::Ready).await;
}

/// A release whose bump's pull request is open, and whose `ci` run 100 failed on it.
async fn failed_bump() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo) = fixture(false);
    p.set_fix_main_first(true).unwrap();
    let fake = Fake::default();
    reach(&p, &repo, &fake, Stage::Merge).await;
    fake.starts(100, "ci", Some("failure"));
    (root, p, repo, fake)
}

/// [`failed_bump`], which failed again when re-run: issue 90 is to fix it.
async fn bump_being_fixed() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo, fake) = failed_bump().await;
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(waits_for_issue(&p), 90);
    (root, p, repo, fake)
}

pub(super) async fn looks(p: &Profile, repo: &Repo, fake: &Fake, times: usize) {
    for _ in 0..times {
        tick(p, repo, fake, fake).await.unwrap();
    }
}

/// The issue whose fix the release is paused for.
fn waits_for_issue(p: &Profile) -> u64 {
    let shown = card(p);
    assert_eq!(shown["status"], "paused_for_fix", "{shown}");
    assert!(shown["hold"].is_null());
    let by = &shown["paused_for_fix"]["fixed_by"];
    assert_eq!(by["kind"], "issue");
    by["number"].as_u64().unwrap()
}

/// The bump, brought up to date with the fix, passes its checks and merges.
async fn goes_on_with_the_fix(p: &Profile, repo: &Repo, fake: &mut Fake) {
    let updates = fake.called(UPDATE);
    looks(p, repo, fake, 3).await;
    assert_eq!(fake.called(UPDATE), updates + 1);
    fake.starts(199, "ci", Some("success"));
    looks(p, repo, fake, 1).await;
    assert_eq!(card(p)["status"], "running");
    fake.merged = true;
    reach(p, repo, fake, Stage::Checks).await;
}

pub(super) fn audited(p: &Profile, said: &str) -> usize {
    origins(p).iter().filter(|o| o.contains(said)).count()
}

/// Issue `number` as Fix main first keeps it, its plan's run being [`FIX_RUN`].
fn fix_main_took(p: &Profile, number: u64, verdict: &str, open: bool) {
    let taken = json!({"title":"CI fails", "taken_ms":1, "open":open, "verdict":verdict,
        "url":format!("https://github.com/example/app/issues/{number}"),
        "source":{"by":"workflow","run":100},
        "plan":{"plan":9,"run":FIX_RUN,"priority":"urgent"}});
    let state = json!({"repos":{"example/app":{"issues":{number.to_string():taken}}}});
    std::fs::write(fix_main::State::path(p), state.to_string()).unwrap();
}

#[tokio::test]
async fn a_flake_of_the_bump_passes_on_its_one_re_run_and_the_release_goes_on() {
    let (_root, p, repo, mut fake) = failed_bump().await;
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), [RERUN], "once, and nothing else");
    let shown = card(&p);
    assert_eq!(shown["status"], "running");
    assert_eq!(shown["failed_jobs_rerun"], true);
    assert_eq!(shown["repairs"], 0, "a re-run isn't a repair");
    fake.ends(100, "success");
    looks(&p, &repo, &fake, 2).await;
    assert_eq!(fake.writes(), [RERUN]);
    assert_eq!(audited(&p, "re-ran the failed jobs of ci (run 100)"), 1);
    assert_eq!(audited(&p, "what failed passed on its re-run"), 1);
    fake.merged = true;
    reach(&p, &repo, &fake, Stage::Checks).await;
    assert_eq!(card(&p)["failed_jobs_rerun"], false);
}

#[tokio::test]
async fn a_second_failure_of_the_bump_pauses_the_release_for_the_p0_issue_it_opens() {
    let (_root, p, repo, fake) = bump_being_fixed().await;
    let shown = card(&p);
    assert_eq!(shown["repairs"], 1);
    assert_eq!(shown["failed_jobs_rerun"], true);
    let fix = &shown["paused_for_fix"];
    assert_eq!(fix["stage"], "merge");
    let what = fix["what"].as_str().unwrap();
    assert!(
        what.contains("ci (run 100)") && what.contains("#17"),
        "{what}"
    );
    assert_eq!(fix["waits_for"], "the fix of issue #90 on main");
    let tried = shown["tried"].to_string();
    assert!(tried.contains("re-ran the failed jobs") && tried.contains("repair 1: issue #90"));

    let issue = fake.remote.lock().unwrap().issues[&90].clone();
    assert!(issue["title"].as_str().unwrap().contains("v1.2.4"));
    let body = issue["body"].as_str().unwrap();
    for part in [
        "https://github.com/example/app/actions/runs/100",
        "`test`",
        "pull request #17",
        "Fix it on the default branch",
    ] {
        assert!(body.contains(part), "{part}: {body}");
    }
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), [RERUN, "POST issues"]);
    assert_eq!(card(&p), shown);
    assert_eq!(audited(&p, "opened issue #90 to fix it"), 1);
    assert_eq!(audited(&p, "paused at merge while this is being fixed"), 1);
}

#[tokio::test]
async fn the_bump_goes_on_once_its_branch_has_mains_fix() {
    let (_root, p, repo, mut fake) = bump_being_fixed().await;
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(audited(&p, "the fix is in for ci (run 100)"), 1);
    goes_on_with_the_fix(&p, &repo, &mut fake).await;
    assert_eq!(fake.writes(), [RERUN, "POST issues", UPDATE]);
    assert_eq!(audited(&p, "takes main with the fix"), 1);
    assert_eq!(audited(&p, "has main with the fix"), 1);
}

#[tokio::test]
async fn a_bump_that_already_has_the_fix_goes_on_only_once_its_failed_check_ran_again() {
    let (_root, p, repo, mut fake) = bump_being_fixed().await;
    fake.remote.lock().unwrap().has_fix.push(HEAD.into());
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), [RERUN, "POST issues", RERUN]);
    assert_eq!(card(&p)["status"], "check_again");
    fake.ends(100, "success");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["status"], "running");
    assert_eq!(card(&p)["repairs"], 1);
    fake.merged = true;
    reach(&p, &repo, &fake, Stage::Checks).await;
}

#[tokio::test]
async fn only_an_open_issue_of_the_same_failure_that_fix_main_first_plans_is_used_again() {
    for (same, taken, used) in [(true, false, 43), (false, false, 90), (false, true, 40)] {
        let (_root, p, repo, fake) = failed_bump().await;
        looks(&p, &repo, &fake, 1).await;
        fake.ends(100, "failure");
        {
            let mut remote = fake.remote.lock().unwrap();
            let mut open = |issue, run, workflow, job, author: &str| {
                let body = format!("https://github.com/example/app/actions/runs/{run} failed");
                remote.issue(issue, &json!("CI fails"), &json!(body), author);
                if run != 100 {
                    remote.runs.push(Checked {
                        tag: None,
                        id: run,
                        workflow,
                        job,
                        head: "main-failed".into(),
                        attempts: vec![Some("failure")],
                        title: None,
                        started: None,
                    });
                }
            };
            // Anyone can write an issue that names the run.
            open(40, 100, "ci", "test", "stranger");
            open(41, 51, "docs", "test", "github-actions[bot]");
            open(42, 52, "ci", "lint", "github-actions[bot]");
            if same {
                open(43, 53, "ci", "test", "github-actions[bot]");
            }
        }
        if taken {
            fix_main_took(&p, 40, "real", true);
        }
        looks(&p, &repo, &fake, 2).await;
        assert_eq!(waits_for_issue(&p), used);
        assert_eq!(fake.called("POST issues"), usize::from(used == 90));
        let words = format!("uses open issue #{used} for the same failure");
        assert_eq!(audited(&p, &words), usize::from(used != 90));
    }
}

#[tokio::test]
async fn an_issue_of_someone_else_isnt_the_one_whose_answer_got_lost() {
    let (_root, p, repo, mut fake) = failed_bump().await;
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    fake.rejected = Some("POST issues");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(fake.called("POST issues"), 1);
    fake.rejected = None;
    let body = "https://github.com/example/app/actions/runs/100 failed";
    fake.opened(40, &json!("CI fails"), &json!(body), "stranger");
    looks(&p, &repo, &fake, 2).await;
    assert_eq!(waits_for_issue(&p), 90);
    assert_eq!(fake.called("POST issues"), 2);
}

#[tokio::test]
async fn a_bump_that_a_person_merged_or_closed_while_it_was_fixed_waits_for_no_fix() {
    for merged in [true, false] {
        let (_root, p, repo, mut fake) = bump_being_fixed().await;
        fake.merged = merged;
        fake.closed = true;
        looks(&p, &repo, &fake, 1).await;
        assert!(card(&p)["paused_for_fix"].is_null());
        let how = if merged {
            "merged"
        } else {
            "closed without merging"
        };
        let said = format!("its version bump's pull request #17 was {how}");
        assert_eq!(audited(&p, &said), 1);
        if merged {
            reach(&p, &repo, &fake, Stage::Checks).await;
            assert_eq!(commit(&p, &repo), SHA);
        } else {
            looks(&p, &repo, &fake, 1).await;
            assert_eq!(card(&p)["status"], "needs_you");
        }
        assert_eq!(fake.writes(), [RERUN, "POST issues"]);
    }
}

/// Why the release holds a pull request of plan run `run` that closes `closes`.
fn release_holds(p: &Profile, number: u64, closes: Option<u64>, run: &str) -> Option<String> {
    let closes: Vec<_> = closes
        .map(|n| format!("example/app#{n}"))
        .into_iter()
        .collect();
    fix_main::hold::release_holding(p, "example/app", Some(number), &closes, Some(run))
}

#[tokio::test]
async fn other_merges_wait_for_the_bump_but_go_on_while_the_release_is_paused() {
    let (_root, p, repo, fake) = failed_bump().await;
    let other = || release_holds(&p, 8, None, "other-run");
    let held = Some("held: release v1.2.4 is merging its version bump (#17)".to_owned());
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(other(), held, "its checks run again");
    assert_eq!(
        crate::repo_lessons::merge::merge_hold(&p, &repo).unwrap(),
        held
    );
    let run = read(&p, &repo).unwrap().unwrap().run.unwrap();
    assert_eq!(release_holds(&p, 17, None, "other-run"), None, "the bump");
    assert_eq!(release_holds(&p, 99, None, &run), None, "the bump's plan");

    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(waits_for_issue(&p), 90);
    assert_eq!(other(), None, "being fixed");
    assert_eq!(
        crate::repo_lessons::merge::merge_hold(&p, &repo).unwrap(),
        None
    );
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(other(), held, "the bump is about to take main");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(fake.called(UPDATE), 1);
    assert_eq!(other(), held, "the bump takes main");
    pause_now(&p, &repo);
    assert_eq!(other(), None, "paused by hand");
    resume_now(&p, &repo, None);
    assert_eq!(other(), held);
    Store::update(&p.dir, &repo, |s| {
        s.release_flow.as_mut().unwrap().hold = Some("needs you".into());
    })
    .unwrap();
    assert_eq!(other(), None, "it needs its owner");
}

#[tokio::test]
async fn a_bump_whose_plan_ended_with_its_pull_request_open_needs_its_owner_and_holds_no_merge() {
    for resumed in [true, false] {
        let (_root, p, repo) = fixture(false);
        let mut fake = Fake::default();
        reach(&p, &repo, &fake, Stage::Merge).await;
        let other = || release_holds(&p, 8, None, "other-run");
        looks(&p, &repo, &fake, 1).await;
        assert!(other().is_some());
        fake.left_open = true;
        looks(&p, &repo, &fake, 2).await;
        let why = hold(&p, &repo);
        assert!(
            why.contains("Plan 42 ended") && why.contains("#17 is still open"),
            "{why}"
        );
        assert_eq!(card(&p)["status"], "needs_you");
        assert_eq!(other(), None, "nothing merges the bump");
        if resumed {
            fake.left_open = false;
            looks(&p, &repo, &fake, 1).await;
            assert_eq!(card(&p)["status"], "running");
            assert!(other().is_some());
        }
        // Its owner can also merge it.
        fake.merged = true;
        reach(&p, &repo, &fake, Stage::Checks).await;
        assert_eq!(card(&p)["status"], "running");
    }
}

#[tokio::test]
async fn neither_the_release_nor_fix_main_first_holds_what_the_other_waits_for() {
    for verdict in ["urgent", "real"] {
        let (_root, p, repo, mut fake) = bump_being_fixed().await;
        let run = read(&p, &repo).unwrap().unwrap().run.unwrap();
        let main_holds = |closes: &[String], run: &str| {
            fix_main::hold::holding_run(&p, "example/app", closes, Some(run))
        };
        let fix = ["example/app#90".to_owned()];
        fix_main_took(&p, 90, verdict, true);
        assert_eq!(release_holds(&p, 88, Some(90), FIX_RUN), None);
        assert_eq!(main_holds(&fix, FIX_RUN), None);
        // Only a real break of main holds the bump, whose release then waits for the same fix.
        let held = (verdict == "real").then_some(90);
        assert_eq!(main_holds(&[], &run), held, "{verdict}");
        assert_eq!(waits_for_issue(&p), 90);

        // Going on without the fix, the release holds other merges, but never the fix.
        let token = confirm(resume_now(&p, &repo, None)).token;
        resume_now(&p, &repo, Some(&token));
        assert!(release_holds(&p, 8, Some(7), "other-run").is_some());
        assert_eq!(release_holds(&p, 88, Some(90), "other-run"), None);
        assert_eq!(release_holds(&p, 88, None, FIX_RUN), None);
        looks(&p, &repo, &fake, 1).await;
        fake.ends(100, "failure");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(waits_for_issue(&p), 90);

        fake.closes(90, "completed");
        fix_main_took(&p, 90, verdict, false);
        assert_eq!(main_holds(&[], &run), None, "main has the fix");
        looks(&p, &repo, &fake, 1).await;
        goes_on_with_the_fix(&p, &repo, &mut fake).await;
    }
}

#[tokio::test]
async fn a_third_failure_of_one_release_asks_its_owner_with_what_was_tried() {
    let (_root, p, repo, mut fake) = bump_being_fixed().await;
    for (fixed, run, repairs) in [(90, 101, 2), (91, 102, 2)] {
        fake.closes(fixed, "completed");
        looks(&p, &repo, &fake, 3).await;
        fake.starts(run, "ci", Some("failure"));
        looks(&p, &repo, &fake, 1).await;
        fake.ends(run, "failure");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(card(&p)["repairs"], repairs);
    }
    let shown = card(&p);
    assert_eq!(shown["status"], "needs_you");
    assert!(shown["paused_for_fix"].is_null());
    let why = shown["hold"].as_str().unwrap();
    for part in ["ci (run 102) failed", "2 repairs", "issue #90", "issue #91"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    let writes = fake.writes();
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), writes);
    assert_eq!(fake.called("POST issues"), 2);
    assert_eq!(card(&p), shown);
    assert_eq!(audited(&p, "to merge (needs you): ci (run 102)"), 1);

    // The owner got it to pass.
    fake.remote
        .lock()
        .unwrap()
        .run("102")
        .attempts
        .push(Some("success"));
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["status"], "running");
    fake.merged = true;
    reach(&p, &repo, &fake, Stage::Checks).await;
}

#[tokio::test]
async fn a_failed_fix_asks_the_owner_and_a_later_fix_lets_the_release_go_on() {
    for (closed, says) in [
        (true, "issue #90 was closed without a fix"),
        (
            false,
            "plan 9 ended, and issue #90 it was to fix is still open",
        ),
    ] {
        let (_root, p, repo, mut fake) = bump_being_fixed().await;
        fix_main_took(&p, 90, "urgent", true);
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(waits_for_issue(&p), 90, "its plan runs");
        if closed {
            fake.closes(90, "not_planned");
        } else {
            fake.remote.lock().unwrap().fix_ended = true;
        }
        looks(&p, &repo, &fake, 1).await;
        let shown = card(&p);
        assert_eq!(shown["status"], "needs_you");
        assert!(shown["paused_for_fix"].is_null());
        let why = shown["hold"].as_str().unwrap();
        for part in [
            "Its fix failed",
            says,
            "re-ran the failed jobs",
            "ci (run 100)",
        ] {
            assert!(why.contains(part), "{part}: {why}");
        }
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(card(&p), shown);
        assert_eq!(fake.writes(), [RERUN, "POST issues"]);
        assert_eq!(audited(&p, "no longer paused for a fix"), 1);

        fake.closes(90, "completed");
        goes_on_with_the_fix(&p, &repo, &mut fake).await;
        assert_eq!(audited(&p, "issue #90 is fixed after all"), 1);
    }
}

#[tokio::test]
async fn a_second_failure_asks_the_owner_when_nothing_plans_the_fix() {
    let (_root, p, repo, fake) = failed_bump().await;
    p.set_fix_main_first(false).unwrap();
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 2).await;
    let why = hold(&p, &repo);
    assert!(why.contains("Fix main first is off"), "{why}");
    assert_eq!(fake.writes(), [RERUN]);
}

#[tokio::test]
async fn an_issue_that_joined_another_waits_for_a_plan_of_its_own_before_its_fix_counts_as_failed()
{
    let (_root, p, repo, mut fake) = bump_being_fixed().await;
    fix_main_took(&p, 7, "real", true);
    let path = fix_main::State::path(&p);
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let issues = &mut kept["repos"]["example/app"]["issues"];
    let mut joined = issues["7"].clone();
    joined.as_object_mut().unwrap().remove("plan");
    joined["joined"] = json!(7);
    issues["90"] = joined;
    std::fs::write(&path, kept.to_string()).unwrap();
    fake.remote.lock().unwrap().fix_ended = true;
    looks(&p, &repo, &fake, 2).await;
    assert_eq!(waits_for_issue(&p), 90, "Fix main first plans it next");
    // Its own plan ended without fixing it.
    fix_main_took(&p, 90, "real", true);
    looks(&p, &repo, &fake, 1).await;
    assert!(hold(&p, &repo).contains("plan 9 ended"));
    fake.closes(90, "completed");
    goes_on_with_the_fix(&p, &repo, &mut fake).await;
}

#[tokio::test]
async fn a_cancelled_check_of_the_bump_needs_its_owner_and_holds_no_other_merge() {
    let (_root, p, repo, mut fake) = failed_bump().await;
    fake.ends(100, "cancelled");
    fake.starts(101, "docs", None);
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["status"], "running", "another still runs");
    fake.ends(101, "success");
    looks(&p, &repo, &fake, 2).await;
    let why = hold(&p, &repo);
    for part in ["ci (run 100)", "#17", "ended cancelled"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert_eq!(release_holds(&p, 8, None, "other-run"), None);
    assert!(fake.writes().is_empty());
    fake.runs_again(100, Some("success"));
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["status"], "running");
    fake.merged = true;
    reach(&p, &repo, &fake, Stage::Checks).await;
}

#[tokio::test]
async fn a_pause_by_hand_outlasts_the_fix() {
    let (_root, p, repo, mut fake) = bump_being_fixed().await;
    pause_now(&p, &repo);
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 3).await;
    let shown = card(&p);
    assert_eq!(shown["status"], "paused_by_hand");
    assert!(shown["paused_for_fix"].is_null());
    assert_eq!(fake.called(UPDATE), 0);
    assert_eq!(audited(&p, "it stays paused by hand"), 1);
    assert!(matches!(resume_now(&p, &repo, None), Answer::Done(_)));
    goes_on_with_the_fix(&p, &repo, &mut fake).await;
}

#[tokio::test]
async fn a_release_resumed_before_its_fix_goes_on_only_when_the_failed_check_passes() {
    for passes in [true, false] {
        let (_root, p, repo, mut fake) = bump_being_fixed().await;
        let token = confirm(resume_now(&p, &repo, None)).token;
        assert!(matches!(
            resume_now(&p, &repo, Some(&token)),
            Answer::Done(_)
        ));
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(card(&p)["status"], "check_again", "not until it ended");
        assert_eq!(fake.writes(), [RERUN, "POST issues", RERUN]);
        fake.ends(100, if passes { "success" } else { "failure" });
        looks(&p, &repo, &fake, 2).await;
        let shown = card(&p);
        assert!(shown["check_again"].is_null());
        assert_eq!(shown["repairs"], 1, "this run isn't a repair");
        assert_eq!(fake.writes().len(), 3);
        if passes {
            assert_eq!(shown["status"], "running");
            assert_eq!(audited(&p, "the failed check ran again and passed"), 1);
            fake.merged = true;
            reach(&p, &repo, &fake, Stage::Checks).await;
            assert_eq!(fake.called(UPDATE), 0);
        } else {
            assert_eq!(waits_for_issue(&p), 90, "the same fix");
            assert_eq!(
                audited(&p, "ran again without the fix, and failed again"),
                1
            );
            fake.closes(90, "completed");
            looks(&p, &repo, &fake, 1).await;
            goes_on_with_the_fix(&p, &repo, &mut fake).await;
        }
    }
}

#[tokio::test]
async fn a_restart_between_the_failure_and_the_fix_repeats_no_re_run_issue_or_update() {
    for lost in [None, Some(RERUN), Some("POST issues"), Some(UPDATE)] {
        let (root, p, repo, mut fake) = failed_bump().await;
        drop(p);
        fake.lost = lost;
        let restarted = || Profile::open_in(root.path(), "boss").unwrap();
        looks(&restarted(), &repo, &fake, 1).await;
        looks(&restarted(), &repo, &fake, 1).await;
        fake.ends(100, "failure");
        for _ in 0..3 {
            looks(&restarted(), &repo, &fake, 1).await;
        }
        assert_eq!(waits_for_issue(&restarted()), 90, "{lost:?}");
        fake.closes(90, "completed");
        looks(&restarted(), &repo, &fake, 1).await;
        looks(&restarted(), &repo, &fake, 1).await;
        fake.lost = None;
        looks(&restarted(), &repo, &fake, 1).await;
        fake.starts(199, "ci", Some("success"));
        fake.merged = true;
        let p = restarted();
        reach(&p, &repo, &fake, Stage::Checks).await;
        assert_eq!(fake.writes(), [RERUN, "POST issues", UPDATE], "{lost:?}");
        assert_eq!(card(&p)["repairs"], 1);
    }
}

/// A release whose bump merged, and whose required `windows` run 100 failed on main.
async fn failed_main() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo) = fixture(false);
    p.set_fix_main_first(true).unwrap();
    let fake = Fake {
        merged: true,
        ..Default::default()
    };
    reach(&p, &repo, &fake, Stage::Checks).await;
    fake.starts_on(SHA, 100, "windows", Some("failure"));
    (root, p, repo, fake)
}

/// [`failed_main`], which failed again when re-run: issue 90 is to fix it.
async fn main_being_fixed() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo, fake) = failed_main().await;
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(waits_for_issue(&p), 90);
    (root, p, repo, fake)
}

fn commit(p: &Profile, repo: &Repo) -> String {
    read(p, repo).unwrap().unwrap().commit.unwrap()
}

/// The release goes on with `fixed` of main, and tags it.
async fn tags_instead(p: &Profile, repo: &Repo, fake: &mut Fake, fixed: &'static str) {
    for _ in 0..3 {
        if commit(p, repo) == SHA {
            looks(p, repo, fake, 1).await;
        }
    }
    assert_eq!(commit(p, repo), fixed);
    fake.releases = Some(fixed);
    reach(p, repo, fake, Stage::Publish).await;
    assert_eq!(fake.called("POST git/refs"), 1);
    let words = format!("goes on with commit {fixed} of main instead of {SHA}");
    assert_eq!(audited(p, &words), 1);
}

#[tokio::test]
async fn a_flake_on_main_passes_on_its_one_re_run_and_the_merge_commit_is_tagged() {
    let (_root, p, repo, fake) = failed_main().await;
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), [RERUN], "once, and nothing else");
    let shown = card(&p);
    assert_eq!(shown["status"], "running");
    assert_eq!(shown["failed_jobs_rerun"], true);
    assert_eq!(shown["repairs"], 0, "a re-run isn't a repair");
    fake.ends(100, "success");
    reach(&p, &repo, &fake, Stage::Publish).await;
    assert_eq!(fake.writes(), [RERUN, "POST git/tags", "POST git/refs"]);
    assert_eq!(commit(&p, &repo), SHA);
    assert_eq!(audited(&p, "what failed passed on its re-run"), 1);
}

#[tokio::test]
async fn a_break_on_main_pauses_the_release_which_then_publishes_the_fixed_commit() {
    let (_root, p, repo, mut fake) = main_being_fixed().await;
    let shown = card(&p);
    assert_eq!(shown["repairs"], 1);
    let fix = &shown["paused_for_fix"];
    assert_eq!(fix["stage"], "checks");
    let what = fix["what"].as_str().unwrap();
    assert!(
        what.contains("windows (run 100)") && what.contains(SHA),
        "{what}"
    );
    let issue = fake.remote.lock().unwrap().issues[&90].clone();
    let title = issue["title"].as_str().unwrap();
    assert!(
        title.contains("v1.2.4") && title.contains(&SHA[..7]),
        "{title}"
    );
    let body = issue["body"].as_str().unwrap();
    for part in [
        "https://github.com/example/app/actions/runs/100",
        SHA,
        "Fix it on the default branch",
        "still has version 1.2.4",
    ] {
        assert!(body.contains(part), "{part}: {body}");
    }
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), [RERUN, "POST issues"]);
    assert_eq!(card(&p), shown);

    fake.main_gets(FIXED_MAIN, "1.2.4");
    fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
    fake.closes(90, "completed");
    tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
    reach(&p, &repo, &fake, Stage::Deploy).await;
    let published = fake.published.lock().unwrap().clone().unwrap();
    let notes = published["body"].as_str().unwrap();
    assert_eq!(notes.matches("#17").count(), 1, "{notes}");
}

/// `windows.yml` names its runs itself, so GitHub doesn't call them `windows`.
#[tokio::test]
async fn a_named_workflow_whose_runs_have_another_name_is_repaired_and_found_on_the_fix() {
    let (_root, p, repo, mut fake) = failed_main().await;
    fake.titled(100, "2026-01-05T08:00:00Z");
    let waits = |how_far: &str| {
        let line = format!("v1.2.4, stage checks, waits for windows ({how_far})");
        assert_eq!(said(&p, &repo), line);
        assert_eq!(card(&p)["waiting"], json!([format!("windows ({how_far})")]));
    };
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(fake.writes(), [RERUN]);
    waits("runs again");
    looks(&p, &repo, &fake, 1).await;
    waits("in progress");
    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(waits_for_issue(&p), 90);
    let line = said(&p, &repo);
    assert!(
        line.starts_with("v1.2.4, stage checks, paused while this is being fixed: ")
            && line.contains("Windows tests: main (run 100)")
            && line.contains("it waits for the fix of issue #90"),
        "{line}"
    );
    assert_eq!(card(&p)["waiting"], json!([]));

    // On each commit someone re-ran the older run: it failed on the newest, and passed below.
    fake.main_gets(FIXED_MAIN, "1.2.4");
    fake.main_gets(LATER, "1.2.4");
    for (head, older, newer) in [
        (FIXED_MAIN, (101, "success"), (102, "failure")),
        (LATER, (103, "failure"), (104, "success")),
    ] {
        fake.starts_on(head, older.0, "windows", Some(older.1));
        fake.titled(older.0, "2026-01-05T10:00:00Z");
        fake.starts_on(head, newer.0, "windows", Some(newer.1));
        fake.titled(newer.0, "2026-01-05T09:00:00Z");
    }
    fake.closes(90, "completed");
    tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
}

#[tokio::test]
async fn a_newer_commit_with_another_version_is_passed_over() {
    let (_root, p, repo, mut fake) = main_being_fixed().await;
    fake.main_gets(FIXED_MAIN, "1.2.4");
    fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
    fake.main_gets(LATER, "1.2.5");
    fake.starts_on(LATER, 102, "windows", Some("success"));
    fake.closes(90, "completed");
    tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
}

#[tokio::test]
async fn a_newer_commit_whose_required_check_is_missing_or_failed_is_passed_over() {
    for ended in [None, Some("failure")] {
        let (_root, p, repo, mut fake) = main_being_fixed().await;
        fake.main_gets(FIXED_MAIN, "1.2.4");
        fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
        fake.main_gets(LATER, "1.2.4");
        fake.starts_on(LATER, 102, "docs", Some("success"));
        if ended.is_some() {
            fake.starts_on(LATER, 103, "windows", ended);
        }
        fake.closes(90, "completed");
        tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
    }
}

#[tokio::test]
async fn a_newer_commit_whose_required_job_was_skipped_is_passed_over() {
    let (_root, p, repo) = fixture(true);
    p.set_fix_main_first(true).unwrap();
    let mut fake = Fake {
        merged: true,
        protected: true,
        ..Default::default()
    };
    reach(&p, &repo, &fake, Stage::Checks).await;
    fake.starts_on(SHA, 100, "windows", Some("failure"));
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(waits_for_issue(&p), 90);
    fake.main_gets(FIXED_MAIN, "1.2.4");
    fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
    // Only its documentation changed.
    fake.main_gets(LATER, "1.2.4");
    fake.starts_on(LATER, 102, "windows", Some("success"));
    fake.remote.lock().unwrap().skips.push(LATER);
    fake.closes(90, "completed");
    tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
}

/// Someone ran its workflow again after the release chose the commit, or once its checks passed,
/// and that run skipped the job.
#[tokio::test]
async fn a_chosen_commit_whose_required_job_is_skipped_before_its_tag_isnt_tagged() {
    for stage in [Stage::Checks, Stage::Ready] {
        let (root, p, repo) = fixture(true);
        p.set_fix_main_first(true).unwrap();
        let mut fake = Fake {
            merged: true,
            protected: true,
            ..Default::default()
        };
        reach(&p, &repo, &fake, Stage::Checks).await;
        fake.starts_on(SHA, 100, "windows", Some("failure"));
        looks(&p, &repo, &fake, 1).await;
        fake.ends(100, "failure");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(waits_for_issue(&p), 90);
        fake.main_gets(FIXED_MAIN, "1.2.4");
        fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
        fake.closes(90, "completed");
        for _ in 0..3 {
            if commit(&p, &repo) == SHA {
                looks(&p, &repo, &fake, 1).await;
            }
        }
        assert_eq!(commit(&p, &repo), FIXED_MAIN);
        fake.releases = Some(FIXED_MAIN);
        if stage == Stage::Ready {
            reach(&p, &repo, &fake, stage).await;
        }
        assert_eq!(read(&p, &repo).unwrap().unwrap().stage, stage);
        drop(p);

        fake.remote.lock().unwrap().skips.push(FIXED_MAIN);
        let p = Profile::open_in(root.path(), "boss").unwrap();
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(fake.called("POST git/tags"), 0, "{stage:?}");
        assert_eq!(fake.called("POST git/refs"), 0, "{stage:?}");
        assert_eq!(card(&p)["stage"], "checks", "{stage:?}");
        let why = hold(&p, &repo);
        assert!(why.contains("windows"), "{stage:?}: {why}");
    }
}

#[tokio::test]
async fn a_newer_commit_whose_checks_still_run_is_waited_for() {
    for passes in [true, false] {
        let (_root, p, repo, mut fake) = main_being_fixed().await;
        fake.main_gets(FIXED_MAIN, "1.2.4");
        fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
        fake.main_gets(LATER, "1.2.4");
        fake.starts_on(LATER, 102, "windows", None);
        fake.closes(90, "completed");
        let waits = || {
            assert_eq!(commit(&p, &repo), SHA);
            assert_eq!(card(&p)["status"], "running");
            assert_eq!(fake.writes(), [RERUN, "POST issues"]);
        };
        looks(&p, &repo, &fake, 3).await;
        waits();
        // One that main gets meanwhile doesn't make the release wait longer.
        fake.main_gets(NEWEST, "1.2.4");
        fake.starts_on(NEWEST, 103, "windows", None);
        looks(&p, &repo, &fake, 1).await;
        waits();
        if passes {
            fake.ends(102, "success");
            tags_instead(&p, &repo, &mut fake, LATER).await;
        } else {
            fake.ends(102, "failure");
            looks(&p, &repo, &fake, 1).await;
            waits();
            fake.ends(103, "failure");
            tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
        }
    }
}

#[tokio::test]
async fn a_release_resumed_before_mains_fix_runs_the_failed_check_again_and_skips_none() {
    for passes in [true, false] {
        let (_root, p, repo, mut fake) = main_being_fixed().await;
        Change {
            workflows: Some(vec!["windows".into(), "docs".into()]),
            ..Default::default()
        }
        .save(&p, &repo, &owner(), "test")
        .unwrap();
        fake.starts_on(SHA, 104, "docs", None);
        let token = confirm(resume_now(&p, &repo, None)).token;
        assert!(matches!(
            resume_now(&p, &repo, Some(&token)),
            Answer::Done(_)
        ));
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(card(&p)["status"], "check_again", "not until it ended");
        assert_eq!(fake.writes(), [RERUN, "POST issues", RERUN]);
        fake.ends(100, if passes { "success" } else { "failure" });
        looks(&p, &repo, &fake, 2).await;
        assert_eq!(fake.writes().len(), 3);
        assert_eq!(card(&p)["repairs"], 1, "this run isn't a repair");
        if passes {
            assert_eq!(card(&p)["stage"], "checks", "the other one still runs");
            fake.ends(104, "success");
            reach(&p, &repo, &fake, Stage::Publish).await;
            assert_eq!(audited(&p, "the failed check ran again and passed"), 1);
            assert_eq!(commit(&p, &repo), SHA);
        } else {
            assert_eq!(waits_for_issue(&p), 90, "the same fix");
            let words = "ran again without the fix, and failed again";
            assert_eq!(audited(&p, words), 1);
            fake.main_gets(FIXED_MAIN, "1.2.4");
            fake.starts_on(FIXED_MAIN, 105, "windows", Some("success"));
            fake.starts_on(FIXED_MAIN, 106, "docs", Some("success"));
            fake.closes(90, "completed");
            tags_instead(&p, &repo, &mut fake, FIXED_MAIN).await;
        }
    }
}

#[tokio::test]
async fn a_restart_while_main_is_fixed_repeats_nothing_and_keeps_the_chosen_commit() {
    for lost in [None, Some(RERUN), Some("POST issues")] {
        let (root, p, repo, mut fake) = failed_main().await;
        drop(p);
        fake.lost = lost;
        let restarted = || Profile::open_in(root.path(), "boss").unwrap();
        looks(&restarted(), &repo, &fake, 1).await;
        looks(&restarted(), &repo, &fake, 1).await;
        fake.ends(100, "failure");
        for _ in 0..3 {
            looks(&restarted(), &repo, &fake, 1).await;
        }
        assert_eq!(waits_for_issue(&restarted()), 90, "{lost:?}");
        let shown = card(&restarted());
        looks(&restarted(), &repo, &fake, 1).await;
        assert_eq!(card(&restarted()), shown);
        assert_eq!(fake.writes(), [RERUN, "POST issues"], "{lost:?}");

        fake.main_gets(FIXED_MAIN, "1.2.4");
        fake.starts_on(FIXED_MAIN, 101, "windows", Some("success"));
        fake.closes(90, "completed");
        for _ in 0..3 {
            if commit(&restarted(), &repo) == SHA {
                looks(&restarted(), &repo, &fake, 1).await;
            }
        }
        // It was saved before the release used it.
        assert_eq!(commit(&restarted(), &repo), FIXED_MAIN);
        assert_eq!(card(&restarted())["stage"], "checks");
        fake.main_gets(LATER, "1.2.4");
        fake.starts_on(LATER, 102, "windows", Some("success"));
        tags_instead(&restarted(), &repo, &mut fake, FIXED_MAIN).await;
        assert_eq!(card(&restarted())["repairs"], 1);
    }
}

#[tokio::test]
async fn a_fix_that_changed_no_commit_of_main_runs_the_failed_check_again() {
    let (_root, p, repo, fake) = main_being_fixed().await;
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(fake.writes(), [RERUN, "POST issues", RERUN]);
    assert_eq!(card(&p)["status"], "check_again");
    fake.ends(100, "success");
    reach(&p, &repo, &fake, Stage::Publish).await;
    assert_eq!(commit(&p, &repo), SHA);
}

/// The release has looked for the commit to go on with since long ago.
fn looked_for_ninety_minutes(p: &Profile, repo: &Repo) {
    Store::update(&p.dir, repo, |s| {
        let flow = s.release_flow.as_mut().unwrap();
        let mut old = serde_json::to_value(&*flow).unwrap();
        let finds = &mut old["paused"]["repair"]["finds_commit"];
        assert!(finds["since_ms"].is_u64(), "{finds}");
        finds["since_ms"] = json!(0);
        *flow = serde_json::from_value(old).unwrap();
    })
    .unwrap();
}

#[tokio::test]
async fn a_commit_whose_checks_still_run_after_ninety_minutes_asks_its_owner_until_they_pass() {
    let (_root, p, repo, mut fake) = main_being_fixed().await;
    fake.main_gets(LATER, "1.2.4");
    fake.starts_on(LATER, 102, "windows", None);
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 2).await;
    assert_eq!(card(&p)["status"], "running");
    looked_for_ninety_minutes(&p, &repo);
    looks(&p, &repo, &fake, 1).await;
    let why = hold(&p, &repo);
    for part in ["windows (run 100)", "90 minutes", LATER, "still run"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert_eq!(card(&p)["status"], "needs_you");
    fake.ends(102, "success");
    tags_instead(&p, &repo, &mut fake, LATER).await;
}

#[tokio::test]
async fn a_release_that_finds_no_commit_for_ninety_minutes_asks_its_owner_and_goes_on_with_a_later_one()
 {
    let (_root, p, repo, mut fake) = main_being_fixed().await;
    fake.main_gets(FIXED_MAIN, "1.2.4");
    fake.starts_on(FIXED_MAIN, 101, "windows", Some("failure"));
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 4).await;
    assert_eq!(card(&p)["status"], "running");
    let read_version = format!("contents/Cargo.toml?ref={FIXED_MAIN}");
    assert_eq!(fake.called(&read_version), 1, "not on every look");
    looked_for_ninety_minutes(&p, &repo);
    looks(&p, &repo, &fake, 1).await;
    let why = hold(&p, &repo);
    for part in [
        "windows (run 100)",
        "90 minutes",
        "version 1.2.4",
        "issue #90",
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert_eq!(card(&p)["status"], "needs_you");
    fake.main_gets(LATER, "1.2.4");
    fake.starts_on(LATER, 102, "windows", Some("success"));
    tags_instead(&p, &repo, &mut fake, LATER).await;
}

#[tokio::test]
async fn a_release_that_needs_its_owner_at_mains_checks_goes_on_with_the_fix_they_put_on_main() {
    for fix_main_off in [true, false] {
        let (_root, p, repo, mut fake) = failed_main().await;
        if fix_main_off {
            p.set_fix_main_first(false).unwrap();
        } else {
            Store::update(&p.dir, &repo, |s| {
                s.release_flow.as_mut().unwrap().pauses.repairs = 2;
            })
            .unwrap();
        }
        looks(&p, &repo, &fake, 1).await;
        fake.ends(100, "failure");
        looks(&p, &repo, &fake, 1).await;
        let why = hold(&p, &repo);
        // Not one that has another version or fails.
        fake.main_gets(FIXED_MAIN, "1.2.4");
        fake.starts_on(FIXED_MAIN, 101, "windows", Some("failure"));
        fake.main_gets(NEWEST, "1.2.5");
        looks(&p, &repo, &fake, 2).await;
        assert_eq!((hold(&p, &repo), commit(&p, &repo)), (why, SHA.to_owned()));
        assert_eq!(fake.writes(), [RERUN], "no issue and no other re-run");
        fake.main_gets(LATER, "1.2.4");
        fake.starts_on(LATER, 102, "windows", Some("success"));
        tags_instead(&p, &repo, &mut fake, LATER).await;
    }
}

#[tokio::test]
async fn turning_fix_main_first_on_repairs_a_release_that_needed_its_owner_at_mains_checks() {
    let (_root, p, repo, mut fake) = failed_main().await;
    p.set_fix_main_first(false).unwrap();
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    fake.main_gets(FIXED_MAIN, "1.2.4");
    fake.starts_on(FIXED_MAIN, 101, "windows", Some("failure"));
    looks(&p, &repo, &fake, 2).await;
    assert!(hold(&p, &repo).contains("Fix main first is off"));
    p.set_fix_main_first(true).unwrap();
    looks(&p, &repo, &fake, 2).await;
    assert_eq!(waits_for_issue(&p), 90);
    assert_eq!(fake.writes(), [RERUN, "POST issues"]);
    fake.main_gets(LATER, "1.2.4");
    fake.starts_on(LATER, 102, "windows", Some("success"));
    fake.closes(90, "completed");
    tags_instead(&p, &repo, &mut fake, LATER).await;
}

#[tokio::test]
async fn a_pause_by_hand_during_a_look_starts_no_repair() {
    for (at, write) in [(JOBS, "POST issues"), ("GET git/ref/heads/main", UPDATE)] {
        let (_root, p, repo, mut fake) = failed_bump().await;
        looks(&p, &repo, &fake, 1).await;
        fake.ends(100, "failure");
        if write == UPDATE {
            looks(&p, &repo, &fake, 1).await;
            fake.closes(90, "completed");
            looks(&p, &repo, &fake, 1).await;
        }
        fake.pause_at = Some((p.clone(), repo.clone(), at));
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(fake.called(write), 0, "{at}");
        let shown = card(&p);
        assert_eq!(shown["status"], "paused_by_hand");
        assert!(shown["paused_for_fix"].is_null() && shown["hold"].is_null());
        fake.pause_at = None;
        resume_now(&p, &repo, None);
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(fake.called(write), 1, "{at}");
    }
}

/// The writes of the tag of v1.2.4, once each.
const TAG_WRITES: [&str; 2] = [
    "POST git/tags v1.2.4 on aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "POST git/refs refs/tags/v1.2.4 on bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
];
/// The writes of the tag of v1.2.5, which takes its place.
const NEXT_TAG_WRITES: [&str; 2] = [
    "POST git/tags v1.2.5 on eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
    "POST git/refs refs/tags/v1.2.5 on bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
];
const TAG_RUNS: &str = "GET actions/runs?event=push&\
                        head_sha=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&per_page=100";

/// What it asked GitHub to change since it made the tag.
fn after_the_tag(fake: &Fake) -> Vec<String> {
    let writes = fake.writes();
    assert_eq!(writes[..2], ["POST git/tags", "POST git/refs"]);
    writes[2..].to_vec()
}

/// A release whose tag's `release` run 200 failed, and made no release on GitHub.
async fn failed_tag() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo) = fixture(false);
    p.set_fix_main_first(true).unwrap();
    let fake = Fake {
        unreleased: true,
        ..ready()
    };
    reach(&p, &repo, &fake, Stage::Publish).await;
    fake.starts_on_tag(200, Some("failure"));
    (root, p, repo, fake)
}

/// [`failed_tag`], which failed again when re-run: issue 90 is to fix it.
async fn tag_being_fixed() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo, fake) = failed_tag().await;
    looks(&p, &repo, &fake, 1).await;
    fake.ends(200, "failure");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(waits_for_issue(&p), 90);
    (root, p, repo, fake)
}

/// [`tag_being_fixed`], once the fix is in and v1.2.5 takes its place.
async fn next_version() -> (tempfile::TempDir, Profile, Repo, Fake) {
    let (root, p, repo, fake) = tag_being_fixed().await;
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 2).await;
    let state = read(&p, &repo).unwrap().unwrap();
    assert_eq!(state.stage, Stage::Bump, "{state:?}");
    assert_eq!(state.version.as_deref(), Some("1.2.5"));
    (root, p, repo, fake.next())
}

/// [`reach`], from a hold that ends by itself.
async fn goes_on_to(p: &Profile, repo: &Repo, fake: &Fake, target: Stage) {
    looks(p, repo, fake, 1).await;
    if read(p, repo).unwrap().unwrap().stage != target {
        reach(p, repo, fake, target).await;
    }
}

#[tokio::test]
async fn a_tags_workflow_that_passes_on_its_one_re_run_lets_the_release_go_on() {
    for lost in [None, Some(TAG_RERUN)] {
        let (_root, p, repo, mut fake) = failed_tag().await;
        fake.lost = lost;
        looks(&p, &repo, &fake, 3).await;
        assert_eq!(after_the_tag(&fake), [TAG_RERUN], "once, and nothing else");
        let shown = card(&p);
        assert_eq!(shown["status"], "running", "{lost:?}: {shown}");
        assert_eq!(shown["stage"], "publish");
        assert_eq!(shown["repairs"], 0, "a re-run isn't a repair");
        fake.ends(200, "success");
        fake.unreleased = false;
        reach(&p, &repo, &fake, Stage::Deploy).await;
        assert_eq!(after_the_tag(&fake), [TAG_RERUN, "PATCH releases/71"]);
        assert_eq!(fake.tag_writes(), TAG_WRITES);
        assert_eq!(audited(&p, "what failed passed on its re-run"), 1);
        assert_eq!(card(&p)["version"], "1.2.4");
    }
}

#[tokio::test]
async fn a_tags_workflow_that_fails_twice_goes_out_fixed_as_the_next_patch_version() {
    let (_root, p, repo, fake) = tag_being_fixed().await;
    let shown = card(&p);
    assert_eq!(shown["repairs"], 1);
    assert_eq!(shown["failed_jobs_rerun"], true);
    let fix = &shown["paused_for_fix"];
    assert_eq!(fix["stage"], "publish");
    let what = fix["what"].as_str().unwrap();
    let failed = "release (run 200) failed on tag v1.2.4";
    assert!(what.contains(failed), "{what}");
    assert_eq!(
        fix["waits_for"],
        "the fix of issue #90 on main, which goes out as v1.2.5"
    );
    let issue = fake.remote.lock().unwrap().issues[&90].clone();
    let body = issue["body"].as_str().unwrap();
    for part in [
        "https://github.com/example/app/actions/runs/200",
        "failed jobs: `build`",
        "goes out as v1.2.5",
        "don't move or delete tag v1.2.4",
    ] {
        assert!(body.contains(part), "{part}: {body}");
    }
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(after_the_tag(&fake), [TAG_RERUN, "POST issues"]);
    assert_eq!(card(&p), shown);

    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 2).await;
    let mut fake = fake.next();
    fake.running = Some("1.2.4");
    reach(&p, &repo, &fake, Stage::Restart).await;
    fake.running = Some("1.2.5");
    reach(&p, &repo, &fake, Stage::Deployed).await;
    assert_eq!(fake.called("upgrade 1.2.5"), 1);
    assert_eq!(fake.tag_writes(), [TAG_WRITES, NEXT_TAG_WRITES].concat());
    let published = fake.published.lock().unwrap().clone().unwrap();
    assert!(published["name"].as_str().unwrap().contains("v1.2.5"));
    let notes = published["body"].as_str().unwrap();
    // Nobody got v1.2.4, so the notes also have what was new in it.
    assert!(notes.contains("#8") && notes.contains("#17"), "{notes}");
}

#[tokio::test]
async fn notes_prepared_for_a_replaced_version_go_out_with_the_next_unless_it_has_its_own() {
    for own in [false, true] {
        let (root, p, repo, fake) = tag_being_fixed().await;
        let keep = |version: &str| {
            let file = root.path().join("notes.md");
            std::fs::write(&file, format!("Written for {version}")).unwrap();
            crate::release_notes::keep(&p.dir, &repo, version, &file).unwrap();
        };
        keep("v1.2.4");
        if own {
            keep("v1.2.5");
        }
        let kept = std::fs::read_dir(p.dir.join("release-notes")).unwrap();
        let mut kept = kept.map(|entry| entry.unwrap().path());
        let kept = kept.find(|path| path.extension().is_some_and(|e| e == "json"));
        let kept = kept.unwrap();
        let saved = std::fs::read(&kept).unwrap();
        // Notes it can't read aren't lost: the release holds until it can.
        std::fs::write(&kept, "{").unwrap();
        fake.closes(90, "completed");
        looks(&p, &repo, &fake, 2).await;
        let why = hold(&p, &repo);
        assert!(
            why.contains("keeping the notes prepared for v1.2.4 for v1.2.5"),
            "{why}"
        );
        assert_eq!(card(&p)["version"], "1.2.4");
        std::fs::write(&kept, saved).unwrap();
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(card(&p)["version"], "1.2.5");
        let words = "the notes prepared for it go out with v1.2.5";
        assert_eq!(audited(&p, words), usize::from(!own));

        let mut fake = fake.next();
        fake.running = Some("1.2.4");
        reach(&p, &repo, &fake, Stage::Deploy).await;
        let published = fake.published.lock().unwrap().clone().unwrap();
        let body = published["body"].as_str().unwrap();
        let from = if own { "v1.2.5" } else { "v1.2.4" };
        assert!(body.starts_with(&format!("Written for {from}")), "{body}");
    }
}

#[tokio::test]
async fn an_unfinished_release_stays_a_draft_whose_note_names_the_version_that_replaces_it() {
    for (public, lost) in [(false, false), (false, true), (true, false), (true, true)] {
        let (_root, p, repo, mut fake) = tag_being_fixed().await;
        let write = if public {
            // A later job of the workflow failed, after it had published the release.
            let built = json!({"id":70, "tag_name":"v1.2.4", "draft":false, "body":"By CI"});
            fake.remote.lock().unwrap().unfinished.insert(70, built);
            "PATCH releases/70"
        } else {
            "POST releases"
        };
        fake.lost = lost.then_some(write);
        fake.closes(90, "completed");
        looks(&p, &repo, &fake, 2).await;
        if lost {
            assert!(hold(&p, &repo).contains("unfinished release v1.2.4"));
            looks(&p, &repo, &fake, 1).await;
        }
        assert_eq!(read(&p, &repo).unwrap().unwrap().stage, Stage::Bump);
        assert_eq!(after_the_tag(&fake), [TAG_RERUN, "POST issues", write]);
        assert_eq!(fake.tag_writes(), TAG_WRITES);
        let unfinished = fake.remote.lock().unwrap().unfinished.clone();
        assert_eq!(unfinished.len(), 1, "{unfinished:?}");
        let release = unfinished.values().next().unwrap();
        assert_eq!(release["tag_name"], "v1.2.4");
        assert_eq!(release["draft"], true);
        let body = release["body"].as_str().unwrap();
        assert!(body.starts_with("**v1.2.4 is unfinished"), "{body}");
        assert_eq!(body.matches("v1.2.5 takes its place").count(), 1);
        assert_eq!(body.ends_with("By CI"), public, "{body}");
    }
}

#[tokio::test]
async fn a_release_whose_tags_workflow_failed_after_it_was_published_is_a_draft_while_it_is_fixed()
{
    let edit = "PATCH releases/70";
    for lost in [false, true] {
        let (_root, p, repo, mut fake) = failed_tag().await;
        let built = json!({"id":70, "tag_name":"v1.2.4", "draft":false, "body":"By CI"});
        fake.remote.lock().unwrap().unfinished.insert(70, built);
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(after_the_tag(&fake), [TAG_RERUN], "it can still pass");
        fake.ends(200, "failure");
        fake.lost = lost.then_some(edit);
        looks(&p, &repo, &fake, 1 + usize::from(lost)).await;
        assert_eq!(waits_for_issue(&p), 90);
        assert_eq!(after_the_tag(&fake), [TAG_RERUN, edit, "POST issues"]);
        let release = fake.remote.lock().unwrap().unfinished[&70].clone();
        assert_eq!(release["draft"], true);
        assert_eq!(release["body"], "By CI");
    }
}

#[tokio::test]
async fn turning_releases_off_and_on_replaces_a_tag_whose_workflow_failed_but_not_a_cancelled_one()
{
    for (ended, drafted) in [("failure", false), ("failure", true), ("cancelled", false)] {
        let (_root, p, repo, fake) = failed_tag().await;
        if drafted {
            let built = json!({"id":70, "tag_name":"v1.2.4", "draft":true, "body":"By CI"});
            fake.remote.lock().unwrap().unfinished.insert(70, built);
        }
        p.set_fix_main_first(false).unwrap();
        looks(&p, &repo, &fake, 1).await;
        fake.ends(200, ended);
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(card(&p)["status"], "needs_you");
        switch(&p, &repo, false);
        switch(&p, &repo, true);
        assert_eq!(card(&p)["stage"], "publish");
        assert_eq!(card(&p)["version"], "1.2.4");
        if ended == "cancelled" {
            continue;
        }
        assert_eq!(card(&p)["status"], "running");
        looks(&p, &repo, &fake, 1).await;
        let unfinished = fake.remote.lock().unwrap().unfinished.clone();
        assert_eq!(unfinished.len(), 1, "{unfinished:?}");
        let release = unfinished.values().next().unwrap();
        assert_eq!(release["draft"], true);
        let body = release["body"].as_str().unwrap();
        assert!(body.contains("v1.2.5 takes its place"), "{body}");
        assert_eq!(body.ends_with("By CI"), drafted, "{body}");
        assert_eq!(card(&p)["stage"], "bump");
        // The fake accepts only a bump from 1.2.4 to 1.2.5.
        let fake = fake.next();
        reach(&p, &repo, &fake, Stage::Publish).await;
        assert_eq!(card(&p)["version"], "1.2.5");
        assert_eq!(card(&p)["replaces"], "1.2.4");
        assert_eq!(fake.tag_writes(), [TAG_WRITES, NEXT_TAG_WRITES].concat());
    }
}

#[tokio::test]
async fn a_note_that_github_refused_is_asked_for_again_only_after_ten_minutes() {
    let (_root, p, repo, mut fake) = tag_being_fixed().await;
    fake.rejected = Some("POST releases");
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 5).await;
    assert!(hold(&p, &repo).contains("connection lost"));
    assert_eq!(fake.called("POST releases"), 1);
    fake.rejected = None;
    Store::update(&p.dir, &repo, |store| {
        let flow = store.release_flow.as_mut().unwrap();
        let mut saved = serde_json::to_value(&*flow).unwrap();
        let asked = &mut saved["paused"]["repair"]["gives_way"]["asked_ms"];
        *asked = json!(asked.as_u64().unwrap() - 10 * 60 * 1000);
        *flow = serde_json::from_value(saved).unwrap();
    })
    .unwrap();
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(fake.called("POST releases"), 2);
    let state = read(&p, &repo).unwrap().unwrap();
    assert_eq!((state.stage, state.hold), (Stage::Bump, None));
    assert_eq!(fake.tag_writes(), TAG_WRITES);
}

#[tokio::test]
async fn the_next_version_counts_its_repairs_from_zero_and_names_the_release_it_replaces() {
    let (root, _, repo, mut fake) = next_version().await;
    let p = Profile::open_in(root.path(), "boss").unwrap();
    let shown = card(&p);
    assert_eq!(shown["status"], "running");
    assert_eq!(shown["version"], "1.2.5");
    assert_eq!(shown["replaces"], "1.2.4");
    assert_eq!(shown["repairs"], 0);
    assert_eq!(shown["tried"], json!([]));
    assert_eq!(shown["failed_jobs_rerun"], false);
    let saved = read(&p, &repo).unwrap().unwrap().pauses.replaced.unwrap();
    assert!(saved.what.contains("release (run 200) failed"));
    assert!(saved.tried.join("; ").contains("issue #90"));
    let started = "release v1.2.5 of example/app started at bump (running): it takes the place \
                   of v1.2.4";
    assert_eq!(audited(&p, started), 1, "{:?}", origins(&p));
    // The ordinary upgrade never installs the version it replaces.
    assert!(manages(&p, "example/app", "1.2.4".parse().unwrap()).unwrap());

    // It has both repairs of its own.
    fake.merged = false;
    reach(&p, &repo, &fake, Stage::Merge).await;
    for (run, issue, repairs) in [(101, 91, 1), (102, 92, 2)] {
        fake.starts(run, "ci", Some("failure"));
        looks(&p, &repo, &fake, 1).await;
        fake.ends(run, "failure");
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(waits_for_issue(&p), issue);
        assert_eq!(card(&p)["repairs"], repairs);
        assert_eq!(card(&p)["replaces"], "1.2.4");
        fake.closes(issue, "completed");
        looks(&p, &repo, &fake, 3).await;
    }
}

#[tokio::test]
async fn giving_up_the_next_version_never_goes_back_to_the_tag_it_replaces() {
    let (_root, p, repo, mut fake) = next_version().await;
    fake.stopped = true;
    looks(&p, &repo, &fake, 4).await;
    assert!(hold(&p, &repo).contains("without a bump pull request"));
    switch(&p, &repo, false);
    switch(&p, &repo, true);
    // The fake accepts only a bump from 1.2.4 to 1.2.5.
    let fake = fake.next();
    reach(&p, &repo, &fake, Stage::Publish).await;
    assert_eq!(card(&p)["version"], "1.2.5");
    assert_eq!(card(&p)["replaces"], "1.2.4");
    assert_eq!(fake.tag_writes(), [TAG_WRITES, NEXT_TAG_WRITES].concat());
}

#[tokio::test]
async fn a_release_after_a_published_one_that_failed_its_deploy_replaces_no_earlier_tag() {
    use crate::upgrade::deploys;

    let (_root, p, repo, fake) = next_version().await;
    reach(&p, &repo, &fake, Stage::Publish).await;
    reach(&p, &repo, &fake, Stage::Restart).await;
    let failed = "1.2.5".parse().unwrap();
    deploys::fail(&p, failed, deploys::Kind::Start, "exit code: 1").unwrap();
    looks(&p, &repo, &fake, 1).await;
    assert!(hold(&p, &repo).contains("Issue #91"));
    fake.closes(91, "completed");
    looks(&p, &repo, &fake, 1).await;
    let shown = card(&p);
    assert_eq!(shown["stage"], "trigger");
    // v1.2.5 passed its tag's workflow, so a failure of the next one's isn't the second in a row.
    assert!(shown["replaces"].is_null(), "{shown}");
    assert_eq!(read(&p, &repo).unwrap().unwrap().pauses.replaced, None);
}

#[tokio::test]
async fn a_second_version_in_a_row_that_fails_at_its_tag_asks_the_owner_also_after_a_restart() {
    let (root, p, repo, mut fake) = next_version().await;
    fake.unreleased = true;
    reach(&p, &repo, &fake, Stage::Publish).await;
    fake.starts_on_tag(201, Some("failure"));
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["status"], "running", "it has a re-run of its own");
    fake.ends(201, "failure");
    looks(&p, &repo, &fake, 1).await;
    let shown = card(&p);
    assert_eq!(shown["status"], "needs_you");
    assert!(shown["paused_for_fix"].is_null());
    let why = shown["hold"].as_str().unwrap();
    for part in [
        "release (run 201) failed on tag v1.2.5",
        "re-ran the failed jobs of release (run 201)",
        "release (run 200) failed on tag v1.2.4",
        "re-ran the failed jobs of release (run 200)",
        "issue #90",
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    let rerun = "POST actions/runs/201/rerun-failed-jobs";
    for _ in 0..3 {
        let p = Profile::open_in(root.path(), "boss").unwrap();
        looks(&p, &repo, &fake, 1).await;
        assert_eq!(card(&p), shown);
        assert_eq!(after_the_tag(&fake), [rerun], "no fix and no version");
    }
    assert_eq!(fake.tag_writes(), [TAG_WRITES, NEXT_TAG_WRITES].concat());

    // Its owner got the workflow to pass.
    fake.runs_again(201, Some("success"));
    fake.unreleased = false;
    goes_on_to(&p, &repo, &fake, Stage::Deploy).await;
    assert_eq!(fake.tag_writes(), [TAG_WRITES, NEXT_TAG_WRITES].concat());
}

#[tokio::test]
async fn a_restart_between_a_tags_failure_and_its_fix_moves_no_tag_and_makes_none_twice() {
    let note = "POST releases";
    for lost in [None, Some(TAG_RERUN), Some("POST issues"), Some(note)] {
        let (root, p, repo, mut fake) = failed_tag().await;
        drop(p);
        fake.lost = lost;
        let restarted = || Profile::open_in(root.path(), "boss").unwrap();
        for _ in 0..2 {
            looks(&restarted(), &repo, &fake, 1).await;
        }
        fake.ends(200, "failure");
        for _ in 0..3 {
            looks(&restarted(), &repo, &fake, 1).await;
        }
        assert_eq!(waits_for_issue(&restarted()), 90, "{lost:?}");
        let tried = card(&restarted())["tried"].to_string();
        assert!(
            tried.contains("re-ran the failed jobs"),
            "{lost:?}: {tried}"
        );
        fake.closes(90, "completed");
        for _ in 0..3 {
            if card(&restarted())["version"] == "1.2.4" {
                looks(&restarted(), &repo, &fake, 1).await;
            }
        }
        let writes = after_the_tag(&fake);
        assert_eq!(writes, [TAG_RERUN, "POST issues", note], "{lost:?}");
        assert_eq!(fake.tag_writes(), TAG_WRITES, "{lost:?}");
        let fake = fake.next();
        for _ in 0..15 {
            looks(&restarted(), &repo, &fake, 1).await;
        }
        assert_eq!(card(&restarted())["stage"], "restart");
        assert_eq!(fake.tag_writes(), [TAG_WRITES, NEXT_TAG_WRITES].concat());
    }
}

#[tokio::test]
async fn a_wrong_asset_checksum_or_provenance_asks_the_owner_and_nothing_repairs_it() {
    let missing = |name| Fake {
        missing: Some(name),
        ..ready()
    };
    let provenance = |wrong| Fake {
        provenance: Some(wrong),
        ..ready()
    };
    let checksum = Fake {
        broken: Some(FILES[5]),
        ..ready()
    };
    for (fake, says) in [
        (missing(FILES[4]), "release is missing proofkin-aarch64"),
        (missing(FILES[1]), "release is missing ATTESTATIONS.jsonl"),
        (checksum, "linux-gnu.tar.gz's checksum isn't the one"),
        (provenance(Provenance::Invalid), "its signature is wrong"),
        (
            provenance(Provenance::OfAnotherVersion),
            "attestation is not for v1.2.4",
        ),
        (
            provenance(Provenance::WithoutAnArchive),
            "attestation does not cover proofkin-aarch64-apple-darwin.tar.gz",
        ),
    ] {
        let (_root, p, repo) = fixture(false);
        p.set_fix_main_first(true).unwrap();
        reach(&p, &repo, &fake, Stage::Publish).await;
        looks(&p, &repo, &fake, 3).await;
        let shown = card(&p);
        assert_eq!(shown["status"], "needs_you", "{says}");
        let why = shown["hold"].as_str().unwrap();
        assert!(why.contains(says), "{says}: {why}");
        assert_eq!(shown["repairs"], 0);
        let calls = fake.calls.lock().unwrap().len();
        looks(&p.reload().unwrap(), &repo, &fake, 3).await;
        assert_eq!(card(&p), shown);
        assert_eq!(fake.calls.lock().unwrap().len(), calls, "{says}");
        let mut writes = after_the_tag(&fake);
        writes.retain(|write| write != "PATCH releases/71");
        assert!(writes.is_empty(), "{says}: {writes:?}");
        assert_eq!(fake.tag_writes(), TAG_WRITES);
    }
}

#[tokio::test]
async fn a_cancelled_or_unread_workflow_of_a_tag_needs_the_owner_until_it_passes() {
    for (unread, says) in [
        (None, "release (cancelled"),
        (Some(TAG_RUNS), "connection lost"),
    ] {
        let (_root, p, repo, mut fake) = failed_tag().await;
        fake.ends(200, "cancelled");
        fake.rejected = unread;
        looks(&p, &repo, &fake, 1).await;
        let shown = card(&p);
        assert_eq!(shown["status"], "needs_you", "{says}");
        let why = shown["hold"].as_str().unwrap();
        assert!(why.contains(says), "{why}");
        looks(&p, &repo, &fake, 2).await;
        assert_eq!(card(&p), shown);
        assert!(after_the_tag(&fake).is_empty());
        fake.rejected = None;
        fake.runs_again(200, Some("success"));
        fake.unreleased = false;
        goes_on_to(&p, &repo, &fake, Stage::Deploy).await;
        assert_eq!(fake.tag_writes(), TAG_WRITES);
    }
}

#[tokio::test]
async fn a_failed_fix_of_a_tags_workflow_asks_the_owner_until_its_issue_is_fixed() {
    let (_root, p, repo, fake) = tag_being_fixed().await;
    fake.closes(90, "not_planned");
    looks(&p, &repo, &fake, 1).await;
    let shown = card(&p);
    assert_eq!(shown["status"], "needs_you");
    let why = shown["hold"].as_str().unwrap();
    assert!(why.contains("issue #90 was closed without a fix"), "{why}");
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(card(&p), shown);
    assert_eq!(after_the_tag(&fake), [TAG_RERUN, "POST issues"]);
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(card(&p)["version"], "1.2.5");
    assert_eq!(fake.tag_writes(), TAG_WRITES);
}

#[tokio::test]
async fn a_tags_workflow_that_someone_got_to_pass_meanwhile_is_released_as_it_is() {
    let (_root, p, repo, mut fake) = tag_being_fixed().await;
    fake.runs_again(200, None);
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 3).await;
    assert_eq!(card(&p)["version"], "1.2.4", "it still runs");
    fake.ends(200, "success");
    fake.unreleased = false;
    reach(&p, &repo, &fake, Stage::Deploy).await;
    assert_eq!(card(&p)["version"], "1.2.4");
    assert_eq!(audited(&p, "its tag's workflow passed after all"), 1);
    assert_eq!(fake.called("POST releases"), 0);
    assert_eq!(fake.tag_writes(), TAG_WRITES);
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

#[tokio::test]
async fn each_repair_of_a_protected_release_is_confirmed_right_before_its_write() {
    let confirmed = |fake: &Fake, write: &str| {
        let calls = fake.calls.lock().unwrap();
        let at = calls.iter().rposition(|call| call == write).unwrap();
        assert_eq!(calls[at - 1], "role", "{write}");
    };
    let (_root, p, repo) = protected_fixture();
    p.set_fix_main_first(true).unwrap();
    let mut fake = Fake {
        merged: false,
        ..protected_fake()
    };
    reach(&p, &repo, &fake, Stage::Merge).await;
    fake.starts(100, "ci", Some("failure"));
    looks(&p, &repo, &fake, 1).await;
    fake.ends(100, "failure");
    looks(&p, &repo, &fake, 1).await;
    fake.closes(90, "completed");
    looks(&p, &repo, &fake, 3).await;
    for write in [RERUN, "POST issues", UPDATE] {
        confirmed(&fake, write);
    }
    fake.starts(199, "ci", Some("success"));
    fake.merged = true;
    reach(&p, &repo, &fake, Stage::Publish).await;
    reach(&p, &repo, &fake, Stage::Restart).await;
    let failed = "1.2.4".parse().unwrap();
    let kind = crate::upgrade::deploys::Kind::Start;
    crate::upgrade::deploys::fail(&p, failed, kind, "exit code: 1").unwrap();
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(fake.called("POST issues"), 2);
    confirmed(&fake, "POST issues");

    // Its tag's workflow failed: a release that made is a draft at once, and gets a note once the
    // next version takes its place. Without one, a draft with that note is made.
    for published in [true, false] {
        let (_root, p, repo) = protected_fixture();
        p.set_fix_main_first(true).unwrap();
        let fake = Fake {
            unreleased: true,
            ..protected_fake()
        };
        reach(&p, &repo, &fake, Stage::Publish).await;
        fake.starts_on_tag(200, Some("failure"));
        if published {
            let built = json!({"id":70, "tag_name":"v1.2.4", "draft":false, "body":"By CI"});
            fake.remote.lock().unwrap().unfinished.insert(70, built);
        }
        looks(&p, &repo, &fake, 1).await;
        confirmed(&fake, TAG_RERUN);
        fake.ends(200, "failure");
        looks(&p, &repo, &fake, 1).await;
        let edit = "PATCH releases/70";
        assert_eq!(fake.called(edit), usize::from(published));
        if published {
            confirmed(&fake, edit);
        }
        fake.closes(90, "completed");
        looks(&p, &repo, &fake, 2).await;
        let (noted, times) = if published {
            (edit, 2)
        } else {
            ("POST releases", 1)
        };
        assert_eq!(fake.called(noted), times);
        confirmed(&fake, noted);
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

    // A pause doesn't stop its plan, so a look at a paused one asks GitHub too, and keeps the pause.
    for (stage, for_fix, by_hand) in [
        (Stage::Bump, false, true),
        (Stage::Merge, true, false),
        (Stage::Merge, false, true),
        (Stage::Merge, true, true),
    ] {
        for answer in [answers[0], answers[1], |_| role(7, PROTECTED, false)] {
            let (_root, p, repo) = protected_fixture();
            let mut fake = Fake {
                merged: false,
                ..protected_fake()
            };
            reach(&p, &repo, &fake, stage).await;
            if for_fix {
                being_fixed(&p, &repo);
            }
            if by_hand {
                pause_now(&p, &repo);
            }
            let shown = card(&p);
            // GitHub not answering is no reason to stop it.
            fake.role = Some(|_| json!({}));
            assert!(tick(&p, &repo, &fake, &fake).await.is_err());
            may_bump(&p, &repo.host, PROTECTED).unwrap();
            assert_eq!(card(&p), shown);
            let read_pull = fake.called("pulls/17");
            fake.role = Some(answer);
            looks(&p, &repo, &fake, 2).await;
            let why = may_bump(&p, &repo.host, PROTECTED).unwrap_err().to_string();
            assert!(why.contains("are protected: "), "{why}");
            let refused = card(&p);
            assert_eq!(refused["hold"], why);
            for pause in ["paused_by_hand", "paused_for_fix"] {
                assert_eq!(refused[pause], shown[pause]);
            }
            let status = if by_hand {
                "paused_by_hand"
            } else {
                "needs_you"
            };
            assert_eq!(refused["status"], status);
            fake.role = Some(|_| json!({}));
            assert!(tick(&p, &repo, &fake, &fake).await.is_err());
            assert!(may_bump(&p, &repo.host, PROTECTED).is_err());
            assert_eq!(fake.called("pulls/17"), read_pull, "it may be another's");
            fake.role = None;
            looks(&p, &repo, &fake, 1).await;
            may_bump(&p, &repo.host, PROTECTED).unwrap();
            assert_eq!(card(&p), shown);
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
async fn a_paused_release_says_who_paused_it_instead_of_the_workflow_it_waits_for() {
    let (_root, p, repo, mut fake) = at_named_checks().await;
    fake.runs = Some(vec![passed_run("ci", 1), passed_run("windows", 2)]);
    looks(&p, &repo, &fake, 1).await;
    let waits = "v1.2.4, stage checks, waits for ux (no run yet)";
    assert_eq!(said(&p, &repo), waits);
    pause_now(&p, &repo);
    looks(&p, &repo, &fake, 1).await;
    let line = said(&p, &repo);
    assert!(line.contains("paused by hand by"), "{line}");
    assert!(!line.contains("waits for"), "{line}");
    assert_eq!(card(&p)["waiting"], json!([]));
    resume_now(&p, &repo, None);
    looks(&p, &repo, &fake, 1).await;
    assert_eq!(said(&p, &repo), waits);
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
    // Every workflow that didn't pass is named, not just the first.
    fake.runs = Some(vec![
        run_of("ci", 1, "completed", Some("cancelled")),
        passed_run("windows", 2),
        run_of("ux", 3, "completed", Some("skipped")),
    ]);
    tick(&p, &repo, &fake, &fake).await.unwrap();
    let why = hold(&p, &repo);
    assert!(why.contains("ci on") && why.contains("ux on"), "{why}");
    // A timeout also counts as a failure: GitHub re-runs its failed jobs.
    fake.runs = with_ux(Some(run_of("ux", 3, "completed", Some("timed_out"))));
    tick(&p, &repo, &fake, &fake).await.unwrap();
    assert_eq!(fake.called("POST actions/runs/3/rerun-failed-jobs"), 1);
    assert_eq!(
        said(&p, &repo),
        "v1.2.4, stage checks, waits for ux (runs again)"
    );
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
