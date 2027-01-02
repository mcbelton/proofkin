//! Helpers the tests of the plan's modules share.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use super::placement::choose_peer;
use super::{Plan, SquadStore, Step, StepState};
use crate::agent::{Agent, PeerInfo};
use crate::check_history::CheckHistory;
use crate::llm::{Access, Provider};
use crate::runs::RunRecord;
use crate::shares::ShareInfo;
use crate::test_peers::TestPeers;

pub(super) fn any_peer(name: &str, providers: Vec<Provider>, shares: &[&str]) -> PeerInfo {
    PeerInfo {
        name: name.into(),
        version: None,
        id: iroh::SecretKey::generate().public(),
        capabilities: providers,
        shares: shares
            .iter()
            .map(|s| ShareInfo {
                name: (*s).into(),
                access: Access::WorkspaceWrite,
                ..Default::default()
            })
            .collect(),
        owner: None,
        role: None,
        agent: None,
        load: None,
        paused: false,
        can_control: false,
        control_scope: Default::default(),
        availability: Default::default(),
        machine: None,
        models: Default::default(),
        offers: Default::default(),
        refusals: Vec::new(),
    }
}

/// Peers `names`, each sharing folder "app" with worktrees and edit access, as `apply=`
/// needs.
pub(super) fn worktree_peers(names: &[&str]) -> Vec<PeerInfo> {
    let mut peers: Vec<PeerInfo> = names
        .iter()
        .map(|name| any_peer(name, vec![Provider::Copilot], &["app"]))
        .collect();
    for peer in &mut peers {
        peer.shares[0].worktrees = true;
    }
    peers
}

/// Peers `names`, each sharing folders "app" and "web" with checks lint and test and full
/// access, as `verify=` with them needs.
pub(super) fn checked_peers(names: &[&str]) -> Vec<PeerInfo> {
    let mut peers: Vec<PeerInfo> = names
        .iter()
        .map(|name| any_peer(name, vec![Provider::Copilot], &["app", "web"]))
        .collect();
    for share in peers.iter_mut().flat_map(|p| &mut p.shares) {
        share.access = Access::Full;
        share.checks = vec!["lint".into(), "test".into()];
    }
    peers
}

/// The member [`choose_peer`] picks for `step` when `busy` says how busy members are,
/// and why, as its choice says.
pub(super) fn learned(
    step: &Step,
    peers: &[PeerInfo],
    squads: &SquadStore,
    history: &CheckHistory,
    busy: &[(&str, usize)],
) -> (String, Option<String>) {
    let busy = busy.iter().map(|&(name, n)| (name.to_owned(), n)).collect();
    let choice = choose_peer(step, peers, squads, &busy, None, history).unwrap();
    (choice.peer.name, choice.why)
}

/// A report from an agent on machine `id`, with `memory` available of total and `disk`
/// free of total (in GiB), and its processors `cpu` percent busy.
pub(super) fn machine_with(
    id: &str,
    memory: (u64, u64),
    disk: (u64, u64),
    cpu: u32,
) -> crate::protocol::MachineInfo {
    use crate::protocol::{DiskSpace, MachineInfo, MachineResources};
    const GIB: u64 = 1 << 30;
    MachineInfo {
        id: id.into(),
        tasks_running: 0,
        checks_running: 0,
        checks_waiting: 0,
        resources: Some(MachineResources {
            processors: Some(8),
            cpu_percent: Some(cpu),
            memory_total: Some(memory.1 * GIB),
            memory_available: Some(memory.0 * GIB),
            home_disk: Some(DiskSpace {
                free: disk.0 * GIB,
                total: disk.1 * GIB,
            }),
            worktree_disks: Vec::new(),
            worktrees_size: None,
            session_logs_size: None,
        }),
        task_budget: None,
        check_slots: None,
        limits: Default::default(),
        owner: None,
        host: None,
        guests: Vec::new(),
        moved: None,
        joined_from: None,
        budgets: Default::default(),
    }
}

/// The Rust toolchain a peer reports for a folder: `rustc` 1.93.1 where the folder needs
/// 1.94 (`meets` false, all its Cargo checks `failing`), or without `missing`.
pub(super) fn rust_toolchain(
    meets: Option<bool>,
    missing: &[&str],
    failing: &[&str],
) -> crate::protocol::ShareToolchain {
    crate::protocol::ShareToolchain {
        rustc: Some("1.93.1".into()),
        pinned: None,
        source: crate::protocol::ToolchainOrigin::Default,
        rust_version: meets.map(|_| "1.94".into()),
        meets,
        missing: missing.iter().map(|m| m.to_string()).collect(),
        failing: failing.iter().map(|c| c.to_string()).collect(),
    }
}

/// What a peer reports of a folder's pnpm when it isn't installed and the test check
/// needs it.
pub(super) fn missing_pnpm() -> crate::protocol::ShareTool {
    crate::protocol::ShareTool {
        tool: "pnpm".into(),
        fix: Some("corepack enable pnpm".into()),
        failing: vec!["test".into()],
        ..Default::default()
    }
}

pub(super) fn step_labels(plan: &Plan, id: &str) -> Option<Vec<String>> {
    plan.steps.iter().find(|s| s.id == id).unwrap().m365.clone()
}

/// A boss that allowlists stand-in peer `peer` (see [`crate::test_peers`]), which shares
/// folder "app" and serves Copilot, connected to it: `peer`'s own lines go in its entry.
pub(crate) async fn boss_with(peer: &str) -> Agent {
    use crate::agent::{AgentConfig, Network};
    let peers = stand_in(peer);
    let mut config = AgentConfig::new("boss", iroh::SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    for trusted in peers.trusted().unwrap() {
        config.trust.allow(trusted);
    }
    let (agent, _events) = Agent::bind(config).await.unwrap();
    join(&agent, &peers).await;
    agent
}

/// The stand-in peer `peer` describes (see [`crate::test_peers`]).
pub(crate) fn stand_in(peer: &str) -> TestPeers {
    TestPeers::parse(&format!(r#"{{ "peers": [{peer}] }}"#)).unwrap()
}

/// Connects the [`stand_in`] `peers`, which `agent` allowlists, to it.
pub(crate) async fn join(agent: &Agent, peers: &TestPeers) {
    peers.connect(agent).await.unwrap();
    let name = &peers.peers[0].name;
    tokio::time::timeout(Duration::from_secs(60), async {
        while !agent
            .peers()
            .iter()
            .any(|p| &p.name == name && p.load.is_some())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the stand-in connects and says how busy it is");
}

/// Stand-in peer `w`, which bumps a protected repository's version and commits nothing, so
/// that no pull request of it reaches GitHub (#4742).
pub(crate) const BUMPER: &str = r#"{
    "name": "w", "trust": { "own": true },
    "hello": { "capabilities": ["copilot"],
               "shares": [{ "name": "app", "repo": "mcbelton/proofkin",
                            "access": "workspace-write", "worktrees": true,
                            "pull_requests": true }] },
    "messages": [{ "type": "load", "running": 0, "queued": 0, "slots": 2 }],
    "steps": { "bump": { "result": { "output": "bumped" } } } }"#;

/// The plan of a release's bump on [`BUMPER`].
pub(crate) const BUMP: &str = "track: off\nretro: off\nbump @w:app Bump\n\
                               ship after bump pr @w:app Ship";

/// Why [`BUMP`]'s pull request stops at the release gate, and past it.
pub(crate) const BUMP_REFUSED: &str = "releases of mcbelton/proofkin are protected";
pub(crate) const BUMP_EMPTY: &str = "there is nothing to open a pull request with";

/// [`BUMP`] as run-1 of the boss `boss` in `runs`, which stopped with its member and which
/// `via` had started.
pub(crate) fn stopped_bump(runs: &Path, boss: &str, via: Option<&str>) {
    let stopped = StepState::failed(Some("w".into()), "w stopped".into());
    let skipped = StepState::Skipped {
        reason: "step bump did not succeed".into(),
    };
    let states = BTreeMap::from([("bump".into(), stopped), ("ship".into(), skipped)]);
    let plan = Plan::parse(BUMP).unwrap();
    let mut run = RunRecord::new("boss", boss, BUMP, &plan, &states, 0);
    run.id = "run-1".into();
    run.via = via.map(Into::into);
    run.save(runs).unwrap();
}

/// Why [`BUMP`]'s pull request step failed in `run`.
pub(crate) fn why_not_shipped(run: &RunRecord) -> &str {
    let ship = run.steps.iter().find(|s| s.step.id == "ship").unwrap();
    match &ship.state {
        StepState::Failed { error, .. } => error,
        state => panic!("{state:?}"),
    }
}

/// Keeps in `trust` that the allowlisted peer `id`'s hello told it is on a machine that is
/// `management` (#2311), as the boss keeps it.
pub(crate) fn told_machine(
    trust: &mut crate::trust::TrustStore,
    id: &iroh::EndpointId,
    management: crate::device::Management,
) {
    use crate::device::{DeviceFact, Facts, Source};
    let facts = Facts {
        device: Some(DeviceFact {
            management,
            source: Source::Found,
        }),
        devbox: None,
    };
    trust.remember_device(id, facts);
    assert_eq!(trust.management_by_id(id), management, "allowlisted");
}

/// An allowlist of peers `names`, each with a new id, whose hellos told their machines are the
/// `Management` beside them (#2311), and their ids.
pub(super) fn told_machines(
    names: &[(&str, crate::device::Management)],
) -> (crate::trust::TrustStore, Vec<iroh::EndpointId>) {
    let mut trust = crate::trust::TrustStore::default();
    let mut ids = Vec::new();
    for (name, management) in names {
        let id = iroh::SecretKey::generate().public();
        let entry = serde_json::json!({ "name": name, "id": id });
        trust.peers.push(serde_json::from_value(entry).unwrap());
        told_machine(&mut trust, &id, *management);
        ids.push(id);
    }
    (trust, ids)
}
