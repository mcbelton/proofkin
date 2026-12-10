//! The preview of a new flow from an idea (#1688): what New from an idea's Next shows before
//! Start. Its stages, each stage's plans as Start runs them ([`Flow::plan_text`]), their steps
//! with where each runs and its checks, how many model runs each stage makes and, where recent
//! flows' runs show it, about how long it takes. Building it starts nothing: no flow is kept,
//! no plan runs, and no repository or issue is made.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::Serialize;

use super::{Flow, Host, Ideas, NewFlow, STAGES};
use crate::plan::{Plan, Step};

/// How many of a playbook's latest passed runs say how long it takes.
const RECENT: usize = 5;

/// A step of a previewed plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepPreview {
    pub id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// What it is: `model`, `sign-off`, `pull request`, `team`, `availability` or `Work IQ`.
    pub kind: &'static str,
    /// Where it runs (`@peer:folder` or `#squad:folder`), or who signs it off.
    pub runs: String,
    /// The checks its peer runs after the model (`verify=`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<String>,
    /// The most model runs it makes, trying again while its checks fail: 0 for a step that
    /// runs no model.
    pub attempts: u32,
}

/// One of a stage's plans, as Start runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlanPreview {
    pub playbook: String,
    pub text: String,
    /// The owner's edit, in place of the playbook's plan.
    pub edited: bool,
    pub steps: Vec<StepPreview>,
    /// Its model runs when each step's checks pass at once, and at most.
    pub model_runs: u32,
    pub most_model_runs: u32,
}

/// About how long a stage takes: the middle of its playbooks' latest passed runs, added up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Took {
    pub secs: u64,
    /// The fewest runs any of its playbooks had to go by.
    pub runs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StagePreview {
    pub key: &'static str,
    pub title: &'static str,
    pub about: &'static str,
    pub plans: Vec<PlanPreview>,
    pub model_runs: u32,
    pub most_model_runs: u32,
    /// None until each of its playbooks passed in a recent flow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub took: Option<Took>,
}

/// What Start would run for a new flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preview {
    pub title: String,
    /// Who does the work: `@peer` or `#squad`.
    pub target: String,
    pub folder: String,
    pub reviewers: String,
    /// Each stage's work lands in the folder by a pull request step.
    pub lands: bool,
    pub stages: Vec<StagePreview>,
    /// The first stage's first plan as its playbook gives it, which the owner's edit started
    /// from: when other choices change it, the edit was made for other ones.
    pub playbook_first: String,
}

/// The preview of flow `new`, its work in a new repository when `new_repo` (which takes pull
/// request steps once it is made). `new.first_plan`, the owner's edit, stands in for the first
/// stage's first plan. Asks `host` only whether the folder takes pull request steps and how
/// long the plans of `ideas`' flows took; makes nothing.
pub fn preview(ideas: &Ideas, new: NewFlow, host: &dyn Host, new_repo: bool) -> Result<Preview> {
    let flow = Flow::new("idea-0".to_owned(), new)?;
    let lands = new_repo || host.takes_pull_requests(&flow.peer, &flow.folder);
    let recent = recent_runs(ideas, host);
    let mut stages = Vec::with_capacity(STAGES.len());
    for (at, def) in STAGES.iter().enumerate() {
        let mut plans = Vec::with_capacity(def.playbooks.len());
        for (part, playbook) in def.playbooks.iter().enumerate() {
            // A new flow's stages are at their first part: what plan_text gives, Start runs.
            let text = if part == 0 {
                flow.plan_text(at, lands)?
            } else {
                flow.playbook_plan(at, part, lands)?
            };
            let edited = at == 0 && part == 0 && flow.first_plan.is_some();
            let plan = plan_preview(playbook, text, edited)
                .with_context(|| format!("{}'s plan {playbook}", def.title))?;
            plans.push(plan);
        }
        stages.push(StagePreview {
            key: def.key,
            title: def.title,
            about: def.about,
            model_runs: plans.iter().map(|p| p.model_runs).sum(),
            most_model_runs: plans.iter().map(|p| p.most_model_runs).sum(),
            took: took(def.playbooks, &recent),
            plans,
        });
    }
    Ok(Preview {
        title: flow.title.clone(),
        target: flow.target(),
        folder: flow.folder.clone(),
        reviewers: flow.reviewers.clone(),
        lands,
        stages,
        playbook_first: flow.playbook_plan(0, 0, lands)?,
    })
}

fn plan_preview(playbook: &str, text: String, edited: bool) -> Result<PlanPreview> {
    let plan = Plan::parse(&text)?;
    let steps: Vec<StepPreview> = plan.steps.iter().map(step_preview).collect();
    Ok(PlanPreview {
        playbook: playbook.to_owned(),
        model_runs: u32::try_from(steps.iter().filter(|s| s.attempts > 0).count())
            .unwrap_or(u32::MAX),
        most_model_runs: steps.iter().map(|s| s.attempts).sum(),
        steps,
        text,
        edited,
    })
}

fn step_preview(step: &Step) -> StepPreview {
    let kind = if step.approve {
        "sign-off"
    } else if step.pr {
        "pull request"
    } else if step.team.is_some() {
        "team"
    } else if step.availability.is_some() {
        "availability"
    } else if step.is_workiq() {
        "Work IQ"
    } else {
        "model"
    };
    StepPreview {
        id: step.id.clone(),
        after: step.after.clone(),
        kind,
        runs: match &step.share {
            Some(folder) => format!("{}:{folder}", step.target),
            None => step.target.to_string(),
        },
        checks: step.checks.clone(),
        attempts: if step.runs_model() {
            step.attempts
                .unwrap_or(1)
                .clamp(1, crate::evidence::MAX_ATTEMPTS)
        } else {
            0
        },
    }
}

/// How long the latest passed runs of each playbook took, in seconds, from the newest flows
/// on: at most [`RECENT`] each.
fn recent_runs(ideas: &Ideas, host: &dyn Host) -> BTreeMap<String, Vec<u64>> {
    let mut took: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for flow in ideas.list() {
        for run in flow.stages.iter().flat_map(|s| s.runs.iter().rev()) {
            let times = took.entry(run.playbook.clone()).or_default();
            if run.passed
                && times.len() < RECENT
                && let Some(secs) = host.took(&run.run)
            {
                times.push(secs);
            }
        }
    }
    took
}

/// About how long a stage of `playbooks` takes, when each of them has recent runs.
fn took(playbooks: &[&str], recent: &BTreeMap<String, Vec<u64>>) -> Option<Took> {
    let mut secs = 0;
    let mut runs = usize::MAX;
    for playbook in playbooks {
        let mut times = recent.get(*playbook).filter(|t| !t.is_empty())?.clone();
        times.sort_unstable();
        secs += times[times.len() / 2];
        runs = runs.min(times.len());
    }
    Some(Took { secs, runs })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use super::*;
    use crate::agent::{ApprovalAsk, Delivered};
    use crate::idea::{Idea, RunEnd, StageRun, Status, start_stage};
    use crate::images::NewImage;

    /// The agent as a preview sees it: how long earlier runs took, and every other thing a
    /// flow asks of it (the plans it starts, the owner it asks), recorded.
    #[derive(Default)]
    struct Watching {
        took: BTreeMap<String, u64>,
        started: Mutex<Vec<String>>,
        asked: Mutex<Vec<&'static str>>,
    }

    impl Watching {
        fn asked(&self) -> Vec<&'static str> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl Host for Watching {
        fn takes_pull_requests(&self, _peer: &str, folder: &str) -> bool {
            folder == "app"
        }

        async fn start(
            &self,
            text: String,
            _images: BTreeMap<String, Vec<NewImage>>,
            _attached: BTreeMap<String, Vec<crate::attachments::AttachedText>>,
        ) -> std::result::Result<(u64, String), String> {
            self.asked.lock().unwrap().push("start");
            self.started.lock().unwrap().push(text);
            Ok((7, "run-7".to_owned()))
        }

        fn ended(&self, _run: &str) -> Option<RunEnd> {
            self.asked.lock().unwrap().push("ended");
            None
        }

        fn took(&self, run: &str) -> Option<u64> {
            self.took.get(run).copied()
        }

        fn running(&self, _plan: u64) -> bool {
            self.asked.lock().unwrap().push("running");
            false
        }

        fn new_id(&self) -> u64 {
            self.asked.lock().unwrap().push("new_id");
            1
        }

        async fn ask(&self, _id: u64, _ask: ApprovalAsk, _again: bool) -> Result<Delivered> {
            self.asked.lock().unwrap().push("ask");
            anyhow::bail!("the preview asked the owner")
        }

        async fn wait(&self) {}

        fn changed(&self, _id: &str) {
            self.asked.lock().unwrap().push("changed");
        }
    }

    fn idea() -> NewFlow {
        NewFlow {
            idea: Idea {
                problem: "Shoppers can't find their past orders. They call support instead."
                    .to_owned(),
                ..Idea::default()
            },
            peer: "alice".to_owned(),
            folder: "app".to_owned(),
            ..NewFlow::default()
        }
    }

    /// Every file under `dir`, with its size.
    fn files(dir: &Path) -> Vec<(String, u64)> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(files(&path));
            } else {
                let size = entry.metadata().map(|m| m.len()).unwrap_or_default();
                out.push((path.display().to_string(), size));
            }
        }
        out.sort();
        out
    }

    fn passed(playbook: &str, run: &str) -> StageRun {
        StageRun {
            attempt: 1,
            playbook: playbook.to_owned(),
            plan: 1,
            run: run.to_owned(),
            lands: true,
            verdict: Some("PASSED".to_owned()),
            passed: true,
        }
    }

    /// Next's preview lists the three stages, each stage's plans as Start would run them,
    /// their steps with where each runs and its checks, each stage's model runs and, where
    /// recent flows' runs show it, about how long it takes. Building it starts nothing: no
    /// plan, no flow kept, no approval asked, no file written.
    #[test]
    fn building_an_ideas_preview_lists_its_stages_and_plans_and_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ideas = Ideas::new(dir.path().join("ideas"));
        // An earlier flow: its spec passed three times, its design once, and a failed spec
        // run doesn't count; readiness never ran.
        let earlier = ideas.create(idea()).unwrap();
        ideas
            .update(&earlier.id, |flow| {
                let mut failed = passed("spec", "r-failed");
                failed.passed = false;
                flow.stages[0].runs = vec![
                    passed("spec", "r1"),
                    passed("spec", "r2"),
                    failed,
                    passed("spec", "r3"),
                ];
                flow.stages[0].status = Status::Approved;
                flow.stages[1].runs = vec![passed("design", "r4")];
                Ok(())
            })
            .unwrap();
        let host = Watching {
            took: BTreeMap::from([
                ("r1".to_owned(), 600),
                ("r2".to_owned(), 1_200),
                ("r3".to_owned(), 900),
                ("r-failed".to_owned(), 60),
                ("r4".to_owned(), 1_800),
            ]),
            ..Watching::default()
        };
        let before = files(dir.path());

        let shown = preview(&ideas, idea(), &host, false).unwrap();
        assert_eq!(host.asked(), Vec::<&str>::new(), "nothing started or asked");
        assert_eq!(files(dir.path()), before, "no flow or anything else kept");
        assert_eq!(ideas.list().len(), 1);

        assert_eq!(shown.title, "Shoppers can't find their past orders");
        assert_eq!(
            (shown.target.as_str(), shown.folder.as_str()),
            ("@alice", "app")
        );
        assert!(shown.lands);
        let keys: Vec<&str> = shown.stages.iter().map(|s| s.key).collect();
        assert_eq!(keys, ["spec", "design", "ready"]);
        let playbooks: Vec<Vec<&str>> = shown
            .stages
            .iter()
            .map(|s| s.plans.iter().map(|p| p.playbook.as_str()).collect())
            .collect();
        assert_eq!(
            playbooks,
            [
                vec!["spec"],
                vec!["design"],
                vec![crate::ready::PLAYBOOK, "implement-spec"]
            ]
        );

        // Each plan is the one Start runs, its steps where they run, with their checks.
        let flow = Flow::new("idea-0".to_owned(), idea()).unwrap();
        let spec = &shown.stages[0].plans[0];
        assert_eq!(spec.text, flow.plan_text(0, true).unwrap());
        assert!(!spec.edited);
        let write = spec.steps.iter().find(|s| s.id == "spec").unwrap();
        assert_eq!(write.kind, "model");
        assert_eq!(write.runs, "@alice:app");
        assert_eq!(write.checks, ["spec:spec"]);
        assert_eq!(write.attempts, 3);
        let owner_ok = spec.steps.iter().find(|s| s.id == "product-ok").unwrap();
        assert_eq!((owner_ok.kind, owner_ok.attempts), ("sign-off", 0));
        let land = spec.steps.last().unwrap();
        assert_eq!((land.id.as_str(), land.kind), ("land", "pull request"));
        assert_eq!(land.runs, "@alice:app");
        for stage in &shown.stages {
            for plan in &stage.plans {
                let models = plan.steps.iter().filter(|s| s.kind == "model").count();
                assert_eq!(plan.model_runs as usize, models, "{}", plan.playbook);
                assert!(plan.model_runs > 0 && plan.most_model_runs >= plan.model_runs);
            }
        }
        let ready = &shown.stages[2];
        assert_eq!(
            ready.model_runs,
            ready.plans[0].model_runs + ready.plans[1].model_runs
        );
        assert!(shown.stages[0].most_model_runs > shown.stages[0].model_runs);

        // How long: the middle of each playbook's latest passed runs.
        assert_eq!(shown.stages[0].took, Some(Took { secs: 900, runs: 3 }));
        assert_eq!(
            shown.stages[1].took,
            Some(Took {
                secs: 1_800,
                runs: 1
            })
        );
        assert_eq!(shown.stages[2].took, None, "readiness never ran");

        // A folder that takes no pull request steps: no stage lands by one.
        let mut web = idea();
        web.folder = "web".to_owned();
        let shown = preview(&ideas, web, &host, false).unwrap();
        assert!(!shown.lands);
        assert!(
            shown
                .stages
                .iter()
                .flat_map(|s| &s.plans)
                .all(|p| !p.steps.iter().any(|s| s.kind == "pull request"))
        );
        // A new repository takes them once it is made.
        let mut fresh = idea();
        fresh.folder = "wishlist".to_owned();
        assert!(preview(&ideas, fresh, &host, true).unwrap().lands);
        assert_eq!(host.asked(), Vec::<&str>::new());
        assert_eq!(files(dir.path()), before);
    }

    /// The first stage's plan as the owner edited it in the preview is checked as a plan, is
    /// what the preview shows, and is what Start runs on the stage's first attempt; doing the
    /// stage again plans it from the playbook, with the owner's note.
    #[tokio::test]
    async fn start_runs_the_first_stages_plan_as_edited_in_the_preview() {
        let dir = tempfile::tempdir().unwrap();
        let ideas = Ideas::new(dir.path().join("ideas"));
        let host = Watching::default();
        let edited = "sketch @alice:app verify=test attempts=2 Sketch the order history\n\
                      notes after sketch @alice:app Write down what the sketch leaves open\n";
        let mut new = idea();
        new.first_plan = Some(edited.to_owned());

        let shown = preview(&ideas, new.clone(), &host, false).unwrap();
        let first = &shown.stages[0].plans[0];
        assert!(first.edited);
        assert_eq!(first.text, edited);
        let ids: Vec<&str> = first.steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["sketch", "notes"]);
        assert_eq!(first.steps[0].checks, ["test"]);
        assert_eq!((first.model_runs, first.most_model_runs), (2, 3));
        assert!(!shown.stages[1].plans[0].edited);
        assert_eq!(
            shown.playbook_first,
            Flow::new("idea-0".to_owned(), idea())
                .unwrap()
                .plan_text(0, true)
                .unwrap()
        );
        assert_eq!(host.asked(), Vec::<&str>::new());

        // An edit that isn't a plan, or is empty, is refused before anything is made.
        for bad in ["sketch after nothing @alice:app Sketch it\n", "  \n"] {
            let mut wrong = idea();
            wrong.first_plan = Some(bad.to_owned());
            assert!(
                preview(&ideas, wrong.clone(), &host, false).is_err(),
                "{bad}"
            );
            assert!(ideas.create(wrong).is_err(), "{bad}");
        }
        assert!(ideas.list().is_empty());

        // Start runs it as edited.
        let flow = ideas.create(new).unwrap();
        start_stage(&ideas, &flow.id, &host).await.unwrap();
        assert_eq!(*host.started.lock().unwrap(), [edited.to_owned()]);

        // Doing the stage again plans it from the playbook, with the note.
        ideas
            .update(&flow.id, |flow| {
                flow.stages[0].status = Status::Failed;
                Ok(())
            })
            .unwrap();
        ideas
            .redo(&flow.id, "Show the orders newest first")
            .unwrap();
        let again = ideas
            .get(&flow.id)
            .unwrap()
            .unwrap()
            .plan_text(0, true)
            .unwrap();
        assert_ne!(again, edited);
        assert!(again.contains("newest first"), "{again}");
    }
}
