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

/// Each part of a preview read, with its time and what it read and checked. Kept by the
/// profile's runs folder, so tests running alongside don't add to each other's.
type PreviewTimes = BTreeMap<String, (Duration, Counts)>;
static PREVIEWS: Mutex<BTreeMap<PathBuf, PreviewTimes>> = Mutex::new(BTreeMap::new());

/// The parts of a resume preview: "ledger" and "load and checks" are the sums of theirs.
const PARTS: [&str; 14] = [
    "ledger",
    "ledger entries",
    "ledger file",
    "load and checks",
    "plan and patches",
    "profile and skills",
    "receipts",
    "run record",
    "runs in progress",
    "runs index",
    "signatures and hashes",
    "summary",
    "wait to start",
    "what resumes",
];

pub(super) fn record(profile: &Profile, part: &str, elapsed: Duration, counts: Counts) {
    if let Some(times) = PREVIEWS.lock().unwrap().get_mut(&profile.runs_dir()) {
        assert!(
            times.insert(part.to_owned(), (elapsed, counts)).is_none(),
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
    let linked = conventions::Linked::of(profile, None);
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
        repo: None,
        handed_on_by: Vec::new(),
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

fn write_receipt(profile: &Profile, run: &str, n: usize) {
    let dir = profile.pull_retries_dir();
    fs::create_dir_all(&dir).unwrap();
    let receipt = json!({
        "run": run, "step": "ship", "task": n,
        "pull": { "number": n, "url": format!("https://github.com/example/app/pull/{n}") },
        "work": {
            "peer": "worker1", "branch": "proofkin/boss/1", "commit": format!("{:040x}", 1),
            "repo": { "host": "github.com", "slug": "example/app" }
        }
    });
    let path = dir.join(format!("{n}.json"));
    fs::write(&path, receipt.to_string()).unwrap();
    // Long enough ago to tell its next change by its modified time.
    let file = fs::File::options().write(true).open(path).unwrap();
    let saved = std::time::SystemTime::now() - 2 * crate::runs::index::COARSE;
    file.set_modified(saved).unwrap();
}

fn save_receipts(profile: &Profile) {
    for n in 1..=HISTORY {
        write_receipt(profile, &format!("older-{n}"), n);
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
    eprintln!("GET {path} {elapsed:?}");
    for (part, (time, counts)) in &times {
        eprintln!("  {part}: {time:?} {counts}");
    }
    (body, elapsed, times)
}

/// Run `live`, as the one of #4298: three of its four steps done and signed, each with its
/// patch, the last one's pull request stopped while it was open, and its ledger. It needs a
/// tokio runtime, as the ledger's ticker does.
fn save_live_run(s: &Shared, peers: &TestPeers) {
    let dir = s.info.profile.runs_dir();
    let text = "claim: export The report includes the new export columns\n\
                work1 #devs:app verify=fmt,clippy claims=export Add the first columns\n\
                work2 #devs:app verify=fmt,clippy claims=export Add the next columns\n\
                work3 #devs:app verify=fmt,clippy claims=export Add the last columns\n\
                ship after work1 pr #devs:app";
    let plan = Plan::parse(text).unwrap();
    let mut states = BTreeMap::new();
    for (n, peer) in (1..=3).zip(&peers.peers) {
        states.insert(format!("work{n}"), signed_step(&s.agent, peer, n));
    }
    let stopped = StepState::Cancelled {
        peer: Some("worker1".into()),
        by: "boss".into(),
        why: None,
    };
    states.insert("ship".into(), stopped);
    let boss_id = s.agent.id().to_string();
    let started = crate::runs::unix_now() - 600;
    let mut run = RunRecord::new("boss", &boss_id, text, &plan, &states, started);
    run.id = "live".into();
    for peer in &peers.peers {
        run.peer_ids
            .insert(peer.name.clone(), peer.id().to_string());
    }

    let ledger = crate::run_ledger::Ledger::open(&dir, &run.id, None);
    ledger.begin(&plan, &Default::default());
    for (n, step) in plan.steps.iter().enumerate() {
        let member = format!("worker{}", n % 3 + 1);
        let running = StepState::Running {
            peer: member.clone(),
            progress: None,
        };
        ledger.state(&step.id, &running);
        ledger.placed(&step.id, &member, Some(n as u64 + 1));
        ledger.state(&step.id, &states[&step.id]);
    }
    run.save(&dir).unwrap();
    ledger.finish(&run);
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
    // No ledger, so no entries of one.
    let mut parts = PARTS.to_vec();
    parts.retain(|part| *part != "ledger entries");
    assert_eq!(times.keys().collect::<Vec<_>>(), parts);
    assert_eq!(times["receipts"].1, Counts::default());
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

const TRACED: &str = "PROOFKIN_TEST_GIT_TRACE";

/// Issue #4298: what a saved run's resume preview does once it is prepared, read twice with only
/// its own pull request's receipt in the profile, then twice more with the receipts of 927 other
/// runs. A repeat read does what the first did, and neither verifies the run: preparing did. Only
/// what preparing reads grows with the profile. (Its name, which `evidence/claims/` cites, is
/// from when each preview read every receipt.) It asserts what each read does, not how long it
/// takes: the files were just written, so even their first read is faster than one of files the
/// machine hasn't opened lately. It runs in a process of its own, in which every git process
/// leaves a trace file, whatever code starts it.
#[test]
fn a_repeat_preview_does_all_the_firsts_work_and_only_the_receipts_grow_with_the_profile() {
    let Some(traces) = std::env::var_os(TRACED) else {
        let traces = tempfile::tempdir().unwrap();
        let test = "ui::runs::timing::a_repeat_preview_does_all_the_firsts_work_and_only_the_receipts_grow_with_the_profile";
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(TRACED, traces.path())
            .env("GIT_TRACE2_EVENT", traces.path())
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].map(|out| String::from_utf8_lossy(&out).into_owned());
        eprintln!("{}", text.concat());
        assert!(out.status.success(), "{}", text.concat());
        assert!(text[0].contains("1 passed"), "{}", text[0]);
        return;
    };
    let traces = PathBuf::from(traces);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(count_repeated_previews(&traces));
}

async fn count_repeated_previews(traces: &std::path::Path) {
    let gits = || fs::read_dir(traces).unwrap().count();
    let before = gits();
    let git = std::process::Command::new("git").arg("--version").output();
    assert!(git.unwrap().status.success());
    assert!(gits() > before, "a git process leaves a trace");

    let boss = live_boss().await;
    let s = &boss.server.shared;
    let profile = &s.info.profile;
    let mut prepared = Vec::new();
    let mut reads = Vec::new();
    let mut started = Vec::new();
    for receipts in [1, HISTORY + 1] {
        if receipts > 1 {
            for n in 1..=HISTORY {
                write_receipt(profile, &format!("older-{n}"), n);
            }
        }
        prepared.push(counted(|| prepare_previews(s)).1);
        for read in ["first", "repeat"] {
            eprintln!("{read} read, {receipts} receipts in the profile:");
            let before = gits();
            let (preview, _, parts) = measured(&boss, LIVE).await;
            started.push(gits() - before);
            assert_eq!(preview["reused"], json!(["work1", "work2", "work3"]));
            assert_eq!(preview["failed"][0]["pull_request"], HISTORY + 1);
            assert_eq!(parts.keys().collect::<Vec<_>>(), PARTS);
            let counts = parts.into_iter().map(|(part, (_, counts))| (part, counts));
            reads.push(counts.collect::<BTreeMap<_, _>>());
        }
    }
    eprintln!("git processes started during each read: {started:?}");
    // The agent may start one of its own meanwhile; the preview would in every read.
    assert_eq!(started.iter().min(), Some(&0));

    for read in &reads[1..] {
        assert_eq!(&reads[0], read, "no read does more than another");
    }
    let own = |part: &str| reads[0][part];
    assert_eq!(own("run record").files, 1);
    let checks = own("signatures and hashes");
    // Whether the record, each step's patch and the ledger are those of the proof kept.
    assert_eq!((checks.signatures, checks.hashes, checks.files), (0, 5, 4));
    assert_eq!(own("plan and patches").files, 3, "each patch again");
    assert_eq!(own("ledger file").files, 1);
    // Each step, and its one placement.
    assert_eq!(own("ledger entries").ledger_entries, 8);
    assert_eq!(own("runs index"), Counts::default());
    assert_eq!((own("receipts").files, own("receipts").receipts), (1, 1));

    let work = |counts: &Counts| (counts.signatures, counts.receipts);
    let prepared: Vec<_> = prepared.iter().map(work).collect();
    assert_eq!(prepared, [(3, 1), (0, HISTORY as u64)]);
    boss.agent.shutdown().await;
}

const LIVE: &str = "/api/runs/live/resume-preview";

/// A boss with run `live` (see [`save_live_run`]) and its pull request's receipt. Its members
/// need only their keys: a preview asks no peer.
async fn live_boss() -> Boss {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    // What the boss prepares as it starts is over, so it doesn't prepare the run saved here.
    let kept = Kept::of(&s.info.profile);
    wait_until("the boss prepared its previews", || kept.settled());
    let members = [1, 2, 3].map(|n| json!({ "name": format!("worker{n}"), "hello": {} }));
    let peers: TestPeers = serde_json::from_value(json!({ "peers": members })).unwrap();
    save_live_run(s, &peers);
    write_receipt(&s.info.profile, "live", HISTORY + 1);
    boss
}

fn counted<T>(work: impl FnOnce() -> T) -> (T, Counts) {
    let before = Counts::now();
    let result = work();
    (result, Counts::now().since(before))
}

/// The preview at `path`, and how many signatures were checked while it was waited for.
async fn verifying(boss: &Boss, path: &str) -> (Value, u64) {
    let (preview, _, parts) = measured(boss, path).await;
    let all = parts["load and checks"].1;
    assert_eq!(all.signatures, parts["signatures and hashes"].1.signatures);
    (preview, all.signatures)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_preview_of_an_unchanged_run_doesnt_verify_it_again() {
    let boss = live_boss().await;
    let (first, checked) = verifying(&boss, LIVE).await;
    assert_eq!(checked, 3, "one that wasn't prepared waits for it");
    assert_eq!(first["reused"], json!(["work1", "work2", "work3"]));
    assert_eq!(verifying(&boss, LIVE).await, (first, 0));
    let (_, checked) = verifying(&boss, &format!("{LIVE}/placements")).await;
    assert_eq!(checked, 0);
    boss.agent.shutdown().await;
}

/// Issue #4402: the checks of the places a failed step could go read no run's ledger, as they
/// use only a check's errors and how long steps take is a warning's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_checks_of_a_failed_steps_places_measure_no_step_times() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    save_live_run(s, &peers);
    let dir = s.info.profile.runs_dir();
    let text = "work @worker1:app Do it";
    let gave_up = StepState::failed(Some("worker1".into()), "it gave up".into());
    let mut run = RunRecord::new(
        "boss",
        &s.agent.id().to_string(),
        text,
        &Plan::parse(text).unwrap(),
        &BTreeMap::from([("work".to_owned(), gave_up)]),
        0,
    );
    run.id = "failed".into();
    run.save(&dir).unwrap();
    let path = "/api/runs/failed/resume-preview/placements";
    let (_, _, times) = measured(&boss, path).await;
    let checks: Vec<_> = times
        .iter()
        .filter(|(part, _)| part.starts_with("preflight"))
        .collect();
    assert!(checks.len() > 1, "{times:?}");
    for (part, (_, counts)) in checks {
        assert_eq!(counts.ledger_entries, 0, "{part}");
    }
    let (_, read) = counted(|| crate::plan::role_times::for_folder(&dir, "app"));
    assert_eq!(read.ledger_entries, 8, "a measurement reads the run's");
    boss.agent.shutdown().await;
}

/// Issue #4837: whether the member with a step's kept work can take it is such a check too, so
/// the preview that says so reads no other run's ledger.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_of_kept_work_measures_no_step_times() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    save_live_run(s, &peers);
    let text = "work #any:app timeout=1s Do it";
    let plan = Plan::parse(text).unwrap();
    let error = "cancelled: it took longer than its timeout=1s";
    let timed_out = StepState::failed(Some("worker1".into()), error.into());
    let states = BTreeMap::from([("work".to_owned(), timed_out)]);
    let mut run = RunRecord::new("boss", &s.agent.id().to_string(), text, &plan, &states, 0);
    run.id = "failed".into();
    run.steps[0].cut_work = Some(crate::plan::CutWork {
        peer: "worker1".into(),
        edits: 3,
        share: Some("app".into()),
        ..Default::default()
    });
    run.save(&s.info.profile.runs_dir()).unwrap();
    let (preview, _, times) = measured(&boss, "/api/runs/failed/resume-preview").await;
    assert_eq!(preview["steps"][0]["kept_work"]["how"], "member");
    assert_eq!(times["summary"].1.ledger_entries, 0);
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_preview_waits_for_no_more_verification_than_a_repeat_one() {
    let boss = live_boss().await;
    let profile = &boss.server.shared.info.profile;
    for n in 1..=5 {
        write_receipt(profile, &format!("older-{n}"), n);
    }
    // As a page does when it opens. The run is verified after the receipts are looked up.
    let (status, _) = boss.get("/api/runs?limit=20").await;
    assert_eq!(status, 200);
    let kept = Kept::of(profile);
    wait_until("the preview is prepared", || kept.proofs() == 1);

    let mut reads = Vec::new();
    for _ in ["first", "repeat"] {
        let (preview, _, parts) = measured(&boss, LIVE).await;
        assert_eq!(preview["failed"][0]["pull_request"], HISTORY + 1);
        let counts = parts.into_iter().map(|(part, (_, counts))| (part, counts));
        reads.push(counts.collect::<BTreeMap<_, _>>());
    }
    assert_eq!(reads[0], reads[1]);
    assert_eq!(reads[0]["load and checks"].signatures, 0);
    assert_eq!(reads[0]["receipts"].receipts, 1, "only the run's own");
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_preview_after_a_restart_waits_for_no_verification() {
    let mut boss = live_boss().await;
    let info = &boss.server.shared.info;
    let profile = info.profile.clone();
    for n in 1..=5 {
        write_receipt(&profile, &format!("older-{n}"), n);
    }
    let info = crate::ui::UiInfo {
        profile: profile.clone(),
        network: info.network,
        serving: info.serving,
        access: info.access,
        workspace: info.workspace.clone(),
        providers: info.providers.clone(),
        accounts: info.accounts.clone(),
        workers: None,
    };
    Kept::forget(&profile);
    let (_events, events) = tokio::sync::mpsc::unbounded_channel();
    let bind = "127.0.0.1:0".parse().unwrap();
    let again = crate::ui::start(boss.agent.clone(), events, info, None, bind);
    boss.server = again.await.unwrap();
    // Nobody listed the runs since.
    let kept = Kept::of(&profile);
    wait_until("the preview is prepared", || kept.proofs() == 1);
    let (preview, _, parts) = measured(&boss, LIVE).await;
    assert_eq!(preview["reused"], json!(["work1", "work2", "work3"]));
    assert_eq!(parts["load and checks"].1.signatures, 0);
    assert_eq!(parts["receipts"].1.receipts, 1, "only the run's own");
    boss.agent.shutdown().await;
}

/// Writes `bytes` to the file at `path`, which keeps its size and modified time.
fn write_unnoticed(path: &std::path::Path, bytes: &[u8]) {
    let was = fs::metadata(path).unwrap();
    assert_eq!(was.len(), bytes.len() as u64);
    fs::write(path, bytes).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(was.modified().unwrap()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_added_or_removed_file_has_a_previewed_run_verified_again() {
    let boss = live_boss().await;
    let dir = boss.server.shared.info.profile.runs_dir().join("live");
    verifying(&boss, LIVE).await;

    let (record, extra) = (dir.join("run.json"), dir.join("extra.txt"));
    let text = fs::read_to_string(&record).unwrap();
    let ledger = dir.join(crate::run_ledger::FILE);
    let metrics = fs::read_to_string(&ledger).unwrap();
    let changes: [(&str, &dyn Fn() -> std::io::Result<()>); 5] = [
        ("changed record", &|| fs::write(&record, format!("{text} "))),
        ("changed ledger", &|| {
            fs::write(&ledger, format!("{metrics} "))
        }),
        ("added file", &|| fs::write(&extra, "new")),
        ("removed file", &|| fs::remove_file(&extra)),
        ("removed patch", &|| {
            fs::remove_file(dir.join("work3.patch"))
        }),
    ];
    for (what, change) in changes {
        change().unwrap();
        assert_eq!(verifying(&boss, LIVE).await.1, 3, "{what}");
        assert_eq!(verifying(&boss, LIVE).await.1, 0, "{what}, seen before");
    }

    // Another ledger of the same size and modified time.
    write_unnoticed(&ledger, format!("{metrics}\n").as_bytes());
    assert_eq!(verifying(&boss, LIVE).await.1, 3, "rewritten ledger");
    assert_eq!(verifying(&boss, LIVE).await.1, 0);

    // Another patch of the same size and modified time.
    let patch = dir.join("work1.patch");
    let signed = fs::read(&patch).unwrap();
    let write = |bytes: &[u8]| write_unnoticed(&patch, bytes);
    let mut tampered = signed.clone();
    *tampered.last_mut().unwrap() ^= 1;
    write(&tampered);
    let why = "step work1 of run live doesn't check out";
    // The start first, while the proof kept is of the patch as it was signed.
    let (status, refused) = boss.post("/api/runs/live/resume", json!({})).await;
    assert_eq!(status, 400, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains(why));
    for read in ["first", "repeat"] {
        let (preview, checked) = verifying(&boss, LIVE).await;
        assert!(preview["refused"].as_str().unwrap().contains(why));
        assert_eq!(checked, 3, "a failed check isn't kept: {read} read");
    }
    write(&signed);
    let (preview, checked) = verifying(&boss, LIVE).await;
    assert_eq!(preview["reused"], json!(["work1", "work2", "work3"]));
    assert_eq!(checked, 3);

    // The key a step's peer is known by is in the record.
    let mut other: Value = serde_json::from_str(&text).unwrap();
    other["peer_ids"]["worker1"] = other["peer_ids"]["worker2"].clone();
    fs::write(&record, other.to_string()).unwrap();
    for read in ["first", "repeat"] {
        let (preview, checked) = verifying(&boss, LIVE).await;
        assert!(preview["refused"].as_str().unwrap().contains(why));
        // Those of the other steps: the first one's signer isn't its peer.
        assert_eq!(checked, 2, "another key: {read} read");
    }
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proof_is_of_the_files_hashed_for_it_not_of_ones_swapped_in_while_it_was_made() {
    use crate::resume::kept::Files;

    let boss = live_boss().await;
    let dir = boss.server.shared.info.profile.runs_dir().join("live");
    let text = fs::read_to_string(dir.join("run.json")).unwrap();
    let mut run: RunRecord = serde_json::from_str(&text).unwrap();
    let patch = dir.join("work1.patch");
    let signed = fs::read(&patch).unwrap();
    let mut tampered = signed.clone();
    *tampered.last_mut().unwrap() ^= 1;

    write_unnoticed(&patch, &tampered);
    let files = Files::of(&dir, &run, &text).unwrap();
    write_unnoticed(&patch, &signed);
    let ((_, checks), proof) = files.prove(&run, &dir);
    let why = checks[0].1.as_ref().unwrap_err().to_string();
    assert!(why.contains("doesn't match the signed patch hash"), "{why}");
    assert!(checks[1..].iter().all(|(_, check)| check.is_ok()));
    assert!(proof.is_none());

    // The Work IQ context a step was sent, too.
    let context = crate::runs::context_path(&dir, "work2");
    let work = crate::plan::WorkRecord {
        sha256: sha256_hex(b"genuine"),
        ..Default::default()
    };
    run.workiq.insert("work2".into(), work);
    fs::write(&context, "another").unwrap();
    let files = Files::of(&dir, &run, &text).unwrap();
    write_unnoticed(&context, b"genuine");
    let ((_, checks), proof) = files.prove(&run, &dir);
    let why = checks[1].1.as_ref().unwrap_err().to_string();
    assert!(why.contains("doesn't have the hash it records"), "{why}");
    assert!(proof.is_none());
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proof_is_of_the_record_read_even_if_it_was_gone_when_the_folder_was_listed() {
    use crate::resume::kept::Files;

    let boss = live_boss().await;
    let dir = boss.server.shared.info.profile.runs_dir().join("live");
    let text = fs::read_to_string(dir.join("run.json")).unwrap();
    let run: RunRecord = serde_json::from_str(&text).unwrap();
    fs::remove_file(dir.join("run.json")).unwrap();
    let files = |record: &str| Files::of(&dir, &run, record).unwrap();
    assert!(files(&text) == files(&text));
    assert!(files(&text) != files(&format!("{text} ")), "another record");
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_opens_no_file_of_an_unrecorded_step_and_nothing_but_regular_files() {
    let boss = live_boss().await;
    let dir = boss.server.shared.info.profile.runs_dir().join("live");
    // Opening it as a file fails, and then no proof is kept.
    fs::create_dir(dir.join("unused.patch")).unwrap();
    assert_eq!(verifying(&boss, LIVE).await.1, 3);
    assert_eq!(verifying(&boss, LIVE).await.1, 0);

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        // Opening a pipe nobody writes to never returns.
        let pipe = |name: &str| {
            let path = std::ffi::CString::new(dir.join(name).as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        };
        let signatures = || {
            let kept = Kept::of(&boss.server.shared.info.profile);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let (report, work) = counted(|| kept.reverified("live", &|_| {}));
                let _ = tx.send(report.map(|_| work.signatures).unwrap());
            });
            rx.recv_timeout(Duration::from_secs(10))
                .expect("no pipe is opened")
        };
        pipe("orphan.patch");
        assert_eq!((signatures(), signatures()), (3, 0));
        fs::remove_file(dir.join("work3.patch")).unwrap();
        pipe("work3.patch");
        assert_eq!((signatures(), signatures()), (3, 3), "no proof is kept");
    }
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_verifies_the_run_again_under_the_start_lock() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    save_live_run(s, &peers);
    let profile = &s.info.profile;
    let squads = s.squads.lock().unwrap().clone();
    let ask = crate::resume::Ask::default();
    let ready = crate::resume::start_with(&s.agent, profile, squads, "live", &ask).unwrap();
    // Changed after the start prepared the run, before it took the lock.
    fs::write(profile.runs_dir().join("live/work1.patch"), "tampered").unwrap();
    let (started, work) = counted(|| crate::ui::plan_runs::start_resumed(s, ready, None));
    let why = started.err().expect("the run isn't started");
    assert!(
        why.contains("step work1 of run live doesn't check out"),
        "{why}"
    );
    assert_eq!(work.signatures, 3);
    let going = fs::read_dir(profile.runs_in_progress_dir());
    assert_eq!(going.map_or(0, Iterator::count), 0, "no run was kept");
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_is_refused_once_a_reused_step_lost_its_record_its_evidence_or_its_patch() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    save_live_run(s, &peers);
    let profile = &s.info.profile;
    let dir = profile.runs_dir().join("live");
    let (record, patch) = (dir.join("run.json"), dir.join("work1.patch"));
    let (text, signed) = (fs::read(&record).unwrap(), fs::read(&patch).unwrap());
    let ready = || {
        let squads = s.squads.lock().unwrap().clone();
        let ask = crate::resume::Ask::default();
        crate::resume::start_with(&s.agent, profile, squads, "live", &ask).unwrap()
    };
    let refused = |ready, what: &str| {
        let started = crate::ui::plan_runs::start_resumed(s, ready, None);
        let why = started.err().expect(what);
        assert!(
            why.contains("step work1 of run live doesn't check out"),
            "{what}: {why}"
        );
    };

    let removed = |run: &mut RunRecord| run.steps.retain(|record| record.step.id != "work1");
    let cleared = |run: &mut RunRecord| {
        let StepState::Done { evidence, .. } = &mut run.steps[0].state else {
            panic!("{:?}", run.steps[0].state);
        };
        assert!(evidence.take().is_some());
    };
    type Change<'a> = (&'a str, &'a dyn Fn(&mut RunRecord));
    let changes: [Change; 2] = [("removed step", &removed), ("cleared evidence", &cleared)];
    for (what, change) in changes {
        let ready = ready();
        let mut run = RunRecord::load(&profile.runs_dir(), "live").unwrap();
        change(&mut run);
        fs::write(&record, serde_json::to_string(&run).unwrap()).unwrap();
        fs::write(&patch, "tampered").unwrap();
        refused(ready, what);
        fs::write(&record, &text).unwrap();
        fs::write(&patch, &signed).unwrap();
    }

    // What is saved checks out, but the patch read for the resume was another one.
    let mut ready = ready();
    let Some(StepState::Done { patch, .. }) = ready.resumed.finished.get_mut("work1") else {
        panic!("work1 is reused");
    };
    *patch = Some("tampered".into());
    refused(ready, "another patch read");
    let going = fs::read_dir(profile.runs_in_progress_dir());
    assert_eq!(going.map_or(0, Iterator::count), 0, "no run was kept");
    boss.agent.shutdown().await;
}

/// What `proofkin runs resume` and an automatic resume without the web UI start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_without_the_web_ui_verifies_the_run_again_as_it_starts() {
    let boss = crate::ui::images::tests::boss().await;
    let s = &boss.server.shared;
    let peers = setup(s).await;
    save_live_run(s, &peers);
    let profile = &s.info.profile;
    let squads = s.squads.lock().unwrap().clone();
    let ask = crate::resume::Ask::default();
    let ready = crate::resume::start_with(&s.agent, profile, squads, "live", &ask).unwrap();
    fs::write(profile.runs_dir().join("live/work1.patch"), "tampered").unwrap();
    let run = ready.run(&s.agent, |step, state| panic!("{step} is {state:?}"));
    let why = run.await.expect_err("the run isn't started").to_string();
    assert!(
        why.contains("step work1 of run live doesn't check out"),
        "{why}"
    );
    let saved = RunRecord::list(&profile.runs_dir()).unwrap();
    assert_eq!(saved.len(), 1, "no run that resumes it was saved");
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_verifies_a_run_whose_preview_kept_its_proof() {
    let boss = live_boss().await;
    let profile = &boss.server.shared.info.profile;
    write_receipt(profile, "older-1", 1);
    verifying(&boss, LIVE).await;
    assert_eq!(verifying(&boss, LIVE).await.1, 0);
    let (id, ask) = (boss.agent.id().to_string(), crate::resume::Ask::default());
    let (started, work) = counted(|| crate::resume::prepare_profile(profile, "live", &id, &ask));
    started.unwrap();
    assert_eq!((work.signatures, work.receipts), (3, 2));
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previews_of_a_run_at_the_same_time_share_one_verification() {
    let boss = live_boss().await;
    let kept = Kept::of(&boss.server.shared.info.profile);
    let ready = std::sync::Barrier::new(4);
    let checked: u64 = std::thread::scope(|scope| {
        let read = || {
            ready.wait();
            let (report, work) = counted(|| kept.reverified("live", &|_| {}));
            let (run, checks) = report.unwrap();
            assert_eq!(checks.len(), 3);
            let verified =
                |state: &StepState| matches!(state, StepState::Done { verified, .. } if *verified);
            assert_eq!(run.steps.iter().filter(|s| verified(&s.state)).count(), 3);
            work.signatures
        };
        let reads = [(); 4].map(|()| scope.spawn(read));
        reads.into_iter().map(|read| read.join().unwrap()).sum()
    });
    assert_eq!(checked, 3);
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proofs_are_kept_of_only_the_runs_previewed_last() {
    use crate::resume::kept::MAX_PROOFS;

    let boss = live_boss().await;
    let profile = &boss.server.shared.info.profile;
    let dir = profile.runs_dir();
    let mut run = RunRecord::load(&dir, "live").unwrap();
    let kept = Kept::of(profile);
    let signatures = |id: &str| {
        counted(|| kept.reverified(id, &|_| {}).unwrap())
            .1
            .signatures
    };
    for n in 0..=MAX_PROOFS {
        run.id = format!("run-{n}");
        run.save(&dir).unwrap();
        assert_eq!(signatures(&run.id), 3);
    }
    assert_eq!(kept.proofs(), MAX_PROOFS);
    assert_eq!(signatures("run-1"), 0);
    assert_eq!(signatures("run-0"), 3, "asked for longest ago");
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_follows_receipts_saved_changed_and_removed_since_it_was_prepared() {
    let boss = live_boss().await;
    let s = &boss.server.shared;
    let profile = &s.info.profile;
    for n in 1..=3 {
        write_receipt(profile, &format!("older-{n}"), n);
    }
    prepare_previews(s);
    let pull = async || {
        let (preview, _, parts) = measured(&boss, LIVE).await;
        let pull = preview["failed"][0]["pull_request"].clone();
        (pull, parts["receipts"].1.receipts)
    };
    let own = HISTORY + 1;
    assert_eq!(pull().await, (json!(own), 1));
    write_receipt(profile, "live", own + 1);
    assert_eq!(pull().await, (json!(own + 1), 2), "the later one");
    let receipt = |n: usize| profile.pull_retries_dir().join(format!("{n}.json"));
    fs::remove_file(receipt(own)).unwrap();
    fs::remove_file(receipt(own + 1)).unwrap();
    assert_eq!(pull().await, (Value::Null, 0));
    write_receipt(profile, "live", 2);
    assert_eq!(pull().await, (json!(2), 1), "it was another run's");

    // One that can't be read may be this run's, each time.
    fs::write(receipt(3), "{").unwrap();
    for _ in 0..2 {
        let (_, preview) = boss.get(LIVE).await;
        assert!(preview["refused"].as_str().unwrap().contains("3.json"));
    }
    boss.agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preview_before_a_restarted_boss_prepared_any_reads_no_other_runs_saved_receipts() {
    let boss = live_boss().await;
    let s = &boss.server.shared;
    let profile = &s.info.profile;
    for n in 1..=5 {
        write_receipt(profile, &format!("older-{n}"), n);
    }
    prepare_previews(s);
    // A boss that just restarted, before it has prepared anything.
    let restarted = async || {
        Kept::forget(profile);
        let (preview, _, parts) = measured(&boss, LIVE).await;
        assert!(!Kept::of(profile).settled(), "nothing was prepared");
        let pull = preview["failed"][0]["pull_request"].clone();
        (pull, parts["receipts"].1.receipts)
    };
    let own = HISTORY + 1;
    assert_eq!(restarted().await, (json!(own), 1), "only the run's own");
    write_receipt(profile, "older-6", 6);
    write_receipt(profile, "live", own + 1);
    let newest = json!(own + 1);
    assert_eq!(restarted().await, (newest.clone(), 3), "and those since");
    // One that can't be read costs the time to read the receipts again, nothing else.
    fs::write(profile.pull_routes_path(), "[{").unwrap();
    assert_eq!(restarted().await, (newest.clone(), 8));
    write_receipt(profile, "older-7", 7);
    prepare_previews(s);
    assert_eq!(restarted().await, (newest, 2), "saved again");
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
    let preflights = times.keys().filter(|part| part.starts_with("preflight"));
    assert_eq!(preflights.count(), 0, "{times:?}");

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
