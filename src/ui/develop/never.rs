//! What the session keeping watch never does (#1814), whatever its mode or its model asks: it
//! never approves or merges a pull request (the boss merges), answers a sign-off (it may tell
//! the owner what it found in the diff and the evidence), changes `.proofkin/` (by a plan, or by
//! a review a pull request step's round would make), or acts on a peer the owner doesn't own.
//! The code that runs the lead tools refuses such a change before it asks the owner or makes it
//! (see [`refusal`]), and the session's prompt says so too. No lead tool approves or merges a
//! pull request, for any session: a review is a comment or a request for changes (see
//! [`super::changes`]). A plan may change `.proofkin/` without naming it: the boss leaves to the
//! owner the merge of every pull request that changes `.proofkin/`, of a run this session
//! started or of any other (#2300). The runs the session starts or resumes carry that origin in
//! their records (see [`crate::runs::RunRecord::by_watch`]).

use super::*;
use crate::plan::{Recipients, Step, Target};
use crate::ui::ApprovalWait;

/// Why session `session` may not make `change`, if it keeps watch and the change is one it
/// never makes (see [`refusal`]): checked before the owner is asked, and again when they
/// approve, as what changed meanwhile (a sign-off now waiting, a step now on another person's
/// peer) may make it one.
pub(super) fn refused(s: &Shared, session: &str, change: &Change) -> Option<String> {
    if follow::watching(s).as_deref() != Some(session) {
        return None;
    }
    refusal(s, change)
}

/// Why the session keeping watch may not make `change`, if it may not: it changes
/// `.proofkin/`, answers a sign-off or acts on a peer the owner doesn't own.
pub(super) fn refusal(s: &Shared, change: &Change) -> Option<String> {
    let steps = steps_of(s, change);
    if let Some(what) = proofkin_named(change, &steps) {
        return Some(format!(
            "a session keeping watch never changes .proofkin/, and {what} names it: tell the \
             owner what should change there instead"
        ));
    }
    if let Some(why) = signoff_answered(s, change) {
        return Some(format!(
            "a session keeping watch never answers a sign-off, and {why}: tell the owner what \
             you found in its diff and evidence instead"
        ));
    }
    let others = others_acted_on(s, change, &steps);
    (!others.is_empty()).then(|| {
        let named: Vec<String> = others.iter().map(|name| format!("@{name}")).collect();
        format!(
            "a session keeping watch never acts on a peer the owner doesn't own, and this would \
             act on {}: tell the owner instead",
            after::names(&named)
        )
    })
}

/// The steps `change` would run: its plan's, those of a release tool's plan, or those of the
/// run it resumes (none when that run can't be resumed: carrying it out says why).
fn steps_of(s: &Shared, change: &Change) -> Vec<Step> {
    let parsed = |text: &str| Plan::parse(text).map(|plan| plan.steps).unwrap_or_default();
    match change {
        Change::RunPlan(text) | Change::RunPlanAfter(text, _) => parsed(text),
        Change::Release(release) => release.plan().map(parsed).unwrap_or_default(),
        Change::ResumeRun { run, ask } => {
            let boss = s.agent.id().to_string();
            crate::resume::prepare_profile(&s.profile_now(), run, &boss, ask)
                .map(|resumed| resumed.running_plan().steps)
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// What of `change` names `.proofkin/`, if anything: the plan it runs, its resume's note or
/// the steps that resume (`steps`, in their own words), or a review's words or the files it
/// comments on (a pull request step's review round makes the changes a review asks for).
fn proofkin_named(change: &Change, steps: &[Step]) -> Option<&'static str> {
    match change {
        Change::RunPlan(text) | Change::RunPlanAfter(text, _) => {
            names_proofkin(text).then_some("this plan")
        }
        Change::ReviewPullRequest { review, .. } => {
            let commented = review
                .comments
                .iter()
                .any(|c| names_proofkin(&c.path) || names_proofkin(&c.body));
            (commented || names_proofkin(&review.body)).then_some("this review")
        }
        Change::Release(release) => release
            .plan()
            .filter(|text| names_proofkin(text))
            .map(|_| "the release's plan"),
        Change::ResumeRun { ask, .. } => {
            if ask.note.as_deref().is_some_and(names_proofkin) {
                return Some("the resume's note");
            }
            let own_words = |step: &Step| {
                if step.brief.is_empty() {
                    step.prompt.clone()
                } else {
                    step.brief.clone()
                }
            };
            steps
                .iter()
                .any(|step| names_proofkin(&own_words(step)))
                .then_some("a step of the run it resumes")
        }
        _ => None,
    }
}

/// Whether `text` names `.proofkin`, the folder of a repository Proofkin reads its skills,
/// plan conventions and settings from, in any case.
fn names_proofkin(text: &str) -> bool {
    let text = text.to_lowercase();
    text.match_indices(".proofkin").any(|(at, found)| {
        text[at + found.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'))
    })
}

/// Whether task `t` waits for a sign-off: a sign-off step, or a step whose work waits for one,
/// not answered yet.
fn waits_for_signoff(t: &TaskView) -> bool {
    t.finished_ms.is_none()
        && (t.approval || matches!(t.approval_wait, Some(ApprovalWait::Answer { .. })))
}

/// The tasks cancelling task `id` stops, as their peers are told to: the task, or every step of
/// its plan that hasn't ended (a step's cancel cancels its plan), or of plan `id`.
fn cancelled(tasks: &[TaskView], id: u64) -> Vec<&TaskView> {
    let plan = tasks
        .iter()
        .find(|t| t.id == id)
        .map_or(Some(id), |t| t.plan);
    tasks
        .iter()
        .filter(|t| t.finished_ms.is_none())
        .filter(|t| t.id == id || (plan.is_some() && t.plan == plan))
        .collect()
}

/// How `change` would answer a sign-off, if it would: cancelling a task or plan while one of
/// its steps waits for a sign-off ends that sign-off unanswered by its person.
fn signoff_answered(s: &Shared, change: &Change) -> Option<String> {
    let Change::CancelTask(id, _) = change else {
        return None;
    };
    let tasks = s.tasks.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = cancelled(&tasks, *id)
        .into_iter()
        .find(|t| waits_for_signoff(t))?;
    Some(match (waiting.plan, &waiting.step) {
        (Some(plan), Some(step)) => {
            format!("cancelling task {id} would end plan {plan}, whose step {step} waits for one")
        }
        _ => format!("task {id} waits for one"),
    })
}

/// The peers `change` acts on that the owner doesn't own, by their allowlist names (see
/// [`Recipients::others_at`]): where the plan it runs (`steps`) runs, the peers a release asks
/// to upgrade, those a cancel stops a task on, and those a step is moved or paused on.
fn others_acted_on(s: &Shared, change: &Change, steps: &[Step]) -> Vec<String> {
    let mut targets: Vec<Target> = steps.iter().map(|step| step.target.clone()).collect();
    match change {
        Change::Release(release::Release::Upgrade { peers, .. }) => {
            targets.extend(peers.iter().cloned().map(Target::Peer));
        }
        Change::CancelTask(id, _) => {
            let tasks = s.tasks.lock().unwrap_or_else(|e| e.into_inner());
            targets.extend(cancelled(&tasks, *id).into_iter().filter_map(|t| {
                crate::ui::plan_controls::target_peer(&t.target)
                    .map(|peer| Target::Peer(peer.to_owned()))
            }));
        }
        Change::Upkeep(upkeep) => targets.extend(upkeep.peers(s)),
        _ => {}
    }
    if targets.is_empty() {
        return Vec::new();
    }
    let profile = s.profile_now();
    let squads = s.squads.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Recipients::of(&s.agent, &profile).others_at(&targets, &squads)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        Fixture, approve_asked, copilot, fixture, keep_watch, plan_running_here, scope, tools_of,
        trusted, use_tool,
    };
    use super::*;
    use crate::runs::RunRecord;
    use crate::trust::TrustedPeer;
    use crate::ui::PlanProgress;

    /// Whether plan `plan`'s run, going, carries the session keeping watch as its origin, as it
    /// is kept for a restart.
    async fn carries_watch(s: &Shared, plan: u64) -> bool {
        let path = PlanProgress::path(&s.info.profile.runs_in_progress_dir(), plan);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let kept = std::fs::read(&path).ok();
                if let Some(kept) =
                    kept.and_then(|b| serde_json::from_slice::<PlanProgress>(&b).ok())
                {
                    return kept.by_watch;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the run is kept for a restart")
    }

    /// Session `id` calls `tool` with `args` on its own: the plan it ran or resumed.
    async fn made_on_its_own(f: &Fixture, id: &str, tool: &str, args: Value) -> u64 {
        let tools = tools_of(f, id, Mode::OnItsOwn);
        let (failed, said) = use_tool(f, &tools, tool, args).await;
        assert!(!failed, "{said}");
        let (_, plan) = said.split_once("\"plan\": ").expect(&said);
        let end = plan.find(|c: char| !c.is_ascii_digit()).unwrap();
        plan[..end].parse().unwrap()
    }

    /// Cancels plan `plan` once its sign-off step ok waits: its run's record, once saved.
    async fn stopped(s: &AppState, plan: u64) -> RunRecord {
        let waiting = || {
            let tasks = s.tasks.lock().unwrap();
            tasks
                .iter()
                .find(|t| t.plan == Some(plan) && t.step.as_deref() == Some("ok"))
                .filter(|t| matches!(t.approval_wait, Some(ApprovalWait::Answer { .. })))
                .map(|t| t.id)
        };
        let kept = PlanProgress::path(&s.info.profile.runs_in_progress_dir(), plan);
        let wait = async {
            let id = loop {
                match waiting() {
                    Some(id) => break id,
                    None => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            };
            let Json(cancelled) =
                crate::ui::cancel_task(State(s.clone()), Path(id), Default::default())
                    .await
                    .unwrap();
            let run = cancelled["run"].as_str().unwrap().to_owned();
            let runs = s.info.profile.runs_dir();
            while !runs.join(&run).join("run.json").is_file() || kept.is_file() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            RunRecord::load(&runs, &run).unwrap()
        };
        tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .expect("the run stops and is saved")
    }

    /// Issue #1814: a run the session keeping watch starts carries that origin, kept with the
    /// run for a restart and in its record; so does a run it resumes, and a run that resumes
    /// one it started, though the owner resumes it. The boss doesn't merge a pull request of
    /// theirs that changes `.proofkin/`, whatever the plan said. The same plan started from the
    /// Plan tab, or by a session that doesn't keep watch, doesn't carry it.
    #[tokio::test]
    async fn what_the_session_keeping_watch_runs_or_resumes_carries_that_origin() {
        let f = fixture(false).await;
        f.sign_in(copilot);
        let s = f.shared();
        let watching = f.session().await;
        keep_watch(&f, &watching).await;
        let other = f.session().await;
        let text = "retro: off\nok approve @me Approve the convention for the plan conventions";
        let plan = json!({ "plan": text });

        let by_watch = made_on_its_own(&f, &watching, "run_plan", plan.clone()).await;
        assert!(carries_watch(&s, by_watch).await);
        let by_other = made_on_its_own(&f, &other, "run_plan", plan).await;
        assert!(!carries_watch(&s, by_other).await);
        let Json(started) = crate::ui::create_plan(
            State(s.clone()),
            Json(crate::ui::PlanBody {
                text: text.to_owned(),
                images: Default::default(),
            }),
        )
        .await
        .unwrap();
        let from_the_plan_tab = started["plan"].as_u64().unwrap();
        assert!(!carries_watch(&s, from_the_plan_tab).await);

        // Its record carries it, and so does the run that resumes it, though the owner resumes it.
        let watched = stopped(&s, by_watch).await;
        assert!(watched.by_watch);
        let Json(resumed) = crate::ui::resume_run(
            State(s.clone()),
            Path(watched.id.clone()),
            Json(Default::default()),
        )
        .await
        .unwrap();
        let resumed = resumed["plan"].as_u64().unwrap();
        assert!(carries_watch(&s, resumed).await);
        assert!(stopped(&s, resumed).await.by_watch);
        // A run the session keeping watch resumes carries it too.
        let owners = stopped(&s, from_the_plan_tab).await;
        assert!(!owners.by_watch);
        let run = json!({ "run": owners.id });
        let resumed = made_on_its_own(&f, &watching, "resume_run", run).await;
        assert!(carries_watch(&s, resumed).await);
        assert!(!stopped(&s, by_other).await.by_watch);
        f.agent.shutdown().await;
    }

    /// Issue #1814: whatever its mode, the session keeping watch is refused a review that
    /// approves or merges a pull request, cancelling a sign-off step or a step of a plan whose
    /// sign-off waits (which would answer it), and a plan that names `.proofkin/` or a review
    /// that comments on a file in it: the owner isn't asked and nothing is made. A session that
    /// doesn't keep watch may ask the owner to run that plan.
    #[tokio::test]
    async fn a_session_keeping_watch_never_merges_approves_answers_a_signoff_or_changes_proofkin() {
        let f = fixture(false).await;
        f.sign_in(copilot);
        let s = f.shared();
        let watching = f.session().await;
        keep_watch(&f, &watching).await;
        plan_running_here(
            &s,
            8,
            "ok approve @me Approve the release\nship after ok @worker:app Ship it",
            &[("ok", 91, "me"), ("ship", 92, "worker:app")],
        );
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 91) {
            t.approval = true;
            t.status = "running";
        }
        let proofkin = "ok approve @me Approve the lesson added to .proofkin/skills/dev.md";
        let never_approves = "a lead never approves (nor merges) a pull request";
        let signoff = "a session keeping watch never answers a sign-off, and cancelling task";
        let refused = [
            (
                "review_pull_request",
                json!({ "number": 12, "event": "approve", "body": "Looks good." }),
                never_approves.to_owned(),
            ),
            (
                "review_pull_request",
                json!({ "number": 12, "event": "merge", "body": "Ship it." }),
                never_approves.to_owned(),
            ),
            (
                "cancel_task",
                json!({ "task_id": 91 }),
                format!("{signoff} 91 would end plan 8, whose step ok waits for one"),
            ),
            (
                "cancel_task",
                json!({ "task_id": 92 }),
                format!("{signoff} 92 would end plan 8, whose step ok waits for one"),
            ),
            (
                "run_plan",
                json!({ "plan": proofkin }),
                "a session keeping watch never changes .proofkin/, and this plan names it"
                    .to_owned(),
            ),
            (
                "review_pull_request",
                json!({
                    "number": 12,
                    "event": "request_changes",
                    "body": "One thing to change.",
                    "comments": [{
                        "path": ".proofkin/skills/dev.md",
                        "line": 3,
                        "body": "Say it plainly.",
                    }],
                }),
                "a session keeping watch never changes .proofkin/, and this review names it"
                    .to_owned(),
            ),
        ];
        for mode in [Mode::AskFirst, Mode::OnItsOwn] {
            let tools = tools_of(&f, &watching, mode);
            for (tool, args, why) in &refused {
                let (failed, said) = use_tool(&f, &tools, tool, args.clone()).await;
                assert!(failed, "{tool}: {said}");
                assert!(said.contains(why.as_str()), "{tool}: {said}");
            }
            assert!(
                tools.pending.lock().unwrap().is_none(),
                "the owner isn't asked"
            );
        }
        assert!(f.github.reviews.lock().unwrap().is_empty());
        assert!(f.feed().is_empty(), "{:?}", f.feed());
        assert!(f.audit().is_empty());
        assert!(
            s.tasks
                .lock()
                .unwrap()
                .iter()
                .all(|t| t.finished_ms.is_none()),
            "nothing was cancelled"
        );

        let other = f.session().await;
        let tools = tools_of(&f, &other, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &tools, "run_plan", json!({ "plan": proofkin })).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with("The owner is asked to approve this: run a plan of 1 step"),
            "{said}"
        );
        f.agent.shutdown().await;
    }

    /// Issue #1814: whatever its mode, the session keeping watch is refused a change that acts
    /// on a peer the owner doesn't own: a plan that runs on it, moving a step to it or from it,
    /// pausing or cancelling a step on it (cancelling a step of its plan cancels it too), and
    /// resuming a step not given to a peer yet whose squad has it. The owner isn't asked. It may
    /// ask to pause a step on the owner's own peer, or that squad step, and a session that
    /// doesn't keep watch may ask to pause the step on the other person's.
    #[tokio::test]
    async fn a_session_keeping_watch_never_acts_on_a_peer_the_owner_doesnt_own() {
        let f = fixture(false).await;
        f.sign_in(copilot);
        let s = f.shared();
        let key = || iroh::SecretKey::generate().public();
        f.agent.allow(TrustedPeer {
            github: Some("carol".to_owned()),
            ..trusted("carol-box", key(), Vec::new())
        });
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("box", key(), Vec::new())
        });
        s.squads.lock().unwrap().squads.push(crate::plan::Squad {
            name: "mixed".to_owned(),
            members: vec!["box".to_owned(), "carol-box".to_owned()],
        });
        let watching = f.session().await;
        keep_watch(&f, &watching).await;
        plan_running_here(
            &s,
            9,
            "build @carol-box:app Build it\ntest @box:app Test it\nlint #mixed:app Lint it",
            &[
                ("build", 95, "carol-box:app"),
                ("test", 96, "box:app"),
                ("lint", 97, "#mixed:app"),
            ],
        );
        let acts_on = [
            (
                "run_plan",
                json!({ "plan": "look @carol-box:app Read the README" }),
            ),
            (
                "move_step",
                json!({ "plan": 9, "step": "test", "to": "@carol-box" }),
            ),
            (
                "move_step",
                json!({ "plan": 9, "step": "build", "to": "@box" }),
            ),
            ("pause_step", json!({ "plan": 9, "step": "build" })),
            ("resume_step", json!({ "plan": 9, "step": "lint" })),
            ("cancel_task", json!({ "task_id": 96 })),
        ];
        for mode in [Mode::AskFirst, Mode::OnItsOwn] {
            let tools = tools_of(&f, &watching, mode);
            for (tool, args) in &acts_on {
                let (failed, said) = use_tool(&f, &tools, tool, args.clone()).await;
                assert!(failed, "{tool}: {said}");
                assert!(
                    said.contains(
                        "a session keeping watch never acts on a peer the owner doesn't own, \
                         and this would act on @carol-box: tell the owner instead"
                    ),
                    "{tool}: {said}"
                );
            }
            assert!(
                tools.pending.lock().unwrap().is_none(),
                "the owner isn't asked"
            );
        }
        assert!(f.feed().is_empty(), "{:?}", f.feed());

        let on_the_owners = tools_of(&f, &watching, Mode::AskFirst);
        let test = json!({ "plan": 9, "step": "test" });
        let (failed, said) = use_tool(&f, &on_the_owners, "pause_step", test).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with("The owner is asked to approve this: pause step test of plan 9."),
            "{said}"
        );
        let held_back = tools_of(&f, &watching, Mode::AskFirst);
        let lint = json!({ "plan": 9, "step": "lint" });
        let (failed, said) = use_tool(&f, &held_back, "pause_step", lint).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with("The owner is asked to approve this: pause step lint of plan 9."),
            "{said}"
        );
        let other = f.session().await;
        let tools = tools_of(&f, &other, Mode::AskFirst);
        let build = json!({ "plan": 9, "step": "build" });
        let (failed, said) = use_tool(&f, &tools, "pause_step", build).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with("The owner is asked to approve this: pause step build of plan 9."),
            "{said}"
        );
        f.agent.shutdown().await;
    }

    /// Issue #1814: what the session keeping watch asked is checked again as the owner approves
    /// it. A cancel it asked while no step of the plan waited for a sign-off is refused once one
    /// waits, as it would end that sign-off unanswered: nothing is cancelled, its next turn is
    /// told why, and the activity says so.
    #[tokio::test]
    async fn a_change_asked_is_refused_when_approved_once_it_would_answer_a_signoff() {
        let f = fixture(false).await;
        f.sign_in(copilot);
        let s = f.shared();
        let watching = f.session().await;
        keep_watch(&f, &watching).await;
        plan_running_here(
            &s,
            8,
            "build @worker:app Build it\nship after build @worker:app Ship it",
            &[("build", 91, "worker:app"), ("ship", 92, "worker:app")],
        );
        let tools = tools_of(&f, &watching, Mode::AskFirst);
        let (failed, said) = use_tool(&f, &tools, "cancel_task", json!({ "task_id": 92 })).await;
        assert!(!failed, "{said}");
        assert!(
            said.starts_with("The owner is asked to approve this: cancel task 92."),
            "{said}"
        );
        // Meanwhile, step build's work waits for the owner's sign-off.
        for t in s.tasks.lock().unwrap().iter_mut().filter(|t| t.id == 91) {
            t.status = "running";
            t.approval_wait = Some(ApprovalWait::Answer { owner: true });
        }

        let reply = approve_asked(&f, &tools).await;
        let why = "a session keeping watch never answers a sign-off, and cancelling task 92 \
                   would end plan 8, whose step build waits for one";
        let outcome = reply["outcome"].as_str().unwrap();
        assert!(
            outcome.starts_with("I approved your request to cancel task 92, but it failed: "),
            "{outcome}"
        );
        assert!(outcome.contains(why), "{outcome}");
        let feed = f.feed();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert!(
            feed[0].starts_with("Lead: couldn't cancel task 92 ("),
            "{feed:?}"
        );
        assert!(feed[0].contains(why), "{feed:?}");
        assert!(
            s.tasks
                .lock()
                .unwrap()
                .iter()
                .all(|t| t.finished_ms.is_none()),
            "nothing was cancelled"
        );
        f.agent.shutdown().await;
    }

    /// Issue #1814: a plan the session keeping watch kept with run_plan_after is checked again
    /// as its issue closes: one whose squad has another person's peer by then doesn't start,
    /// and the activity says why.
    #[tokio::test]
    async fn a_kept_plan_whose_squad_has_another_persons_peer_by_then_doesnt_start() {
        let f = fixture(false).await;
        f.sign_in(copilot);
        let s = f.shared();
        let key = || iroh::SecretKey::generate().public();
        f.agent.allow(TrustedPeer {
            github: Some("carol".to_owned()),
            ..trusted("carol-box", key(), Vec::new())
        });
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("box", key(), Vec::new())
        });
        let devs = |members: &[&str]| {
            let mut squads = s.squads.lock().unwrap();
            squads.squads.retain(|squad| squad.name != "devs");
            squads.squads.push(crate::plan::Squad {
                name: "devs".to_owned(),
                members: members.iter().map(|m| (*m).to_owned()).collect(),
            });
        };
        devs(&["box"]);
        let watching = f.session().await;
        keep_watch(&f, &watching).await;
        let origin = Origin::of(&find(&s, &watching).unwrap());
        let trigger = after::Trigger {
            kind: after::ItemKind::Issue,
            repo: None,
            number: 50,
        };
        let (_, kept) = after::keep(&s, &origin, "build #devs:app Build it", &trigger)
            .await
            .unwrap();
        assert!(
            kept.text.starts_with("will run a plan of 1 step once"),
            "{}",
            kept.text
        );

        devs(&["box", "carol-box"]);
        f.github
            .items
            .lock()
            .unwrap()
            .insert((after::ItemKind::Issue, 50), after::ItemState::Completed);
        after::check(&s).await;
        let feed = f.feed();
        assert_eq!(feed.len(), 1, "{feed:?}");
        assert!(
            feed[0].contains(
                "closed as completed, but a session keeping watch never acts on a peer the owner \
                 doesn't own, and this would act on @carol-box"
            ),
            "{feed:?}"
        );
        assert!(s.tasks.lock().unwrap().is_empty(), "nothing started");
        f.agent.shutdown().await;
    }

    /// Issue #1814: a session whose lead runs on another person's peer can't keep watch, as its
    /// turns would run there at every wake; one whose lead runs on the owner's own peer keeps
    /// watch there.
    #[tokio::test]
    async fn a_session_whose_lead_runs_on_another_persons_peer_cant_keep_watch() {
        let f = fixture(false).await;
        let key = || iroh::SecretKey::generate().public();
        f.agent.allow(TrustedPeer {
            github: Some("carol".to_owned()),
            ..trusted("carol-box", key(), Vec::new())
        });
        f.agent.allow(TrustedPeer {
            own: true,
            ..trusted("box", key(), Vec::new())
        });
        let id = f.session().await;
        let on = |peer: &str| {
            Sessions::of(&f.server.shared.info.profile)
                .update(&id, |session| {
                    session.peer = Some(peer.to_owned());
                    Ok(())
                })
                .unwrap()
                .unwrap();
        };
        on("carol-box");
        let everything = json!({ "scope": "everything" });
        let (status, Json(error)) = scope(&f, &id, everything.clone()).await.unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            error["error"].as_str().unwrap().starts_with(
                "this session's lead runs on carol-box, another person's peer, and a session \
                 keeping watch never acts on a peer the owner doesn't own"
            ),
            "{error}"
        );
        assert!(follow::watching(&f.shared()).is_none());

        on("box");
        let Json(watching) = scope(&f, &id, everything).await.unwrap();
        assert_eq!(watching["watch"]["keeping"], true, "{watching}");
        assert_eq!(watching["watch"]["runs_on"], "peer");
        f.agent.shutdown().await;
    }
}
