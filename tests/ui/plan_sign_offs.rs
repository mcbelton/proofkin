// The tests of plans' sign-offs: what the owner is shown to sign, and those a model signs for them.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

const SIGNOFF_PLAN: &str = "impl @worker:app build it
ok after impl approve @me Sign it";

async fn signoff_worker(profile: &Profile, repo: &std::path::Path) -> (Agent, Arc<Semaphore>) {
    signoff_worker_with(profile, repo, Access::WorkspaceWrite).await
}

/// [`signoff_worker`], giving the boss `access` to `app` (its own checks need full access).
async fn signoff_worker_with(
    profile: &Profile,
    repo: &std::path::Path,
    access: Access,
) -> (Agent, Arc<Semaphore>) {
    signoff_worker_with_config(profile, repo, access, |_| {}).await
}

async fn signoff_worker_with_config(
    profile: &Profile,
    repo: &std::path::Path,
    access: Access,
    configure: impl FnOnce(&mut AgentConfig),
) -> (Agent, Arc<Semaphore>) {
    let mut config = AgentConfig::new("worker", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.trust.allow(signoff_peer_with(
        "boss",
        profile.identity().unwrap().public(),
        access,
    ));
    let redo = Arc::new(Semaphore::new(0));
    config.executor = Some(Arc::new(Builder(redo.clone())));
    config.worktrees_dir = profile.dir.join("worktrees");
    config
        .shares
        .add_with(
            "app",
            repo,
            access,
            [("repo".into(), "git status --short".into())].into(),
            true,
        )
        .unwrap();
    configure(&mut config);
    (Agent::bind(config).await.unwrap().0, redo)
}

async fn start_signoff(page: &ChatPage, text: &str) -> String {
    let run = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(run.status, 200, "{}", run.body);
    open_signoff(page).await
}

async fn get_signoff_changes(page: &ChatPage, approval: &str) -> Value {
    let changes = page.call("GET", &format!("{approval}/changes"), None).await;
    assert_eq!(changes.status, 200, "{}", changes.body);
    changes.json()
}

const FILTERED_REVIEW: &str =
    "The model returned no content because the response was blocked by content filtering.";

struct SignoffReviewer {
    replies: Mutex<VecDeque<Result<String, &'static str>>>,
    prompts: Mutex<Vec<String>>,
    gate: Option<Arc<Semaphore>>,
    expected_effort: &'static str,
}

impl SignoffReviewer {
    fn new(replies: impl IntoIterator<Item = Result<&'static str, &'static str>>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().map(|r| r.map(str::to_owned)).collect()),
            prompts: Mutex::default(),
            gate: None,
            expected_effort: "medium",
        }
    }
}

#[async_trait]
impl Executor for SignoffReviewer {
    fn providers(&self) -> Vec<Provider> {
        vec![Provider::Codex, Provider::Copilot]
    }

    async fn list_models(&self, provider: Provider) -> anyhow::Result<Vec<Offered>> {
        if provider != Provider::Copilot {
            return Ok(Vec::new());
        }
        let offer = Offered::from_json(&json!({
            "id": "boss-reviewer",
            "supportedReasoningEfforts": ["high", "low", "medium"],
        }))
        .unwrap();
        Ok(vec![offer])
    }

    async fn execute(&self, task: &LlmTask, ctx: &TaskContext) -> anyhow::Result<Ran> {
        assert_eq!(task.provider, Provider::Copilot);
        assert_eq!(task.model.as_deref(), Some("boss-reviewer"));
        assert_eq!(task.effort.as_deref(), Some(self.expected_effort));
        assert_eq!(ctx.access, Access::ReadOnly);
        assert!(ctx.review_files && !task.question_only);
        assert!(task.mcp.is_empty() && ctx.mcp.is_empty());
        for dir in ["patches", "results"] {
            for entry in std::fs::read_dir(ctx.workspace.join(dir))? {
                let entry = entry?;
                let name = entry.file_name();
                let bytes = std::fs::read(entry.path())?.len();
                let listed = format!("`{dir}/{}` ({bytes} bytes)", name.to_string_lossy());
                assert!(task.prompt.contains(&listed), "missing file: {listed}");
            }
        }
        self.prompts.lock().unwrap().push(task.prompt.clone());
        if let Some(gate) = &self.gate {
            gate.acquire().await.unwrap().forget();
        }
        match self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("one model reply")
        {
            Ok(reply) => Ok(Ran::new(reply, Some("boss-reviewer-v2".into()))),
            Err(error) => anyhow::bail!("{error}"),
        }
    }
}

async fn submit_review_plan(page: &ChatPage, text: &str) {
    let text = format!("track: off\nretro: off\n{text}");
    let response = page
        .call("POST", "/api/plans", Some(json!({ "text": text })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
}

async fn delegated_handoff(page: &ChatPage, reason: &str) -> String {
    wait_until(reason, || {
        page.agent.approvals().iter().any(|a| {
            a.delegation_error
                .as_deref()
                .is_some_and(|text| text.contains(reason))
        })
    })
    .await;
    let state = page.call("GET", "/api/state", None).await.json();
    let approval = &state["approvals"][0];
    assert!(
        approval["delegation_error"]
            .as_str()
            .unwrap()
            .contains(reason)
    );
    format!("/api/approvals/{}", approval["id"])
}

#[tokio::test]
async fn the_boss_signs_a_delegated_review_and_records_it_on_the_card_feed_and_audit() {
    use proofkin::plan::StepState;
    use proofkin::runs::RunRecord;

    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    let (worker, _) = signoff_worker_with(&profile, repo.path(), Access::Full).await;
    let model = Arc::new(SignoffReviewer::new([Ok(
        "APPROVE\nChecked feature.txt and the repo check.",
    )]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    let path = "/api/plans/delegate";
    assert_eq!(page.call("GET", path, None).await.json()["enabled"], false);
    let set = page
        .call("PUT", path, Some(json!({ "enabled": true })))
        .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(set.json()["enabled"], true);
    assert!(profile.reload().unwrap().config.delegate_signoffs);
    submit_review_plan(&page, "impl @worker:app verify=repo build it\nok after impl approve @me Review the feature and repository check.").await;

    let runs = runs_listed(page.port, &page.token, 1).await;
    let run = RunRecord::load(&profile.runs_dir(), runs[0]["id"].as_str().unwrap()).unwrap();
    let StepState::Done {
        output,
        evidence: Some(evidence),
        verified,
        ..
    } = &run.steps[1].state
    else {
        panic!("expected a signed approval: {:?}", run.steps[1].state);
    };
    let expected = "Approved by boss (delegated): Checked feature.txt and the repo check.";
    assert_eq!(output, expected);
    assert!(*verified && evidence.delegated);
    assert_eq!(evidence.approved, Some(true));
    assert_eq!(evidence.provider, Some(Provider::Copilot));
    assert_eq!(evidence.model.as_deref(), Some("boss-reviewer-v2"));
    evidence.verify(&page.agent.id(), output).unwrap();
    let state = page.call("GET", "/api/state", None).await.json();
    let ok = step_of(state["tasks"].as_array().unwrap(), "ok");
    let detail = task_detail(page.port, &page.token, &ok["id"]).await;
    assert_eq!(detail["output"], expected);
    assert!(state["feed"].as_array().unwrap().iter().any(|item| {
        item["text"]
            .as_str()
            .is_some_and(|text| text.contains(expected) && text.contains("boss-reviewer-v2"))
    }));
    let audit = page.call("GET", "/api/audit", None).await.json();
    assert_eq!(audit["entries"][0]["model"], "boss-reviewer-v2");
    assert_eq!(
        audit["entries"][0]["approval_note"],
        "Checked feature.txt and the repo check."
    );
    assert_eq!(audit["entries"][0]["provider"], "copilot");
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    for text in [
        "Rule for external content",
        "Review the feature and repository check.",
        "built it",
        "`repo`: passed",
        "feature.txt",
        "+built",
    ] {
        assert!(
            prompts[0].contains(text),
            "missing {text:?}: {}",
            prompts[0]
        );
    }
    assert!(prompts[0].contains(r#"<external_content source="step:impl peer:worker patch">"#));
    let set = page
        .call("PUT", path, Some(json!({ "enabled": false })))
        .await;
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(page.call("GET", path, None).await.json()["enabled"], false);
    assert!(!profile.reload().unwrap().config.delegate_signoffs);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn turning_on_delegated_sign_offs_in_plans_reviews_a_waiting_sign_off() {
    use proofkin::evidence::Evidence;

    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([Ok("APPROVE\nChecked the waiting sign-off.")]);
    model.gate = Some(gate.clone());
    let model = Arc::new(model);
    let (page, server) = signoff_page_with_executor(profile, None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review this waiting sign-off").await;
    let approval =
        delegated_handoff(&page, "delegated sign-offs were off when this was asked").await;
    assert!(model.prompts.lock().unwrap().is_empty());

    let set = page
        .call(
            "PUT",
            "/api/plans/delegate",
            Some(json!({ "enabled": true })),
        )
        .await;
    assert_eq!(set.status, 200, "{}", set.body);
    wait_until("the boss reviews the waiting sign-off", || {
        !model.prompts.lock().unwrap().is_empty()
    })
    .await;
    let state = page.call("GET", "/api/state", None).await.json();
    let pending = &state["approvals"][0];
    assert_eq!(approval, format!("/api/approvals/{}", pending["id"]));
    assert!(pending["delegation_error"].is_null(), "{pending}");
    gate.add_permits(1);

    let runs = runs_listed(page.port, &page.token, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let saved = page
        .call("GET", &format!("/api/runs/{id}/file"), None)
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let step = &saved["steps"][0]["state"];
    let output = step["output"].as_str().unwrap();
    assert_eq!(
        output,
        "Approved by boss (delegated): Checked the waiting sign-off."
    );
    assert_eq!(step["verified"], true);
    let evidence: Evidence = serde_json::from_value(step["evidence"].clone()).unwrap();
    assert!(evidence.delegated);
    assert_eq!(evidence.approved, Some(true));
    evidence.verify(&page.agent.id(), output).unwrap();
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn enabling_delegated_sign_offs_in_the_profile_reviews_only_open_sign_offs() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    let model = Arc::new(SignoffReviewer::new([
        Ok("APPROVE\nChecked the work."),
        Ok("APPROVE\nChecked the work."),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    page.agent
        .watch_models(profile.clone(), None, Duration::from_millis(50));
    submit_review_plan(&page, "owner approve @me The owner will answer this").await;
    let off = "delegated sign-offs were off when this was asked";
    let owner = delegated_handoff(&page, off).await;
    let plan = page
        .call(
            "POST",
            "/api/plans",
            Some(json!({
                "text": "track: off\nretro: off\nwithdrawn approve @me This plan will be cancelled"
            })),
        )
        .await;
    assert_eq!(plan.status, 200, "{}", plan.body);
    let task = format!("/api/tasks/{}", plan.json()["steps"]["withdrawn"]);
    for text in [
        "first approve @me Review the first result",
        "second approve @me Review the second result",
    ] {
        submit_review_plan(&page, text).await;
    }
    wait_until("four open sign-offs with delegation off", || {
        let approvals = page.agent.approvals();
        approvals.len() == 4
            && approvals
                .iter()
                .all(|approval| approval.delegation_error.as_deref() == Some(off))
    })
    .await;
    let answer = page
        .call(
            "POST",
            &owner,
            Some(json!({ "approved": true, "note": "Owner note" })),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let cancelled = page.call("DELETE", &task, None).await;
    assert_eq!(cancelled.status, 200, "{}", cancelled.body);
    assert_eq!(page.agent.approvals().len(), 2);
    assert!(model.prompts.lock().unwrap().is_empty());

    // This writes profile.json the same way `proofkin plans delegate on` does.
    profile.set_delegate_signoffs(true).unwrap();
    runs_listed(page.port, &page.token, 4).await;
    assert!(page.agent.approvals().is_empty());
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    for criteria in ["Review the first result", "Review the second result"] {
        assert!(prompts.iter().any(|prompt| prompt.contains(criteria)));
    }
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn delegated_changes_redo_work_and_wait_when_the_rounds_are_used_up() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let (worker, redo) = signoff_worker(&profile, repo.path()).await;
    redo.add_permits(1);
    let note = "In changes.txt write: a line from the delegated review.";
    let first = "In changes.txt write: a line from the delegated review.\nMissing:\n\
                 - work: a line from the delegated review in changes.txt";
    let model = Arc::new(SignoffReviewer::new([
        Ok(
            "CHANGES\nIn changes.txt write: a line from the delegated review.\nMissing:\n\
            - work: a line from the delegated review in changes.txt",
        ),
        Ok(
            "CHANGES\nThe changelog still needs more detail.\nMissing:\n\
            - work: more detail in the changelog",
        ),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    submit_review_plan(
        &page,
        "impl @worker:app build it\nok after impl approve @me changes=1 Review it",
    )
    .await;
    let approval = delegated_handoff(&page, "no change rounds are left").await;
    let prompts = model.prompts.lock().unwrap().clone();
    let added = "+a line from the delegated review.";
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].contains(note) && prompts[1].contains(added));
    // The next review is told what the first sent the sign-off back for.
    assert!(prompts[1].contains(
        "<external_content source=\"earlier send-backs\">\n\
         - a line from the delegated review in changes.txt\n</external_content>"
    ));
    let shown = get_signoff_changes(&page, &approval).await;
    assert!(shown["steps"][0]["patch"].as_str().unwrap().contains(added));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1, "only the first answer was used: {audit:?}");
    assert_eq!(audit[0].approval_note.as_deref(), Some(first));
    assert!(
        audit[0]
            .origin
            .as_deref()
            .unwrap()
            .ends_with("asked for changes")
    );
    let response = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn restarting_a_pending_sign_off_does_not_restore_spent_change_rounds() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    let (worker, redo) = signoff_worker(&profile, repo.path()).await;
    redo.add_permits(2);
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    submit_review_plan(
        &page,
        "impl @worker:app build it\nok after impl approve @me changes=2 Review it",
    )
    .await;
    let first = open_signoff(&page).await;
    let response = page
        .call(
            "POST",
            &first,
            Some(json!({
                "approved": false, "changes": true, "note": "Add a changelog line."
            })),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_ne!(open_signoff(&page).await, first);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();

    profile.set_delegate_signoffs(true).unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([
        Ok(
            "CHANGES\nAdd more detail in changes.txt.\nMissing:\n- work: more detail in changes.txt",
        ),
        Ok("CHANGES\nThere still isn't enough detail.\nMissing:\n- work: enough detail"),
    ]);
    model.gate = Some(gate.clone());
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(Arc::new(model))).await;
    gate.add_permits(2);
    delegated_handoff(&page, "no change rounds are left").await;
    let entries = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(
        entries.len(),
        1,
        "only one delegated round remained: {entries:?}"
    );
    assert_eq!(
        entries[0].approval_note.as_deref(),
        Some("Add more detail in changes.txt.\nMissing:\n- work: more detail in changes.txt")
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// A sign-off whose results say what it asks for couldn't be produced where the workers run
/// (#1781): the boss's delegated judgment doesn't send it back, it leaves it to the owner with
/// what is missing and why, where the owner answers it.
#[tokio::test]
async fn a_delegated_sign_off_whose_results_report_an_environment_limit_waits_for_the_owner() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let (worker, redo) = signoff_worker(&profile, repo.path()).await;
    redo.add_permits(1);
    let model = Arc::new(SignoffReviewer::new([Ok(
        "CHANGES\n1. Run the 200-run loop on Linux.\nMissing:\n\
         - environment: the 200-run loop on Linux | why: impl reports WSL returned \
         Wsl/E_ACCESSDENIED, and no member of the squad runs Linux\n\
         Checked:\nThe Windows loop's results.",
    )]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    submit_review_plan(
        &page,
        "impl @worker:app build it\nok after impl approve @me changes=2 Run the 200-run loops \
         on Linux and Windows.",
    )
    .await;
    let approval = delegated_handoff(&page, "the workers can't produce where they run").await;
    let state = page.call("GET", "/api/state", None).await.json();
    let reason = state["approvals"][0]["delegation_error"].as_str().unwrap();
    assert!(
        reason.contains(
            "the 200-run loop on Linux (why: impl reports WSL returned Wsl/E_ACCESSDENIED, and \
             no member of the squad runs Linux)"
        ),
        "{reason}"
    );
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1, "{audit:?}");
    assert!(
        audit[0]
            .origin
            .as_deref()
            .unwrap()
            .ends_with("left for the owner")
    );
    let response = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let runs = runs_listed(page.port, &page.token, 1).await;
    let run = proofkin::runs::RunRecord::load(&profile.runs_dir(), runs[0]["id"].as_str().unwrap())
        .unwrap();
    let proofkin::plan::StepState::Done { output, .. } = &run.steps[1].state else {
        panic!(
            "the owner's approval ends the sign-off: {:?}",
            run.steps[1].state
        );
    };
    assert!(output.starts_with("Approved by boss"), "{output}");
    // It wasn't sent back: the work wasn't done again, and the model was asked once.
    assert_eq!(redo.available_permits(), 1);
    assert_eq!(model.prompts.lock().unwrap().len(), 1);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// The boss's delegated judgment sends a sign-off back once for a missing item (#1781): when a
/// later sign-off of the step finds the same item still missing, even after the boss restarted,
/// it goes to the owner, saying so.
#[tokio::test]
async fn a_second_delegated_send_back_for_the_same_item_goes_to_the_owner_after_a_restart() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let (worker, redo) = signoff_worker(&profile, repo.path()).await;
    redo.add_permits(1);
    let model = Arc::new(SignoffReviewer::new([
        Ok("CHANGES\n1. Add the Linux loop's results.\nMissing:\n\
            - work: the 200-run loop results on Linux\nChecked:\nfeature.txt"),
        Err("fake model is offline"),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    submit_review_plan(
        &page,
        "impl @worker:app build it\nok after impl approve @me changes=3 Review it",
    )
    .await;
    delegated_handoff(&page, "fake model is offline").await;
    let told = "<external_content source=\"earlier send-backs\">\n\
                - the 200-run loop results on Linux\n</external_content>";
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert!(!prompts[0].contains(told) && prompts[1].contains(told));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();

    let model = Arc::new(SignoffReviewer::new([Ok(
        "CHANGES\n1. Add the Linux loop's results.\nMissing:\n\
         - work: The 200-run loop results on Linux.\nChecked:\nchanges.txt",
    )]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    let approval = delegated_handoff(
        &page,
        "it was sent back once for this, and the same thing is still missing: The 200-run loop \
         results on Linux",
    )
    .await;
    assert!(model.prompts.lock().unwrap()[0].contains(told));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 2, "{audit:?}");
    assert!(
        audit[0]
            .origin
            .as_deref()
            .unwrap()
            .ends_with("asked for changes")
            && audit[1]
                .origin
                .as_deref()
                .unwrap()
                .ends_with("left for the owner"),
        "{audit:?}"
    );
    let response = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn opt_outs_and_microsoft_365_changes_leave_sign_offs_for_the_owner() {
    use proofkin::profile::{WorkIqAccount, WorkIqChanges, WorkIqConnection};

    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let mut profile = signoff_profile(home.path());
    profile.config.delegate_signoffs = true;
    profile.config.workiq = Some(WorkIqAccount {
        connection: WorkIqConnection::Cli {
            account: Some("owner@example.com".into()),
            program: None,
        },
        upn: "owner@example.com".into(),
        display_name: "Owner".into(),
        tenant_id: String::new(),
        added: 0,
    });
    profile.config.workiq_changes = Some(WorkIqChanges::default());
    profile.save().unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let model = Arc::new(SignoffReviewer::new([Ok(
        "APPROVE\nThe model should not be asked.",
    )]));
    let (page, server) =
        signoff_page_with_executor(profile, Some(&worker), Some(model.clone())).await;
    for text in [
        "ok approve @me delegate=off Review this yourself",
        "delegate: off\nok approve @me Review this yourself",
        "draft @worker:app build it\nok after draft approve @me Sign off the changes\nsend after ok @workiq apply=draft",
    ] {
        submit_review_plan(&page, text).await;
        let approval = open_signoff(&page).await;
        // Reject so the proposed Microsoft 365 changes are never applied.
        let result = page
            .call(
                "POST",
                &approval,
                Some(json!({ "approved": false, "note": "Owner review" })),
            )
            .await;
        assert_eq!(result.status, 200, "{text}: {}", result.body);
    }
    assert!(model.prompts.lock().unwrap().is_empty());
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

/// The change that keeps sign-offs with the owner, or goes back to the boss's setting.
fn sign_offs_kept(kept: bool) -> proofkin::owner_keeps::KeepsChange {
    use proofkin::owner_keeps::{DelegateKept, KeepsChange};

    KeepsChange {
        delegate: Some(if kept {
            DelegateKept::Off
        } else {
            DelegateKept::Default
        }),
        ..Default::default()
    }
}

/// Saves project shop, which keeps its sign-offs with the owner or doesn't.
fn shop_keeps_sign_offs(profile: &Profile, kept: bool) {
    use proofkin::project::{Project, ProjectStore};

    let shop = Project::new("shop", &["acme/web".to_owned()], &[], None).unwrap();
    ProjectStore::update(&profile.projects_path(), |store| {
        Ok(store.replace(shop, sign_offs_kept(kept)))
    })
    .unwrap();
}

async fn answer_signoff(page: &ChatPage, approval: &str, approved: bool) {
    let answer = json!({ "approved": approved, "note": "Owner review" });
    let result = page.call("POST", approval, Some(answer)).await;
    assert_eq!(result.status, 200, "{}", result.body);
}

const SHOP_KEEPS: &str = "The owner signs off: project shop keeps sign-offs with the owner.";

/// A project that keeps its sign-offs (#4620) leaves its plans' to the owner with delegation
/// on, also once delegation is turned off and on, until it no longer keeps them; a plan outside
/// it is delegated.
#[tokio::test]
async fn a_project_that_keeps_sign_offs_leaves_them_to_the_owner_and_others_are_delegated() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    shop_keeps_sign_offs(&profile, true);
    let model = Arc::new(SignoffReviewer::new([
        Ok("APPROVE\nOutside the project."),
        Ok("APPROVE\nThe project no longer keeps it."),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "project: shop\nok approve @me Review it").await;
    let approval = delegated_handoff(&page, SHOP_KEEPS).await;
    for enabled in [false, true] {
        let set = json!({ "enabled": enabled });
        let set = page.call("PUT", "/api/plans/delegate", Some(set)).await;
        assert_eq!(set.status, 200, "{}", set.body);
    }
    assert!(model.prompts.lock().unwrap().is_empty());

    submit_review_plan(&page, "ok approve @me Review it").await;
    runs_listed(page.port, &page.token, 1).await;
    assert_eq!(model.prompts.lock().unwrap().len(), 1);
    assert_eq!(delegated_handoff(&page, SHOP_KEEPS).await, approval);
    assert_eq!(page.agent.approvals().len(), 1);
    // Once the project no longer keeps it, the boss answers the one that waits.
    shop_keeps_sign_offs(&profile, false);
    runs_listed(page.port, &page.token, 2).await;
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_project_that_starts_keeping_sign_offs_during_a_review_leaves_it_to_the_owner() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    shop_keeps_sign_offs(&profile, false);
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([Ok("APPROVE\nToo late.")]);
    model.gate = Some(gate.clone());
    let model = Arc::new(model);
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "project: shop\nok approve @me Review it").await;
    wait_until("the model is reviewing", || {
        !model.prompts.lock().unwrap().is_empty()
    })
    .await;
    shop_keeps_sign_offs(&profile, true);
    gate.add_permits(1);
    let approval = delegated_handoff(&page, SHOP_KEEPS).await;
    answer_signoff(&page, &approval, true).await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

/// A repository's setting (#4620) holds for a plan in no project whose steps work in it, by
/// the folder a peer linked to it, and not for one that works in another repository.
#[tokio::test]
async fn a_repository_that_keeps_sign_offs_leaves_those_of_plans_in_no_project_to_the_owner() {
    use proofkin::github::{Repo, RepoStore};
    use proofkin::repo_settings::change_keeps;

    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    change_keeps(&profile, "github.com/acme/web", sign_offs_kept(true)).unwrap();
    let links = home.path().join("worker-repos.json");
    let (worker, _) =
        signoff_worker_with_config(&profile, repo.path(), Access::WorkspaceWrite, |config| {
            let linked = Repo {
                name: "app".into(),
                slug: "acme/web".into(),
                host: "github.com".into(),
                path: config.shares.get("app").unwrap().path.clone(),
                branch: "main".into(),
            };
            let store = RepoStore {
                repos: vec![linked],
            };
            store.save(&links).unwrap();
            config.repos_path = Some(links);
        })
        .await;
    let model = Arc::new(SignoffReviewer::new([Ok("APPROVE\nAnother repository.")]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    let plan = "ok approve @me Start?\nimpl after ok @worker:app build it";
    submit_review_plan(&page, plan).await;
    let why = "The owner signs off: repository github.com/acme/web keeps sign-offs with the owner.";
    let approval = delegated_handoff(&page, why).await;
    assert!(model.prompts.lock().unwrap().is_empty());
    answer_signoff(&page, &approval, false).await;
    // Finished work there too, by what the worker's evidence says.
    let finished = "impl @worker:app build it\nok after impl approve @me Fine?";
    submit_review_plan(&page, finished).await;
    let approval = delegated_handoff(&page, why).await;
    assert!(model.prompts.lock().unwrap().is_empty());
    answer_signoff(&page, &approval, false).await;

    change_keeps(&profile, "github.com/acme/web", sign_offs_kept(false)).unwrap();
    change_keeps(&profile, "github.com/acme/api", sign_offs_kept(true)).unwrap();
    submit_review_plan(&page, plan).await;
    wait_until("the boss answers the sign-off", || {
        model.prompts.lock().unwrap().len() == 1 && page.agent.approvals().is_empty()
    })
    .await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_setting_that_cant_be_read_keeps_the_sign_off_with_the_owner_and_says_so() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let damaged = profile.dir.join("repo-settings.json");
    std::fs::write(&damaged, "{").unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([Ok("APPROVE\nToo late.")]);
    model.gate = Some(gate.clone());
    let model = Arc::new(model);
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let why = "The owner signs off: the repositories' settings couldn't be read.";
    let approval = delegated_handoff(&page, why).await;
    assert!(model.prompts.lock().unwrap().is_empty());
    answer_signoff(&page, &approval, true).await;
    runs_listed(page.port, &page.token, 1).await;

    // A plan can't start while its project can't be read, so that happens during the review.
    std::fs::remove_file(&damaged).unwrap();
    shop_keeps_sign_offs(&profile, false);
    submit_review_plan(&page, "project: shop\nok approve @me Review it").await;
    wait_until("the model is reviewing", || {
        !model.prompts.lock().unwrap().is_empty()
    })
    .await;
    std::fs::write(profile.projects_path(), "{").unwrap();
    gate.add_permits(1);
    let why = "The owner signs off: project shop's setting couldn't be read.";
    let approval = delegated_handoff(&page, why).await;
    answer_signoff(&page, &approval, true).await;
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[test]
fn the_plan_parser_accepts_only_delegate_off_on_signoffs_and_pull_request_steps() {
    use proofkin::plan::Plan;

    let plan =
        Plan::parse("impl @worker:app Build\nship after impl pr @worker:app delegate=off Publish")
            .unwrap();
    assert!(plan.steps[1].delegate_off);
    for (text, reason) in [
        (
            "impl @worker:app Build\nship after impl pr @worker:app delegate=on Publish",
            "only takes 'off'",
        ),
        ("delegate: on\nok approve @me Review", "only takes 'off'"),
        ("ok approve @me delegate=on Review", "only takes 'off'"),
        ("impl @worker:app delegate=off Build", "only for sign-offs"),
    ] {
        assert!(Plan::parse(text).unwrap_err().to_string().contains(reason));
    }
}

#[tokio::test]
async fn the_owners_answer_wins_while_the_delegate_is_reviewing() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let mut model = SignoffReviewer::new([Ok("APPROVE\nModel note")]);
    model.gate = Some(gate.clone());
    let model = Arc::new(model);
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let approval = open_signoff(&page).await;
    wait_until("the model is reviewing", || {
        !model.prompts.lock().unwrap().is_empty()
    })
    .await;
    let result = page
        .call(
            "POST",
            &approval,
            Some(json!({ "approved": true, "note": "Owner note" })),
        )
        .await;
    assert_eq!(result.status, 200, "{}", result.body);
    gate.add_permits(1);
    runs_listed(page.port, &page.token, 1).await;
    let state = page.call("GET", "/api/state", None).await.json();
    let ok = step_of(state["tasks"].as_array().unwrap(), "ok");
    let detail = task_detail(page.port, &page.token, &ok["id"]).await;
    assert_eq!(detail["output"], "Approved by boss: Owner note");
    assert!(
        AuditLog::read(&profile.audit_path(), 10)
            .unwrap()
            .is_empty()
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_model_failure_or_incomplete_review_leaves_the_sign_off_open_with_a_reason() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let model = Arc::new(SignoffReviewer::new([
        Err("fake model is offline"),
        Ok("INCOMPLETE\nThe reader couldn't show the rest of the patch."),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    for reason in [
        "fake model is offline",
        "The reader couldn't show the rest of the patch.",
    ] {
        submit_review_plan(&page, "ok approve @me Review it").await;
        let approval = delegated_handoff(&page, reason).await;
        let result = page
            .call("POST", &approval, Some(json!({ "approved": true })))
            .await;
        assert_eq!(result.status, 200, "{}", result.body);
    }
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    assert!(
        AuditLog::read(&profile.audit_path(), 10)
            .unwrap()
            .is_empty()
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_blocked_delegated_review_retries_once_then_names_copilots_filter() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let model = Arc::new(SignoffReviewer::new([
        Ok(FILTERED_REVIEW),
        Ok(FILTERED_REVIEW),
    ]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let blocked = "the model's answer was blocked by Copilot's content filtering";
    let approval = delegated_handoff(&page, blocked).await;
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    let instruction = "Name files and line numbers instead of quoting code.";
    assert!(!prompts[0].contains(instruction));
    assert!(prompts[1].contains(instruction));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1);
    let error = audit[0].error.as_deref().unwrap();
    assert!(error.starts_with(blocked) && error.contains(FILTERED_REVIEW));
    let result = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(result.status, 200, "{}", result.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn an_unreadable_delegated_review_shows_a_safe_excerpt_on_the_card_and_in_audit() {
    let home = tempfile::tempdir().unwrap();
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let padding = "é".repeat(148);
    let secret_tail = "a".repeat(36);
    let reply = format!(
        "**APPROVE**\nChecked\t{padding} ghp_{esc}{secret_tail}{bell} and more after the limit",
        esc = char::from(27),
        bell = char::from(7),
    );
    let model = Arc::new(SignoffReviewer::new([]));
    model
        .replies
        .lock()
        .unwrap()
        .extend([Ok(reply.clone()), Ok(reply)]);
    let (page, server) =
        signoff_page_with_executor(profile.clone(), None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    delegated_handoff(&page, "; reply: **APPROVE** Checked").await;
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    let state = page.call("GET", "/api/state", None).await.json();
    let reason = state["approvals"][0]["delegation_error"].as_str().unwrap();
    let excerpt = reason.split_once("; reply: ").unwrap().1;
    assert_eq!(excerpt.chars().count(), 200);
    assert!(excerpt.contains("[REDACTED:github-token]"), "{excerpt}");
    assert!(!excerpt.contains("ghp_") && !reason.chars().any(char::is_control));
    let audit = AuditLog::read(&profile.audit_path(), 10).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].outcome, proofkin::audit::Outcome::Failed);
    assert_eq!(audit[0].error.as_deref(), Some(reason));
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn a_retry_that_approves_signs_as_the_delegate_at_the_owners_effort() {
    use proofkin::evidence::Evidence;

    let home = tempfile::tempdir().unwrap();
    let mut profile = signoff_profile(home.path());
    profile.config.delegate_signoffs = true;
    profile
        .config
        .models
        .entry(Provider::Copilot)
        .or_default()
        .effort = Some("high".into());
    profile.save().unwrap();
    let mut model = SignoffReviewer::new([Ok(FILTERED_REVIEW), Ok("APPROVE\nChecked it.")]);
    model.expected_effort = "high";
    let model = Arc::new(model);
    let (page, server) = signoff_page_with_executor(profile, None, Some(model.clone())).await;
    submit_review_plan(&page, "ok approve @me Review it").await;
    let runs = runs_listed(page.port, &page.token, 1).await;
    let id = runs[0]["id"].as_str().unwrap();
    let saved = page
        .call("GET", &format!("/api/runs/{id}/file"), None)
        .await;
    assert_eq!(saved.status, 200, "{}", saved.body);
    let saved = saved.json();
    let step = &saved["steps"][0]["state"];
    let output = step["output"].as_str().unwrap();
    assert_eq!(output, "Approved by boss (delegated): Checked it.");
    assert_eq!(step["verified"], true);
    let evidence: Evidence = serde_json::from_value(step["evidence"].clone()).unwrap();
    assert!(evidence.delegated);
    assert_eq!(evidence.approved, Some(true));
    evidence.verify(&page.agent.id(), output).unwrap();
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[tokio::test]
async fn delegated_review_leaves_a_patch_over_four_mb_for_the_owner() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = signoff_profile(home.path());
    profile.set_delegate_signoffs(true).unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let model = Arc::new(SignoffReviewer::new([]));
    let (page, server) =
        signoff_page_with_executor(profile.clone(), Some(&worker), Some(model.clone())).await;
    submit_review_plan(
        &page,
        "impl @worker:app build oversized patch\nok after impl approve @me changes=3 Review it",
    )
    .await;
    let approval = delegated_handoff(
        &page,
        "step impl isn't available for review (limit 4 MB): too large to send",
    )
    .await;
    let shown = get_signoff_changes(&page, &approval).await;
    assert!(shown["steps"][0]["patch"].is_null());
    assert_eq!(
        shown["steps"][0]["reason"],
        "too large to send: see the branch"
    );
    assert!(model.prompts.lock().unwrap().is_empty());
    assert!(
        AuditLog::read(&profile.audit_path(), 10)
            .unwrap()
            .is_empty()
    );
    let response = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(response.status, 200, "{}", response.body);
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn an_owner_signoff_shows_the_workers_signed_patch_and_file_counts() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    std::fs::write(repo.path().join("feature.txt"), b"old").unwrap();
    std::fs::write(repo.path().join("changes.txt"), b"changelog").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(
        repo.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "seed",
        ],
    );
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let (page, server) = signoff_page(profile, Some(&worker)).await;
    let plan = format!(
        "{SIGNOFF_PLAN}
review after ok,impl @worker:app apply=impl review it
final after review approve @me Sign off the review"
    );
    let approval = start_signoff(&page, &plan).await;
    let changes = get_signoff_changes(&page, &approval).await;
    let steps = changes["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 1, "{changes}");
    let step = &steps[0];
    assert_eq!(step["step"], "impl");
    assert_eq!(step["peer"], "worker");
    assert_eq!(
        step["files"],
        json!([{ "path": "feature.txt", "added": 1, "removed": 1 }])
    );
    assert_eq!(step["verified"], true);
    let patch = step["patch"].as_str().unwrap();
    assert!(
        patch.contains("-old") && patch.contains("+built"),
        "{patch}"
    );

    let answer = page
        .call("POST", &approval, Some(json!({ "approved": true })))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        page.call("GET", &format!("{approval}/changes"), None)
            .await
            .status,
        404
    );
    // The next sign-off is after the review, not impl. It still covers the work applied.
    let approval = open_signoff(&page).await;
    let changes = get_signoff_changes(&page, &approval).await;
    let steps = changes["steps"].as_array().unwrap();
    assert_eq!(steps[0]["step"], "impl", "{changes}");
    assert_eq!(steps[0]["patch"], patch);
    assert!(steps.iter().all(|s| s["verified"] == true), "{changes}");
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn the_plan_card_distinguishes_a_review_redo_from_its_waiting_signoff() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, redo) = signoff_worker_with(&profile, repo.path(), Access::Full).await;
    let (page, server) = signoff_page(profile, Some(&worker)).await;
    let first = start_signoff(
        &page,
        "fix @worker:app verify=repo attempts=3 build it\nreview after fix approve @me changes=3 Sign it",
    )
    .await;
    let answer = page
        .call(
            "POST",
            &first,
            Some(json!({
                "approved": false,
                "changes": true,
                "note": "Add a <changelog> line\nMore detail on the second line",
            })),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body);

    // Hold the redo open until its peer's attempt text has replaced the initial progress.
    let while_redoing = tokio::time::timeout(wait(), async {
        loop {
            let state = page.call("GET", "/api/state", None).await.json();
            if state["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|task| task["step"] == "fix" && task["progress"]["attempt"] == 1)
            {
                return state["tasks"].clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker is on its first attempt of the redo");
    // The state's tasks are summaries: a card shows its result once its detail is read (#3505).
    let in_detail = async |tasks: &Value| {
        let mut detailed = Vec::new();
        for task in tasks.as_array().unwrap() {
            detailed.push(task_detail(page.port, &page.token, &task["id"]).await);
        }
        Value::Array(detailed)
    };
    let while_redoing = in_detail(&while_redoing).await;
    redo.add_permits(1);
    assert_ne!(open_signoff(&page).await, first);
    let asked_again = page.call("GET", "/api/state", None).await.json();
    let asked_again = in_detail(&asked_again["tasks"]).await;

    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("review_redo.test.cjs");
    let out = std::process::Command::new("node")
        .arg(cases)
        .arg(json!([while_redoing, asked_again]).to_string())
        .output()
        .expect("node must be installed to run the plan card tests");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_signoff_withholds_a_patch_altered_after_signing() {
    let (home, repo) = (tempfile::tempdir().unwrap(), git_repo());
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (worker, _) = signoff_worker(&profile, repo.path()).await;
    let (page, server) = signoff_page(profile.clone(), Some(&worker)).await;
    let approval = start_signoff(&page, SIGNOFF_PLAN).await;
    assert_eq!(
        get_signoff_changes(&page, &approval).await["steps"][0]["verified"],
        true
    );

    // Alter the patch the waiting run kept for a restart, leaving the signed evidence alone.
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    let progress = std::fs::read_dir(profile.runs_in_progress_dir())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut kept: Value = serde_json::from_slice(&std::fs::read(&progress).unwrap()).unwrap();
    let patch = kept["patches"]["impl"].as_str().unwrap();
    kept["patches"]["impl"] = json!(patch.replace("+built", "+altered"));
    std::fs::write(progress, serde_json::to_vec(&kept).unwrap()).unwrap();

    let (page, server) = signoff_page(profile, None).await;
    let approval = open_signoff(&page).await;
    let changes = get_signoff_changes(&page, &approval).await;
    assert_eq!(
        changes,
        json!({ "steps": [{
        "step": "impl", "peer": "worker",
        "files": [{ "path": "feature.txt", "added": null, "removed": null }],
        "verified": false, "patch": null, "reason": "the patch isn't the one its peer signed"
    }] })
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
    worker.shutdown().await;
}

#[tokio::test]
async fn a_signoff_with_no_earlier_work_lists_no_changes() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (page, server) = signoff_page(profile, None).await;
    let approval = start_signoff(&page, "ok approve @me Decide").await;
    assert_eq!(
        get_signoff_changes(&page, &approval).await,
        json!({ "steps": [] })
    );
    page.agent.shutdown().await;
    server.stopped().await.unwrap();
}

#[test]
fn the_signoff_card_lists_work_and_renders_the_patch_as_text() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/signoff_changes.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the sign-off changes tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Issue #2670: an Approve sent again with its Idempotency-Key, as a second click or a retry
/// is, acts once: the agent answers it as it answered the first, and the request is approved
/// once. Another key acts again (here refused, the request being answered already), and a key
/// that isn't one is refused in the agent's words.
#[tokio::test]
async fn an_approve_sent_again_with_its_idempotency_key_acts_once() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = ui_of(home.path(), "owner").await;
    let host = format!("127.0.0.1:{port}");
    let asker = agent.clone();
    let waiting = tokio::spawn(async move {
        asker
            .request_approval(None, "Plan step ship", "Ship it?")
            .await
    });
    let read = || request(port, "GET", "/api/state", &host, Some(&token), None);
    let approval = tokio::time::timeout(wait(), async {
        loop {
            if let Some(a) = read().await.json()["approvals"]
                .as_array()
                .and_then(|a| a.first().cloned())
            {
                return a;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the approval is asked for");
    let path = format!("/api/approvals/{}", approval["id"]);
    let approve = |key: &'static str| {
        let (host, token, path) = (host.clone(), token.clone(), path.clone());
        async move {
            request_with(
                port,
                "POST",
                &path,
                &host,
                Some(&token),
                Some(r#"{"approved":true}"#),
                &[("Idempotency-Key", key)],
            )
            .await
        }
    };

    let first = approve("0f3a9c51d2e84b76a1c0e9f2d3b4a5c6").await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(waiting.await.unwrap().unwrap().ok);
    let again = approve("0f3a9c51d2e84b76a1c0e9f2d3b4a5c6").await;
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body, first.body);
    let approved = format!("You approved request #{}", approval["id"]);
    let feed = read().await.json()["feed"].to_string();
    assert_eq!(feed.matches(&approved).count(), 1, "{feed}");

    let other = approve("a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2").await;
    assert_eq!(other.status, 400, "it acts, and is refused: {}", other.body);
    let bad = approve("not one!").await;
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert_eq!(
        bad.json()["error"],
        "An Idempotency-Key is 1 to 64 letters, digits, - or _."
    );
    agent.shutdown().await;
}
