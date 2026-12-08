//! Tracking a plan's run as it goes: starting, resuming or taking up its tracking, and
//! keeping what may hold Microsoft 365 content off GitHub.

use super::*;

enum Msg {
    Step(String, Box<StepState>),
    Paused(Box<crate::plan::Paused>),
    Finish(Box<RunRecord>),
}

/// Tells a tracked run's plan record what its owner paused (see [`Tracking::pauses`]); it
/// doesn't keep the tracking going.
#[derive(Clone)]
pub struct PauseNotice(tokio::sync::mpsc::WeakUnboundedSender<Msg>);

impl PauseNotice {
    pub fn paused(&self, paused: &crate::plan::Paused) {
        if let Some(tx) = self.0.upgrade() {
            let _ = tx.send(Msg::Paused(Box::new(paused.clone())));
        }
    }
}

/// A run being tracked: set up by [`start`], told about each step's state with
/// [`Tracking::update`] (which never waits) and ended with [`Tracking::finish`].
pub struct Tracking {
    tx: tokio::sync::mpsc::UnboundedSender<Msg>,
    task: tokio::task::JoinHandle<TrackedRun>,
    /// The issue references each step's task carries (see [`crate::plan::RunContext`]).
    pub refs: HashMap<String, Vec<String>>,
    /// The text of the issue each step that names one (`issue=#N`) works on, by step:
    /// its title and body, redacted and cut, for its task (see
    /// [`crate::plan::RunContext::issue_texts`]).
    pub texts: HashMap<String, String>,
    /// The issues, as set up when the run started.
    pub tracked: TrackedRun,
}

impl Tracking {
    pub fn update(&self, step: &str, state: &StepState) {
        if !matches!(state, StepState::Waiting | StepState::WaitingForPeer { .. }) {
            let _ = self
                .tx
                .send(Msg::Step(step.to_owned(), Box::new(state.clone())));
        }
    }

    /// Where to tell the plan record what its owner paused, while it is tracked.
    pub fn pauses(&self) -> PauseNotice {
        PauseNotice(self.tx.downgrade())
    }

    /// Ends the run on its issues (waiting for the updates before it) and returns
    /// where it is tracked, with every problem.
    pub async fn finish(self, run: &RunRecord) -> TrackedRun {
        let mut fallback = self.tracked.clone();
        let _ = self.tx.send(Msg::Finish(Box::new(run.clone())));
        drop(self.tx);
        match tokio::time::timeout(FINISH_TIMEOUT, self.task).await {
            Ok(Ok(tracked)) => tracked,
            _ => {
                fallback
                    .problems
                    .push("tracking didn't catch up in time: the issues may be behind".into());
                fallback
            }
        }
    }
}

/// Starts tracking `plan`'s run `run_id` (by agent `agent`) with `profile`'s tracker
/// and GitHub account: sets up its issues before its steps start, and posts its plan
/// record (`info`). None if the plan says `track: off` or the profile has no tracker.
pub async fn start(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    info: &PlanInfo,
) -> Result<Option<Tracking>> {
    check_plan(profile, plan)?;
    let Some((store, config)) = Slot::for_plan(profile, plan)? else {
        return Ok(None);
    };
    start_planned(
        config.api(profile)?,
        config,
        plan,
        run_id,
        agent,
        Some(store),
        info,
    )
    .await
    .map(Some)
}

/// [`start`] with `api` and `config` and where to save waiting issues, if any, for a run
/// without a plan ID.
#[cfg(test)]
pub(super) async fn start_with(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
) -> Result<Tracking> {
    start_planned(
        api,
        config,
        plan,
        run_id,
        agent,
        open_runs,
        &PlanInfo::default(),
    )
    .await
}

/// [`start`] with `api` and `config` and where to save waiting issues, if any.
pub(super) async fn start_planned(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    info: &PlanInfo,
) -> Result<Tracking> {
    let tracker = Tracker::connect(api, config).await?;
    let board_problem = tracker.board_problem.clone();
    let mut run = Run::begin(tracker, plan, run_id, agent, open_runs, info).await?;
    if let Some(p) = board_problem {
        run.problems
            .insert(0, format!("the board isn't updated: {p}"));
    }
    Ok(follow(run, plan))
}

/// Takes the tracking of `plan`'s run `run_id` up again after its agent restarted (see
/// [`crate::plan::Resume`]), on the issues it had (`tracked`): nothing is made, linked or
/// put on the board again, and the issues of the steps that finished stay as they are. Its
/// plan record is edited from where it was (or posted, if it had none).
/// None if the run wasn't tracked.
pub async fn resume(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Option<Tracking>> {
    let Some((store, config)) = resume_config(profile, plan, tracked)? else {
        return Ok(None);
    };
    resume_with(
        config.api(profile)?,
        config,
        plan,
        run_id,
        agent,
        Some(store),
        tracked,
        info,
    )
    .await
    .map(Some)
}

fn resume_config(
    profile: &Profile,
    plan: &Plan,
    tracked: &TrackedRun,
) -> Result<Option<(OpenRuns, TrackerConfig)>> {
    let Some(issue) = &tracked.issue else {
        return Ok(None);
    };
    let from_url = issue.location();
    let repo = tracked
        .repo
        .as_deref()
        .or_else(|| from_url.map(|(_, repo)| repo))
        .context("the run's GitHub repository is unknown")?;
    let host = match from_url {
        Some((host, _)) => host.to_owned(),
        None => github_host(profile)?,
    };
    Slot::for_repo(profile, repo, &host, Slot::preferred(plan.kind)).map(Some)
}

/// [`resume`] with `api` and `config` and where to save waiting issues, if any.
#[allow(clippy::too_many_arguments)]
async fn resume_with(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Tracking> {
    let mut run = taken_up(api, config, plan, run_id, agent, open_runs, tracked, info).await?;
    if run.record.comment.is_none() {
        run.post_record(Wait::Paced).await;
    } else {
        run.record.changed = true;
    }
    Ok(follow(run, plan))
}

/// Takes the issues of stopped run `info.resumes` (`tracked`) up for run `run_id`, which
/// resumes it (see [`crate::resume`]): the same run issue, reopened if it was closed and set
/// In progress, with a new plan record and a comment saying so, and its steps' sub-issues,
/// which the steps that run again update as a new run's steps do. Nothing is made or linked
/// again. None if that run wasn't tracked.
pub async fn take_up(
    profile: &Profile,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Option<Tracking>> {
    let Some((store, config)) = resume_config(profile, plan, tracked)? else {
        return Ok(None);
    };
    let api = config.api(profile)?;
    take_up_with(api, config, plan, run_id, agent, Some(store), tracked, info)
        .await
        .map(Some)
}

/// [`take_up`] with `api` and `config` and where to save waiting issues, if any.
#[allow(clippy::too_many_arguments)]
pub(super) async fn take_up_with(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Tracking> {
    let mut run = taken_up(api, config, plan, run_id, agent, open_runs, tracked, info).await?;
    // The problems the stopped run had tracking it were its own, and so is its record.
    run.problems.clear();
    run.record.comment = None;
    run.post_record(Wait::Paced).await;
    let mut ops = Vec::new();
    if !run.issue.open {
        ops.push(op(
            "reopenIssue",
            "ReopenIssueInput",
            json!({ "issueId": run.issue.id }),
        ));
        run.issue.open = true;
    }
    let resumes = info.resumes.clone().unwrap_or_default();
    let mut body = format!(
        "🔁 {} of **{agent}** resumes {}, which stopped: the steps that finished there are reused as they ended, and the others run again on their issues.",
        run_name_first(info.plan, run_id),
        run_name(resumes.plan, &resumes.run)
    );
    if let Some(record) = &run.record.comment {
        body += &format!(" Its plan record: {}", record.url);
    }
    ops.push(op(
        "addComment",
        "AddCommentInput",
        json!({ "subjectId": run.issue.id, "body": body }),
    ));
    if let Some(item) = run.issue.item.clone() {
        ops.extend(run.tracker.status_op(&item, Status::InProgress));
        ops.extend(run.tracker.agent_op(&item, agent));
    }
    run.apply_ops("RunResume", ops, "taking up the run's issue")
        .await;
    Ok(follow(run, plan))
}

/// The [`Run`] of `plan`'s run `run_id` on the issues `tracked` names, as they are now:
/// the step issues that are still there are claimed for it.
#[allow(clippy::too_many_arguments)]
async fn taken_up(
    api: Arc<dyn Api>,
    config: TrackerConfig,
    plan: &Plan,
    run_id: &str,
    agent: &str,
    open_runs: Option<OpenRuns>,
    tracked: &TrackedRun,
    info: &PlanInfo,
) -> Result<Run> {
    let issue = tracked.issue.as_ref().context("the run wasn't tracked")?;
    let tracker = Tracker::connect(api, config).await?;
    let repo = &tracker.config.repo;
    let run_location = issue.location();
    let wanted = tracked
        .steps
        .iter()
        .map(|(step, reference)| {
            let name = reference
                .location()
                .filter(|(host, name)| {
                    *host == tracker.config.host
                        && !run_location.is_some_and(|(_, local)| local.eq_ignore_ascii_case(name))
                })
                .map_or(repo.as_str(), |(_, name)| name);
            (step, (name, reference.number))
        })
        .collect::<BTreeMap<_, _>>();
    let existing = tracker
        .issues_by_repo(
            std::iter::once((repo.as_str(), issue.number)).chain(wanted.values().copied()),
        )
        .await?;
    let run_issue = &existing[repo.as_str()][&issue.number];
    let mut claim = Claim::new(&tracker.config);
    let mut steps = BTreeMap::new();
    for (step, (repo, number)) in wanted {
        let issue = &existing[repo][&number];
        claim.take(issue);
        steps.insert(step.clone(), issue.clone());
    }
    let mut run = Run {
        issue: StepIssue::from(run_issue),
        previous: run_issue.status.clone(),
        own_issue: made_by_a_run(run_issue),
        continues: tracked.continues,
        texts: plan
            .steps
            .iter()
            .filter(|s| s.issue.is_some())
            .filter_map(|s| {
                let issue = steps.get(&s.id)?;
                Some((s.id.clone(), issue_text(&issue.repo, issue)))
            })
            .collect(),
        steps: steps
            .iter()
            .map(|(id, i)| (id.clone(), StepIssue::from(i)))
            .collect(),
        tracker,
        run_id: run_id.to_owned(),
        agent: agent.to_owned(),
        problems: tracked.problems.clone(),
        last: HashMap::new(),
        open_runs,
        claim,
        record: Record::new(plan, info, tracked.record.clone()),
        late: Late::default(),
    };
    run.seed_record().await;
    Ok(run)
}

/// The [`Tracking`] that follows `run` of `plan`: its steps' states and its end. Its plan
/// record is edited at most once every [`RECORD_EDIT_GAP`] while the run runs, each edit
/// with every change since the last. What the run's start left for later (see
/// [`Run::catch_up`]) is done once the account's pacer lets it, and given up on when the run
/// ends if it doesn't let it soon enough (see [`Run::end_late`]).
pub(super) fn follow(mut run: Run, plan: &Plan) -> Tracking {
    let refs = issue_refs(plan, &run);
    let texts = run.texts.clone();
    let tracked = run.tracked();
    let plan = plan.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        // The steps whose results held Microsoft 365 content, as they ended.
        let mut held = HashSet::new();
        loop {
            let edit = run
                .record
                .changed
                .then(|| run.record.edited + RECORD_EDIT_GAP);
            let late = run.late_due();
            let msg = tokio::select! {
                msg = rx.recv() => msg,
                () = until(edit) => {
                    run.edit_record().await;
                    continue;
                }
                () = until(late) => {
                    run.catch_up(&plan, Wait::Paced).await;
                    continue;
                }
            };
            let Some(msg) = msg else {
                break;
            };
            match msg {
                Msg::Step(id, state) => {
                    if let Some(step) = plan.steps.iter().find(|s| s.id == id) {
                        let m365 = holds_m365(&plan, step, &state, &held);
                        if m365 && state.finished() {
                            held.insert(id);
                        }
                        run.update(step, &state, m365).await;
                    }
                }
                Msg::Paused(paused) => {
                    if run.record.info.paused != *paused {
                        run.record.info.paused = *paused;
                        run.record.changed = true;
                    }
                }
                Msg::Finish(record) => {
                    run.end_late(&plan).await;
                    run.finish(&record).await;
                }
            }
        }
        if run.record.changed {
            tokio::time::sleep_until(run.record.edited + RECORD_EDIT_GAP).await;
            run.edit_record().await;
        }
        run.tracked()
    });
    Tracking {
        tx,
        task,
        refs,
        texts,
        tracked,
    }
}

/// Waits until `at`, or for ever without it.
async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Whether what `step` ends with (its result, or why it failed) may hold Microsoft 365
/// content, which never goes on GitHub: the tracker's repository may be public, and no grant
/// covers it. So it may if the step brings some (`workiq=`, `@workiq`), its model may read
/// some (`mcp=workiq`), it proposes Microsoft 365 changes a later step makes (`@workiq
/// apply=`), it is marked with some (a `context=` topic from Microsoft 365), its peer's
/// signed evidence names labels, or a step it waits for held some (`held`, as those ended).
pub(super) fn holds_m365(
    plan: &Plan,
    step: &Step,
    state: &StepState,
    held: &HashSet<String>,
) -> bool {
    let brings = |s: &Step| {
        s.brings_m365()
            || s.uses_workiq_tools()
            || s.m365.is_some()
            || plan
                .steps
                .iter()
                .any(|a| a.applies_changes() == Some(s.id.as_str()))
    };
    brings(step)
        || crate::plan::result_labels(state).is_some()
        || crate::plan::ancestors(plan, &step.id)
            .iter()
            .any(|id| held.contains(id) || plan.steps.iter().any(|s| &s.id == id && brings(s)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{
        CROSS_REPO_PLAN, Fake, FakeIssue, PLAN, config, cross_repository_fake, done, evidence,
        running,
    };

    /// What a run that resumes stopped run `run` (without plan IDs) knows of it.
    fn resuming(run: &str) -> PlanInfo {
        PlanInfo {
            resumes: Some(Resumed {
                run: run.into(),
                ..Resumed::default()
            }),
            ..PlanInfo::default()
        }
    }

    #[test]
    fn resuming_uses_the_runs_repository_even_if_it_moves_or_is_unlinked() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let main = TrackerConfig {
            repo: "acme/tasks".into(),
            ..config()
        };
        main.save(&profile.tracker_path()).unwrap();
        config().save(&profile.tasks_tracker_path()).unwrap();
        let plan = Plan::parse("kind: task\ndo @worker Write the brief").unwrap();
        let mut tracked = TrackedRun {
            repo: Some("acme/tasks".into()),
            issue: Some(IssueRef {
                number: 12,
                url: "https://github.com/acme/tasks/issues/12".into(),
            }),
            ..Default::default()
        };
        for repo in [tracked.repo.clone(), None] {
            tracked.repo = repo;
            let (path, config) = resume_config(&profile, &plan, &tracked).unwrap().unwrap();
            assert_eq!(path, OpenRuns::Linked(profile.tracker_path()));
            assert_eq!(config, main);
        }
        assert!(unlink(&profile, Slot::Main).unwrap());
        let (store, config) = resume_config(&profile, &plan, &tracked).unwrap().unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        assert_eq!(config.repo, "acme/tasks");
        assert!(config.project.is_none());
    }

    #[tokio::test]
    async fn taking_up_an_unlinked_run_keeps_its_cross_repository_step_issue() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let (fake, repo) = cross_repository_fake(false);
        let plan = Plan::parse(CROSS_REPO_PLAN).unwrap();
        let first = start_with(fake.clone(), repo, &plan, "r1", "boss", None)
            .await
            .unwrap();
        let tracked = first.tracked.clone();
        drop(first);
        let (store, repo) = resume_config(&profile, &plan, &tracked).unwrap().unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        let resumed = take_up_with(
            fake.clone(),
            repo,
            &plan,
            "r2",
            "boss",
            Some(store),
            &tracked,
            &resuming("r1"),
        )
        .await
        .unwrap();
        assert_eq!(resumed.tracked.issue, tracked.issue);
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert_eq!(resumed.refs["docs"], ["acme/docs#10"]);
        assert!(
            fake.calls("addComment")
                .iter()
                .any(|call| call["subjectId"] == "I10"
                    && call["body"].as_str().unwrap().contains("resumes run `r1`"))
        );
        assert_eq!(fake.calls("addSubIssue").len(), 1);
        assert!(fake.calls("createIssue").is_empty());
    }

    /// What a step that may hold Microsoft 365 content ends with stays off GitHub, whose
    /// repository may be public: a `workiq=` step's result, an `@workiq` answer, the work of a
    /// step after one, of a step whose evidence names labels, and why a step that read Work
    /// IQ itself failed. Other steps' results, and a sign-off's note (its approver's own
    /// words), are posted as before.
    #[tokio::test]
    async fn microsoft_365_content_stays_off_github() {
        let fake = Fake::with(&[]);
        let text = "find @worker:app workiq=files Summarize the launch\n\
                    ask @workiq What changed?\n\
                    notes after find @worker:app Write the notes\n\
                    other @worker:app Fix the parser\n\
                    memo @worker:app Recall the plan\n\
                    lost @worker:app mcp=workiq Look it up\n\
                    ok after notes approve @me Approve the notes";
        let plan = Plan::parse(text).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        let secret = "The budget is four million";
        let ended = |peer: &str, evidence: Option<Evidence>| StepState::Done {
            peer: peer.into(),
            output: secret.into(),
            evidence,
            verified: true,
            patch: None,
            model: None,
            note: None,
        };
        // A worker's memory put labeled knowledge in its task: its signed evidence says so.
        let mut labeled = evidence(None);
        labeled.context.push(crate::evidence::ContextUse {
            source: "memory".into(),
            sha256: "0".repeat(64),
            results: 1,
            labels: vec!["General".into()],
        });
        let lost = StepState::Failed {
            peer: Some("worker".into()),
            error: secret.into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: None,
        };
        let mut states = BTreeMap::new();
        for (id, state) in [
            ("find", ended("worker", None)),
            ("ask", ended("workiq", None)),
            ("notes", ended("worker", None)),
            ("other", ended("worker", None)),
            ("memo", ended("worker", Some(labeled))),
            ("lost", lost),
            ("ok", ended("you", None)),
        ] {
            tracking.update(id, &state);
            states.insert(id.to_owned(), state);
        }
        let mut record = RunRecord::new("boss", "id", text, &plan, &states, 0);
        record.id = "r1".into();
        tracking.finish(&record).await;

        let comments: Vec<String> = fake
            .calls("addComment")
            .iter()
            .map(|c| c["body"].as_str().unwrap().to_owned())
            .collect();
        let of = |step: &str| {
            let key = format!("`{step}` of run `r1`");
            comments.iter().find(|c| c.contains(&key)).unwrap().clone()
        };
        let kept = "may hold Microsoft 365 content, so it stays off GitHub: it is in run `r1`'s record with **boss**.";
        for step in ["find", "ask", "notes", "memo", "lost"] {
            let comment = of(step);
            assert!(
                !comment.contains(secret) && comment.contains(kept),
                "{step}: {comment}"
            );
        }
        assert!(of("lost").contains("Why may hold"), "{}", of("lost"));
        assert!(of("other").contains(secret), "{}", of("other"));
        assert!(of("ok").contains(secret), "{}", of("ok"));
    }

    /// Two runs at the same time on one issue each work on their own sub-issue for a
    /// step they share (#96); once a run has ended, a later run takes its sub-issue up
    /// again, as the same plan run again after a failure does.
    #[tokio::test]
    async fn runs_at_the_same_time_on_an_issue_dont_share_a_steps_sub_issue() {
        let fake = Fake::with(&[
            FakeIssue {
                number: 10,
                open: true,
                body: "The feature".into(),
                ..FakeIssue::default()
            },
            FakeIssue {
                number: 11,
                open: true,
                body: format!("Earlier run\n{}", step_marker("review")),
                parent: Some(10),
                ..FakeIssue::default()
            },
        ]);
        // A repository of its own: claims are per process, and tests run at once.
        let config = || TrackerConfig {
            repo: "acme/claims".into(),
            ..config()
        };
        let plan = Plan::parse("track: #10\nreview @worker Review it").unwrap();
        let first = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        assert_eq!(first.refs["review"], ["acme/claims#11"]);
        let second = start_with(fake.clone(), config(), &plan, "r2", "boss", None)
            .await
            .unwrap();
        assert_eq!(
            fake.calls("createIssue").len(),
            1,
            "the second makes its own"
        );
        assert_ne!(second.refs["review"], first.refs["review"]);
        let Tracking { tx, task, .. } = first;
        drop(tx);
        task.await.unwrap();
        let third = start_with(fake.clone(), config(), &plan, "r3", "boss", None)
            .await
            .unwrap();
        assert_eq!(third.refs["review"], ["acme/claims#11"]);
        assert_eq!(fake.calls("createIssue").len(), 1);
        drop((second, third));
    }

    #[tokio::test]
    async fn a_run_that_goes_on_after_a_restart_keeps_its_issues_as_they_are() {
        let fake = Fake::with(&[]);
        let plan = Plan::parse(PLAN).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        // `ui` ends before the agent restarts: its issue is closed, and done.
        tracking.update("ui", &done("worker", Some(evidence(None))));
        let tracked = tracking.tracked.clone();
        for _ in 0..200 {
            if !fake.open(3) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        drop(tracking);
        let calls = |fields: &[&str]| fields.iter().map(|f| fake.calls(f).len()).sum::<usize>();
        let before = calls(&[
            "createIssue",
            "addSubIssue",
            "addProjectV2ItemById",
            "reopenIssue",
        ]);

        let resumed = resume_with(
            fake.clone(),
            config(),
            &plan,
            "r1",
            "boss",
            None,
            &tracked,
            &PlanInfo::default(),
        )
        .await
        .unwrap();
        // The same issues: nothing is made, linked, reopened or put on the board again,
        // and the step that ended stays as it ended.
        assert_eq!(
            calls(&[
                "createIssue",
                "addSubIssue",
                "addProjectV2ItemById",
                "reopenIssue"
            ]),
            before
        );
        assert_eq!(resumed.tracked.issue, tracked.issue);
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert_eq!(resumed.refs["ui"], ["acme/app#3", "acme/app#2"]);
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        // The run goes on on them.
        let api = done("worker", Some(evidence(Some("0123456789abcdef"))));
        resumed.update("api", &api);
        let mut states = BTreeMap::new();
        states.insert("api".to_owned(), api);
        states.insert("ui".to_owned(), done("worker", Some(evidence(None))));
        states.insert("signoff".to_owned(), done("you", None));
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r1".into();
        let ended = resumed.finish(&record).await;
        assert!(ended.problems.is_empty(), "{:?}", ended.problems);
        assert!(fake.open(2) && fake.status(2).as_deref() == Some("👀 In review"));
        let comments: Vec<String> = fake
            .calls("addComment")
            .iter()
            .map(|c| c["body"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            comments.iter().filter(|c| c.contains("step `ui`")).count(),
            1,
            "a step that ended before is told once: {comments:?}"
        );
        assert!(
            comments
                .last()
                .unwrap()
                .contains("- `api`: done by worker (#2)")
        );
    }

    #[tokio::test]
    async fn a_resumed_run_takes_up_the_stopped_runs_issue_and_its_steps_sub_issues() {
        let fake = Fake::with(&[]);
        let plan = Plan::parse(PLAN).unwrap();
        let tracking = start_with(fake.clone(), config(), &plan, "r1", "boss", None)
            .await
            .unwrap();
        // Run r1 stops: api is done, ui fails and the sign-off is skipped.
        let failed = StepState::failed(Some("worker".into()), "the checks failed".into());
        let skipped = StepState::Skipped {
            reason: "step ui did not succeed".into(),
        };
        let mut states = BTreeMap::new();
        states.insert(
            "api".to_owned(),
            done("worker", Some(evidence(Some("0123456789abcdef")))),
        );
        states.insert("ui".to_owned(), failed);
        states.insert("signoff".to_owned(), skipped);
        for (step, state) in &states {
            tracking.update(step, state);
        }
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r1".into();
        let tracked = tracking.finish(&record).await;
        assert!(fake.open(3) && fake.status(3).as_deref() == Some("Todo"));
        assert!(fake.open(4) && fake.status(4).as_deref() == Some("Todo"));
        let made = |fake: &Fake| {
            ["createIssue", "addSubIssue", "addProjectV2ItemById"]
                .iter()
                .map(|f| fake.calls(f).len())
                .sum::<usize>()
        };
        let before = made(&fake);

        // Run r2 resumes it on the same issues: nothing is made or linked again.
        let resumed = take_up_with(
            fake.clone(),
            config(),
            &plan,
            "r2",
            "boss",
            None,
            &tracked,
            &resuming("r1"),
        )
        .await
        .unwrap();
        assert_eq!(made(&fake), before);
        assert_eq!(resumed.tracked.issue, tracked.issue);
        assert_eq!(resumed.tracked.steps, tracked.steps);
        assert!(fake.open(1) && fake.status(1).as_deref() == Some("🏗 In progress"));
        let comments = |fake: &Fake| -> Vec<String> {
            fake.calls("addComment")
                .iter()
                .map(|c| c["body"].as_str().unwrap().to_owned())
                .collect()
        };
        assert!(
            comments(&fake)
                .last()
                .unwrap()
                .contains("Run `r2` of **boss** resumes run `r1`, which stopped"),
            "{:?}",
            comments(&fake)
        );
        // The failed and skipped steps run again on their sub-issues.
        resumed.update("ui", &running("worker"));
        let ui = done("worker", Some(evidence(None)));
        resumed.update("ui", &ui);
        resumed.update("signoff", &running("you"));
        resumed.update("signoff", &done("you", None));
        states.insert("ui".to_owned(), ui);
        states.insert("signoff".to_owned(), done("you", None));
        let mut record = RunRecord::new("boss", "id", PLAN, &plan, &states, 0);
        record.id = "r2".into();
        record.resumes = Some("r1".into());
        let ended = resumed.finish(&record).await;
        assert!(ended.problems.is_empty(), "{:?}", ended.problems);
        assert!(!fake.open(3) && fake.status(3).as_deref() == Some("Done"));
        assert!(!fake.open(4) && fake.status(4).as_deref() == Some("Done"));
        let all = comments(&fake);
        assert!(
            all.iter()
                .any(|c| c.contains("step `ui`") && c.contains("`r2`"))
        );
        assert!(
            all.last()
                .unwrap()
                .contains("It resumed run `r1`: the steps that finished there were reused"),
            "{all:?}"
        );
    }

    /// The Microsoft 365 changes a step proposes, and how the step that makes them ended,
    /// stay off GitHub; other work doesn't.
    #[test]
    fn proposed_microsoft_365_changes_and_their_outcomes_stay_off_github() {
        let plan = Plan::parse(
            "draft @worker:app Draft the replies\n\
             ok after draft approve @me Send them?\n\
             send after ok @workiq apply=draft\n\
             other @worker:app Fix the parser",
        )
        .unwrap();
        let done = StepState::Done {
            peer: "worker".into(),
            output: "anything".into(),
            evidence: None,
            verified: false,
            patch: None,
            model: None,
            note: None,
        };
        let held = HashSet::new();
        let holds = |id: &str| {
            let step = plan.steps.iter().find(|s| s.id == id).unwrap();
            holds_m365(&plan, step, &done, &held)
        };
        assert!(holds("draft") && holds("send"));
        assert!(!holds("other"));
    }
}
