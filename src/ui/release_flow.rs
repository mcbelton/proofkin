//! The running boss supplies the automatic release engine with its usual draft and run paths.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use axum::Json;
use axum::extract::{Path, State};
use serde_json::json;

use super::{ApiError, AppState, draft_plan, internal, plan_start, repo_skill};
use crate::github::{Repo, RepoStore};
use crate::plan::ReleaseBump;
use crate::plan_draft::Ask;
use crate::repo_account::{Cli, github_for};
use crate::repo_lessons::release_auto::Settings;
use crate::repo_lessons::release_flow::{self as flow, Boss, Progress};
use crate::runs::RunRecord;
use crate::tracker::GhApi;
use crate::upgrade::{self, Version, attestation};

pub(super) const VIA: &str = "Automatic release";

pub(super) async fn get(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Option<flow::State>>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    flow::read(&profile, &repo).map(Json).map_err(internal)
}

struct Hands(AppState);

#[async_trait::async_trait]
impl Boss for Hands {
    async fn upgrade_file(&self, name: &str, url: &str) -> Result<Vec<u8>> {
        upgrade::upgrade_file(name, url).await
    }

    fn attest(&self, repo: &str, bundles: &[u8]) -> Result<attestation::Attested> {
        attestation::verify(bundles, &attestation::TrustRoot::sigstore(), repo)
    }

    fn running(&self, repo: &Repo) -> Result<Version> {
        let source = option_env!("PROOFKIN_RELEASE_REPO")
            .context("the boss was built from source and cannot upgrade itself")?;
        ensure!(
            repo.host.eq_ignore_ascii_case("github.com") && repo.slug.eq_ignore_ascii_case(source),
            "the boss upgrades only from its own release repository github.com/{source}"
        );
        self.0.agent.version().parse()
    }

    async fn upgrade(
        &self,
        version: Version,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        self.0.agent.deploy_release(version, reserve).await
    }

    fn previous(&self, repo: &Repo) -> Result<Option<String>> {
        let (_, runs) = self.0.runs_index.kept();
        let last = runs
            .iter()
            .filter(|(_, r)| {
                r.bump
                    .as_ref()
                    .is_some_and(|pr| pr.in_repo(&repo.host, &repo.slug))
            })
            .max_by_key(|(_, r)| (r.summary.started_unix, &r.summary.id));
        last.map(|(id, _)| {
            RunRecord::load(&self.0.info.profile.runs_dir(), id).map(|r| r.plan_text)
        })
        .transpose()
    }

    async fn draft(&self, ask: Ask) -> Result<String> {
        let drafted = draft_plan(&self.0, ask, VIA, false)
            .await
            .map_err(|(_, Json(body))| anyhow!("{}", body["error"]))?;
        ensure!(
            drafted.questions.is_empty() && drafted.errors() == 0,
            "The bump draft needs attention: {}",
            drafted
                .questions
                .iter()
                .chain(
                    drafted
                        .problems
                        .iter()
                        .filter(|p| p.error)
                        .map(|p| &p.message)
                )
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        );
        Ok(drafted.plan)
    }

    async fn submit(&self, run: &str, plan: &str, bump: ReleaseBump) -> Result<u64> {
        plan_start::start_bump(&self.0, plan.to_owned(), run, bump)
            .await
            .map(|started| started.plan)
            .map_err(|why| anyhow!(why))
    }

    fn progress(&self, run: &str) -> Result<Option<Progress>> {
        let profile = &self.0.info.profile;
        // Read the live run before the finished one, so the handoff can't lose a run.
        let live = self
            .0
            .plans
            .lock()
            .unwrap()
            .iter()
            .find_map(|(id, control)| (control.run == run).then_some(*id));
        if let Some(plan) = live {
            let pull = self
                .0
                .tasks
                .lock()
                .unwrap()
                .iter()
                .filter(|t| t.plan == Some(plan) && t.pull_request)
                .find_map(|t| t.pull.clone());
            return Ok(Some(Progress { plan, pull }));
        }
        // Tracking may still be finishing after the plan left the live list.
        if let Some(going) = super::plans_going(&profile.runs_in_progress_dir())
            .into_iter()
            .find(|going| going.run_id == run)
        {
            let pull = going
                .finished
                .values()
                .find_map(|s| s.finished_pull())
                .map(|pull| pull.link());
            return Ok(Some(Progress {
                plan: going.plan,
                pull,
            }));
        }
        let dir = profile.runs_dir();
        if !dir.join(run).join("run.json").try_exists()? {
            return Ok(None);
        }
        let record = RunRecord::load(&dir, run)?;
        let plan = record.plan.context("missing bump plan number")?;
        let pull = record
            .steps
            .iter()
            .find(|s| s.step.pr)
            .and_then(|s| s.state.finished_pull())
            .with_context(|| format!("Plan {plan} ended without a bump pull request"))?;
        Ok(Some(Progress {
            plan,
            pull: Some(pull.link()),
        }))
    }
}

pub(super) fn refresh(s: &AppState) {
    match flow::cards(&s.info.profile) {
        Ok(cards) => {
            let mut shown = s.release_cards.lock().unwrap();
            if *shown != cards {
                *shown = cards;
                s.send(json!({"type":"release-flows", "releases":*shown}));
            }
        }
        Err(e) => eprintln!(
            "Automatic releases: {}",
            crate::redact::redact(&format!("{e:#}")).0
        ),
    }
}

async fn look(s: &AppState, repo: &Repo) -> Result<()> {
    let profile = s.profile_now();
    if !Settings::read(&profile, repo)?.enabled {
        return Ok(());
    }
    let creds = github_for(&profile, &repo.host, &repo.slug, &Cli::gh()).await?;
    ensure!(
        creds.host.eq_ignore_ascii_case(&repo.host),
        "wrong GitHub host"
    );
    let api = GhApi::new(creds);
    flow::tick(&profile, repo, &api, &Hands(s.clone())).await?;
    Ok(())
}

pub(super) fn start(s: &AppState) {
    if s.info.profile.config.owner.is_some() {
        return;
    }
    refresh(s);
    let weak = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        loop {
            let Some(s) = weak.upgrade() else { return };
            let result = RepoStore::load(&s.info.profile.repos_path());
            match result {
                Ok(linked) => {
                    for repo in linked.repos {
                        if let Err(error) = look(&s, &repo).await {
                            let why = crate::redact::redact(&format!("{error:#}")).0;
                            eprintln!("Automatic release of {}: {why}", repo.slug);
                        }
                    }
                }
                Err(error) => eprintln!("Reading automatic release repositories: {error:#}"),
            }
            refresh(&s);
            drop(s);
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(Duration::from_secs(30)) => {}
            }
        }
    });
}
