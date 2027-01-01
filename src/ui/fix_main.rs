//! Fix main first (#1879) in the running boss: about a minute after it starts, then as soon as a
//! workflow run completes on a linked repository's default branch or an issue there is labeled
//! `P0`, and every few minutes as the safety net, it takes the open `P0` issues of its linked
//! repositories, triages them and starts their plans, and changes the priority of a plan whose
//! issue was relabeled (see [`crate::fix_main`]). Its plans are drafted as Plan › Draft drafts
//! them, and start as Run plan starts them. A revert it proposes asks the owner here, as an
//! approval request. What a look couldn't read is noted on stderr once until it changes: it
//! says nothing in the feed, which a repository without such issues never hears of.

use super::*;
use crate::fix_main::revert::{Finding, Progress};
use crate::fix_main::{self, Boss, LivePlan};
use crate::plan::Priority;

/// The owner's answers to the approvals Fix main first asked for, by request: none while one
/// waits. Kept across looks, not restarts: after one, the boss asks again.
type Asks = Arc<Mutex<HashMap<String, Option<bool>>>>;

/// What Fix main first needs of this agent.
struct Hands {
    s: AppState,
    asks: Asks,
}

fn fix_progress(plan: &Plan, ids: &HashMap<String, u64>, tasks: &[TaskView]) -> Progress {
    use plan_view::PullState;

    let task = |step: &str| {
        let id = ids.get(step)?;
        tasks.iter().find(|t| t.id == *id)
    };
    let find = match task("find") {
        Some(t) if t.status == "done" => Finding::read(t.output.as_deref().unwrap_or_default()),
        Some(t) if t.finished() => Finding::NoPull,
        _ => Finding::Pending,
    };
    let shipping = plan.steps.iter().any(|step| {
        if !(step.pr || step.id == "ship" || step.approve || step.is_review()) {
            return false;
        }
        let Some(t) = task(&step.id) else {
            return false;
        };
        // A step whose turn has come still shows "waiting" while it is queued, its peer is
        // paused or a restarted boss hasn't sent it again; so does one in a review round.
        let ready = || {
            step.after
                .iter()
                .all(|before| task(before).is_some_and(TaskView::finished))
        };
        t.status == "running"
            || t.status == "waiting" && (t.approval_wait.is_some() || t.redo.is_some() || ready())
            || match t.card.pull.as_ref().map(|p| p.state) {
                Some(PullState::Open | PullState::Merged) => true,
                Some(PullState::Closed) => false,
                _ => t.pull.is_some(),
            }
    });
    Progress { find, shipping }
}

/// `problems`, those of drafted plan `text`, or, when some refuse it, those left of it without the
/// waits Fix main first leaves out before it starts it (#4938, see [`fix_main::unheld`]): a draft
/// that only they refuse is no failed draft. Which numbers are pull requests isn't known here, so
/// each counts as one; the start checks the plan again.
async fn problems_as_started(
    s: &AppState,
    text: &str,
    problems: Vec<crate::plan::Problem>,
) -> Vec<crate::plan::Problem> {
    if !problems.iter().any(|problem| problem.error) {
        return problems;
    }
    let unheld = fix_main::unheld(text, |_| true);
    match Plan::parse(&unheld.text) {
        Ok(plan) if !unheld.left_out.is_empty() => {
            let check = ops::PlanCheck::live(s);
            check.problems(&unheld.text, &plan, false).await
        }
        _ => problems,
    }
}

#[async_trait::async_trait]
impl Boss for Hands {
    async fn draft(&self, ask: crate::plan_draft::Ask) -> Result<String> {
        let drafted = draft_plan(&self.s, ask, fix_main::BY, false)
            .await
            .map_err(|(_, Json(body))| {
                anyhow!(
                    "{}",
                    body["error"].as_str().unwrap_or("drafting the plan failed")
                )
            })?;
        let problems = problems_as_started(&self.s, &drafted.plan, drafted.problems).await;
        let errors: Vec<String> = problems
            .iter()
            .filter(|p| p.error)
            .map(|p| match &p.step {
                Some(step) => format!("step {step}: {}", p.message),
                None => p.message.clone(),
            })
            .collect();
        if !errors.is_empty() {
            bail!("the drafted plan doesn't check out: {}", errors.join("; "));
        }
        Ok(drafted.plan)
    }

    /// Starts plan `text` as Run plan does, saying it came via Fix main first
    /// ([`fix_main::VIA`]): its steps' cards say so, and its run's progress and record, so the
    /// plans it starts don't make this agent count as one that runs plans for its owner (#2435,
    /// see [`fix_main::on`]).
    async fn start(&self, text: String) -> Result<(u64, String)> {
        let started = start_plan(&self.s, text, Some(fix_main::VIA))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok((started.plan, started.run))
    }

    fn members(&self) -> Option<fix_main::Members> {
        let agent = &self.s.agent;
        // Not a peer gone on purpose that is still closing its connection, as placement has it.
        let peers = agent
            .peers()
            .into_iter()
            .filter(|peer| agent.departure(&peer.name).is_none())
            .collect();
        Some(fix_main::Members {
            work_off: agent.work_off(),
            machine: agent.machine_id(),
            peers,
            squads: self.s.squads.lock().unwrap().clone(),
            trust: agent.trusted(),
        })
    }

    fn plans(&self) -> Vec<LivePlan> {
        let running: Vec<(u64, String, Priority, Arc<Plan>)> = self
            .s
            .plans
            .lock()
            .unwrap()
            .iter()
            .map(|(id, control)| {
                (
                    *id,
                    control.run.clone(),
                    control.order.priority(),
                    control.written.clone(),
                )
            })
            .collect();
        let profile = self.s.profile_now();
        let squads = self.s.squads.lock().unwrap().clone();
        let peers = self.s.agent.peers();
        running
            .into_iter()
            .map(|(plan, run, priority, written)| {
                let issues = written
                    .names_issues()
                    .then(|| fix_main::live_issues(&profile, &written, &peers, &squads));
                LivePlan {
                    plan,
                    run,
                    priority,
                    issues: issues.unwrap_or_default(),
                }
            })
            .collect()
    }

    fn set_priority(&self, plan: u64, to: Priority, by: &str) -> Option<Priority> {
        plan_priority::set_priority(&self.s, plan, to, by)
            .ok()
            .map(|(was, _)| was)
    }

    fn tell(&self, level: &str, text: &str) {
        self.s.system(level, text);
    }

    fn fix_progress(&self, run: &str) -> Option<Progress> {
        // Step tasks get their run id only when the run ends. Match the live plan by run.
        let (plan, ids) = self
            .s
            .plans
            .lock()
            .unwrap()
            .values()
            .find(|control| control.run == run)
            .map(|control| (control.written.clone(), control.steps.clone()))?;
        let tasks = self.s.tasks.lock().unwrap();
        Some(fix_progress(&plan, &ids, &tasks))
    }

    fn approval(&self, key: &str, title: &str, text: &str) -> Option<bool> {
        let mut asks = self.asks.lock().unwrap();
        if let Some(answer) = asks.get(key) {
            return *answer;
        }
        asks.insert(key.to_owned(), None);
        let (agent, asks) = (self.s.agent.clone(), self.asks.clone());
        let (key, title, text) = (key.to_owned(), title.to_owned(), text.to_owned());
        tokio::spawn(async move {
            match agent.request_approval(None, &title, &text).await {
                Ok(answered) => {
                    asks.lock().unwrap().insert(key, Some(answered.ok));
                }
                Err(e) => {
                    // Asked again at the next look.
                    eprintln!("Fix main first: couldn't ask you to approve \"{title}\": {e:#}");
                    asks.lock().unwrap().remove(&key);
                }
            }
        });
        None
    }
}

/// Starts the looks, until the agent stops: at once when an event of a repository it looked at
/// wakes it (see [`fix_main::Wakes`]), else as their subscriptions' state says.
pub(super) fn start(s: &AppState) {
    let shared = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        let mut wait = fix_main::FIRST_LOOK;
        let mut said: Vec<String> = Vec::new();
        let asks = Asks::default();
        let mut wakes = fix_main::Wakes::new(crate::github_events::hub());
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(wait) => {}
                () = wakes.woken() => {}
            }
            let Some(s) = shared.upgrade() else { return };
            let profile = s.profile_now();
            let hands = Hands {
                s: s.clone(),
                asks: asks.clone(),
            };
            let problems = match fix_main::look(&profile, &hands).await {
                Ok(looked) => {
                    wakes.follow(looked.repos.iter().map(String::as_str));
                    wait = wakes.wait(looked.soon);
                    looked.problems
                }
                Err(e) => {
                    wait = wakes.wait(false);
                    vec![format!("{e:#}")]
                }
            };
            if problems != said {
                for problem in &problems {
                    eprintln!("Fix main first: {}", crate::redact::redact(problem).0);
                }
                said = problems;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentConfig;

    #[test]
    fn a_live_fix_in_review_or_shipping_blocks_a_revert_before_the_pull_request_opens() {
        let plan = Plan::parse(
            "find @alice:app Diagnose the failure and change no files.\n\
             fix after find @alice:app Fix it\n\
             review after fix @bob:app apply=fix Review the fix\n\
             ship after fix,review pr @alice:app",
        )
        .unwrap();
        let mut ids = HashMap::new();
        let mut tasks = Vec::new();
        for (id, step) in (1..).zip(&plan.steps) {
            ids.insert(step.id.clone(), id);
            tasks.push(step_view(id, 41, step, None));
        }
        let read = |tasks: &[TaskView]| fix_progress(&plan, &ids, tasks);
        tasks[0].status = "running";
        assert_eq!(read(&tasks).find, Finding::Pending);
        tasks[0].status = "done";
        tasks[0].output = Some("Broke main: #41".into());
        assert_eq!(read(&tasks).find, Finding::read("Broke main: #41"));
        assert!(!read(&tasks).shipping);
        tasks[2].status = "running";
        assert!(read(&tasks).shipping);
        tasks[2].status = "done";
        tasks[3].status = "running";
        assert!(read(&tasks).shipping);
        tasks[3].status = "failed";
        tasks[3].card.pull = Some(plan_view::PullSeen {
            state: plan_view::PullState::Open,
            ci: None,
        });
        assert!(read(&tasks).shipping);
    }

    #[test]
    fn a_fix_in_a_review_round_ready_to_ship_or_waiting_for_approval_blocks_a_revert() {
        let plan = Plan::parse(
            "find @alice:app Diagnose the failure and change no files.\n\
             fix after find @alice:app Fix it\n\
             review after fix @bob:app apply=fix Review the fix\n\
             ok after review approve @me Ship the fix?\n\
             ship after fix,ok pr @alice:app",
        )
        .unwrap();
        let mut ids = HashMap::new();
        let mut tasks = Vec::new();
        for (id, step) in (1..).zip(&plan.steps) {
            ids.insert(step.id.clone(), id);
            tasks.push(step_view(id, 41, step, None));
        }
        let shipping = |tasks: &[TaskView]| fix_progress(&plan, &ids, tasks).shipping;
        tasks[0].status = "done";
        tasks[1].status = "running";
        assert!(!shipping(&tasks), "the first fix isn't in review yet");

        tasks[2].approval_wait = Some(ApprovalWait::Redo {
            text: "reviews again once fix is fixed".into(),
        });
        assert!(shipping(&tasks), "the review is in a fix round");
        tasks[2].approval_wait = None;

        // Each is next in turn, but not sent yet.
        for next in 2..5 {
            tasks[next - 1].status = "done";
            assert!(shipping(&tasks), "step {} is ready", plan.steps[next].id);
        }
        tasks[4].status = "failed";
        assert!(!shipping(&tasks), "no pull request came of it");
    }

    /// Peer `name` of the owner on the allowlist, which may delegate to this agent, as a
    /// worker's boss may, or not.
    fn peer(name: &str, can_delegate: bool) -> TrustedPeer {
        TrustedPeer {
            name: name.to_owned(),
            id: iroh::SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 60,
            access: Access::ReadOnly,
            shares: Vec::new(),
            m365: None,
            own: true,
            github: None,
            agents: Vec::new(),
        }
    }

    /// What `found` gives once it gives something, or fails the test after a minute.
    async fn until<T>(what: &str, found: impl Fn() -> Option<T>) -> T {
        for _ in 0..1200 {
            if let Some(found) = found() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never: {what}");
    }

    /// Plan `plan`'s run, as kept for a restart once it is.
    async fn kept(s: &AppState, plan: u64) -> PlanProgress {
        let path = PlanProgress::path(&s.info.profile.runs_in_progress_dir(), plan);
        until("the run is kept for a restart", || {
            serde_json::from_slice(&std::fs::read(&path).ok()?).ok()
        })
        .await
    }

    /// Stops plan `plan` once its sign-off step ok waits for the owner: its run's record, once
    /// saved and no longer kept for a restart.
    async fn stopped(s: &AppState, plan: u64) -> RunRecord {
        let ok = until("the sign-off waits", || {
            let tasks = s.tasks.lock().unwrap();
            tasks
                .iter()
                .find(|t| t.plan == Some(plan) && t.step.as_deref() == Some("ok"))
                .filter(|t| matches!(t.approval_wait, Some(ApprovalWait::Answer { .. })))
                .map(|t| t.id)
        })
        .await;
        let Json(cancelled) =
            crate::ui::cancel_task(State(s.clone()), Path(ok), Default::default())
                .await
                .unwrap();
        let run = cancelled["run"].as_str().unwrap().to_owned();
        let runs = s.info.profile.runs_dir();
        let path = PlanProgress::path(&s.info.profile.runs_in_progress_dir(), plan);
        until("the run is saved", || {
            if path.is_file() {
                return None;
            }
            RunRecord::load(&runs, &run).ok()
        })
        .await
    }

    /// The web UI of `profile`'s agent, on this machine only.
    async fn served(profile: &Profile, root: &std::path::Path) -> (Agent, UiServer) {
        let mut config = AgentConfig::new(&profile.name, profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile: profile.clone(),
            network: Network::Local,
            serving: false,
            access: Access::Full,
            workspace: root.to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let bind = "127.0.0.1:0".parse().unwrap();
        let server = crate::ui::start(agent.clone(), events, info, None, bind)
            .await
            .unwrap();
        (agent, server)
    }

    /// Issue #4938: a draft the plan check refuses only for what Fix main first leaves out of it,
    /// a wait for a plan this agent doesn't know or for overlapping work, is no failed draft. One
    /// it refuses for anything else still is.
    #[tokio::test]
    async fn a_draft_refused_only_for_its_waits_is_not_refused() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let (agent, server) = served(&profile, root.path()).await;
        let s = server.shared.clone();
        let errors = async |text: &str| {
            let checked = ops::plan_check(&s, text).await;
            let drafted: Vec<crate::plan::Problem> = checked["problems"]
                .as_array()
                .unwrap()
                .iter()
                .map(|problem| crate::plan::Problem {
                    step: None,
                    claim: None,
                    code: None,
                    error: problem["error"] == true,
                    info: false,
                    details: Vec::new(),
                    message: problem["message"].as_str().unwrap().to_owned(),
                    fixes: Vec::new(),
                })
                .collect();
            let refused = drafted.iter().any(|problem| problem.error);
            let left = problems_as_started(&s, text, drafted).await;
            (refused, left.iter().any(|problem| problem.error))
        };
        let step = "ok approve @me Is main fixed?";
        for waits in ["wait: plan 5353\n", "wait: overlapping\n"] {
            assert_eq!(
                errors(&format!("{waits}{step}")).await,
                (true, false),
                "{waits}"
            );
        }
        for broken in [
            format!("wait: plan 5353\nwait: release\n{step}"),
            format!("wait: release\n{step}"),
            format!("wait: plan 5353\n{step}\nfix after fnid @me:app Fix it"),
        ] {
            assert_eq!(errors(&broken).await, (true, true), "{broken}");
        }
        assert_eq!(errors(step).await, (false, false));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #2435: a worker, whose allowlist lets its boss delegate to it, isn't a boss for
    /// another of the owner's agents on it that may not delegate to it, nor for the plans Fix
    /// main first starts on it: their run says it came via Fix main first while it is kept for a
    /// restart and in its record, and neither counts. Nor do runs saved before they said so: the
    /// run of a plan `fix-main.json` keeps, and a run that resumes it. Fix main first stays off
    /// by default; a plan the owner starts there makes it a boss.
    #[tokio::test]
    async fn a_worker_with_a_fix_main_first_run_and_a_peer_that_may_not_delegate_is_off_by_default()
    {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "worker").unwrap();
        profile
            .update_trust(|trust| {
                trust.allow(peer("boss", true));
                trust.allow(peer("office", false));
                Ok(())
            })
            .unwrap();
        assert!(!fix_main::on(&profile), "office doesn't make it a boss");
        let (agent, server) = served(&profile, root.path()).await;
        let s = server.shared.clone();
        let hands = Hands {
            s: s.clone(),
            asks: Asks::default(),
        };
        let text = "retro: off\nok approve @me Is main fixed?";

        let (plan, run) = hands.start(text.to_owned()).await.unwrap();
        let going = kept(&s, plan).await;
        assert_eq!(going.run_id, run);
        assert_eq!(going.via.as_deref(), Some(fix_main::VIA));
        assert!(!fix_main::on(&profile), "while Fix main first's plan runs");
        let saved = stopped(&s, plan).await;
        assert_eq!(saved.via.as_deref(), Some(fix_main::VIA));
        assert!(!fix_main::on(&profile), "once its run is saved");

        let old = "20261201-120000-000aa";
        let issue = json!({
            "title": "CI is failing on main",
            "url": "https://github.com/acme/app/issues/7",
            "taken_ms": 1,
            "source": { "by": "workflow", "run": 100 },
            "plan": { "plan": 3, "run": old, "priority": "urgent" },
        });
        let state = json!({ "repos": { "acme/app": { "issues": { "7": issue } } } });
        std::fs::write(fix_main::State::path(&profile), state.to_string()).unwrap();
        let written = Plan::parse(text).unwrap();
        for (id, resumes) in [(old, None), ("20261201-130000-000bb", Some(old))] {
            let mut saved = RunRecord::new("worker", "id", text, &written, &Default::default(), 1);
            saved.id = id.to_owned();
            saved.plan = Some(3);
            saved.resumes = resumes.map(str::to_owned);
            saved.save(&profile.runs_dir()).unwrap();
        }
        assert!(
            !fix_main::on(&profile),
            "nor runs saved before they said so"
        );

        let own = start_plan(&s, text.to_owned(), None).await.unwrap();
        assert_eq!(kept(&s, own.plan).await.via, None);
        assert!(fix_main::on(&profile), "a plan of its own makes it a boss");
        stopped(&s, own.plan).await;
        assert!(fix_main::on(&profile));
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }
}
