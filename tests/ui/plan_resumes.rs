// The tests of a stopped or failed plan's work going on: resumed by the boss or the owner,
// queued, or tried again in its run.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

struct StoppingProvider;

#[async_trait]
impl Executor for StoppingProvider {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _task: &LlmTask, _ctx: &TaskContext) -> anyhow::Result<Ran> {
        anyhow::bail!("the provider is unavailable")
    }
}

async fn advance_resume_wait(seconds: u64) {
    // Keep clocks real for the network I/O; only advance the boss's retry timer here.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(seconds)).await;
    tokio::time::resume();
}

/// The boss resumes a run whose squad step's only member stopped it as a machine stop (its
/// model's run stopped), on another member once one is available, and both runs link. (A
/// member that stops on purpose leaves the step waiting at the boss for another instead,
/// #1309.)
#[tokio::test]
async fn the_boss_resumes_after_a_squad_peer_stops_and_both_runs_link() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (original, mut events) = auto_resume_worker(
        &profile,
        "original",
        SecretKey::generate(),
        StoppingProvider,
    )
    .await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "original", &original).await;
    // The pinned first result is signed; only the squad step gets a task again.
    auto_resume_plan(&page, "first approve @me Ready?\nwork #any:app hang").await;
    let signoff = open_signoff(&page).await;
    let answer = page
        .call("POST", &signoff, Some(json!({ "approved": true })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    tokio::time::timeout(wait(), async {
        while let Some(event) = events.recv().await {
            if matches!(event, proofkin::Event::TaskReceived { .. }) {
                return;
            }
        }
        panic!("the original peer did not start its squad step");
    })
    .await
    .expect("the original peer started its squad step");
    let runs = saved_resume_run(&page, 1).await;
    original.shutdown().await;
    let id = runs[0]["id"].as_str().unwrap();
    let earlier = RunRecord::load(&profile.runs_dir(), id).unwrap();

    let works = Gated {
        gates: Default::default(),
        started: Default::default(),
        ended: Default::default(),
        stopped: Default::default(),
    };
    let (replacement, _) =
        auto_resume_worker(&profile, "replacement", SecretKey::generate(), works).await;
    let replacement_profile = Profile::open_in(home.path(), "replacement").unwrap();
    replacement.set_paused(&replacement_profile, true).unwrap();
    connect_resume_worker(&page, "replacement", &replacement).await;
    wait_until("the replacement reports its pause", || {
        page.agent
            .peers()
            .iter()
            .any(|peer| peer.id == replacement.id() && peer.load.is_some_and(|load| load.paused))
    })
    .await;
    advance_resume_wait(4 * 60).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert!(
        !resume_feed(&page)
            .await
            .iter()
            .any(|line| line.starts_with("resumed run "))
    );

    advance_resume_wait(61).await;
    let pending = profile.runs_dir().join(id).join("auto-resume.pending");
    assert!(
        pending.is_file(),
        "automatic resume waits for the paused member"
    );
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    replacement.set_paused(&replacement_profile, false).unwrap();

    let runs = saved_resume_run(&page, 2).await;
    let next = runs.iter().find(|r| r["resumes"] == id).unwrap();
    let next_id = next["id"].as_str().unwrap();
    let next_record = RunRecord::load(&profile.runs_dir(), next_id).unwrap();
    assert_eq!(next_record.steps[0].state, earlier.steps[0].state);
    assert_eq!(next_record.summary().steps_done, 2);
    assert_eq!(
        next_record.steps[1].step.target,
        earlier.steps[1].step.target
    );
    assert!(
        matches!(&next_record.steps[1].state, proofkin::plan::StepState::Done { peer, .. } if peer == "replacement")
    );
    let source = runs.iter().find(|r| r["id"] == id).unwrap();
    assert_eq!(source["resumed_by"], json!([next_id]));
    let message = next_record.automatic_resume.unwrap().message;
    assert!(message.starts_with(&format!(
        "resumed run {id} automatically: work stopped on original: "
    )));
    assert!(message.ends_with("; try 1 of 2"));
    assert!(resume_feed(&page).await.contains(&message));
    let details = page
        .call("GET", &format!("/api/runs/{next_id}"), None)
        .await
        .json();
    assert!(details["report"].as_str().unwrap().contains(&message));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    replacement.shutdown().await;
}

#[tokio::test]
async fn the_boss_does_not_resume_checks_that_failed_all_attempts() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) = auto_resume_worker(&profile, "worker", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "check @worker:app verify=broken attempts=2 Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let run = RunRecord::load(&profile.runs_dir(), id).unwrap();
    assert!(
        matches!(
            &run.steps[0].state,
            StepState::Failed { machine_stop: None, evidence: Some(e), .. }
                if e.attempts == 2 && !e.checks_passed()
        ),
        "{run:?}"
    );
    assert!(
        !profile
            .runs_dir()
            .join(id)
            .join("auto-resume.pending")
            .exists()
    );
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert!(
        !resume_feed(&page)
            .await
            .iter()
            .any(|line| line.starts_with("resumed run "))
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn the_third_machine_stop_needs_the_owner_after_two_automatic_resumes() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let mut source = runs[0]["id"].as_str().unwrap().to_owned();
    for (count, delay) in [(2, 5), (3, 20)] {
        advance_resume_wait((delay - 1) * 60).await;
        assert_eq!(saved_resume_run(&page, count - 1).await.len(), count - 1);
        advance_resume_wait(61).await;
        let runs = saved_resume_run(&page, count).await;
        let next = runs.iter().find(|r| r["resumes"] == source).unwrap();
        source = next["id"].as_str().unwrap().to_owned();
        let run = RunRecord::load(&profile.runs_dir(), &source).unwrap();
        assert_eq!(run.automatic_resume.unwrap().try_number, count - 1);
    }
    let feed = resume_feed(&page).await;
    assert!(
        feed.iter()
            .any(|line| line.starts_with(&format!("run {source} needs the owner:")))
    );
    advance_resume_wait(1201).await;
    assert_eq!(saved_resume_run(&page, 3).await.len(), 3);
    assert!(
        !profile
            .runs_dir()
            .join(source)
            .join("auto-resume.pending")
            .exists()
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn plan_and_owner_opt_outs_leave_machine_stops_for_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    let setting = "/api/plans/auto-resume";
    assert_eq!(
        page.call("GET", setting, None).await.json(),
        json!({ "enabled": true })
    );
    auto_resume_plan(&page, "resume: off\nwork @worker:app Do it").await;
    saved_resume_run(&page, 1).await;
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);

    let answer = page
        .call("PUT", setting, Some(json!({ "enabled": false })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(profile.reload().unwrap().config.auto_resume_off);
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 2).await;
    for run in &runs {
        let id = run["id"].as_str().unwrap();
        assert!(
            !profile
                .runs_dir()
                .join(id)
                .join("auto-resume.pending")
                .exists()
        );
        let preview = page
            .call("GET", &format!("/api/runs/{id}/resume-preview"), None)
            .await
            .json();
        assert_eq!(preview["runs"], json!(["work"]));
    }
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 2).await.len(), 2);
    assert!(
        !resume_feed(&page)
            .await
            .iter()
            .any(|line| line.starts_with("resumed run "))
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn taking_a_peer_offline_now_stops_its_step_and_auto_resumes_after_online() {
    use proofkin::protocol::ControlStatus;

    struct FirstCallWaits {
        started: Arc<Semaphore>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl Executor for FirstCallWaits {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
            if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                self.started.add_permits(1);
                std::future::pending().await
            } else {
                Ok(Ran::new("ran after Online", None))
            }
        }
    }

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let worker_profile = Profile::open_in(home.path(), "worker").unwrap();
    let started = Arc::new(Semaphore::new(0));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let mut grant = signoff_peer_with("boss", profile.identity().unwrap().public(), Access::Full);
    grant.can_control = true;
    worker_profile
        .update_trust(|trust| {
            trust.allow(grant.clone());
            Ok(())
        })
        .unwrap();
    config.trust.allow(grant);
    config.pause_profile = Some(worker_profile);
    config.executor = Some(Arc::new(FirstCallWaits {
        started: started.clone(),
        calls: calls.clone(),
    }));
    let folder = home.path().join("app");
    std::fs::create_dir_all(&folder).unwrap();
    config
        .shares
        .add_with("app", &folder, Access::Full, Default::default(), false)
        .unwrap();
    let (worker, _worker_events) = Agent::bind(config).await.unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    tokio::time::timeout(wait(), started.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();

    let path = format!("/api/peers/{}/control", worker.id());
    let answer = page
        .call(
            "POST",
            &path,
            Some(json!({"state": "offline", "now": true})),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        serde_json::from_value::<ControlStatus>(answer.json()).unwrap(),
        ControlStatus::Applied
    );
    assert!(worker.standby());
    let listed = saved_resume_run(&page, 1).await;
    let run = listed[0]["id"].as_str().unwrap();
    let ticket = profile.runs_dir().join(run).join("auto-resume.pending");
    assert!(ticket.is_file());
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let answer = page
        .call("POST", &path, Some(json!({"state": "online"})))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let runs = saved_resume_run(&page, 2).await;
    let resumed = runs.iter().find(|r| r["resumes"] == run).unwrap();
    assert_eq!(resumed["steps_done"], 1);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let feed = resume_feed(&page).await;
    assert!(feed.iter().any(|text| text == "worker went offline"));
    assert!(feed.iter().any(|text| text == "worker went online"));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn standby_stops_the_agents_own_run_until_it_comes_online() {
    use proofkin::protocol::{ControlState, ControlStatus};

    let mut config = AgentConfig::new("controller", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (controller, _events) = Agent::bind(config).await.unwrap();
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let mut grant = signoff_peer("controller", controller.id());
    grant.can_control = true;
    profile
        .update_trust(|trust| {
            trust.allow(grant.clone());
            Ok(())
        })
        .unwrap();
    let (page, server) = signoff_page_with_config(profile.clone(), None, None, |config| {
        config.pause_profile = Some(profile.clone());
        config.trust.allow(grant);
    })
    .await;
    controller.allow(signoff_peer("boss", page.agent.id()));
    controller.connect(page.agent.addr()).await.unwrap();
    wait_until("the controller can control the boss", || {
        controller.peers().iter().any(|peer| peer.can_control)
    })
    .await;
    auto_resume_plan(&page, "review approve @me Review this").await;
    let first = open_signoff(&page).await;
    wait_until("the confirmation can name the sign-off step", || {
        controller.peers().iter().any(|peer| {
            peer.availability
                .steps
                .iter()
                .any(|step| step == "Plan step review")
        })
    })
    .await;
    assert_eq!(
        controller
            .request_peer_control("boss", ControlState::Offline, true)
            .await
            .unwrap(),
        ControlStatus::Applied
    );
    let runs = saved_resume_run(&page, 1).await;
    let run = runs[0]["id"].as_str().unwrap();
    let state = page.call("GET", "/api/state", None).await.json();
    assert!(state["approvals"].as_array().unwrap().is_empty());
    let ticket = profile.runs_dir().join(run).join("auto-resume.pending");
    assert!(ticket.is_file());
    advance_resume_wait(301).await;
    assert!(ticket.is_file(), "automatic retry must wait for this agent");

    assert_eq!(
        controller
            .request_peer_control("boss", ControlState::Online, false)
            .await
            .unwrap(),
        ControlStatus::Applied
    );
    let next = open_signoff(&page).await;
    assert_ne!(first, next);
    let response = page
        .call(
            "POST",
            &next,
            Some(json!({ "approved": true, "note": "looks good" })),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let runs = saved_resume_run(&page, 2).await;
    assert!(
        runs.iter()
            .any(|r| r["resumes"] == run && r["steps_done"] == 1)
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    controller.shutdown().await;
}

#[tokio::test]
async fn a_pending_automatic_resume_survives_a_restart_and_waits_for_its_named_peer() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let key = SecretKey::generate();
    let (worker, _) = auto_resume_worker(&profile, "worker", key.clone(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let listed = saved_resume_run(&page, 1).await;
    let id = listed[0]["id"].as_str().unwrap();
    let ticket = profile.runs_dir().join(id).join("auto-resume.pending");
    assert!(ticket.is_file());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;

    let (page, server) = signoff_page(profile.clone(), None).await;
    advance_resume_wait(301).await;
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    assert!(ticket.is_file(), "the boss is waiting for its named peer");
    let (worker, _) = auto_resume_worker(&profile, "worker", key, Echo).await;
    connect_resume_worker(&page, "worker", &worker).await;
    let runs = saved_resume_run(&page, 2).await;
    let resumed = runs.iter().find(|r| r["resumes"] == id).unwrap();
    assert_eq!(resumed["steps_done"], 1);
    assert!(!ticket.exists());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_named_peer_still_away_after_an_hour_needs_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let ticket = profile.runs_dir().join(id).join("auto-resume.pending");
    worker.shutdown().await;
    wait_until("the worker went away", || page.agent.peers().is_empty()).await;
    advance_resume_wait(59 * 60).await;
    assert!(ticket.is_file());
    advance_resume_wait(61).await;
    wait_until("the retry expired", || !ticket.exists()).await;
    let feed = resume_feed(&page).await;
    assert!(feed.iter().any(|line| {
        line.starts_with(&format!("run {id} needs the owner:"))
            && line.contains("worker did not connect again within an hour")
    }));
    assert_eq!(saved_resume_run(&page, 1).await.len(), 1);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// GET /api/state lists each pending automatic resume (its run, when it is due, which try of
/// how many, and why the run stopped) and, for each run resumed or resuming, what it resumes
/// and what resumed it. A manual resume taking over an automatic one that waits for its named
/// peer makes the only resume: the state lists no pending resume, and once the hour has
/// passed the boss has neither resumed the run again nor asked for its owner.
#[tokio::test]
async fn a_manual_resume_takes_over_a_pending_automatic_one_the_state_lists() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (other, _) = auto_resume_worker(&profile, "other", SecretKey::generate(), Echo).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    connect_resume_worker(&page, "other", &other).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let runs = saved_resume_run(&page, 1).await;
    let id = runs[0]["id"].as_str().unwrap().to_owned();
    let run = RunRecord::load(&profile.runs_dir(), &id).unwrap();
    let state = page.call("GET", "/api/state", None).await.json();
    let pending = state["auto_resumes"].as_array().unwrap();
    assert_eq!(pending.len(), 1, "{state}");
    assert_eq!(pending[0]["run"], id.as_str());
    assert_eq!(pending[0]["due_unix"], run.finished_unix + 5 * 60);
    assert_eq!(pending[0]["try_number"], 1);
    assert_eq!(pending[0]["tries"], 2);
    let reason = pending[0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("work stopped on worker: "), "{reason}");
    assert_eq!(state["run_links"], json!([]), "{state}");

    worker.shutdown().await;
    wait_until("the worker went away", || {
        !page.agent.peers().iter().any(|peer| peer.id == worker.id())
    })
    .await;
    advance_resume_wait(301).await;
    let ticket = profile.runs_dir().join(&id).join("auto-resume.pending");
    assert!(ticket.is_file(), "the automatic resume waits for worker");
    let resumed = page
        .call(
            "POST",
            &format!("/api/runs/{id}/resume"),
            Some(json!({ "steps": { "work": { "how": "again", "on": "@other:app" } } })),
        )
        .await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    let next = resumed.json()["run"].as_str().unwrap().to_owned();
    assert!(!ticket.exists());
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["auto_resumes"], json!([]), "{state}");
    let links = json!([
        { "id": next, "resumes": id },
        { "id": id, "resumed_by": [next] },
    ]);
    assert_eq!(state["run_links"], links, "{state}");
    let runs = saved_resume_run(&page, 2).await;
    let moved = runs.iter().find(|r| r["resumes"] == id.as_str()).unwrap();
    assert_eq!(moved["id"], next.as_str());
    assert_eq!(moved["steps_done"], 1);

    advance_resume_wait(60 * 60).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(saved_resume_run(&page, 2).await.len(), 2);
    let feed = resume_feed(&page).await;
    assert!(
        !feed.iter().any(|line| line.starts_with("resumed run ")
            || line.starts_with(&format!("run {id} needs the owner"))),
        "{feed:?}"
    );
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["auto_resumes"], json!([]), "{state}");
    assert_eq!(state["run_links"], links, "{state}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    other.shutdown().await;
}

/// A provider whose model `fake-old` gives up on every task, and whose others do it.
struct OldModelGivesUp;

#[async_trait]
impl Executor for OldModelGivesUp {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
        if task.model.as_deref() == Some("fake-old") {
            anyhow::bail!("this is too hard")
        }
        Ok(Ran::new("done", task.model.clone()).with_effort(task.effort.clone()))
    }
}

/// Issue #3830: `POST /api/runs/{id}/resume` runs a failed step again on the model and at the
/// effort it gives, and so a step after it that it names, even one that starts after the boss
/// restarted. A model or effort the worker doesn't allow is refused with 400, naming the step
/// and the model, and the run can still be resumed.
#[tokio::test]
async fn the_api_resumes_a_failed_step_on_another_model_and_effort_and_a_restart_keeps_them() {
    use proofkin::models::{set_allowed, set_efforts};
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _worker_events) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), OldModelGivesUp).await;
    let mut models = worker.models();
    let allowed = ["fake-old".to_owned(), "fake-new".to_owned()];
    set_allowed(&mut models, Provider::Copilot, &allowed).unwrap();
    let efforts = ["low".to_owned(), "high".to_owned()];
    set_efforts(&mut models, Provider::Copilot, &efforts).unwrap();
    worker.set_models(models);
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(
        &page,
        "resume: off\nmodel: fake-old\neffort: low\nwork @worker:app Do it\n\
         ok after work approve @me Fine?\ndocs after ok @worker:app Write the docs",
    )
    .await;
    let first = saved_resume_run(&page, 1).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/api/runs/{first}/resume");
    for (given, why) in [
        (
            json!({ "how": "again", "model": "fake-other" }),
            "step work: model=fake-other would be refused for copilot: worker allows only \
             fake-old, fake-new",
        ),
        (
            json!({ "how": "again", "effort": "max" }),
            "step work: effort=max with model=fake-old would be refused for copilot: worker \
             allows only low, high",
        ),
    ] {
        let ask = json!({ "steps": { "work": given } });
        let refused = page.call("POST", &path, Some(ask)).await;
        assert_eq!(refused.status, 400, "{}", refused.body);
        assert_eq!(
            refused.json()["error"],
            format!("run {first} was not resumed: {why}")
        );
    }

    let again = json!({ "how": "again", "model": "fake-new", "effort": "high" });
    let ask = json!({ "steps": { "work": again, "docs": again } });
    let resumed = page.call("POST", &path, Some(ask)).await;
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    open_signoff(&page).await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();

    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    let signoff = open_signoff(&page).await;
    let approved = page
        .call("POST", &signoff, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let runs = saved_resume_run(&page, 2).await;
    let next = runs.iter().find(|r| r["resumes"] == first.as_str());
    let next = next.unwrap()["id"].as_str().unwrap();
    let next = RunRecord::load(&profile.runs_dir(), next).unwrap();
    for id in ["work", "docs"] {
        let ran = next.steps.iter().find(|s| s.step.id == id).unwrap();
        assert_eq!(ran.state.model(), Some("fake-new (high reasoning)"), "{id}");
        assert_eq!(ran.step.model.as_deref(), Some("fake-new"), "{id}");
        assert_eq!(ran.step.effort.as_deref(), Some("high"), "{id}");
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// Fails as a stopped provider does until its provider is back, then does the work.
struct ProviderBackLater(Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
impl Executor for ProviderBackLater {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
        if self.0.load(Ordering::SeqCst) {
            Ok(Ran::new("done once the provider was back", None))
        } else {
            anyhow::bail!("the provider is unavailable")
        }
    }
}

/// A boss's run whose step `work` failed at `worker` while its independent sign-off `review`
/// still waits for the owner (#2961).
struct QueuedResumeRun {
    _home: tempfile::TempDir,
    profile: Profile,
    page: ChatPage,
    server: ui::UiServer,
    worker: Agent,
    /// Whether the worker's provider is back.
    back: Arc<std::sync::atomic::AtomicBool>,
    plan: Value,
    id: String,
}

impl QueuedResumeRun {
    async fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let back = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let provider = ProviderBackLater(back.clone());
        let (worker, _) =
            auto_resume_worker(&profile, "worker", SecretKey::generate(), provider).await;
        let (page, server) = signoff_page(profile.clone(), None).await;
        connect_resume_worker(&page, "worker", &worker).await;
        let text = "retro: off\nwork @worker:app Do it\nreview approve @me Review this";
        let plan = page
            .call("POST", "/api/plans", Some(json!({ "text": text })))
            .await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let plan = plan.json();
        let progress = profile
            .runs_in_progress_dir()
            .join(format!("{}.json", plan["plan"]));
        let kept = || {
            std::fs::read(&progress)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_default()
        };
        wait_until("work failed while the run goes on", || {
            kept()["finished"]["work"]["status"] == "failed"
        })
        .await;
        open_signoff(&page).await;
        let id = kept()["run_id"].as_str().unwrap().to_owned();
        Self {
            _home: home,
            profile,
            page,
            server,
            worker,
            back,
            plan,
            id,
        }
    }

    fn path(&self) -> String {
        format!("/api/runs/{}/queued-resume", self.id)
    }

    fn stored(&self) -> std::path::PathBuf {
        self.profile
            .runs_dir()
            .join(&self.id)
            .join("queued-resume.json")
    }

    fn ticket(&self) -> std::path::PathBuf {
        self.profile
            .runs_dir()
            .join(&self.id)
            .join("auto-resume.pending")
    }

    async fn queue(&self, ask: Value) -> Response {
        self.page.call("POST", &self.path(), Some(ask)).await
    }

    async fn approve_review(&self) {
        let review = open_signoff(&self.page).await;
        let approved = self
            .page
            .call("POST", &review, Some(json!({ "approved": true })))
            .await;
        assert_eq!(approved.status, 200, "{}", approved.body);
    }

    /// The run that resumed this one, once it has been saved with every step done.
    async fn resumed(&self) -> proofkin::runs::RunRecord {
        let runs = saved_resume_run(&self.page, 2).await;
        let resumed = runs.iter().find(|r| r["resumes"] == self.id.as_str());
        let resumed = resumed.unwrap_or_else(|| panic!("{runs:?}"));
        let record = proofkin::runs::RunRecord::load(
            &self.profile.runs_dir(),
            resumed["id"].as_str().unwrap(),
        )
        .unwrap();
        let done = |s: &proofkin::runs::StepRecord| {
            matches!(s.state, proofkin::plan::StepState::Done { .. })
        };
        assert!(record.steps.iter().all(done), "{}", record.verdict_line());
        record
    }

    async fn stop(self) {
        self.page.agent.shutdown().await;
        self.server.stopped().await.unwrap();
        self.worker.shutdown().await;
    }
}

/// Issue #2961: while a run goes on, its owner queues a resume of a step that failed with the
/// Resume dialog's choices, here twice the time, which names the step it waits for. It is
/// refused for a step that hasn't failed and for a run there isn't. When the last running step
/// ends, the boss resumes the run with the failed step again and its new timeout, with no one
/// pressing anything; once the run has stopped, a resume is no longer queued but made.
#[tokio::test]
async fn queued_resume_runs_when_last_step_ends() {
    let run = QueuedResumeRun::start().await;
    let refused = run
        .queue(json!({ "steps": { "review": { "how": "again" } } }))
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("review hasn't failed"),
        "{}",
        refused.body
    );
    let missing = run
        .page
        .call(
            "POST",
            "/api/runs/nope/queued-resume",
            Some(json!({ "steps": { "work": { "how": "again" } } })),
        )
        .await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    let refused = run
        .queue(json!({ "steps": { "work": { "how": "again", "effort": "huge" } } }))
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("isn't a reasoning effort"),
        "{}",
        refused.body
    );
    let again = json!({
        "how": "again", "timeout": "2h", "model": "fake-new", "effort": "high",
    });
    let ask = json!({ "steps": { "work": again } });
    let queued = run.queue(ask.clone()).await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    let queued = queued.json()["queued"].clone();
    assert_eq!(queued["ask"], ask, "{queued}");
    assert_eq!(queued["waits_for"], json!(["review"]), "{queued}");

    run.back.store(true, Ordering::SeqCst);
    run.approve_review().await;
    let resumed = run.resumed().await;
    let work = resumed.steps.iter().find(|s| s.step.id == "work").unwrap();
    assert_eq!(work.step.timeout, Some(2 * 60 * 60));
    assert_eq!(work.step.model.as_deref(), Some("fake-new"));
    assert_eq!(work.step.effort.as_deref(), Some("high"));
    assert!(!run.stored().exists());
    let late = run.queue(ask).await;
    assert_eq!(late.status, 409, "{}", late.body);
    assert!(late.body.contains("resume it now"), "{}", late.body);
    run.stop().await;
}

/// Issue #2961: a queued resume can be cancelled, and a run its owner cancels drops the one
/// queued for it: the run ends with no resume made. One that sends back the work of a step
/// with no model work before it is refused at once, not when the run ends.
#[tokio::test]
async fn queued_resume_can_be_cancelled() {
    let run = QueuedResumeRun::start().await;
    let refused = run
        .queue(json!({ "steps": { "work": { "how": "send_back" } } }))
        .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("can't send its work back"),
        "{}",
        refused.body
    );
    assert!(!run.stored().exists());
    let ask = json!({ "steps": { "work": { "how": "again", "timeout": "30m" } } });
    let queued = run.queue(ask.clone()).await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    let shown = run.page.call("GET", &run.path(), None).await.json();
    assert_eq!(shown["queued"]["ask"], ask, "{shown}");
    let cancelled = run.page.call("DELETE", &run.path(), None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert!(!run.stored().exists());
    let shown = run.page.call("GET", &run.path(), None).await.json();
    assert_eq!(shown["queued"], Value::Null, "{shown}");
    let again = run.page.call("DELETE", &run.path(), None).await;
    assert_eq!(again.status, 404, "{}", again.body);

    let queued = run
        .queue(json!({ "steps": { "work": { "how": "again" } } }))
        .await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    run.back.store(true, Ordering::SeqCst);
    let task = format!("/api/tasks/{}", run.plan["steps"]["review"]);
    let ended = run.page.call("DELETE", &task, None).await;
    assert_eq!(ended.status, 200, "{}", ended.body);
    assert_eq!(ended.json()["run"], run.id.as_str());
    wait_until("the cancelled run dropped its queued resume", || {
        !run.stored().exists()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(saved_resume_run(&run.page, 1).await.len(), 1);
    assert!(!run.ticket().exists());
    run.stop().await;
}

/// Issue #2961: a run whose step stopped on a machine would be resumed automatically a few
/// minutes after it ends; a resume its owner queued takes its place. It is made at once, as
/// the owner asked, and no automatic resume is pending or made for the run.
#[tokio::test]
async fn queued_resume_replaces_automatic_resume() {
    let run = QueuedResumeRun::start().await;
    let queued = run
        .queue(json!({ "steps": { "work": { "how": "again" } } }))
        .await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    run.back.store(true, Ordering::SeqCst);
    run.approve_review().await;
    let resumed = run.resumed().await;
    assert_eq!(resumed.automatic_resume, None);
    assert!(!run.ticket().exists());
    let state = run.page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["auto_resumes"], json!([]), "{state}");
    advance_resume_wait(301).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(saved_resume_run(&run.page, 2).await.len(), 2);
    run.stop().await;
}

/// Issue #2961: a queued resume is kept across a restart of the boss: the run goes on after
/// it, and once its last running step ends the boss makes the resume queued before.
#[tokio::test]
async fn queued_resume_survives_restart() {
    let mut run = QueuedResumeRun::start().await;
    let ask = json!({ "steps": { "work": { "how": "again", "timeout": "1h" } } });
    let queued = run.queue(ask.clone()).await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    let stored = run.stored();
    run.page.agent.shutdown().await;
    run.server.stopped().await.unwrap();
    assert!(stored.is_file());

    let (page, server) = signoff_page(run.profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &run.worker).await;
    (run.page, run.server) = (page, server);
    let shown = run.page.call("GET", &run.path(), None).await.json();
    assert_eq!(shown["queued"]["ask"], ask, "{shown}");
    run.back.store(true, Ordering::SeqCst);
    run.approve_review().await;
    let resumed = run.resumed().await;
    let work = resumed.steps.iter().find(|s| s.step.id == "work").unwrap();
    assert_eq!(work.step.timeout, Some(60 * 60));
    assert!(!run.stored().exists());
    run.stop().await;
}

/// A worker's provider whose work goes on until `back` is set, then is done.
struct HangsUntilBack(Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
impl Executor for HangsUntilBack {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, _: &LlmTask, _: &TaskContext) -> anyhow::Result<Ran> {
        while !self.0.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(Ran::new("done once it could go on", None))
    }
}

/// A boss's run whose step `slow` takes longer than its `timeout=1s` at `worker` while its
/// independent step `hold` goes on there, until `back` is set (#2961).
struct RetryRun {
    _home: tempfile::TempDir,
    profile: Profile,
    page: ChatPage,
    server: ui::UiServer,
    worker: Agent,
    back: Arc<std::sync::atomic::AtomicBool>,
    plan: Value,
    id: String,
}

impl RetryRun {
    async fn start() -> Self {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let back = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let provider = HangsUntilBack(back.clone());
        let (worker, _) =
            auto_resume_worker(&profile, "worker", SecretKey::generate(), provider).await;
        let (page, server) = signoff_page(profile.clone(), None).await;
        connect_resume_worker(&page, "worker", &worker).await;
        let text = "retro: off\nslow @worker:app timeout=1s Do it\nhold @worker:app Hold on";
        let plan = page
            .call("POST", "/api/plans", Some(json!({ "text": text })))
            .await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let plan = plan.json();
        let progress = profile
            .runs_in_progress_dir()
            .join(format!("{}.json", plan["plan"]));
        let kept = || {
            std::fs::read(&progress)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .unwrap_or_default()
        };
        wait_until("the run is kept", || kept()["run_id"].is_string()).await;
        let id = kept()["run_id"].as_str().unwrap().to_owned();
        Self {
            _home: home,
            profile,
            page,
            server,
            worker,
            back,
            plan,
            id,
        }
    }

    /// The plan's steps, as `GET /api/state` shows them.
    async fn steps(&self) -> Vec<Value> {
        let state = self.page.call("GET", "/api/state", None).await.json();
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["plan"] == self.plan["plan"] && t["step"].is_string())
            .cloned()
            .collect()
    }

    async fn step(&self, id: &str) -> Value {
        self.steps()
            .await
            .into_iter()
            .find(|t| t["step"] == id)
            .unwrap()
    }

    /// Step `slow`'s retry, once it is of `kind`.
    async fn retry(&self, kind: &str) -> Value {
        let found = tokio::time::timeout(wait(), async {
            loop {
                let slow = self.step("slow").await;
                if slow["retry"]["kind"] == kind {
                    return slow["retry"].clone();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        found.unwrap_or_else(|_| panic!("slow's retry never became {kind}"))
    }

    /// The Tasks group the plan is in (ui/task-groups.js), as its steps are now, and as they
    /// would be with no retry.
    async fn groups(&self) -> (String, String) {
        let steps = self.steps().await;
        let bare: Vec<Value> = steps
            .iter()
            .cloned()
            .map(|mut step| {
                step.as_object_mut().unwrap().remove("retry");
                step
            })
            .collect();
        (task_group(&steps), task_group(&bare))
    }

    async fn stop(self) {
        self.back.store(true, Ordering::SeqCst);
        self.page.agent.shutdown().await;
        self.server.stopped().await.unwrap();
        self.worker.shutdown().await;
    }
}

/// The Tasks group of a plan whose newest run is `steps`, as ui/task-groups.js decides it.
fn task_group(steps: &[Value]) -> String {
    use std::io::Write;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/task-groups.js");
    let mut node = std::process::Command::new("node")
        .arg("-e")
        .arg(
            "const vm = require('node:vm'); const fs = require('node:fs');\
             const page = vm.createContext({});\
             vm.runInContext(fs.readFileSync(process.argv[1], 'utf8'), page);\
             process.stdout.write(page.taskGroupOf(JSON.parse(fs.readFileSync(0, 'utf8'))));",
        )
        .arg(&script)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("node must be installed to group the tasks");
    let input = serde_json::to_vec(steps).unwrap();
    node.stdin.take().unwrap().write_all(&input).unwrap();
    let out = node.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    String::from_utf8(out.stdout).unwrap()
}

/// Issue #2961: while its run goes on, a step its timeout cancelled says what happens next: the
/// boss resumes the run by itself once the independent step it waits for ends, the first of two
/// automatic resumes, running it again with twice the time. So the plan isn't in Needs you
/// (it would be without that). Once the other step ends, the boss resumes the run a few minutes
/// later, and the step runs again with `timeout=2s`.
#[tokio::test]
async fn timed_out_step_resumes_automatically_when_independent_step_ends() {
    let run = RetryRun::start().await;
    let retry = run.retry("automatic").await;
    assert_eq!(
        retry,
        json!({
            "kind": "automatic",
            "run": run.id,
            "waits_for": ["hold"],
            "mode": "again",
            "time_factor": 2,
            "timeout_secs": 1,
            "next_timeout_secs": 2,
            "automatic_n": 1,
            "automatic_of": 2,
        })
    );
    let (group, without) = run.groups().await;
    assert_ne!(group, "needs");
    assert_eq!(without, "needs");

    run.back.store(true, Ordering::SeqCst);
    saved_resume_run(&run.page, 1).await;
    let ticket = run
        .profile
        .runs_dir()
        .join(&run.id)
        .join("auto-resume.pending");
    wait_until("the automatic resume is pending", || ticket.is_file()).await;
    assert_eq!(run.step("slow").await["retry"], Value::Null);
    tokio::time::sleep(Duration::from_millis(100)).await;
    advance_resume_wait(301).await;
    let runs = saved_resume_run(&run.page, 2).await;
    let resumed = runs.iter().find(|r| r["resumes"] == run.id.as_str());
    let resumed = resumed.unwrap_or_else(|| panic!("{runs:?}"));
    let record =
        proofkin::runs::RunRecord::load(&run.profile.runs_dir(), resumed["id"].as_str().unwrap())
            .unwrap();
    assert_eq!(record.automatic_resume.as_ref().unwrap().try_number, 1);
    let slow = record.steps.iter().find(|s| s.step.id == "slow").unwrap();
    assert_eq!(slow.step.timeout, Some(2));
    assert!(
        matches!(slow.state, proofkin::plan::StepState::Done { .. }),
        "{}",
        record.verdict_line()
    );
    run.stop().await;
}

/// A worker's provider that writes what a step asks of `shared.md`, and joins two steps' work
/// there: at once on another model than "light", which waits until `back` is set (#3830). It
/// keeps the model of each join.
#[derive(Default)]
struct LateJoin {
    back: std::sync::atomic::AtomicBool,
    joins: Mutex<Vec<(Option<String>, Option<String>)>>,
}

#[async_trait]
impl Executor for LateJoin {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        let text = if task.prompt.contains("Join them") {
            let asked = (task.model.clone(), task.effort.clone());
            self.joins.lock().unwrap().push(asked);
            while task.model.as_deref() == Some("light") && !self.back.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            "one\ntwo\n"
        } else if task.prompt.contains("Write one") {
            "one\n"
        } else {
            "two\n"
        };
        std::fs::write(ctx.workspace.join("shared.md"), text)?;
        Ok(Ran::new("wrote shared.md", task.model.clone()))
    }
}

/// What a boss's plan did whose fan-in `join`, on model light at w1 as `pin` says, ran out of
/// time there, once the boss resumed it by itself.
struct JoinedLate {
    /// The count of conflicted files the join's card had as its light try ran.
    conflicts: Value,
    /// The join's card in the run that resumed it.
    card: Value,
    record: proofkin::runs::RunRecord,
    /// The model and effort each try of the join asked w1 and w2 for.
    w1: Vec<(Option<String>, Option<String>)>,
    w2: Vec<(Option<String>, Option<String>)>,
}

impl JoinedLate {
    /// The join's step in the record of the run that resumed it, and its note.
    fn join(&self) -> (&proofkin::plan::Step, &str) {
        let join = (self.record.steps.iter())
            .find(|s| s.step.id == "join")
            .unwrap();
        match &join.state {
            proofkin::plan::StepState::Done { note, .. } => {
                (&join.step, note.as_deref().unwrap_or_default())
            }
            other => panic!("{other:?}"),
        }
    }
}

/// Runs a plan whose steps `one` and `two`, on model big, change the same lines and whose
/// `join` applies both on model light at w1, `pin` its other options, where it runs out of
/// time, until the automatic resume of its run ends. Only w2 offers model big.
async fn join_late(pin: &str) -> JoinedLate {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let mut squads = proofkin::plan::SquadStore::default();
    squads.set("devs", vec!["w1".into(), "w2".into()]).unwrap();
    squads.save(&profile.squads_path()).unwrap();
    let boss = profile.identity().unwrap().public();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let mut workers = Vec::new();
    for (name, models) in [("w1", vec!["light"]), ("w2", vec!["light", "big"])] {
        let (repo, model) = (git_repo(), Arc::new(LateJoin::default()));
        let mut config = AgentConfig::new(name, SecretKey::generate());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config
            .trust
            .allow(signoff_peer_with("boss", boss, Access::WorkspaceWrite));
        config.executor = Some(model.clone());
        config
            .shares
            .add_with(
                "app",
                repo.path(),
                Access::WorkspaceWrite,
                Default::default(),
                true,
            )
            .unwrap();
        let (agent, events) = Agent::bind(config).await.unwrap();
        let offered = models.into_iter().map(|id| Offered {
            id: id.into(),
            name: id.into(),
            efforts: vec!["low".into(), "high".into()],
            ..Default::default()
        });
        agent.set_offers(Provider::Copilot, offered.collect());
        connect_resume_worker(&page, name, &agent).await;
        workers.push((agent, events, model, repo));
    }
    wait_until("the boss knows each worker's models", || {
        let peers = page.agent.peers();
        peers.len() == 2 && peers.iter().all(|p| !p.offers.is_empty())
    })
    .await;
    let text = format!(
        "retro: off\none @w2:app model=big effort=high Write one\n\
         two #devs:app model=big effort=high Write two\n\
         join after one,two @w1:app {pin} apply=one,two model=light effort=low timeout=15s \
         Join them"
    );
    let answer = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);

    // The light model's try runs until its timeout; its card says what its merge left.
    let light = &workers[0].2;
    wait_until("the light model joins", || {
        !light.joins.lock().unwrap().is_empty()
    })
    .await;
    let mut conflicts = Value::Null;
    for _ in 0..100 {
        conflicts = join_card(&page).await["conflicts"].clone();
        if !conflicts.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let first = saved_resume_run(&page, 1).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    light.back.store(true, Ordering::SeqCst);
    let ticket = profile.runs_dir().join(&first).join("auto-resume.pending");
    wait_until("the automatic resume is pending", || ticket.is_file()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    advance_resume_wait(301).await;
    let runs = saved_resume_run(&page, 2).await;
    let resumed = runs.iter().find(|r| r["resumes"] == first.as_str());
    let id = resumed.unwrap_or_else(|| panic!("{runs:?}"))["id"].clone();
    let record =
        proofkin::runs::RunRecord::load(&profile.runs_dir(), id.as_str().unwrap()).unwrap();
    let card = join_card(&page).await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    let mut asked = Vec::new();
    for (agent, _events, model, _repo) in workers {
        agent.shutdown().await;
        asked.push(model.joins.lock().unwrap().clone());
    }
    let w2 = asked.pop().unwrap();
    JoinedLate {
        conflicts,
        card,
        record,
        w1: asked.pop().unwrap(),
        w2,
    }
}

/// The card of the newest run's step `join` in `GET /api/state`.
async fn join_card(page: &ChatPage) -> Value {
    let state = page.call("GET", "/api/state", None).await.json();
    let tasks = state["tasks"].as_array().unwrap();
    tasks
        .iter()
        .filter(|t| t["step"] == "join")
        .max_by_key(|t| t["plan"].as_u64())
        .unwrap()["card"]
        .clone()
}

/// Issue #3830: a fan-in that times out on its light model runs again in the automatic resume
/// on the code model of the steps it applies, at their effort, on the member of its plan's
/// squad that offers it, though its plan named w1. The run's record and its card say so. While
/// its light try ran, its card had the count of files its merge left conflicted.
#[tokio::test]
async fn a_fan_in_that_times_out_resumes_on_the_code_model_and_its_card_says_so() {
    let late = join_late("").await;
    let asked = |model: &str, effort: &str| (Some(model.to_owned()), Some(effort.to_owned()));
    assert_eq!(late.conflicts, 1);
    assert_eq!(late.w1, [asked("light", "low")]);
    assert_eq!(late.w2, [asked("big", "high")]);
    let line = "join ran out of time on light; trying again on big";
    let (step, note) = late.join();
    assert_eq!(step.model.as_deref(), Some("big"));
    assert_eq!(step.effort.as_deref(), Some("high"));
    assert_eq!(step.timeout, Some(30));
    assert!(note.starts_with(line), "{note}");
    let placed = late.card["placed"].as_str().unwrap_or_default();
    assert!(placed.starts_with(line), "{}", late.card);
    assert_eq!(late.card["model"]["name"], "big");
    let escalated = &late.record.automatic_resume.as_ref().unwrap().escalated["join"];
    assert_eq!(escalated.line("join"), line);
}

/// Issue #3830: a fan-in with `pin=strict` whose peer doesn't offer the code model runs again
/// there on its light model, though another member of the squad offers it, and its record and
/// card say its peer has no code model.
#[tokio::test]
async fn a_strictly_pinned_fan_in_that_times_out_stays_on_its_peer_and_says_why() {
    let late = join_late("pin=strict").await;
    let light = (Some("light".to_owned()), Some("low".to_owned()));
    assert_eq!(late.w1, [light.clone(), light]);
    assert_eq!(late.w2, []);
    let line = "join ran out of time on light; trying again on light: its peer w1 has no code \
                model (it doesn't offer big)";
    let (step, note) = late.join();
    assert_eq!(step.model.as_deref(), Some("light"));
    assert!(note.starts_with(line), "{note}");
    let placed = late.card["placed"].as_str().unwrap_or_default();
    assert!(placed.starts_with(line), "{}", late.card);
}

/// Issue #2961: when no automatic resume follows, here as the owner turned automatic resumes
/// off while the run goes on, a failed step's retry offers a resume and the plan is in Needs
/// you. A resume its owner queues then takes it out, saying how the step goes on (again, with
/// three times its timeout); cancelling that resume offers one again. Turning automatic resumes
/// on again outside the page, as the command line does, has the card say it resumes by itself.
#[tokio::test]
async fn retry_offers_queue_when_no_automatic_resume_follows() {
    let run = RetryRun::start().await;
    run.retry("automatic").await;
    let setting = run
        .page
        .call(
            "PUT",
            "/api/plans/auto-resume",
            Some(json!({ "enabled": false })),
        )
        .await;
    assert_eq!(setting.status, 200, "{}", setting.body);
    let offer = json!({
        "kind": "offer",
        "run": run.id,
        "waits_for": ["hold"],
        "mode": "again",
        "time_factor": 2,
        "timeout_secs": 1,
        "next_timeout_secs": 2,
    });
    assert_eq!(run.retry("offer").await, offer);
    assert_eq!(run.groups().await.0, "needs");

    let path = format!("/api/runs/{}/queued-resume", run.id);
    let ask = json!({ "steps": { "slow": { "how": "again", "timeout": "3s" } } });
    let queued = run.page.call("POST", &path, Some(ask)).await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    assert_eq!(
        run.retry("queued").await,
        json!({
            "kind": "queued",
            "run": run.id,
            "waits_for": ["hold"],
            "mode": "again",
            "time_factor": 3,
            "timeout_secs": 1,
            "next_timeout_secs": 3,
        })
    );
    assert_ne!(run.groups().await.0, "needs");

    let cancelled = run.page.call("DELETE", &path, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(run.retry("offer").await, offer);
    assert_eq!(run.groups().await.0, "needs");

    // Turned on again outside the page, as `proofkin plan auto-resume on` does: the boss
    // resumes the run by itself once more, and the card says so.
    run.profile.set_auto_resume(true).unwrap();
    assert_eq!(run.retry("automatic").await["automatic_n"], 1);
    assert_ne!(run.groups().await.0, "needs");
    run.stop().await;
}

/// A worker's provider that reports an edit of `src/lib.rs` as each task starts, then, for a
/// step whose text says HANG, goes on until `back` is set (#2962).
struct EditsThenHangs(Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
impl Executor for EditsThenHangs {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Copilot]
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        self.execute_with_activity(task, ctx, None).await
    }

    async fn execute_with_activity(
        &self,
        task: &LlmTask,
        _: &TaskContext,
        activity: Option<&proofkin::llm::ActivityReporter>,
    ) -> anyhow::Result<Ran> {
        if let Some(activity) = activity {
            activity.record(None, |summary| {
                summary.tool_calls = 1;
                summary.edits = 1;
                summary.files.push("src/lib.rs".into());
            });
        }
        while task.prompt.contains("HANG") && !self.0.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(Ran::new("done", None))
    }
}

/// A boss's run of plan `text` at `worker`, whose steps that say HANG go on until `back` is
/// set, for Try again now (#2962).
struct RetryNowRun {
    _home: tempfile::TempDir,
    profile: Profile,
    page: ChatPage,
    server: ui::UiServer,
    worker: Agent,
    back: Arc<std::sync::atomic::AtomicBool>,
    plan: Value,
    id: String,
}

impl RetryNowRun {
    async fn start(text: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let back = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let provider = EditsThenHangs(back.clone());
        let (worker, _) =
            auto_resume_worker(&profile, "worker", SecretKey::generate(), provider).await;
        let (page, server) = signoff_page(profile.clone(), None).await;
        connect_resume_worker(&page, "worker", &worker).await;
        let text = format!("retro: off\n{text}");
        let plan = page
            .call("POST", "/api/plans", Some(json!({ "text": text })))
            .await;
        assert_eq!(plan.status, 200, "{}", plan.body);
        let mut run = Self {
            _home: home,
            profile,
            page,
            server,
            worker,
            back,
            plan: plan.json(),
            id: String::new(),
        };
        wait_until("the run is kept", || run.kept()["run_id"].is_string()).await;
        run.id = run.kept()["run_id"].as_str().unwrap().to_owned();
        run
    }

    /// The run's checkpoint, as the boss keeps it while the run goes on.
    fn kept(&self) -> Value {
        let progress = self
            .profile
            .runs_in_progress_dir()
            .join(format!("{}.json", self.plan["plan"]));
        std::fs::read(progress)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .unwrap_or_default()
    }

    /// Step `id`'s retry on its card, once `wanted` holds for it.
    async fn retry(&self, id: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let found = tokio::time::timeout(wait(), async {
            loop {
                let state = self.page.call("GET", "/api/state", None).await.json();
                let retry = state["tasks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["plan"] == self.plan["plan"] && t["step"] == id)
                    .map(|t| t["retry"].clone())
                    .unwrap_or_default();
                if wanted(&retry) {
                    return retry;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        found.unwrap_or_else(|_| panic!("{id}'s retry never became as wanted"))
    }

    /// Step `id`'s card.
    async fn card(&self, id: &str) -> Value {
        let state = self.page.call("GET", "/api/state", None).await.json();
        state["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["plan"] == self.plan["plan"] && t["step"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no card for step {id}"))
    }

    async fn retry_now(&self, run: &str, step: &str) -> Response {
        let path = format!("/api/runs/{run}/steps/{step}/retry-now");
        self.page.call("POST", &path, None).await
    }

    async fn stop(self) {
        self.back.store(true, Ordering::SeqCst);
        self.page.agent.shutdown().await;
        self.server.stopped().await.unwrap();
        self.worker.shutdown().await;
    }
}

/// Issue #2962: a step its timeout cancelled after it made an edit, while an independent step
/// goes on, has Try again now on its card, a resume queued for it too. Asked, it runs again in
/// its run with twice its time, the step skipped behind it waits again, and the queued resume
/// that named only it is cancelled; the run ends once all are done.
#[tokio::test]
async fn try_again_now_runs_a_timed_out_step_again_in_its_run() {
    let run = RetryNowRun::start(
        "slow @worker:app timeout=2s Build it HANG\nthen after slow @worker:app Then\n\
         hold @worker:app Hold on HANG",
    )
    .await;
    wait_until("slow timed out and then was skipped", || {
        let kept = run.kept();
        kept["finished"]["slow"]["status"] == "failed"
            && kept["finished"]["then"]["status"] == "skipped"
    })
    .await;
    let offered = run.retry("slow", |retry| retry["now"] == true).await;
    assert_eq!(offered["timeout_secs"], 2, "{offered}");
    // A resume queued for it first (#2961) still offers it, and no longer runs it once tried.
    let queued_path = format!("/api/runs/{}/queued-resume", run.id);
    let ask = json!({ "steps": { "slow": { "how": "again" } } });
    let queued = run.page.call("POST", &queued_path, Some(ask)).await;
    assert_eq!(queued.status, 200, "{}", queued.body);
    run.retry("slow", |retry| {
        retry["kind"] == "queued" && retry["now"] == true
    })
    .await;

    let tried = run.retry_now(&run.id, "slow").await;
    assert_eq!(tried.status, 200, "{}", tried.body);
    let tried = tried.json();
    assert_eq!(tried["timeout_secs"], 2, "{tried}");
    assert_eq!(tried["next_timeout_secs"], 4, "{tried}");
    wait_until("slow and then wait again", || {
        let kept = run.kept();
        let finished = &kept["finished"];
        kept["run_id"] == run.id.as_str()
            && finished.get("slow").is_none()
            && finished.get("then").is_none()
    })
    .await;
    assert_eq!(run.retry("slow", Value::is_null).await, Value::Null);
    // Their cards no longer show how they ended, as Pause and Move to… take them then.
    for id in ["slow", "then"] {
        let card = run.card(id).await;
        assert_eq!(card["finished_ms"], Value::Null, "{card}");
        assert_eq!(card["has_output"], false, "{card}");
    }
    let queued = run.page.call("GET", &queued_path, None).await.json();
    assert_eq!(queued["queued"], Value::Null, "{queued}");

    run.back.store(true, Ordering::SeqCst);
    let runs = saved_resume_run(&run.page, 1).await;
    assert_eq!(runs[0]["id"], run.id.as_str());
    let record = proofkin::runs::RunRecord::load(&run.profile.runs_dir(), &run.id).unwrap();
    let done =
        |s: &proofkin::runs::StepRecord| matches!(s.state, proofkin::plan::StepState::Done { .. });
    assert!(record.steps.iter().all(done), "{}", record.verdict_line());
    run.stop().await;
}

/// Issue #2962: Try again now isn't offered for a step that failed a check, and is refused for
/// it with the reason; once the run has ended, it is refused for a step its timeout cancelled
/// too, saying the run ended, and for a run there isn't.
#[tokio::test]
async fn try_again_now_refuses_a_failed_check_and_an_ended_run() {
    let run = RetryNowRun::start(
        "slow @worker:app timeout=2s Build it HANG\n\
         broken @worker:app verify=broken attempts=1 Check it\nhold @worker:app Hold on HANG",
    )
    .await;
    wait_until("slow timed out and broken failed its check", || {
        let kept = run.kept();
        kept["finished"]["slow"]["status"] == "failed"
            && kept["finished"]["broken"]["status"] == "failed"
    })
    .await;
    run.retry("slow", |retry| retry["now"] == true).await;
    let broken = run.retry("broken", |retry| retry.is_object()).await;
    assert_eq!(broken.get("now"), None, "{broken}");

    let refused = run.retry_now(&run.id, "broken").await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let refused = refused.json();
    assert_eq!(refused["reason"], "not_timed_out", "{refused}");
    let why = refused["error"].as_str().unwrap();
    assert!(
        why.contains("step broken can't be tried again now: it didn't time out"),
        "{why}"
    );
    // A run still kept as going whose runner here has ended, as while it ends or the boss
    // restarts, has no record yet: it is refused as ended, not as a run there isn't.
    let mut ghost = run.kept();
    ghost["run_id"] = json!("ghost-run");
    ghost["steps"] = json!({});
    let ghost_path = run.profile.runs_in_progress_dir().join("ghost.json");
    std::fs::write(&ghost_path, serde_json::to_vec(&ghost).unwrap()).unwrap();
    let ended = run.retry_now("ghost-run", "slow").await;
    std::fs::remove_file(&ghost_path).unwrap();
    assert_eq!(ended.status, 409, "{}", ended.body);
    assert_eq!(ended.json()["reason"], "run_ended", "{}", ended.body);

    run.back.store(true, Ordering::SeqCst);
    saved_resume_run(&run.page, 1).await;
    // Its record says whose unfinished work a resume may go on from (#4837).
    let record = proofkin::runs::RunRecord::load(&run.profile.runs_dir(), &run.id).unwrap();
    let cut = &record.retries.cut["slow"];
    assert_eq!((cut.peer.as_str(), cut.edits), ("worker", 1));
    assert!(cut.task_id.is_some() && record.peer_ids.contains_key("worker"));
    let ended = run.retry_now(&run.id, "slow").await;
    assert_eq!(ended.status, 409, "{}", ended.body);
    let ended = ended.json();
    assert_eq!(ended["reason"], "run_ended", "{ended}");
    let why = ended["error"].as_str().unwrap();
    assert!(why.contains("its run already ended"), "{why}");
    let missing = run.retry_now("nope", "slow").await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    run.stop().await;
}

/// Resume requests for one stopped run that arrive at once start one run: each other request
/// is refused with 409, naming the run, and the state links the stopped run to that one only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_requests_arriving_at_once_start_one_run() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text = "retro: off\nfirst approve @me First\nsecond after first approve @me Second";
    let plan = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let first = open_signoff(&page).await;
    let approved = page
        .call("POST", &first, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_ne!(open_signoff(&page).await, first);
    let task = format!("/api/tasks/{}", plan["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    let id = cancelled.json()["run"].as_str().unwrap().to_owned();

    let path = format!("/api/runs/{id}/resume");
    let ask = || page.call("POST", &path, Some(json!({})));
    let (a, b, c, d) = tokio::join!(ask(), ask(), ask(), ask());
    let answers = [a, b, c, d];
    let bodies: Vec<_> = answers.iter().map(|a| a.body.as_str()).collect();
    let started: Vec<_> = answers.iter().filter(|a| a.status == 200).collect();
    assert_eq!(started.len(), 1, "{bodies:?}");
    let next = started[0].json()["run"].as_str().unwrap().to_owned();
    for refused in answers.iter().filter(|a| a.status != 200) {
        assert_eq!(refused.status, 409, "{}", refused.body);
        let why = refused.json()["error"].as_str().unwrap().to_owned();
        assert!(why.contains(&format!("run {id} ")), "{why}");
    }
    let state = page.call("GET", "/api/state", None).await.json();
    let resuming = state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["resumes"] == id.as_str())
        .count();
    assert_eq!(resuming, 2, "one run's two steps: {state}");
    let links = json!([
        { "id": next, "resumes": id },
        { "id": id, "resumed_by": [next] },
    ]);
    assert_eq!(state["run_links"], links, "{state}");

    let open = open_signoff(&page).await;
    let approved = page
        .call("POST", &open, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let runs = runs_listed(page.port, &page.token, 2).await;
    assert_eq!(runs.len(), 2, "{runs:?}");
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["run_links"], links, "{state}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// A run the boss resumed by itself is linked with its try (`automatic`: try 1 of 2), in
/// GET /api/state and in GET /api/runs, which the page reads again as runs change; and once
/// that run stops too, the next try is listed pending in both, due 20 minutes after it.
#[tokio::test]
async fn the_state_and_the_runs_list_name_each_automatic_try_and_the_next_one() {
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) =
        auto_resume_worker(&profile, "worker", SecretKey::generate(), StoppingProvider).await;
    let (page, server) = signoff_page(profile.clone(), None).await;
    connect_resume_worker(&page, "worker", &worker).await;
    auto_resume_plan(&page, "work @worker:app Do it").await;
    let first = saved_resume_run(&page, 1).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    advance_resume_wait(301).await;
    let runs = saved_resume_run(&page, 2).await;
    let second = runs
        .iter()
        .find(|r| r["resumes"] == first.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ticket = profile.runs_dir().join(&second).join("auto-resume.pending");
    wait_until("the second try is pending", || ticket.is_file()).await;
    let run = RunRecord::load(&profile.runs_dir(), &second).unwrap();
    let links = json!([
        { "id": second, "resumes": first, "automatic": { "try_number": 1, "tries": 2 } },
        { "id": first, "resumed_by": [second] },
    ]);
    for path in ["/api/state", "/api/runs"] {
        let answer = page.call("GET", path, None).await.json();
        assert_eq!(answer["run_links"], links, "{path}: {answer}");
        let pending = answer["auto_resumes"].as_array().unwrap();
        assert_eq!(pending.len(), 1, "{path}: {answer}");
        assert_eq!(pending[0]["run"], second.as_str());
        assert_eq!(pending[0]["due_unix"], run.finished_unix + 20 * 60);
        assert_eq!(pending[0]["try_number"], 2);
        assert_eq!(pending[0]["tries"], 2);
        let reason = pending[0]["reason"].as_str().unwrap();
        assert!(reason.starts_with("work stopped on worker: "), "{reason}");
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// Cancelling an open step saves the same run with the first step's signed answer intact.
/// Both cards link to it, and Resume… can run just the cancelled step.
#[tokio::test]
async fn a_cancelled_plan_is_saved_and_can_be_resumed_through_the_api() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text = [
        "retro: off",
        "claim: FIRST First checked",
        "claim: SECOND Second checked",
        "first approve @me claims=FIRST First",
        "second after first approve @me claims=SECOND Second",
    ]
    .join("\n");
    let plan = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let progress = profile
        .runs_in_progress_dir()
        .join(format!("{}.json", plan["plan"]));
    let first = open_signoff(&page).await;
    let approved = page
        .call(
            "POST",
            &first,
            Some(json!({ "approved": true, "note": "keep this" })),
        )
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_ne!(open_signoff(&page).await, first);
    let kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
    let id = kept["run_id"].as_str().unwrap();

    let task = format!("/api/tasks/{}", plan["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert!(!progress.exists());
    let runs = profile.runs_dir();
    let run = RunRecord::load(&runs, id).unwrap();
    assert!(matches!(
        &run.steps[0].state,
        StepState::Done {
            evidence: Some(_),
            verified: true,
            ..
        }
    ));
    assert!(
        matches!(&run.steps[1].state, StepState::Cancelled { by, why: None, .. } if by == "boss")
    );
    let checks = run.verify(Some(&runs.join(id)));
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0].0, "first");
    assert!(checks[0].1.is_ok(), "{checks:?}");
    let state = page.call("GET", "/api/state", None).await.json();
    assert_eq!(state["approvals"], json!([]));
    let tasks = state["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "{state}");
    assert!(tasks.iter().all(|task| task["run"] == id), "{state}");
    assert_eq!(tasks[0]["status"], "done");
    assert_eq!(tasks[1]["status"], "cancelled");
    let detail = task_detail(page.port, &page.token, &tasks[1]["id"]).await;
    assert_eq!(detail["output"], "Cancelled by you.");
    let path = format!("/api/runs/{id}");
    let details = page.call("GET", &path, None).await.json();
    assert!(details.get("resume").is_none());
    assert_eq!(details["can_resume"], true);
    let preview = page
        .call("GET", &format!("{path}/resume-preview"), None)
        .await;
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert!(preview.headers.contains("cache-control: no-store"));
    assert!(!preview.headers.contains("etag:"));
    let preview = preview.json();
    assert_eq!(preview["reused"], json!(["first"]), "{preview}");
    assert_eq!(preview["runs"], json!(["second"]), "{preview}");
    assert_eq!(preview["steps"][1]["status"], "cancelled");
    assert_eq!(
        details["verdict"],
        "CANCELLED: 1/2 claims proven, 1/2 steps done"
    );

    let started = page
        .call("POST", &format!("{path}/resume"), Some(json!({})))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let open = open_signoff(&page).await;
    let approved = page
        .call("POST", &open, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    let listed = runs_listed(page.port, &page.token, 2).await;
    let new = listed.iter().find(|new| new["resumes"] == id).unwrap();
    let new = RunRecord::load(&runs, new["id"].as_str().unwrap()).unwrap();
    assert_eq!(new.steps[0].state, run.steps[0].state);
    assert!(matches!(
        new.steps[1].state,
        StepState::Done { verified: true, .. }
    ));
    assert!(new.passed());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// Issue #2783: a run that resumes another shows, on the card of each step it reuses as it
/// ended there, that step's activity log from the run it resumes.
#[tokio::test]
async fn a_resumed_runs_reused_step_shows_its_activity_log_from_the_run_it_resumes() {
    use proofkin::step_activity::{EventKind, RoundLog, RunActivity};

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile.clone(), None).await;
    let text =
        "track: off\nretro: off\nfirst approve @me First\nsecond after first approve @me Second";
    let plan = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan = plan.json();
    let progress = profile
        .runs_in_progress_dir()
        .join(format!("{}.json", plan["plan"]));
    let first = open_signoff(&page).await;
    let approved = page
        .call("POST", &first, Some(json!({ "approved": true })))
        .await;
    assert_eq!(approved.status, 200, "{}", approved.body);
    assert_ne!(open_signoff(&page).await, first);
    let kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
    let id = kept["run_id"].as_str().unwrap().to_owned();
    let task = format!("/api/tasks/{}", plan["steps"]["second"]);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    // The step it reuses logged its activity in the run it resumes.
    let mut log = RoundLog::new(None, Some(1));
    log.push(EventKind::Check, Some(true), "check test passed");
    RunActivity::open(&profile.runs_dir(), &id, None).saw("first", Some("worker"), log);

    let started = page
        .call("POST", &format!("/api/runs/{id}/resume"), Some(json!({})))
        .await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    let reused = started["steps"]["first"].clone();
    assert!(reused.is_u64(), "{started}");
    let task = task_when(page.port, &page.token, &reused, |t| {
        !t["card"]["activity"].is_null()
    })
    .await;
    let card = &task["card"];
    assert_eq!(
        card["activity"]["latest"][0]["text"], "check test passed",
        "{card}"
    );
    assert_eq!(card["activity"]["rounds"][0]["peer"], "worker", "{card}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// A run that stopped resumes through the API: its preview says what resuming it reuses and
/// runs, each step as it ended and the steps it runs after, which step its failed review can
/// send its work back to and what would run then, and the other folders the plan check
/// accepts for the review to run on again (one that can't take applied work isn't one); a
/// record it would reuse that doesn't check out stops it, naming the step. POST
/// /api/runs/{id}/resume sends that work back with a note and answers as POST /api/plans
/// does, its steps showing as tasks of a run that resumes the stopped one. A run that isn't
/// there, a done step sent back and a run being resumed already are refused, saying why.
/// Once the new run ends, each run (listed, and its details) says which resumes which, and
/// its signatures check out.
#[tokio::test]
async fn a_stopped_run_resumes_through_the_api() {
    let (home, repo, web) = (tempfile::tempdir().unwrap(), git_repo(), git_repo());
    let notes = tempfile::tempdir().unwrap();
    let (boss_key, worker_key) = (SecretKey::generate(), SecretKey::generate());
    let trust = |name: &str, key: &SecretKey, access: Access, shares: &[&str]| TrustedPeer {
        name: name.into(),
        id: key.public(),
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 100,
        access,
        shares: shares.iter().map(|&s| s.to_owned()).collect(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    };
    let gate = Arc::new(Semaphore::new(0));
    let mut worker = AgentConfig::new("worker", worker_key.clone());
    worker.network = Network::Local;
    worker.bind = Some("127.0.0.1:0".parse().unwrap());
    let boss_peer = trust(
        "boss",
        &boss_key,
        Access::WorkspaceWrite,
        &["app", "web", "notes"],
    );
    worker.trust.allow(boss_peer);
    worker.executor = Some(Arc::new(Builder(gate.clone())));
    worker.shares = ShareStore::with_data(home.path().join("data"));
    worker
        .shares
        .add_with(
            "app",
            repo.path(),
            Access::WorkspaceWrite,
            Default::default(),
            true,
        )
        .unwrap();
    // Where else the review could run: a folder that takes applied work, and one that can't.
    for (name, dir, access, worktrees) in [
        ("web", web.path(), Access::WorkspaceWrite, true),
        ("notes", notes.path(), Access::ReadOnly, false),
    ] {
        worker
            .shares
            .add_with(name, dir, access, Default::default(), worktrees)
            .unwrap();
    }
    worker.worktrees_dir = home.path().join("worktrees");
    let (worker, _we) = Agent::bind(worker).await.unwrap();

    let mut config = AgentConfig::new("boss", boss_key);
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let worker_peer = trust("worker", &worker_key, Access::ReadOnly, &["data"]);
    config.trust.allow(worker_peer);
    let (boss, events) = Agent::bind(config).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(wait(), async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "boss").unwrap(),
        network: Network::Local,
        serving: false,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        boss.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let post = |path: String, body: Value| {
        let host = host.clone();
        async move {
            let body = body.to_string();
            request(port, "POST", &path, &host, Some(token), Some(&body)).await
        }
    };
    let get = |path: String| {
        let host = host.clone();
        async move {
            request(port, "GET", &path, &host, Some(token), None)
                .await
                .json()
        }
    };

    // The review fails: the work it applied has no changelog.
    let plan = serde_json::json!({
        "text": "impl @worker:app build it\nreview after impl @worker:app apply=impl review it"
    });
    let started = post("/api/plans".into(), plan).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let runs = runs_listed(port, token, 1).await;
    assert_eq!(runs[0]["steps_done"], 1, "{runs:?}");
    let id = runs[0]["id"].as_str().unwrap().to_owned();
    let details = get(format!("/api/runs/{id}")).await;
    // Its graph: each step with how it ended, the review applying impl's work.
    let graph = details["graph"].as_array().unwrap();
    let shape: Vec<Value> = graph
        .iter()
        .map(|s| json!([s["id"], s["kind"], s["status"], s["apply"]]))
        .collect();
    assert_eq!(
        shape,
        [
            json!(["impl", "model", "done", null]),
            json!(["review", "model", "failed", "impl"]),
        ],
        "{details}"
    );
    assert_eq!(graph[1]["after"], json!(["impl"]), "{details}");
    assert!(details.get("resume").is_none());
    assert_eq!(details["can_resume"], true);
    assert_eq!(details["resume_refused"], Value::Null);
    let preview = format!("/api/runs/{id}/resume-preview");
    let resume = get(preview.clone()).await;
    assert_eq!(resume["reused"], serde_json::json!(["impl"]), "{resume}");
    assert_eq!(resume["runs"], serde_json::json!(["review"]), "{resume}");
    let failed = &resume["failed"][0];
    assert_eq!(failed["step"], "review", "{resume}");
    assert_eq!(failed["peer"], "worker", "{resume}");
    assert_eq!(failed["send_back"], serde_json::json!(["impl"]), "{resume}");
    assert_eq!(
        resume["steps"],
        serde_json::json!([
            { "step": "impl", "status": "done", "after": [] },
            { "step": "review", "status": "failed", "after": ["impl"] },
        ]),
        "{resume}"
    );
    assert_eq!(
        failed["runs_if_sent_back"],
        serde_json::json!(["impl", "review"]),
        "{resume}"
    );
    assert_eq!(failed["on"], "@worker:app", "{resume}");
    assert_eq!(failed["movable"], true, "{resume}");
    assert!(failed.get("places").is_none());
    assert_eq!(resume["placements_pending"], true);
    let placements = format!("{preview}/placements");
    assert_eq!(
        get(placements.clone()).await["failed"],
        serde_json::json!([{ "step": "review", "places": ["@worker:web", "#any:app", "#any:web"] }])
    );

    // Change the patch after a good preview. Starting from that dialog must recheck it
    // even before another report or preview has seen the change.
    let patch = Profile::open_in(home.path(), "boss")
        .unwrap()
        .runs_dir()
        .join(&id)
        .join("impl.patch");
    let work = std::fs::read_to_string(&patch).unwrap();
    std::fs::write(&patch, format!("{work}\n")).unwrap();
    let tampered = format!("step impl of run {id} doesn't check out: ");
    let refused = post(format!("/api/runs/{id}/resume"), serde_json::json!({})).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let why = refused.json()["error"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(why.starts_with(&tampered), "{why}");
    let changed = get(format!("/api/runs/{id}")).await;
    assert_eq!(changed["signatures"][0]["step"], "impl");
    assert_eq!(changed["signatures"][0]["ok"], false);
    assert_eq!(get(preview.clone()).await["refused"], why);
    assert_eq!(get(placements.clone()).await["refused"], why);
    std::fs::write(&patch, work).unwrap();

    // What can't be resumed is refused, saying why.
    let refused = post("/api/runs/nope/resume".into(), serde_json::json!({})).await;
    assert_eq!(refused.status, 404, "{}", refused.body);
    assert_eq!(refused.json()["error"], "there is no run nope");
    let path = format!("/api/runs/{id}/resume");
    let done = serde_json::json!({ "steps": { "impl": { "how": "send_back" } } });
    let refused = post(path.clone(), done).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    let why = refused.json()["error"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        why.starts_with(&format!("step impl of run {id} is done")),
        "{why}"
    );

    // The review's work sent back with a note: impl is done again first, once the gate
    // opens; meanwhile the run can't be resumed again.
    let ask = serde_json::json!({
        "steps": { "review": { "how": "send_back" } },
        "note": "Keep it short"
    });
    let started = post(path.clone(), ask.clone()).await;
    assert_eq!(started.status, 200, "{}", started.body);
    let started = started.json();
    assert!(started["plan"].is_u64(), "{started}");
    for step in ["impl", "review"] {
        assert!(started["steps"][step].is_u64(), "{step}: {started}");
    }
    let again = post(path.clone(), ask).await;
    assert_eq!(again.status, 409, "{}", again.body);
    let why = again.json()["error"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        why.contains(&format!("run {id} is being resumed by run ")),
        "{why}"
    );
    let state = get("/api/state".into()).await;
    let resuming = state["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["resumes"] == id.as_str())
        .count();
    assert_eq!(resuming, 2, "{state}");
    let active = get("/api/runs".into()).await;
    let next = &active["resuming"][0];
    assert_eq!(next["id"], started["run"], "{active}");
    assert_eq!(next["resumes"], id.as_str(), "{active}");
    assert_eq!(next["plan"], started["plan"], "{active}");
    assert_eq!(next["step_outcomes"]["review"], Value::Null, "{active}");
    assert_eq!(get(preview.clone()).await["refused"], why);
    let details = get(format!("/api/runs/{id}")).await;
    assert_eq!(details["can_resume"], false);
    assert_eq!(details["resume_refused"], why);

    // impl writes the changelog; the review passes on its new work.
    gate.add_permits(1);
    let runs = runs_listed(port, token, 2).await;
    let new = runs.iter().find(|r| r["id"] != id.as_str()).unwrap();
    let old = runs.iter().find(|r| r["id"] == id.as_str()).unwrap();
    assert_eq!(new["resumes"], id.as_str(), "{runs:?}");
    assert_eq!(new["steps_done"], 2, "{runs:?}");
    assert_eq!(new["id"], started["run"], "{runs:?}");
    assert_eq!(new["step_outcomes"]["review"], "step finished", "{runs:?}");
    let repeat = post(path, json!({})).await;
    assert_eq!(repeat.status, 409, "{}", repeat.body);
    let response = repeat.json();
    let why = response["error"].as_str().unwrap();
    assert!(why.contains(&format!("run {id}")), "{why}");
    assert!(why.contains(new["id"].as_str().unwrap()), "{why}");
    assert_eq!(get(preview).await["refused"], why);
    assert_eq!(
        old["resumed_by"],
        Value::Array(vec![new["id"].clone()]),
        "{runs:?}"
    );
    let details = get(format!("/api/runs/{id}")).await;
    assert_eq!(details["can_resume"], false);
    assert_eq!(
        details["summary"]["resumed_by"],
        Value::Array(vec![new["id"].clone()]),
        "{details}"
    );
    let details = get(format!("/api/runs/{}", new["id"].as_str().unwrap())).await;
    assert_eq!(details["summary"]["resumes"], id.as_str(), "{details}");
    let signatures = details["signatures"].as_array().unwrap();
    assert!(
        !signatures.is_empty() && signatures.iter().all(|s| s["ok"] == true),
        "{details}"
    );
    boss.shutdown().await;
    worker.shutdown().await;
}

#[tokio::test]
async fn a_resume_rechecks_squads_changed_since_its_preview() {
    use proofkin::plan::{Plan, StepState};
    use proofkin::runs::RunRecord;

    let home = tempfile::tempdir().unwrap();
    let (page, members) = squad_page(home.path(), 100, None).await;
    let dir = Profile::open_in(home.path(), "boss").unwrap().runs_dir();
    let path = "/api/runs/stopped/resume-preview";
    let placements = format!("{path}/placements");
    assert_eq!(page.call("GET", &placements, None).await.status, 404);
    let missing = page.call("GET", path, None).await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    assert!(
        missing.json()["error"]
            .as_str()
            .unwrap()
            .contains("stopped")
    );

    let text = "retro: off\nwork @m1:data Count the files";
    let cancelled = StepState::Cancelled {
        peer: Some("m1".into()),
        by: "boss".into(),
        why: None,
    };
    let mut run = RunRecord::new(
        "boss",
        &page.id(),
        text,
        &Plan::parse(text).unwrap(),
        &[("work".into(), cancelled)].into(),
        proofkin::runs::unix_now(),
    );
    run.id = "stopped".into();
    run.save(&dir).unwrap();
    let offered = |preview: &Value, place: &str| {
        preview["failed"][0]["places"]
            .as_array()
            .unwrap()
            .contains(&json!(place))
    };
    let preview = page.call("GET", path, None).await.json();
    assert_eq!(preview["placements_pending"], true);
    assert!(preview["failed"][0].get("places").is_none());
    let response = page.call("GET", &placements, None).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(response.headers.contains("cache-control: no-store"));
    let preview = response.json();
    assert!(offered(&preview, "#devs:data"), "{preview}");
    let removed = page.call("DELETE", "/api/squads/devs", None).await;
    assert_eq!(removed.status, 200, "{}", removed.body);

    let start = "/api/runs/stopped/resume";
    let ask = |on: &str| Some(json!({ "steps": { "work": { "how": "again", "on": on } } }));
    let stale = page.call("POST", start, ask("#devs:data")).await;
    assert_eq!(stale.status, 400, "{}", stale.body);
    assert!(
        stale.body.contains("run stopped was not resumed:"),
        "the start's fresh plan check must refuse the move: {}",
        stale.body
    );
    assert!(stale.body.contains("devs"), "{}", stale.body);
    let preview = page.call("GET", &placements, None).await.json();
    assert!(!offered(&preview, "#devs:data"));
    assert!(!offered(&preview, "#new:data"));

    // Without another preview, a placement that didn't exist then works now.
    let made = page
        .call(
            "POST",
            "/api/squads",
            Some(json!({ "name": "new", "members": ["m2"] })),
        )
        .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let started = page.call("POST", start, ask("#new:data")).await;
    assert_eq!(started.status, 200, "{}", started.body);
    runs_listed(page.port, &page.token, 2).await;
    let resumed = RunRecord::load(&dir, started.json()["run"].as_str().unwrap()).unwrap();
    assert!(matches!(&resumed.steps[0].state, StepState::Done { peer, .. } if peer == "m2"));
    page.agent.shutdown().await;
    for (member, _) in members {
        member.shutdown().await;
    }
}

/// The Resume… dialog lists what resuming a stopped run reuses and what runs, each with why,
/// as each failed step goes on: run again where it ran or on another folder, or its work sent
/// back, so that the steps it builds on and the steps after them run again. It asks for just
/// that, with a note only when work is sent back. A plan's card offers Resume… once its run
/// ended with a step failed, cancelled or not run. While a run resuming it goes, the card
/// says so; then it links that run. The evidence run offers Resume…, or says why the run
/// can't be resumed (a team run led for a peer's team step is that peer's to resume). The
/// cases (tests/resume.test.cjs) run in node, which loads ui/resume.js as the page does.
#[test]
fn the_resume_dialog_lists_what_it_reuses_and_runs_as_each_failed_step_goes_on() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resume.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Resume… dialog's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A step's timeout in the web UI, now that only the time its task runs counts (#1629): a
/// running step's card says how much of its timeout it has used ("ran 16 min of its 1 h"), and
/// still does queued again; a step its timeout cancelled says how long it ran and had waited.
/// The Resume… dialog says that of such a step, and offers it a timeout written as the
/// plan's timeout=, filled in with twice the one it ran with, beside it: resuming with one asks
/// {"how":"again","timeout":…} (with its new place too), emptied as before. Sending its
/// work back takes none, and a refusal shows in the agent's words keeping what was typed. A
/// cancelled step and a failed one are offered one too (#2535), filled in with the timeout
/// each ran with, and say what they took last time; an availability step is offered none.
/// A step's error and result, which a peer wrote, are drawn as text from outside (#2624): an
/// error as one code block that markup and fences in it can't close, a result with each link's
/// host shown, its hidden characters shown and counted and its remote images blocked.
/// The cases (tests/step_timeout.test.cjs) run in node on the small fake page of
/// tests/fake-page.cjs.
#[test]
fn resume_gives_a_step_its_timeout_cancelled_more_time_and_its_card_says_what_it_used() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/step_timeout.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the step timeout tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Resume… dialog offers a failed step that runs a model another model and reasoning effort
/// (#3830), from those its peer allows, or its squad's members, and another place offers its
/// own. Resuming asks {"how":"again","model":…,"effort":…} for what was picked and nothing for
/// what was left as it ran. Sending its work back takes neither, a step that runs no model is
/// offered neither, and a refusal shows in the agent's words keeping what was picked. The cases
/// (tests/resume_model.test.cjs) run in node on the small fake page of tests/fake-page.cjs.
#[test]
fn resume_offers_a_failed_step_the_models_and_efforts_of_its_peer_or_squad() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/resume_model.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the resume model tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A stopped run offers Resume… on its plan's card in Tasks and in its evidence run, whose
/// line also links the run it resumes and the runs that resume it. The dialog lists what
/// resuming reuses and runs, then each failed step's choice and a note, labelled above and
/// hinted below. It closes with Escape and Cancel, shows a refusal in the server's words, and
/// starts the run through POST /api/runs/{id}/resume, its button saying so meanwhile.
#[tokio::test]
async fn a_stopped_run_offers_resume_on_its_card_and_evidence_run_through_a_dialog() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let page = request(port, "GET", "/", &host, None, None).await.body;
    let at = |needle: &str| page.find(needle).expect(needle);
    let start = at(r#"<dialog id="resume-dialog""#);
    let dialog = &page[start..start + page[start..].find("</dialog>").unwrap()];
    for words in [
        r#"<div class="resume-lists" id="resume-lists" aria-live="polite"></div>"#,
        r#"<div class="resume-failed" id="resume-failed"></div>"#,
        r#"<span>Note <span class="muted">(optional)</span></span>"#,
        r#"<textarea id="resume-note" rows="3" maxlength="4000""#,
        r#"<span class="muted small" id="resume-note-hint">Told to the steps done again"#,
        r#"<p class="form-error" id="resume-error" role="alert"></p>"#,
        r#"<button type="button" class="btn" id="resume-cancel">Cancel</button>"#,
        r#"<button type="submit" class="btn primary" id="resume-submit" data-icon="run">Resume run</button>"#,
    ] {
        assert!(dialog.contains(words), "{words}: {dialog}");
    }
    let before = |a: &str, b: &str| dialog.find(a).unwrap() < dialog.find(b).unwrap();
    assert!(before("<span>Note", "<textarea") && before("<textarea", r#"id="resume-note-hint""#));
    assert!(before("resume-cancel", "resume-submit"));
    let start = at(r#"<dialog id="run-dialog""#);
    let run = &page[start..start + page[start..].find("</dialog>").unwrap()];
    assert!(
        run.contains(r#"<p id="run-resume" class="run-resume" hidden></p>"#),
        "{run}"
    );
    // An element the script looks up that isn't on the page stops it: the dialog's are in
    // it, the evidence run's line in that dialog.
    let js = request(port, "GET", "/resume.js", &host, None, None)
        .await
        .body;
    let ids = regex::Regex::new(r##""#([\w-]+)"##)
        .unwrap()
        .captures_iter(&js)
        .map(|c| c[1].to_owned())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.len() >= 12, "{ids:?}");
    for id in &ids {
        let there = match id.as_str() {
            "run-resume" => run,
            id if id.starts_with("resume-") => dialog,
            _ => page.as_str(),
        };
        assert!(
            there.contains(&format!(r#"id="{id}""#)),
            "#{id} isn't where the script looks for it"
        );
    }
    let app = request(port, "GET", "/app.js", &host, None, None)
        .await
        .body;
    let guarded = regex::Regex::new(r"for \(const id of \[([^\]]+)\]\) guardDialog")
        .unwrap()
        .captures(&app)
        .expect("app.js guards its dialogs")[1]
        .to_owned();
    assert!(guarded.contains("\"#resume-dialog\""), "{guarded}");
    assert!(
        js.contains(r##"$("#resume-cancel").addEventListener("click", () => dialog.close());"##),
        "Cancel doesn't close the dialog"
    );
    // The card offers it and links the runs, the evidence run says it, and the page sets
    // the dialog up.
    for wired in [
        "planResumeParts(",
        "resumeCardLine(resume)",
        "renderRunResume(id, run);",
        r##"onDialogReady("#resume-dialog", initResumeDialog);"##,
    ] {
        assert!(app.contains(wired), "{wired}");
    }
    // It starts the run, saying so meanwhile; a refusal shows in the server's words.
    for words in [
        r#"api(`/api/runs/${encodeURIComponent(run)}/resume`, { method: "POST""#,
        r#"busyButton(button, "Resuming…","#,
        r##"$("#resume-error").textContent = err.message;"##,
    ] {
        assert!(js.contains(words), "{words}");
    }
    agent.shutdown().await;
}

async fn auto_resume_plan(page: &ChatPage, text: &str) {
    let text = format!("retro: off\n{text}");
    let answer = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
}

async fn saved_resume_run(page: &ChatPage, count: usize) -> Vec<Value> {
    runs_listed(page.port, &page.token, count).await
}
