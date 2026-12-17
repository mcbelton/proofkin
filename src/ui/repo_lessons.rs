//! The web UI's API for development lessons from verified work (#1550): whether they are on
//! for a linked repository and who merges its lessons pull requests (#2462), its lessons with
//! their evidence and state (waiting, in its open lessons pull request, or rejected), the
//! owner's approval of a merge the boss asks for, and each linked repository's open lessons
//! pull request for the Merging card; see [`crate::repo_lessons`]. The web UI also tends each
//! linked repository's lessons every hour: it follows their open pull request, and proposes
//! the lessons waiting once they are due.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::Provider;
use crate::agent::PeerInfo;
use crate::github::{Repo, RepoStore};
use crate::llm::LlmTask;
use crate::profile::Profile;
use crate::pulls::retry::PullRef;
use crate::pulls::{LessonsRepair, PullRequestAsk};
use crate::repo_lessons::{self, By, LessonsPull, MergeMode, Worker};
use crate::shares::ShareInfo;

/// What the page shows of linked repository `repo`'s development lessons.
fn shown(profile: &Profile, repo: &Repo) -> Result<Json<Value>, ApiError> {
    let listing = repo_lessons::listing(profile, repo).map_err(|e| internal(format!("{e:#}")))?;
    let mut answer = json!(listing);
    answer["name"] = json!(repo.name);
    Ok(Json(answer))
}

pub(super) async fn get_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    shown(&profile, &repo)
}

#[derive(Deserialize)]
struct SwitchBody {
    /// Development lessons on (the default) or off for the repository.
    #[serde(default)]
    on: Option<bool>,
    /// Who merges its lessons pull requests (#2462): auto, ask (the default) or off.
    #[serde(default)]
    merge: Option<MergeMode>,
}

/// Turns development lessons on or off for linked repository `name`, as its owner asked here:
/// while they are off, its merged pull requests aren't gathered, sent to a model or proposed.
/// It also sets who merges its lessons pull requests (`merge`, #2462). Each change is audited.
pub(super) async fn set_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: SwitchBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    if body.on.is_none() && body.merge.is_none() {
        return Err(bad_request(
            "say on (true or false) or merge (auto, ask or off)",
        ));
    }
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let by = owner(&s);
    if let Some(on) = body.on {
        let changed = repo_lessons::set_on(&profile, &repo, on, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system(
                "info",
                if on {
                    format!("Turned development lessons on for {}", repo.slug)
                } else {
                    format!(
                        "Turned development lessons off for {}: its merged pull requests aren't \
                         gathered, sent to a model or proposed",
                        repo.slug
                    )
                },
            );
            s.send(json!({ "type": "lessons" }));
        }
    }
    if let Some(mode) = body.merge {
        let changed = repo_lessons::set_mode(&profile, &repo, mode, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system("info", format!("{}: {}", repo.slug, merge_said(mode)));
            s.send(json!({ "type": "lessons" }));
        }
    }
    shown(&profile, &repo)
}

/// What merge setting `mode` does, in words.
fn merge_said(mode: MergeMode) -> &'static str {
    match mode {
        MergeMode::Auto => {
            "the boss merges its lessons pull requests once ready for an hour, unless you hold or \
             close them"
        }
        MergeMode::Ask => "the boss asks you to approve each ready lessons pull request's merge",
        MergeMode::Off => "you merge its lessons pull requests yourself",
    }
}

/// The owner, as this page acts for them.
fn owner(s: &Shared) -> By {
    By {
        name: factory::owner(s),
        id: s.agent.id().to_string(),
    }
}

#[derive(Deserialize)]
struct ApproveBody {
    /// The commit whose merge its owner approves, as the Merging card showed it.
    head: String,
}

/// Approves the merge the boss asks for of linked repository `name`'s open lessons pull
/// request at `head`, the commit its card showed, as its owner asked here (#2462): audited.
/// It is refused when the boss asks about another commit now. The boss then follows it at
/// once, and merges it if it is still ready at that commit.
pub(super) async fn approve_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: ApproveBody =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    repo_lessons::approve(&profile, &repo, &body.head, &owner(&s), "the web UI").map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    s.system(
        "info",
        format!(
            "Approved the merge of {}'s lessons pull request: the boss merges it once it is \
             still ready",
            repo.slug
        ),
    );
    let weak = Arc::downgrade(&s);
    tokio::spawn(async move {
        if let Some(s) = weak.upgrade() {
            tend(&s).await;
            s.send(json!({ "type": "lessons" }));
        }
    });
    shown(&profile, &repo)
}

#[derive(Deserialize)]
struct HoldBody {
    held: bool,
}

/// Holds linked repository `name`'s open lessons pull request, so that the boss doesn't merge
/// it, or releases it, as its owner asked here (#2462): audited.
pub(super) async fn hold_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: HoldBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let changed = repo_lessons::hold(&profile, &repo, body.held, &owner(&s), "the web UI")
        .map_err(|e| {
            (
                StatusCode::CONFLICT,
                Json(json!({ "error": format!("{e:#}") })),
            )
        })?;
    if changed {
        s.system(
            "info",
            if body.held {
                format!(
                    "Held {}'s lessons pull request: the boss doesn't merge it until you release it",
                    repo.slug
                )
            } else {
                format!("Released {}'s lessons pull request", repo.slug)
            },
        );
        s.send(json!({ "type": "lessons" }));
    }
    shown(&profile, &repo)
}

/// The open lessons pull request of each linked repository, with its merge setting and why it
/// waits, for the Merging card (#2462).
pub(super) async fn lessons_pulls(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let mut pulls = Vec::new();
    for repo in &repos.repos {
        let listing =
            repo_lessons::listing(&profile, repo).map_err(|e| internal(format!("{e:#}")))?;
        if let Some(pull) = listing.pull_request.filter(|_| listing.on) {
            pulls.push(json!({
                "name": repo.name,
                "repository": listing.repository,
                "merge": listing.merge,
                "pull_request": pull,
            }));
        }
    }
    Ok(Json(json!({
        "pulls": pulls,
        // How far the boss goes with each one's repair (#2816).
        "repair": {
            "rounds": repo_lessons::MAX_ROUNDS,
            "tries": repo_lessons::MAX_TRIES,
        },
    })))
}

/// Every hour (`PROOFKIN_REPO_LESSONS_SECS`; 0: never), tends each linked repository's
/// development lessons (see [`repo_lessons::tend_all`]), as this agent: what happened goes to
/// the activity, and what went wrong to the log, as the tracker's settling does.
pub(super) fn watch(shared: &AppState) {
    let secs = crate::profile::env_setting("REPO_LESSONS_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(3600);
    if secs == 0 {
        return;
    }
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some(s) = weak.upgrade() else { break };
            tend(&s).await;
        }
    });
}

async fn tend(s: &AppState) {
    // One tend at a time: two could both rejoin the same repair round (#2848).
    let _tending = TENDING.lock().await;
    let by = By {
        name: s.agent.name().to_owned(),
        id: s.agent.id().to_string(),
    };
    let profile = s.profile_now();
    let workers = AgentWorkers {
        agent: s.agent.clone(),
        recipients: crate::plan::Recipients::of(&s.agent, &profile),
        ui: Arc::downgrade(s),
    };
    repo_lessons::tend_all(
        &profile,
        &by,
        Some(&workers),
        |line| s.system("info", line),
        |line| eprintln!("{line}"),
    )
    .await;
    // The Merging card's lessons pull requests change, their repairs too, even when the boss
    // says nothing of them (a repair's round ended and its next waits).
    s.send(json!({ "type": "lessons" }));
}

/// The repair tasks of lessons pull requests this process sent or rejoined, while they run
/// (#2816): one it doesn't have after a restart is rejoined.
static REPAIRING: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Default::default);

/// Held while the lessons are tended (see [`tend`]).
static TENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Once peer `id` connects, tends the lessons at once if a repair round sent before this
/// process restarted waits for it (#2848): it rejoins the round its worker kept running, rather
/// than wait for the next hourly look.
pub(super) fn peer_connected(s: &AppState, id: iroh::EndpointId) {
    let profile = s.profile_now();
    let peer = id.to_string();
    let waits = repo_lessons::waited_repairs(&profile, crate::runs::unix_now())
        .into_iter()
        .any(|(worker, task)| worker == peer && !REPAIRING.lock().unwrap().contains(&task));
    if !waits {
        return;
    }
    let weak = Arc::downgrade(s);
    tokio::spawn(async move {
        if let Some(s) = weak.upgrade() {
            tend(&s).await;
        }
    });
}

/// This agent's peers, as the workers that repair its lessons pull requests (#2816).
struct AgentWorkers {
    agent: crate::agent::Agent,
    recipients: crate::plan::Recipients,
    /// The web UI, told when a repair's progress or end is saved, for the Merging card.
    ui: std::sync::Weak<Shared>,
}

/// The shortest time between two of a repair's progress updates the page is told of: its end
/// is told at once.
const REPAIR_TOLD: Duration = Duration::from_secs(5);

/// The folder `peer` shares that may repair `repo`'s pull requests: linked to it, with pull
/// request steps on, worktrees and edit access.
fn repair_folder<'a>(peer: &'a PeerInfo, repo: &Repo) -> Option<&'a ShareInfo> {
    let full = if repo.host.eq_ignore_ascii_case("github.com") {
        repo.slug.clone()
    } else {
        format!("{}/{}", repo.host, repo.slug)
    };
    peer.shares.iter().find(|share| {
        share
            .repo
            .as_deref()
            .is_some_and(|linked| linked.eq_ignore_ascii_case(&full))
            && share.pull_requests
            && share.worktrees
            && share.access >= crate::llm::Access::WorkspaceWrite
    })
}

/// Whether `peer`, one of its owner's own, may repair `repo`'s pull requests now: it says its
/// release, which knows the repair, isn't paused, serves Copilot to run its rounds, and shares a
/// folder for it (see [`repair_folder`]).
fn may_repair(peer: &PeerInfo, repo: &Repo) -> bool {
    // A peer that doesn't say its release may not know the repair: it gets none.
    peer.version.is_some()
        && !peer.older_than(crate::pulls::LESSONS_REPAIR_SINCE)
        && peer.pause().is_none()
        // A peer without Copilot, which runs every round (see `assign`), can't run them,
        // while another may.
        && peer.capabilities.contains(&Provider::Copilot)
        && repair_folder(peer, repo).is_some()
}

impl repo_lessons::Workers for AgentWorkers {
    fn eligible(&self, repo: &Repo) -> Vec<Worker> {
        let trust = &self.recipients.trust;
        self.agent
            .peers()
            .into_iter()
            .filter(|peer| trust.owns(&self.recipients.own, &peer.id))
            .filter(|peer| may_repair(peer, repo))
            .map(|peer| Worker {
                name: peer.name,
                id: peer.id.to_string(),
            })
            .collect()
    }

    fn live(&self, task: u64) -> bool {
        REPAIRING.lock().unwrap().contains(&task)
    }

    fn rejoinable(&self, repo: &Repo) -> Vec<Worker> {
        let trust = &self.recipients.trust;
        // A peer answers for the round it runs whatever it takes on now (paused, say): it
        // needs only the folder to run it in (see `assign`).
        self.agent
            .peers()
            .into_iter()
            .filter(|peer| trust.owns(&self.recipients.own, &peer.id))
            .filter(|peer| repair_folder(peer, repo).is_some())
            .map(|peer| Worker {
                name: peer.name,
                id: peer.id.to_string(),
            })
            .collect()
    }

    fn release(&self, task: u64) {
        self.agent.release_kept_repairs(&[task]);
    }

    fn reserve(&self) -> u64 {
        self.agent.new_task_id()
    }

    fn assign(
        &self,
        profile: &Profile,
        repo: &Repo,
        pull: &LessonsPull,
        worker: &Worker,
        head: &str,
        round: u32,
        task: u64,
        rejoin: bool,
    ) -> anyhow::Result<()> {
        use anyhow::Context;
        let peer = self
            .agent
            .peers()
            .into_iter()
            .find(|peer| peer.id.to_string() == worker.id)
            .with_context(|| format!("{} isn't connected", worker.name))?;
        let folder = repair_folder(&peer, repo)
            .with_context(|| {
                format!(
                    "{} shares no folder linked to {} with pull request steps on",
                    worker.name, repo.slug
                )
            })?
            .name
            .clone();
        let title = format!("Repair lessons pull request #{}", pull.number);
        let ask = PullRequestAsk {
            branch: pull.branch.clone(),
            commit: head.to_owned(),
            title: title.clone(),
            signoffs: Vec::new(),
            reviewers: Vec::new(),
            // The boss updates it with its base itself, keeping its lines.
            update_off: true,
            comments_off: false,
            ci_off: false,
            ci_cancel_off: false,
            draft: false,
            labels: Vec::new(),
            retry_profile: None,
            takeover: None,
            // The boss merges it as the repository's merge setting says, never the step.
            boss_merges: false,
            people: crate::pulls::approvals::PeopleAsk::Now,
            requester_github: None,
            copilot_review: false,
            work_item: None,
            supersedes: Vec::new(),
            lessons: Some(Box::new(LessonsRepair {
                pull: PullRef {
                    number: pull.number,
                    url: pull.url.clone(),
                },
                file: pull.file.clone(),
                head: head.to_owned(),
                round,
                // Those it rejected left the pull request's lessons as it removed their lines.
                lessons: pull.lessons.clone(),
            })),
        };
        let prompt = format!(
            "Repair lessons pull request {} on its branch {}: fix its failed checks and answer \
             its review threads, changing only the Lessons section of {}, and adding no lesson",
            pull.url, pull.branch, pull.file
        );
        let mut llm = LlmTask::new(Provider::Copilot, prompt).in_share(folder);
        llm.title = Some(title);
        llm.pull_request = Some(Box::new(ask));
        // Its worker keeps a repair round running while the boss restarts, for it to rejoin
        // (#2848).
        let origin = crate::protocol::Origin {
            repair: Some(crate::protocol::RepairOrigin {
                pull: pull.number,
                round,
            }),
            ..crate::protocol::Origin::default()
        };
        let delegation = if rejoin {
            self.agent.rejoin_task(peer.id, task, llm, Some(origin))
        } else {
            self.agent.send_task_as(peer.id, task, llm, Some(origin))?
        };
        let id = delegation.task_id();
        // A restart rejoins it rather than cancelling it.
        self.agent.keep_on_exit(id);
        REPAIRING.lock().unwrap().insert(id);
        let (profile, repo, number) = (profile.clone(), repo.clone(), pull.number);
        let ui = self.ui.clone();
        let tell = move || {
            if let Some(s) = ui.upgrade() {
                s.send(json!({ "type": "lessons" }));
            }
        };
        tokio::spawn(async move {
            let (mut said, mut told) = (None::<String>, None::<std::time::Instant>);
            let finished = delegation
                .finish(|progress| {
                    if said.as_deref() == Some(progress.text.as_str()) {
                        return;
                    }
                    // Only its words: nothing a repair reports is gathered as a lesson.
                    if let Err(error) = repo_lessons::repair_progress(
                        &profile,
                        &repo,
                        number,
                        round,
                        &progress.text,
                    ) {
                        eprintln!("{}: couldn't save its lessons repair: {error:#}", repo.slug);
                    }
                    said = Some(progress.text.clone());
                    if told.is_none_or(|at| at.elapsed() >= REPAIR_TOLD) {
                        told = Some(std::time::Instant::now());
                        tell();
                    }
                })
                .await;
            REPAIRING.lock().unwrap().remove(&id);
            let outcome = match finished {
                Ok(done) if done.ok => Ok(done.output),
                Ok(done) => Err(done.stopped.unwrap_or(done.output)),
                Err(error) => Err(format!("{error:#}")),
            };
            let now = crate::runs::unix_now();
            if let Err(error) =
                repo_lessons::repair_ended(&profile, &repo, number, round, outcome, now)
            {
                eprintln!("{}: couldn't save its lessons repair: {error:#}", repo.slug);
            }
            tell();
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Access;

    fn peer(capabilities: Vec<Provider>) -> PeerInfo {
        PeerInfo {
            name: "laptop".into(),
            version: Some(crate::pulls::LESSONS_REPAIR_SINCE.into()),
            id: iroh::SecretKey::generate().public(),
            capabilities,
            shares: vec![ShareInfo {
                name: "app".into(),
                access: Access::WorkspaceWrite,
                repo: Some("acme/app".into()),
                worktrees: true,
                pull_requests: true,
                ..Default::default()
            }],
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    /// A peer that shares a folder for the repair but doesn't serve Copilot, which runs its
    /// rounds, gets none, even with other models, so another that serves it does.
    #[test]
    fn a_peer_without_a_model_may_not_repair_a_lessons_pull_request() {
        let repo = Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: std::path::PathBuf::from("app"),
            branch: "main".into(),
        };
        assert!(may_repair(&peer(vec![Provider::Copilot]), &repo));
        assert!(!may_repair(&peer(Vec::new()), &repo));
        assert!(!may_repair(
            &peer(vec![Provider::Claude, Provider::Codex]),
            &repo
        ));
    }
}
