//! #3887, #3965: measure HTTP reads, not profile creation, peer startup or index building.

use std::fs;
use std::time::{Duration, Instant};

use super::*;
use crate::evidence::{CheckResult, Evidence, EvidenceKind, GitCommit, sha256_hex};
use crate::github::{Repo, RepoStore};
use crate::plan::conventions;
use crate::pulls::retry;
use crate::test_peers::TestPeers;
use crate::ui::images::tests::Boss;

const HISTORY: usize = 927;

type PreviewTimes = BTreeMap<String, Duration>;
static PREVIEWS: Mutex<BTreeMap<PathBuf, PreviewTimes>> = Mutex::new(BTreeMap::new());

pub(super) fn record(profile: &Profile, part: &str, elapsed: Duration) {
    if let Some(times) = PREVIEWS.lock().unwrap().get_mut(&profile.runs_dir()) {
        assert!(
            times.insert(part.to_owned(), elapsed).is_none(),
            "repeated {part}"
        );
    }
}

async fn setup(s: &Shared) -> TestPeers {
    let profile = &s.info.profile;
    let path = s.info.workspace.join("app");
    fs::create_dir_all(path.join(".proofkin")).unwrap();
    fs::write(
        path.join(conventions::FILE),
        "---\nsquad: devs\nverify: fmt, clippy\nwait: overlapping\nsteps: 3-8\n---\n",
    )
    .unwrap();
    RepoStore {
        repos: vec![Repo {
            name: "app".into(),
            slug: "example/app".into(),
            host: "github.com".into(),
            branch: "main".into(),
            path,
        }],
    }
    .save(&profile.repos_path())
    .unwrap();
    let linked = conventions::Linked::of(profile);
    assert_eq!(linked.repos.len(), 1, "{:?}", linked.left_out);
    let checks = &linked.repos[0].conventions.verify;
    let names: Vec<_> = (1..=11).map(|i| format!("worker{i}")).collect();
    let mut squads = SquadStore::default();
    squads.set("devs", names.clone()).unwrap();
    squads.set("reviewers", names[5..].to_vec()).unwrap();
    squads.save(&profile.squads_path()).unwrap();
    *s.squads.lock().unwrap() = squads;

    let peers: Vec<_> = names
        .iter()
        .map(|name| {
            json!({
                "name": name, "trust": { "own": true, "can_delegate": true },
                "hello": { "capabilities": ["copilot"], "shares": [{
                    "name": "app", "repo": "example/app", "access": "full",
                    "worktrees": true, "checks": checks, "pull_requests": true
                }] }
            })
        })
        .collect();
    connect(s, peers).await
}

async fn connect(s: &Shared, peers: Vec<Value>) -> TestPeers {
    let count = peers.len();
    let peers: TestPeers = serde_json::from_value(json!({ "peers": peers })).unwrap();
    peers.allow(&s.info.profile).unwrap();
    for peer in peers.trusted().unwrap() {
        s.agent.allow(peer);
    }
    peers.connect(&s.agent).await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        while s.agent.peers().len() != count {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("every worker connected");
    peers
}

fn signed_step(boss: &Agent, peer: &crate::test_peers::TestPeer, n: usize) -> StepState {
    let file = format!("src/report{n}.rs");
    let patch = format!(
        "diff --git a/{file} b/{file}\nnew file mode 100644\n--- /dev/null\n+++ b/{file}\n\
         @@ -0,0 +1,200 @@\n{}",
        (1..=200)
            .map(|i| format!("+pub const COLUMN_{i}: &str = \"report_{n}_field_{i}\";\n"))
            .collect::<String>()
    );
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        &peer.name,
        peer.id(),
        boss.id(),
        n as u64,
    );
    evidence.share = Some("app".into());
    evidence.attempts = 1;
    evidence.git = Some(GitCommit {
        branch: format!("proofkin/boss/{n}"),
        base: "a".repeat(40),
        commit: Some(format!("{n:040x}")),
        files: vec![file.clone()],
        patch_sha256: Some(sha256_hex(patch.as_bytes())),
        merged: None,
        left_out: vec![],
    });
    for name in ["fmt", "clippy"] {
        evidence.checks.push(CheckResult {
            name: name.into(),
            command: format!("cargo {name}"),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1200,
            output: (1..=32)
                .map(|i| format!("Checking report component {i} of {file}\n"))
                .collect(),
            cost: None,
        });
    }
    let output = format!("Added the report columns in {file} and checked the export.");
    StepState::Done {
        peer: peer.name.clone(),
        evidence: Some(evidence.sign(&output, &peer.key())),
        output,
        verified: true,
        patch: Some(patch),
        model: None,
        note: None,
        pull: None,
        built_on: None,
    }
}

fn save_runs(s: &Shared, peers: &TestPeers) {
    let dir = s.info.profile.runs_dir();
    // Sign eight steps once. A saved run's id isn't part of its steps' signatures.
    let mut states = BTreeMap::new();
    let mut text = String::from("claim: export The report includes the new export columns\n");
    for n in 1..=8 {
        text.push_str(&format!(
            "work{n} #devs:app verify=fmt,clippy claims=export Add export columns in src/report{n}.rs\n"
        ));
        states.insert(
            format!("work{n}"),
            signed_step(&s.agent, &peers.peers[n - 1], n),
        );
    }
    let record = |id: &str, text: &str, states: &BTreeMap<String, StepState>| {
        let plan = Plan::parse(text).unwrap();
        let mut run = RunRecord::new(
            "boss",
            &s.agent.id().to_string(),
            text,
            &plan,
            states,
            crate::runs::unix_now() - 600,
        );
        run.id = id.into();
        for peer in &peers.peers {
            run.peer_ids
                .insert(peer.name.clone(), peer.id().to_string());
        }
        run
    };
    record("finished", &text, &states).save(&dir).unwrap();
    let short = text.lines().take(5).collect::<Vec<_>>().join("\n");
    let cancelled = |peer| StepState::Cancelled {
        peer,
        by: "boss".into(),
        why: None,
    };
    states.insert("work4".into(), cancelled(Some("worker4".into())));
    record("cancelled", &short, &states).save(&dir).unwrap();
    let earlier = format!(
        "{}\nship after work1 pr #devs:app",
        short.lines().take(4).collect::<Vec<_>>().join("\n")
    );
    states.insert("ship".into(), cancelled(Some("worker1".into())));
    let mut history = record("older", &earlier, &states);
    for n in 1..=HISTORY {
        history.id = format!("older-{n}");
        history.started_unix -= 600;
        history.save(&dir).unwrap();
    }
    for state in states.values_mut() {
        *state = cancelled(None);
    }
    record("unstarted", &short, &states).save(&dir).unwrap();
    assert_eq!(s.runs_index.runs().len(), HISTORY + 3);
    let older = dir.join("older-1");
    let record_bytes = fs::metadata(older.join("run.json")).unwrap().len();
    assert!(record_bytes >= 12 * 1024);
    for n in 1..=3 {
        let patch = older.join(format!("work{n}.patch"));
        assert!(fs::metadata(patch).unwrap().len() >= 8 * 1024);
    }
}

fn save_receipts(profile: &Profile) {
    let dir = profile.pull_retries_dir();
    fs::create_dir_all(&dir).unwrap();
    for n in 1..=HISTORY {
        let receipt = json!({
            "run": format!("older-{n}"), "step": "ship", "task": n,
            "pull": { "number": n, "url": format!("https://github.com/example/app/pull/{n}") },
            "work": {
                "peer": "worker1", "branch": "proofkin/boss/1", "commit": format!("{:040x}", 1),
                "repo": { "host": "github.com", "slug": "example/app" }
            }
        });
        fs::write(dir.join(format!("{n}.json")), receipt.to_string()).unwrap();
    }
    assert!(
        retry::for_run(profile, "older-1")
            .unwrap()
            .contains_key("ship")
    );
}

fn timed<T>(read: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let result = read();
    (result, start.elapsed())
}

async fn timed_get(boss: &Boss, path: &str) -> (Value, Duration) {
    let start = Instant::now();
    let (status, body) = boss.get(path).await;
    let elapsed = start.elapsed();
    assert_eq!(status, 200, "GET {path}: {body}");
    (body, elapsed)
}

async fn measured(boss: &Boss, path: &str) -> (Value, Duration, PreviewTimes) {
    let dir = boss.server.shared.info.profile.runs_dir();
    PREVIEWS
        .lock()
        .unwrap()
        .insert(dir.clone(), PreviewTimes::new());
    let (body, elapsed) = timed_get(boss, path).await;
    let times = PREVIEWS.lock().unwrap().remove(&dir).unwrap();
    eprintln!("GET {path} {elapsed:?}: {times:#?}");
    (body, elapsed, times)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_four_step_preview_among_930_runs_takes_under_300_ms_without_preflight() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    save_runs(s, &peers);
    save_receipts(&s.info.profile);
    let path = "/api/runs/unstarted/resume-preview";
    let (preview, elapsed, times) = measured(&boss, path).await;
    assert_eq!(preview["reused"], json!([]));
    assert_eq!(preview["runs"], json!(["work1", "work2", "work3", "work4"]));
    assert_eq!(
        times.keys().collect::<Vec<_>>(),
        ["ledger", "load and checks"]
    );
    assert!(
        elapsed < Duration::from_millis(300),
        "preview took {elapsed:?}"
    );
    assert_eq!(preview["placements_pending"], true);
    let cancelled = preview["failed"].as_array().unwrap();
    assert_eq!(cancelled.len(), 4);
    for (step, id) in cancelled.iter().zip(preview["runs"].as_array().unwrap()) {
        assert_eq!(&step["step"], id);
        assert_eq!(step["cancelled"], true);
        assert_eq!(step["movable"], true);
        assert!(step.get("places").is_none());
    }
    let (placements, _, times) = measured(&boss, &format!("{path}/placements")).await;
    assert!(times.contains_key("load and checks"));
    assert!(times.contains_key("preflight base"));
    assert!(!times.contains_key("ledger"));
    let mut expected: Vec<_> = (1..=11).map(|i| format!("@worker{i}:app")).collect();
    expected.sort();
    expected.extend(["#any:app".into(), "#reviewers:app".into()]);
    let failed = placements["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 4);
    for (i, step) in failed.iter().enumerate() {
        assert_eq!(step["step"], format!("work{}", i + 1));
        assert_eq!(step["places"], json!(expected));
        for place in &expected {
            let label = format!("preflight work{} {place}", i + 1);
            assert!(times.contains_key(&label), "no timing for {label}");
        }
    }
    boss.agent.shutdown().await;
}

/// Issue #3830: the Resume… dialog asks for one failed step's places again with the model and
/// effort chosen for it: those that take it on them, not those that take it as it ran.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_steps_places_are_checked_with_the_model_and_effort_chosen_for_it() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let worker = |name: &str, allowed: Value, efforts: Value| {
        json!({
            "name": name, "trust": { "own": true, "can_delegate": true },
            "hello": {
                "capabilities": ["copilot"],
                "shares": [{ "name": "app", "access": "workspace-write" }],
                "models": { "copilot": { "allowed": allowed, "efforts": efforts } }
            }
        })
    };
    let workers = vec![
        worker("w1", json!(["old", "new"]), json!([])),
        worker("w2", json!(["old"]), json!([])),
        worker("w3", json!(["new"]), json!(["high"])),
    ];
    let _peers = connect(s, workers).await;
    let text = "work @w1:app model=old Do it\nother @w1:app model=old Do more";
    let failed = |id: &str| {
        let state = StepState::failed(Some("w1".into()), "it gave up".into());
        (id.to_owned(), state)
    };
    let mut run = RunRecord::new(
        "boss",
        &s.agent.id().to_string(),
        text,
        &Plan::parse(text).unwrap(),
        &BTreeMap::from([failed("work"), failed("other")]),
        0,
    );
    run.id = "run-1".into();
    run.save(&s.info.profile.runs_dir()).unwrap();

    let path = "/api/runs/run-1/resume-preview/placements";
    let mut found = Vec::new();
    for query in [
        "",
        "?step=work&model=new",
        "?step=work&model=new&effort=high",
        "?step=work&model=new&effort=low",
    ] {
        let (answer, _) = timed_get(&boss, &format!("{path}{query}")).await;
        let rows = answer["failed"].as_array().unwrap();
        assert_eq!(rows[0]["step"], "work", "{answer}");
        let places = rows[0]["places"].as_array().unwrap();
        let takes = ["@w2:app", "@w3:app"].map(|place| places.contains(&json!(place)));
        found.push((rows.len(), takes));
    }
    assert_eq!(
        found,
        [
            (2, [true, false]),
            (1, [false, true]),
            (1, [false, true]),
            (1, [false, false]),
        ]
    );
    let (unknown, _) = timed_get(&boss, &format!("{path}?step=nope")).await;
    assert_eq!(unknown["refused"], "run run-1 has no step nope");
    let (status, _) = boss.get(&format!("{path}?model=new")).await;
    assert_eq!(status, 400);
    boss.agent.shutdown().await;
}

fn wait_until(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abandoned_placements_read_checks_no_more_places_and_lets_the_next_one_in() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let dir = s.info.profile.runs_dir();
    let text = "work @worker Do it";
    let cancelled = StepState::Cancelled {
        peer: Some("worker".into()),
        by: "boss".into(),
        why: None,
    };
    let mut run = RunRecord::new(
        "boss",
        &s.agent.id().to_string(),
        text,
        &Plan::parse(text).unwrap(),
        &BTreeMap::from([("work".to_owned(), cancelled)]),
        0,
    );
    run.id = "run-1".into();
    run.save(&dir).unwrap();
    s.squads
        .lock()
        .unwrap()
        .set("devs", vec!["worker".into()])
        .unwrap();
    let path = "/api/runs/run-1/resume-preview/placements";
    let (_, _, times) = measured(&boss, path).await;
    assert!(times.contains_key("preflight base"), "{times:?}");
    assert!(times.contains_key("preflight work #devs"), "{times:?}");

    PREVIEWS
        .lock()
        .unwrap()
        .insert(dir.clone(), PreviewTimes::new());
    {
        // The read needs the squads for its checks, so it can't start them until it is gone.
        let _squads = s.squads.lock().unwrap();
        let read = tokio::spawn(resume_placements(
            State(s.clone()),
            Path("run-1".into()),
            Query(PlacementsQuery::default()),
        ));
        wait_until("the read loads the run", || {
            PREVIEWS.lock().unwrap()[&dir].contains_key("load and checks")
        });
        read.abort();
        wait_until("the read is dropped", || read.is_finished());
    }
    // Its work keeps the permit until it ends.
    drop(PLACEMENTS.acquire().await.unwrap());
    let times = PREVIEWS.lock().unwrap().remove(&dir).unwrap();
    assert_eq!(times.keys().collect::<Vec<_>>(), ["load and checks"]);

    let (_, _, times) = measured(&boss, path).await;
    assert!(times.contains_key("preflight work #devs"), "{times:?}");
    boss.agent.shutdown().await;
}

// Keep the standalone receipt scan as a control even when the preview skips it.
// The last two columns measure separate requests, not sums of overlapping probes.
async fn sample(boss: &Boss, id: &str, signed: usize) -> [Duration; 8] {
    let path = format!("/api/runs/{id}");
    let (details, total) = timed_get(boss, &path).await;
    let (preview, resume) = timed_get(boss, &format!("{path}/resume-preview")).await;
    let s = &boss.server.shared;
    let profile = &s.info.profile;
    let dir = profile.runs_dir();
    let (run, load) = timed(|| RunRecord::load(&dir, id).unwrap());
    let (report, verify) = timed(|| run.reverified(Some(&dir.join(id))));
    let (patches, patch) = timed(|| {
        run.steps
            .iter()
            .filter_map(|r| {
                fs::read_to_string(dir.join(id).join(format!("{}.patch", r.step.id))).ok()
            })
            .collect::<Vec<_>>()
    });
    let (links, snapshot) = timed(|| resumed_by(s, id));
    let (pulls, pull) = timed(|| run_pulls_json(s, &report.0));
    let (receipts, retry) = timed(|| retry::for_run(profile, id).unwrap());

    assert_eq!(details["summary"]["steps_done"], signed);
    assert!(links.is_some() && receipts.is_empty());
    assert_eq!(patches.len(), signed);
    assert_eq!(pulls.len(), signed);
    let signatures = details["signatures"].as_array().unwrap();
    assert_eq!(signatures.len(), signed);
    assert!(
        signatures
            .iter()
            .all(|c| c["ok"] == true && c["text"].as_str().unwrap().contains("patch intact"))
    );
    assert!(details.get("resume").is_none());
    assert_eq!(details["can_resume"], id != "finished");
    if id == "finished" {
        assert_eq!(details["summary"]["steps"], 8);
        assert_eq!(details["summary"]["passed"], true);
        assert!(preview["refused"].as_str().unwrap().contains("every step"));
    } else {
        assert_eq!(details["summary"]["steps"], 4);
        let verdict = details["verdict"].as_str().unwrap();
        assert!(verdict.starts_with("CANCELLED:"));
        assert_eq!(preview["reused"].as_array().unwrap().len(), signed);
        let failed = preview["failed"].as_array().unwrap();
        assert_eq!(failed.len(), 4 - signed);
        let (placements, _) = timed_get(boss, &format!("{path}/resume-preview/placements")).await;
        let choices = placements["failed"].as_array().unwrap();
        assert_eq!(choices.len(), failed.len());
        for (step, summary) in choices.iter().zip(failed) {
            assert_eq!(step["step"], summary["step"]);
            let places = step["places"].as_array().unwrap();
            assert_eq!(
                places
                    .iter()
                    .filter(|p| p.as_str().unwrap().starts_with('@'))
                    .count(),
                11,
                "{preview}"
            );
            assert!(places.contains(&json!("#reviewers:app")));
        }
    }
    [load, verify, patch, snapshot, retry, pull, resume, total]
}

async fn row(boss: &Boss, id: &str, signed: usize, receipts: usize) {
    sample(boss, id, signed).await;
    let mut samples = [[Duration::ZERO; 8]; 3];
    for times in &mut samples {
        *times = sample(boss, id, signed).await;
    }
    let mut line = format!("{id:10} {receipts:8}");
    let mut medians = samples[0];
    for (col, median) in medians.iter_mut().enumerate() {
        let mut times = samples.map(|row| row[col]);
        times.sort();
        *median = times[1];
        line.push_str(&format!(" {:9.3}", median.as_secs_f64() * 1000.0));
    }
    eprintln!("{line}");
    let [.., total] = medians;
    assert!(
        total < Duration::from_millis(300),
        "{id} run with {receipts} receipts took {total:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warm_run_details_among_930_runs_verify_patches_and_offer_other_placements() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    let (_, build) = timed(|| save_runs(s, &peers));
    eprintln!("Saved and indexed 930 runs in {build:?}");
    for receipts in [0, HISTORY] {
        if receipts != 0 {
            let (_, build) = timed(|| save_receipts(&s.info.profile));
            eprintln!("Added {HISTORY} receipts in {build:?}");
        }
        eprintln!("Warm medians of three (ms); preview and details are independent GETs");
        eprintln!(
            "run        receipts      load    verify   patches  snapshot     retry     pulls   preview   details"
        );
        row(&boss, "finished", 8, receipts).await;
        row(&boss, "cancelled", 3, receipts).await;
        row(&boss, "unstarted", 0, receipts).await;
    }

    // An unreadable receipt matters only when a PR step could continue a pull.
    let path = "/api/runs/older-1/resume-preview";
    let (preview, _) = timed_get(&boss, path).await;
    assert_eq!(preview["failed"][0]["pull_request"], 1);
    assert!(preview["failed"][0].get("original_online").is_none());
    let (placements, _) = timed_get(&boss, &format!("{path}/placements")).await;
    let prepared = crate::resume::prepare_profile(
        &s.info.profile,
        "older-1",
        &s.agent.id().to_string(),
        &crate::resume::Ask::default(),
    )
    .unwrap();
    let (peers, squads) = (s.agent.peers(), s.squads.lock().unwrap().clone());
    let skills = s.info.profile.skills();
    let combined = prepared.preview(&peers, &squads, None, &skills, |_| Vec::new());
    for key in ["step", "places", "original_online"] {
        assert_eq!(placements["failed"][0][key], combined["failed"][0][key]);
    }
    let receipt = s.info.profile.pull_retries_dir().join("1.json");
    fs::write(receipt, "{").unwrap();
    let (preview, _) = timed_get(&boss, path).await;
    assert!(preview["refused"].as_str().unwrap().contains("1.json"));
    let (finished, _) = timed_get(&boss, "/api/runs/finished/resume-preview").await;
    assert!(finished["refused"].as_str().unwrap().contains("every step"));
    let (cancelled, _) = timed_get(&boss, "/api/runs/cancelled/resume-preview").await;
    assert_eq!(cancelled["failed"][0]["step"], "work4");
    let resume = crate::resume::prepare_profile(
        &s.info.profile,
        "older-1",
        &s.agent.id().to_string(),
        &crate::resume::Ask::default(),
    );
    assert!(resume.is_err_and(|e| e.to_string().contains("1.json")));
    boss.agent.shutdown().await;
}
