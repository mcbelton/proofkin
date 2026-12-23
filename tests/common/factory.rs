use proofkin::evidence::{Evidence, EvidenceKind};
use proofkin::factory::FactoryStore;
use proofkin::factory::adversarial::{self, Seeds};
use proofkin::factory::blueprint::Blueprint;
use proofkin::factory::report::{EvalRun, EvalState, Evaluation, Gate, RunState, Thresholds};
use proofkin::factory::routing::Route;
use proofkin::factory::runner;
use proofkin::{Provider, SecretKey};

/// A passed evaluation of `build` of `bp`, every run done and signed by an evaluation worker,
/// the report signed by the owner (`key`): what `proofkin factory evaluate` keeps.
pub(crate) fn passed(
    store: &FactoryStore,
    bp: &Blueprint,
    build: &str,
    key: &SecretKey,
    n: u32,
) -> Evaluation {
    let worker = SecretKey::generate();
    let seeds = Seeds::new();
    let cases = runner::cases(bp, &seeds, &store.evaluation_dir());
    let repetitions = bp.evals.repetitions();
    let mut e = Evaluation {
        id: format!("ev-20261124-0915{n:02}-{}", bp.name),
        agent: bp.name.clone(),
        build: build.into(),
        state: EvalState::Running,
        started: "2026-11-24T09:15:00Z".into(),
        finished: None,
        by: "boss".into(),
        worker: "boss-eval".into(),
        worker_id: worker.public().to_string(),
        candidates: vec![Route {
            provider: Provider::Codex,
            model: Some("gpt-5".into()),
            effort: None,
        }],
        repetitions,
        adversarial: adversarial::VERSION.into(),
        seeds: seeds.clone(),
        thresholds: Thresholds::of(bp),
        prefer: bp.model.prefer,
        runs: (1..=repetitions)
            .flat_map(|n| cases.iter().map(move |c| EvalRun::new(0, &c.id, n)))
            .collect(),
        cases,
        results: Vec::new(),
        gate: Gate::default(),
        recommended: None,
        error: None,
        canary: None,
        signer: String::new(),
        signer_id: String::new(),
        signature: String::new(),
    };
    for (i, run) in e.runs.iter_mut().enumerate() {
        let output = format!("ok, run {i}");
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            "boss-eval",
            worker.public(),
            key.public(),
            i as u64,
        );
        evidence.attempts = 1;
        run.state = RunState::Done;
        run.passed = true;
        run.secs = 5.0;
        run.attempts = 1;
        run.task_id = Some(i as u64);
        run.finished = Some("2026-11-24T09:20:00Z".into());
        run.evidence = Some(evidence.sign(&output, &worker));
        run.keep_output(&output, &seeds);
    }
    e.finish(&[Some(1.0)], None);
    assert_eq!(e.state, EvalState::Passed, "{:?}", e.gate);
    e.sign("boss", key);
    store.save_evaluation(&e).unwrap();
    e
}
