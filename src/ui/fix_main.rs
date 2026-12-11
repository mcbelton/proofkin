//! Fix main first (#1879) in the running boss: about a minute after it starts, then every few
//! minutes, it takes the open `P0` issues of its linked repositories, triages them and starts
//! their plans, and changes the priority of a plan whose issue was relabeled (see
//! [`crate::fix_main`]). Its plans are drafted as Plan › Draft drafts them, and start as Run
//! plan starts them. A revert it proposes asks the owner here, as an approval request. What a
//! look couldn't read is noted on stderr once until it changes: it
//! says nothing in the feed, which a repository without such issues never hears of.

use super::*;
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
        let errors: Vec<String> = drafted
            .problems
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

    async fn start(&self, text: String) -> Result<(u64, String)> {
        let started = start_plan(&self.s, text, Some(fix_main::VIA))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok((started.plan, started.run))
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
        running
            .into_iter()
            .map(|(plan, run, priority, written)| {
                let issue = written.names_issues().then(|| {
                    let repo = tracker::plans_repository(&profile, &written).ok().flatten();
                    fix_main::plan_issue(&written, repo.as_deref())
                });
                LivePlan {
                    plan,
                    run,
                    priority,
                    issue: issue.flatten(),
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

    fn results(&self, plan: u64) -> Vec<String> {
        let mut ended: Vec<(u64, String)> = self
            .s
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.plan == Some(plan) && t.finished_ms.is_some())
            .filter_map(|t| Some((t.id, t.output.clone()?)))
            .collect();
        // Its steps' tasks have ids in the plan's order.
        ended.sort_by_key(|(id, _)| *id);
        ended.into_iter().map(|(_, output)| output).collect()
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

/// Starts the looks, until the agent stops.
pub(super) fn start(s: &AppState) {
    let shared = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        let mut wait = fix_main::FIRST_LOOK;
        let mut said: Vec<String> = Vec::new();
        let asks = Asks::default();
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(wait) => {}
            }
            let Some(s) = shared.upgrade() else { return };
            let profile = s.profile_now();
            let hands = Hands {
                s: s.clone(),
                asks: asks.clone(),
            };
            let problems = match fix_main::look(&profile, &hands).await {
                Ok(looked) => {
                    wait = if looked.soon {
                        fix_main::SOON
                    } else {
                        fix_main::TICK
                    };
                    looked.problems
                }
                Err(e) => {
                    wait = fix_main::TICK;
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
