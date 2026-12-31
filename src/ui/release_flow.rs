//! The running boss supplies the automatic release engine with its usual draft and run paths.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::plan_controls::OwnerAsker;
use super::sessions::{self, Caller};
use super::{ApiError, AppState, Shared, draft_plan, factory, internal, plan_start, repo_skill};
use crate::agent::WorkKind;
use crate::github::{Repo, RepoStore};
use crate::plan::ReleaseBump;
use crate::plan_draft::Ask;
use crate::repo_lessons::By;
use crate::repo_lessons::release_auto::{Settings, check_repo};
pub(super) use crate::repo_lessons::release_flow::VIA;
use crate::repo_lessons::release_flow::{self as flow, Boss, Progress};
use crate::runs::RunRecord;
use crate::tracker::GhApi;
use crate::upgrade::{self, Version, attestation};

/// How often a version just deployed is asked whether its web UI answers, before it fails.
const CHECKS: usize = 6;
const CHECK_AGAIN: Duration = Duration::from_secs(10);

pub(super) async fn get(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Option<flow::State>>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    flow::read(&profile, &repo).map(Json).map_err(internal)
}

/// The GitHub account that asked, else the profile, and from where: a page signs in with a
/// session, and a script needn't.
async fn person(
    s: &AppState,
    caller: Option<Extension<sessions::Caller>>,
) -> Result<(By, &'static str), ApiError> {
    let caller = caller.map(|Extension(caller)| caller);
    let from = if caller.is_some() {
        "the web UI"
    } else {
        "the web API"
    };
    let login = sessions::github_login_of(s, caller).await?;
    let by = By {
        name: login.unwrap_or_else(|| factory::owner(s)),
        id: s.agent.id().to_string(),
    };
    Ok((by, from))
}

/// The card as it is now, or a 409 with why nothing changed. `confirm` in it is what the owner
/// must confirm, and the token to send back.
fn answered(s: &AppState, repo: &Repo, answer: flow::Answer) -> Result<Json<Value>, ApiError> {
    let conflict = |body| Err((StatusCode::CONFLICT, Json(body)));
    match answer {
        flow::Answer::Done(message) => {
            refresh(s);
            let cards = flow::cards(&s.info.profile).map_err(internal)?;
            let card = cards.into_iter().find(|card| card["folder"] == repo.name);
            Ok(Json(json!({ "message": message, "release": card })))
        }
        flow::Answer::Refused(why) => conflict(json!({ "error": why })),
        flow::Answer::Confirm(confirm) => {
            conflict(json!({ "error": confirm.text, "confirm": confirm }))
        }
    }
}

pub(super) async fn pause(
    State(s): State<AppState>,
    Path(name): Path<String>,
    caller: Option<Extension<sessions::Caller>>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    let (by, from) = person(&s, caller).await?;
    let answer = flow::pause(&profile, &repo, &by, from).map_err(internal)?;
    answered(&s, &repo, answer)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Resume {
    /// The token of the confirmation the owner agreed to.
    #[serde(default)]
    confirm: Option<String>,
}

pub(super) async fn resume(
    State(s): State<AppState>,
    Path(name): Path<String>,
    caller: Option<Extension<sessions::Caller>>,
    body: Option<Json<Resume>>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    let (by, from) = person(&s, caller).await?;
    let confirmed = body.and_then(|Json(body)| body.confirm);
    let answer =
        flow::resume(&profile, &repo, &by, from, confirmed.as_deref()).map_err(internal)?;
    answered(&s, &repo, answer)
}

/// Who asks to change a protected repository's releases (#4742): the owner, from a session of
/// theirs. The agent's bare link names no session, so it isn't enough.
pub(super) async fn permission_owner(
    s: &AppState,
    caller: Option<Caller>,
) -> Result<String, ApiError> {
    let who = match caller {
        None => "the agent's link isn't a signed-in session".to_owned(),
        Some(caller) => {
            let local = caller.local;
            match OwnerAsker::identify(s, local, Some(caller)).await? {
                OwnerAsker::Owner { .. } if local => return Ok(factory::owner(s)),
                OwnerAsker::Owner { by } => return Ok(by),
                OwnerAsker::Peer(login) => format!("{login} isn't its owner"),
                OwnerAsker::LinkSession => "a link's session doesn't say who opened it".to_owned(),
                OwnerAsker::StandIn => "the stand-in can't make this decision".to_owned(),
            }
        }
    };
    let error = format!(
        "only this boss's owner may change the releases of a protected repository, other than \
         turning them off, from their own session on this computer or signed in with their own \
         GitHub account: {who}"
    );
    Err((StatusCode::FORBIDDEN, Json(json!({ "error": error }))))
}

/// Who the audit log names for turning automatic releases off, which anyone signed in may. It
/// names whom it can and refuses no one.
pub(super) async fn asker_name(s: &AppState, caller: Option<Caller>) -> String {
    let Some(caller) = caller else {
        return "the agent's link".to_owned();
    };
    let local = caller.local;
    match OwnerAsker::identify(s, local, Some(caller)).await {
        Ok(OwnerAsker::Owner { .. }) if local => factory::owner(s),
        Ok(OwnerAsker::Owner { by } | OwnerAsker::Peer(by)) => by,
        Ok(OwnerAsker::LinkSession) => "a link's session".to_owned(),
        Ok(OwnerAsker::StandIn) => "the stand-in".to_owned(),
        Err(_) => "a session that couldn't be identified".to_owned(),
    }
}

struct Hands(AppState);

#[async_trait::async_trait]
impl Boss for Hands {
    fn me(&self) -> By {
        By {
            name: self.0.info.profile.name.clone(),
            id: self.0.agent.id().to_string(),
        }
    }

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
        manifest: &str,
        reserve: &mut (dyn FnMut() -> Result<()> + Send),
    ) -> Result<()> {
        self.0
            .agent
            .deploy_release(version, manifest, reserve)
            .await
    }

    async fn check(&self, repo: &Repo) -> Result<()> {
        let profile = &self.0.info.profile;
        let saved = || -> Result<()> {
            let now = profile.reload()?;
            now.trust()?;
            now.shares()?;
            flow::read(&now, repo)?;
            Ok(())
        };
        saved().context("it can't read the profile's saved files")?;
        // Only a container listens elsewhere, and there the image's next tag is the upgrade.
        if self.0.listens_wide {
            return Ok(());
        }
        let port = self.0.port.load(Ordering::Relaxed);
        let mut answered = super::check_health(port).await;
        for _ in 1..CHECKS {
            if answered.is_ok() {
                break;
            }
            tokio::time::sleep(CHECK_AGAIN).await;
            answered = super::check_health(port).await;
        }
        answered
    }

    async fn go_back(&self, from: Version, to: Version) -> Result<()> {
        self.0.agent.go_back(from, to).await
    }

    fn admit_draft(&self) -> Option<Box<dyn Send>> {
        let work = self.0.agent.try_new_work(WorkKind::PlanDraft).ok()?;
        Some(Box::new(work))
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
        let mut run = run.to_owned();
        let mut seen = BTreeSet::new();
        let mut last = None;
        while seen.insert(run.clone()) {
            if let Some(progress) = self.progress_of(&run)? {
                if !progress.ended || progress.pull.is_some() {
                    return Ok(Some(progress));
                }
                last = Some(progress);
            }
            // The owner, or the boss itself, can resume a plan that stopped.
            let Some(next) = self.resumed_by(&run) else {
                break;
            };
            run = next;
        }
        Ok(last)
    }
}

impl Hands {
    fn progress_of(&self, run: &str) -> Result<Option<Progress>> {
        let progress = |plan, pull, ended| {
            Ok(Some(Progress {
                plan,
                run: run.to_owned(),
                pull,
                ended,
            }))
        };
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
            return progress(plan, pull, false);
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
            return progress(going.plan, pull, false);
        }
        let dir = profile.runs_dir();
        if !dir.join(run).join("run.json").try_exists()? {
            return Ok(None);
        }
        let record = RunRecord::load(&dir, run)?;
        let pull = record
            .steps
            .iter()
            .find(|s| s.step.pr)
            .and_then(|s| s.state.finished_pull())
            .map(|pull| pull.link());
        let plan = record.plan.context("missing bump plan number")?;
        progress(plan, pull, true)
    }

    /// The newest run that resumes `run`.
    fn resumed_by(&self, run: &str) -> Option<String> {
        let live = self
            .0
            .plans
            .lock()
            .unwrap()
            .values()
            .find(|control| control.resumes.as_deref() == Some(run))
            .map(|control| control.run.clone());
        live.or_else(|| {
            super::plans_going(&self.0.info.profile.runs_in_progress_dir())
                .into_iter()
                .find(|going| going.resumes.as_deref() == Some(run))
                .map(|going| going.run_id)
        })
        .or_else(|| {
            let (_, runs) = self.0.runs_index.kept();
            runs.iter()
                .filter(|(_, r)| r.summary.resumes.as_deref() == Some(run))
                .max_by_key(|(_, r)| (r.summary.started_unix, &r.summary.id))
                .map(|(id, _)| id.clone())
        })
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

async fn signed_in(profile: &crate::Profile, repo: &Repo) -> Result<GhApi> {
    check_repo(profile, repo)?;
    crate::release_publish::repo_api(profile, repo).await
}

async fn look(s: &AppState, repo: &Repo) -> Result<()> {
    let profile = s.profile_now();
    if !Settings::read(&profile, repo)?.enabled {
        return Ok(());
    }
    let api = signed_in(&profile, repo).await;
    let hands = Hands(s.clone());
    flow::note_setup(&profile, repo, &hands.me(), api.as_ref().err())?;
    flow::tick(&profile, repo, &api?, &hands).await
}

/// How often to see which repositories are due for a look.
const ROUND: Duration = Duration::from_secs(10);

/// One look per repository at a time, so a slow draft, download or deployment in one doesn't
/// hold up the others.
#[derive(Default)]
struct Looks {
    running: JoinSet<Duration>,
    started: HashMap<tokio::task::Id, (Repo, Instant)>,
    due: Vec<(Repo, Instant)>,
}

impl Looks {
    /// `look` answers how long after its start the repository is due again.
    fn start<F>(&mut self, repos: Vec<Repo>, look: impl Fn(Repo) -> F)
    where
        F: Future<Output = Duration> + Send + 'static,
    {
        let now = Instant::now();
        self.due.retain(|(_, at)| *at > now);
        for repo in repos {
            if self.due.iter().any(|(r, _)| *r == repo)
                || self.started.values().any(|(r, _)| r.name == repo.name)
            {
                continue;
            }
            let task = self.running.spawn(look(repo.clone()));
            self.started.insert(task.id(), (repo, now));
        }
    }

    /// Waits for the next look to end; forever while none runs.
    async fn ended(&mut self) {
        let Some(ended) = self.running.join_next_with_id().await else {
            return std::future::pending().await;
        };
        let (id, wait) = ended.unwrap_or_else(|error| (error.id(), ROUND));
        if let Some((repo, at)) = self.started.remove(&id) {
            self.due.push((repo, at + wait));
        }
    }
}

async fn look_once(weak: Weak<Shared>, repo: Repo) -> Duration {
    let Some(s) = weak.upgrade() else {
        return ROUND;
    };
    if let Err(error) = look(&s, &repo).await {
        let why = crate::redact::redact(&format!("{error:#}")).0;
        eprintln!("Automatic release of {}: {why}", repo.slug);
    }
    flow::next_look(&s.info.profile, &repo).unwrap_or(ROUND)
}

/// Tells what started this version, which a release may just have deployed, that it is up.
fn note_started(s: &Shared) -> Result<()> {
    let Ok(running) = s.agent.version().parse() else {
        return Ok(());
    };
    upgrade::deploys::started(&s.info.profile, running)
}

pub(super) fn start(s: &AppState) {
    if s.info.profile.config.owner.is_some() {
        return;
    }
    refresh(s);
    let weak = Arc::downgrade(s);
    let agent = s.agent.clone();
    tokio::spawn(async move {
        let mut looks = Looks::default();
        let mut started = false;
        let mut round = tokio::time::interval(ROUND);
        loop {
            tokio::select! {
                () = agent.wait_stopped() => {
                    looks.running.detach_all();
                    return;
                }
                () = looks.ended() => {}
                _ = round.tick() => {
                    let Some(s) = weak.upgrade() else { return };
                    // The first round can come before the web UI listens.
                    if !started && s.port.load(Ordering::Relaxed) != 0 {
                        match note_started(&s) {
                            Ok(()) => started = true,
                            Err(error) => eprintln!("Noting the deployed release: {error:#}"),
                        }
                    }
                    match RepoStore::load(&s.info.profile.repos_path()) {
                        Ok(linked) => {
                            looks.start(linked.repos, |repo| look_once(weak.clone(), repo));
                        }
                        Err(error) => {
                            eprintln!("Reading automatic release repositories: {error:#}");
                        }
                    }
                }
            }
            let Some(s) = weak.upgrade() else { return };
            refresh(&s);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{Access, Agent, AgentConfig, Network, Profile, ui::UiInfo};

    #[tokio::test(start_paused = true)]
    async fn a_slow_repository_neither_holds_up_another_nor_is_looked_at_twice() {
        let repo = |name: &str| Repo {
            name: name.into(),
            slug: format!("example/{name}"),
            host: "github.com".into(),
            branch: "main".into(),
            path: name.into(),
        };
        let looked = Arc::new(Mutex::new(Vec::new()));
        let look = |repo: Repo| {
            looked.lock().unwrap().push(repo.name.clone());
            async move {
                if repo.name == "slow" {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
                Duration::from_secs(300)
            }
        };
        let repos = vec![repo("slow"), repo("quick")];
        let mut looks = Looks::default();
        looks.start(repos.clone(), look);
        looks.ended().await;
        looks.start(repos.clone(), look);
        assert_eq!(*looked.lock().unwrap(), ["slow", "quick"], "neither is due");
        tokio::time::advance(Duration::from_secs(301)).await;
        looks.start(repos.clone(), look);
        assert_eq!(*looked.lock().unwrap(), ["slow", "quick", "quick"]);
        looks.ended().await;
        looks.ended().await;
        looks.start(repos, look);
        assert_eq!(looked.lock().unwrap()[3..], ["slow", "quick"]);
    }

    #[tokio::test]
    async fn a_bump_follows_the_run_that_resumed_its_stopped_plan() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let text = "retro: off\nok approve @me Bump?";
        let plan = crate::plan::Plan::parse(text).unwrap();
        let (first, second) = ("20261201-120000-000aa", "20261201-130000-000bb");
        for (id, resumes, number) in [(first, None, 3), (second, Some(first), 4)] {
            let mut saved = RunRecord::new("boss", "id", text, &plan, &Default::default(), 1);
            saved.id = id.to_owned();
            saved.plan = Some(number);
            saved.resumes = resumes.map(str::to_owned);
            saved.save(&profile.runs_dir()).unwrap();
        }
        let server = crate::ui::start(
            agent.clone(),
            events,
            UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let hands = Hands(server.shared.clone());
        let progress = hands.progress(first).unwrap().unwrap();
        assert_eq!((progress.run.as_str(), progress.plan), (second, 4));
        assert!(progress.ended && progress.pull.is_none());
        assert!(hands.progress("20261201-140000-000cc").unwrap().is_none());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }
}
