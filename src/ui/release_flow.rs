//! The running boss supplies the automatic release engine with its usual draft and run paths.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::plan_controls::OwnerAsker;
use super::sessions::{self, Caller};
use super::{
    ApiError, AppState, Shared, bad_request, draft_plan, factory, internal, plan_start, repo_skill,
};
use crate::agent::{PeerInfo, UpgradeActivity, UpgradeWait, WorkKind};
use crate::github::{Repo, RepoStore};
use crate::plan::ReleaseBump;
use crate::plan_draft::Ask;
use crate::protocol::MachineInfo;
use crate::repo_lessons::By;
use crate::repo_lessons::release_auto::{Settings, Shown, check_repo};
pub(super) use crate::repo_lessons::release_flow::VIA;
use crate::repo_lessons::release_flow::agents::{self, Seen, Stands};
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
    owner_if_protected(&s, &profile, &repo, caller.as_ref()).await?;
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
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = repo_skill::linked(&profile, &name)?;
    owner_if_protected(&s, &profile, &repo, caller.as_ref()).await?;
    let (by, from) = person(&s, caller).await?;
    // Some clients name a JSON body and send none.
    let confirmed = if body.is_empty() {
        None
    } else {
        let body: Resume = serde_json::from_slice(&body).map_err(bad_request)?;
        body.confirm
    };
    let answer =
        flow::resume(&profile, &repo, &by, from, confirmed.as_deref()).map_err(internal)?;
    answered(&s, &repo, answer)
}

/// Refuses anyone but the owner to pause or resume a protected repository's release.
async fn owner_if_protected(
    s: &AppState,
    profile: &crate::Profile,
    repo: &Repo,
    caller: Option<&Extension<Caller>>,
) -> Result<(), ApiError> {
    if Shown::read(profile, repo).map_err(internal)?.protected {
        permission_owner(s, caller.map(|Extension(caller)| caller.clone())).await?;
    }
    Ok(())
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
        crate::service::ensure_goes_back(&self.0.info.profile)?;
        self.0
            .agent
            .deploy_release(version, manifest, reserve)
            .await
    }

    async fn check(&self, repo: &Repo) -> Result<()> {
        reads_saved(&self.0.info.profile, Some(repo))?;
        // Only a container listens elsewhere, and there the image's next tag is the upgrade.
        if self.0.listens_wide {
            return Ok(());
        }
        let at = (self.0.listens_on, self.0.port.load(Ordering::Relaxed)).into();
        let mut answered = super::running_ui::check_health_at(at).await;
        for _ in 1..CHECKS {
            if answered.is_ok() {
                break;
            }
            tokio::time::sleep(CHECK_AGAIN).await;
            answered = super::running_ui::check_health_at(at).await;
        }
        answered
    }

    async fn go_back(&self, from: Version, to: Version) -> Result<()> {
        self.0.agent.go_back(from, to).await
    }

    /// Only an agent that says it is on this machine counts as one of its agents: an agent in
    /// WSL here does, and one that is away goes by what it said last.
    fn machine_agents(&self, version: Version, since_ms: u64, tracked: &[&str]) -> Vec<Seen> {
        let agent = &self.0.agent;
        let Some(own) = agent.machine_id() else {
            return Vec::new();
        };
        let peers = agent.peers();
        let here = own_machine(agent, own, &peers);
        // A boss in WSL can't tell its Windows host's ID once no agent beside it is connected.
        let was_here = |id: &iroh::EndpointId| {
            tracked.contains(&id.to_string().as_str())
                || agent
                    .last_seen(id)
                    .machine
                    .is_some_and(|machine| here.contains(&machine))
        };
        let waits = agent.upgrade_waits();
        let activity = agent.upgrade_activity();
        let mut seen = Vec::new();
        for away in agent.trusted().peers {
            if !peers.iter().any(|peer| peer.id == away.id) && was_here(&away.id) {
                seen.push(Seen {
                    id: away.id.to_string(),
                    name: away.name,
                    version: None,
                    stands: Stands::Away("not connected to the boss".to_owned()),
                });
            }
        }
        for peer in &peers {
            let on_it = match &peer.machine {
                Some(machine) => is_on(machine, &here),
                None => was_here(&peer.id),
            };
            if on_it {
                let known = Known {
                    boss: agent.name(),
                    asked: agent.peer_upgrade_status(peer.id),
                    wait: waits.get(&peer.id),
                    allowed: agent.peer_can_upgrade(peer.id),
                    branch: agent.upgrade_waits_for(&peer.name),
                    last: last_activity(&activity, &peer.name, version, since_ms),
                };
                seen.push(Seen {
                    id: peer.id.to_string(),
                    name: peer.name.clone(),
                    version: peer.version.as_deref().and_then(|v| v.parse().ok()),
                    stands: known.stands(peer),
                });
            }
        }
        seen
    }

    /// The agent may have connected again from another machine since the boss last looked. So the
    /// boss reads again where it runs, and asks it only on the connection it read that for.
    fn upgrade_agent(&self, id: &str) -> Result<()> {
        let agent = &self.0.agent;
        let id: iroh::EndpointId = id.parse()?;
        let connection = agent.connection_to(&id).context("it is not connected")?;
        let own = agent.machine_id().context("the boss has no machine ID")?;
        let peers = agent.peers();
        let peer = peers.iter().find(|peer| peer.id == id);
        let peer = peer.context("it is not connected")?;
        let machine = peer.machine.as_ref().context(NO_MACHINE)?;
        ensure!(
            is_on(machine, &own_machine(agent, own, &peers)),
            "it runs on another machine now"
        );
        agent.request_release_upgrade(&id, connection)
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

const NO_MACHINE: &str = "it hasn't said which machine it runs on, so the boss doesn't ask it";

/// The IDs that the machine of the boss, `own`, goes by: in WSL, also its Windows host's.
fn own_machine(agent: &crate::Agent, own: String, peers: &[PeerInfo]) -> HashSet<String> {
    let joined = peers.iter().filter_map(|peer| {
        let machine = peer.machine.as_ref()?;
        (machine.joined_from.as_ref() == Some(&own)).then(|| machine.id.clone())
    });
    let mut here: HashSet<String> = joined.chain(agent.host_machine_id()).collect();
    here.insert(own);
    here
}

fn is_on(machine: &MachineInfo, here: &HashSet<String>) -> bool {
    let joined = machine.joined_from.as_ref();
    here.contains(&machine.id) || joined.is_some_and(|id| here.contains(id))
}

/// What the boss knows of a connected peer's upgrade to its own version.
struct Known<'a> {
    boss: &'a str,
    asked: Option<&'static str>,
    wait: Option<&'a UpgradeWait>,
    allowed: bool,
    /// What a plan's step has to do first with a branch the peer holds.
    branch: Option<String>,
    last: Option<&'a UpgradeActivity>,
}

impl Known<'_> {
    fn stands(&self, peer: &PeerInfo) -> Stands {
        if peer.availability.standby {
            return Stands::Away("on standby".to_owned());
        }
        let said = self.last.map(|last| last.text.clone());
        match (self.asked, self.wait) {
            (Some("waiting"), Some(wait)) => {
                return Stands::Busy(match wait.running {
                    0 => "it upgrades once it is idle".to_owned(),
                    1 => "it upgrades once its running or waiting task ends".to_owned(),
                    n => format!("it upgrades once its {n} running or waiting tasks end"),
                });
            }
            (Some("waiting"), None) => {
                let why = "a plan's step is about to take a branch it holds".to_owned();
                return Stands::OnHold(said.unwrap_or(why));
            }
            (Some(_), _) => return Stands::Upgrading("installing it, or restarting".to_owned()),
            (None, _) => {}
        }
        if !peer.takes_upgrade_requests() {
            return Stands::OnHold(
                "it is too old to take a request: run `proofkin --upgrade` on it".to_owned(),
            );
        }
        if !self.allowed {
            return Stands::OnHold(format!(
                "it doesn't let the boss upgrade it: run `proofkin peers upgrades {} on` on it",
                self.boss
            ));
        }
        if peer.machine.is_none() {
            return Stands::OnHold(NO_MACHINE.to_owned());
        }
        if let Some(waits_for) = &self.branch {
            return Stands::OnHold(format!("the boss asks it once {waits_for}"));
        }
        match self.last {
            Some(last) if last.warn && missed(&last.text, &peer.name) => Stands::Free,
            Some(last) if last.warn && last.text.ends_with(upgrade::INSTALL_BUSY) => {
                Stands::TryAgain
            }
            Some(last) if last.warn => Stands::Refused {
                why: last.text.clone(),
                at_ms: last.at.try_into().unwrap_or(u64::MAX),
            },
            // It asks again by itself shortly.
            Some(last) if last.text.starts_with("Will ask ") => Stands::OnHold(last.text.clone()),
            _ => Stands::Free,
        }
    }
}

/// Whether the upgrade feed's warning says that the request didn't reach `name` or got no
/// answer, as when it disconnected just then: it refused nothing.
fn missed(text: &str, name: &str) -> bool {
    let unanswered = |rest: &str| rest.starts_with(" didn't answer the upgrade request");
    text.starts_with("Could not ask ") || text.strip_prefix(name).is_some_and(unanswered)
}

/// The last thing the upgrade feed says of `name`, if it is about this release.
fn last_activity<'a>(
    activity: &'a [UpgradeActivity],
    name: &str,
    version: Version,
    since_ms: u64,
) -> Option<&'a UpgradeActivity> {
    let of_it = |text: &str| {
        let starts = ["Will ask ", "Stopped asking ", "Could not ask ", "Asked "];
        let rest = starts.iter().find_map(|start| text.strip_prefix(start));
        let rest = rest.unwrap_or(text).strip_prefix(name);
        rest.is_some_and(|rest| rest.starts_with([' ', ':']))
    };
    let last = activity.iter().rev().find(|entry| of_it(&entry.text))?;
    // The boss may have asked it by itself before the release got here.
    let names_it = |text: &str| {
        text.split([' ', ':', ';', ','])
            .any(|word| word == format!("v{version}"))
    };
    (last.at >= u128::from(since_ms) || names_it(&last.text)).then_some(last)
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

/// A look at the upgrades of the other agents on this machine to the last release. It signs in
/// to GitHub only once one is to be asked.
async fn look_at_agents(s: &AppState, repo: &Repo) -> Result<Duration> {
    let profile = s.profile_now();
    let hands = Hands(s.clone());
    let due = agents::refresh(&profile, repo, &hands)?;
    let mut asked = true;
    if !due.is_empty() {
        let api = signed_in(&profile, repo).await;
        asked = agents::ask(&profile, repo, api.as_ref(), &hands, &due).await?;
    }
    Ok(Duration::from_secs(if asked { 30 } else { 300 }))
}

/// How often to see which repositories are due for a look.
const ROUND: Duration = Duration::from_secs(10);
const LISTENS_SOON: Duration = Duration::from_millis(500);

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
        report(&repo, &error);
    }
    flow::next_look(&s.info.profile, &repo).unwrap_or(ROUND)
}

/// Whether this version reads the profile's saved files, with those of the release of `repo`.
fn reads_saved(profile: &crate::Profile, repo: Option<&Repo>) -> Result<()> {
    let read = || -> Result<()> {
        let now = profile.reload()?;
        now.trust()?;
        now.shares()?;
        if let Some(repo) = repo {
            flow::read(&now, repo)?;
        }
        Ok(())
    };
    read().context("it can't read the profile's saved files")
}

/// Tells what started this version, which a release may just have deployed, that it is up.
fn note_started(s: &Shared) -> Result<()> {
    let Ok(running) = s.agent.version().parse() else {
        return Ok(());
    };
    let source = option_env!("PROOFKIN_RELEASE_REPO");
    note_version(&s.info.profile, running, source)
}

/// Notes that `running` is up. A look must read the release of `source`, the boss's own, before
/// it can check a version that release deployed, and go back. So one that can't read it isn't
/// noted: what started it then goes back, as from one that doesn't start.
fn note_version(profile: &crate::Profile, running: Version, source: Option<&str>) -> Result<()> {
    let trying = upgrade::deploys::trying(profile)?;
    if trying.is_some_and(|trying| trying.version == running && !trying.started) {
        let linked = RepoStore::load(&profile.repos_path())?.repos;
        let own = linked.iter().find(|repo| {
            repo.host.eq_ignore_ascii_case("github.com")
                && source.is_some_and(|source| repo.slug.eq_ignore_ascii_case(source))
        });
        reads_saved(profile, own)?;
    }
    upgrade::deploys::started(profile, running)
}

/// Whether the looks can start: the web UI listens on `port`, and `note` told that this version
/// is up. A look before that could check, or go back from, a version that still counts as one
/// that doesn't start.
fn is_up(up: &mut bool, port: u16, note: impl FnOnce() -> Result<()>) -> bool {
    if !*up && port != 0 {
        match note() {
            Ok(()) => *up = true,
            Err(error) => eprintln!("Noting the deployed release: {error:#}"),
        }
    }
    *up
}

async fn agents_once(weak: Weak<Shared>, repo: Repo) -> Duration {
    let Some(s) = weak.upgrade() else {
        return ROUND;
    };
    look_at_agents(&s, &repo).await.unwrap_or_else(|error| {
        report(&repo, &error);
        Duration::from_secs(300)
    })
}

fn report(repo: &Repo, error: &anyhow::Error) {
    let why = crate::redact::redact(&format!("{error:#}")).0;
    eprintln!("Automatic release of {}: {why}", repo.slug);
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
        let mut up = false;
        // Apart from the releases: a slow stage must not hold up the agents, nor they a release.
        let mut agents = Looks::default();
        let mut round = tokio::time::interval(ROUND);
        loop {
            tokio::select! {
                () = agent.wait_stopped() => {
                    looks.running.detach_all();
                    agents.running.detach_all();
                    return;
                }
                () = looks.ended() => {}
                () = agents.ended() => {}
                _ = round.tick() => {
                    let Some(s) = weak.upgrade() else { return };
                    let port = s.port.load(Ordering::Relaxed);
                    if is_up(&mut up, port, || note_started(&s)) {
                        match RepoStore::load(&s.info.profile.repos_path()) {
                            Ok(linked) => {
                                let repos = linked.repos.clone();
                                looks.start(repos, |repo| look_once(weak.clone(), repo));
                                agents.start(linked.repos, |repo| agents_once(weak.clone(), repo));
                            }
                            Err(error) => {
                                eprintln!("Reading automatic release repositories: {error:#}");
                            }
                        }
                    } else if port == 0 {
                        // The first round can come before the web UI listens.
                        round.reset_after(LISTENS_SOON);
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

    #[test]
    fn no_look_starts_before_this_version_is_noted_as_up() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let version = |text: &str| text.parse::<Version>().unwrap();
        let new = version("1.2.4");
        upgrade::deploys::try_version(&profile, new, version("1.2.3")).unwrap();
        let note = || upgrade::deploys::started(&profile, new);
        let started = || upgrade::deploys::trying(&profile).unwrap().unwrap().started;
        let mut up = false;
        assert!(!is_up(&mut up, 0, note), "it doesn't listen yet");
        assert!(!started());

        let file = profile.dir.parent().unwrap().join(".deploys.json");
        let saved = std::fs::read(&file).unwrap();
        std::fs::write(&file, "{").unwrap();
        assert!(!is_up(&mut up, 7420, note), "it couldn't be noted");
        std::fs::write(&file, saved).unwrap();
        assert!(is_up(&mut up, 7420, note) && started());
        assert!(is_up(&mut up, 7420, || panic!("it is noted")));
    }

    #[test]
    fn a_deployed_version_that_cant_read_its_release_isnt_noted_as_up() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let link = |name: &str| Repo {
            name: name.into(),
            slug: format!("example/{name}"),
            host: "github.com".into(),
            branch: "main".into(),
            path: name.into(),
        };
        let repos = vec![link("app"), link("other")];
        RepoStore { repos }.save(&profile.repos_path()).unwrap();
        let stores = profile.dir.join("repo-lessons");
        std::fs::create_dir_all(&stores).unwrap();
        let unread = r#"{"release_flow": {"stage": "unknown"}}"#;
        for name in ["app.json", "other.json"] {
            std::fs::write(stores.join(name), unread).unwrap();
        }
        let version = |text: &str| text.parse::<Version>().unwrap();
        let new = version("1.2.4");
        let note = || note_version(&profile, new, Some("Example/App"));
        note().unwrap();

        upgrade::deploys::try_version(&profile, new, version("1.2.3")).unwrap();
        let started = || upgrade::deploys::trying(&profile).unwrap().unwrap().started;
        let why = format!("{:#}", note().unwrap_err());
        assert!(why.contains("app.json"), "{why}");
        assert!(!started());
        // The release of another repository didn't deploy it.
        std::fs::remove_file(stores.join("app.json")).unwrap();
        note().unwrap();
        assert!(started());
    }

    #[tokio::test]
    async fn the_check_reaches_a_web_ui_on_another_loopback_address() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let (server, agent) = serve(profile, root.path(), "127.0.0.2:0").await;
        let repo = Repo {
            name: "app".into(),
            slug: "example/app".into(),
            host: "github.com".into(),
            branch: "main".into(),
            path: "app".into(),
        };
        let checked = Hands(server.shared.clone()).check(&repo).await;
        agent.shutdown().await;
        server.stopped().await.unwrap();
        checked.unwrap();
    }

    async fn serve(
        profile: Profile,
        root: &std::path::Path,
        bind: &str,
    ) -> (crate::ui::UiServer, Agent) {
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::Full,
            workspace: root.to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let server = crate::ui::start(agent.clone(), events, info, None, bind.parse().unwrap());
        (server.await.unwrap(), agent)
    }

    #[tokio::test]
    async fn a_bump_follows_the_run_that_resumed_its_stopped_plan() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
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
        let (server, agent) = serve(profile, root.path(), "127.0.0.1:0").await;
        let hands = Hands(server.shared.clone());
        let progress = hands.progress(first).unwrap().unwrap();
        assert_eq!((progress.run.as_str(), progress.plan), (second, 4));
        assert!(progress.ended && progress.pull.is_none());
        assert!(hands.progress("20261201-140000-000cc").unwrap().is_none());
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    const OLD: &str = "0.40.0";
    const NEW: &str = "0.41.0";

    fn grant(name: &str, id: iroh::EndpointId, can_upgrade: bool) -> crate::TrustedPeer {
        crate::TrustedPeer {
            name: name.into(),
            id,
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade,
            can_control: false,
            paused: false,
            tasks_per_hour: 10,
            access: Access::ReadOnly,
            shares: vec![crate::shares::DATA_SHARE.into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    /// An agent whose Proofkin home, and so its machine, is `home`.
    fn config(
        name: &str,
        key: iroh::SecretKey,
        home: std::path::PathBuf,
        version: &str,
    ) -> AgentConfig {
        std::fs::create_dir_all(&home).unwrap();
        let mut config = AgentConfig::new(name, key);
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.machine_home = Some(home);
        config.version = version.into();
        config
    }

    #[tokio::test]
    async fn only_the_agents_of_the_boss_s_machine_that_allow_it_are_to_be_asked() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let config = |name: &str, key, home: &str, version: &str| {
            config(name, key, root.path().join(home), version)
        };
        let mut boss = config("boss", profile.identity().unwrap(), "here", NEW);
        let mut workers = Vec::new();
        // The names of the first two start alike, and the feed tells them apart.
        for (name, home, allows) in [
            ("app", "here", true),
            ("app-2", "here", false),
            ("far", "elsewhere", true),
            ("quiet", "here", true),
        ] {
            let mut worker = config(name, iroh::SecretKey::generate(), home, OLD);
            if name == "quiet" {
                worker.machine_home = None; // It reports no machine.
            }
            boss.trust
                .allow(grant(name, worker.secret_key.public(), false));
            worker
                .trust
                .allow(grant("boss", boss.secret_key.public(), allows));
            workers.push(Agent::bind(worker).await.unwrap());
        }
        let (agent, events) = Agent::bind(boss).await.unwrap();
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
        for (worker, _) in &workers {
            agent.connect(worker.addr()).await.unwrap();
        }
        let hands = Hands(server.shared.clone());
        let look = || {
            let mut seen = hands.machine_agents(NEW.parse().unwrap(), 0, &[]);
            seen.sort_by(|a, b| a.name.cmp(&b.name));
            let stands = seen.into_iter().map(|seen| (seen.name, seen.stands));
            stands.collect::<Vec<_>>()
        };
        type Done<'a> = &'a dyn Fn(&[(String, Stands)]) -> bool;
        let until = async |what: &str, done: Done<'_>| {
            for _ in 0..600 {
                let seen = look();
                if done(&seen) {
                    return seen;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("{what}: {:?}", look());
        };
        let everyone = || {
            let peers = agent.peers();
            peers.len() == 4 && peers.iter().filter(|p| p.machine.is_some()).count() == 3
        };
        let seen = until("app may be asked", &|seen| {
            everyone() && seen.len() == 2 && seen[0].1 == Stands::Free
        })
        .await;
        assert_eq!((seen[0].0.as_str(), seen[1].0.as_str()), ("app", "app-2"));
        let Stands::OnHold(why) = &seen[1].1 else {
            panic!("{seen:?}")
        };
        assert!(why.contains("proofkin peers upgrades boss on"), "{why}");

        // A request it missed is no refusal, so it may be asked again soon.
        let app = agent.peers().into_iter().find(|p| p.name == "app").unwrap();
        for (text, refused) in [
            (
                "app didn't answer the upgrade request: run `proofkin --upgrade` on it",
                false,
            ),
            (
                "Could not ask app again to upgrade to v0.41.0: app is not connected",
                false,
            ),
            ("app refused the upgrade to v0.41.0: it is pinned", true),
            (
                "app refused the upgrade to v0.41.0: /bin/proofkin is being upgraded by another \
                 proofkin process; try again",
                false,
            ),
            (
                "Stopped asking app to upgrade to v0.41.0: another proofkin process was still \
                 upgrading its install after 3 retries",
                true,
            ),
        ] {
            let feed = [UpgradeActivity {
                sequence: 1,
                at: 1,
                warn: true,
                text: text.to_owned(),
            }];
            let last = last_activity(&feed, "app", NEW.parse().unwrap(), 0);
            assert!(last.is_some(), "{text}");
            let known = Known {
                boss: "boss",
                asked: None,
                wait: None,
                allowed: true,
                branch: None,
                last,
            };
            let stands = known.stands(&app);
            assert_eq!(matches!(stands, Stands::Refused { .. }), refused, "{text}");
            let answered = text.ends_with(upgrade::INSTALL_BUSY);
            assert_eq!(stands == Stands::TryAgain, answered, "{text}");
            assert_eq!(stands == Stands::Free, !refused && !answered, "{text}");
        }

        // Where an agent runs is read again as it is asked: one that is on another machine by
        // then, or hasn't said where it is, isn't asked.
        let [far, quiet] = [2, 3].map(|at| workers[at].0.id().to_string());
        let why = hands.upgrade_agent(&far).unwrap_err().to_string();
        assert_eq!(why, "it runs on another machine now");
        let why = hands.upgrade_agent(&quiet).unwrap_err().to_string();
        assert_eq!(why, NO_MACHINE);
        let seen = hands.machine_agents(NEW.parse().unwrap(), 0, &[&quiet]);
        let seen = seen.into_iter().find(|seen| seen.id == quiet).unwrap();
        assert_eq!(seen.stands, Stands::OnHold(NO_MACHINE.to_owned()));
        assert!(agent.upgrade_activity().is_empty(), "nobody was asked");

        // Nor is one that holds a branch a plan's step is about to take, until it has.
        let app = workers[0].0.id().to_string();
        let branches = agent.branch_holds(Some(4));
        branches.set(vec![crate::agent::BranchHold {
            peer: "app".into(),
            step: "ship".into(),
            source: "review".into(),
        }]);
        assert!(hands.upgrade_agent(&app).is_err());
        assert!(matches!(&look()[0].1, Stands::OnHold(why) if why.contains("step ship of plan 4")));
        drop(branches);
        assert_eq!(look()[0].1, Stands::Free);
        assert!(agent.upgrade_activity().is_empty(), "nor was app");

        // It has no install to upgrade here, so it refuses, and says so.
        hands.upgrade_agent(&app).unwrap();
        let seen = until("app refuses", &|seen| {
            matches!(seen[0].1, Stands::Refused { .. })
        })
        .await;
        let Stands::Refused { why, .. } = &seen[0].1 else {
            unreachable!()
        };
        assert!(
            why.starts_with("app refused the upgrade to v0.41.0"),
            "{why}"
        );
        assert!(matches!(seen[1].1, Stands::OnHold(_)));

        workers[1].0.shutdown().await;
        let gone = |seen: &[(String, Stands)]| matches!(seen[1].1, Stands::Away(_));
        until("app-2 is away", &gone).await;

        // One that the release follows stays listed while it is away, whatever the boss can
        // still tell of its machine. Connected, it goes by where it says it runs.
        let followed = || {
            let seen = hands.machine_agents(NEW.parse().unwrap(), 0, &[&far]);
            seen.into_iter().find(|seen| seen.id == far)
        };
        assert!(followed().is_none(), "it runs on another machine");
        workers[2].0.shutdown().await;
        for _ in 0..600 {
            if followed().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(matches!(followed().unwrap().stands, Stands::Away(_)));
        assert!(look().iter().all(|(name, _)| name != "far"));
        agent.shutdown().await;
        server.stopped().await.unwrap();
        for (worker, _) in workers {
            worker.shutdown().await;
        }
    }

    #[tokio::test]
    async fn a_boss_in_wsl_finds_the_windows_agents_of_its_machine_without_another_wsl_agent() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let home = |name: &str| root.path().join(name);
        let mut boss = config("boss", profile.identity().unwrap(), home("wsl"), NEW);
        // What the boss reads of its Windows as it starts, where it registers as a guest.
        let (host, guests) = (
            uuid::Uuid::new_v4().to_string(),
            home("windows").join(crate::machine_link::GUESTS),
        );
        std::fs::create_dir_all(&guests).unwrap();
        std::fs::write(home("windows").join("machine-id"), &host).unwrap();
        let link = crate::machine_link::HostLink {
            id: host,
            registration: guests.join(boss.secret_key.public().to_string()),
        };
        link.renew().unwrap();
        boss.machine_host = Some(link);
        let mut workers = Vec::new();
        for (name, on) in [("win", "windows"), ("far", "elsewhere")] {
            let mut worker = config(name, iroh::SecretKey::generate(), home(on), OLD);
            boss.trust
                .allow(grant(name, worker.secret_key.public(), false));
            worker
                .trust
                .allow(grant("boss", boss.secret_key.public(), true));
            workers.push(Agent::bind(worker).await.unwrap());
        }
        let (agent, events) = Agent::bind(boss).await.unwrap();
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
        for (worker, _) in &workers {
            agent.connect(worker.addr()).await.unwrap();
        }
        let hands = Hands(server.shared.clone());
        let look = || {
            let seen = hands.machine_agents(NEW.parse().unwrap(), 0, &[]);
            let stands = seen.into_iter().map(|seen| (seen.name, seen.stands));
            stands.collect::<Vec<_>>()
        };
        let expected = [("win".to_owned(), Stands::Free)];
        for _ in 0..600 {
            let reported = agent.peers().iter().filter(|p| p.machine.is_some()).count();
            if reported == 2 && look() == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(look(), expected);
        let ids = [0, 1].map(|at: usize| workers[at].0.id().to_string());
        hands.upgrade_agent(&ids[0]).unwrap();
        hands.upgrade_agent(&ids[1]).unwrap_err();
        agent.shutdown().await;
        server.stopped().await.unwrap();
        for (worker, _) in workers {
            worker.shutdown().await;
        }
    }
}
