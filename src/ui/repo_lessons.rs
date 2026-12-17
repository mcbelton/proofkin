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
use crate::repo_lessons::{
    self, Answer, By, Candidate, LessonsPull, MergeMode, Misses, RepairAsk, RepairMode, Worker,
};
use crate::shares::ShareInfo;

/// What the page shows of linked repository `repo`'s development lessons, as web UI `s`'s
/// agent sees them: while lessons are on and it has an open lessons pull request, each
/// connected peer that might repair it, with the first condition it misses (#2854).
fn shown(s: &AppState, profile: &Profile, repo: &Repo) -> Result<Json<Value>, ApiError> {
    let listing = repo_lessons::listing(profile, repo).map_err(|e| internal(format!("{e:#}")))?;
    let workers = listing
        .pull_request
        .as_ref()
        .filter(|_| listing.on)
        .map(|pull| workers_shown(&agent_workers(s), repo, pull.repair.as_ref()));
    let mut answer = json!(listing);
    answer["name"] = json!(repo.name);
    if let Some(workers) = workers {
        answer["workers"] = json!(workers);
    }
    Ok(Json(answer))
}

/// Each connected peer that might repair `repo`'s lessons pull request, whose repair is
/// `repair`, as the page shows it: those that may first, then each with the first condition
/// it misses (#2854).
fn workers_shown(
    workers: &AgentWorkers,
    repo: &Repo,
    repair: Option<&repo_lessons::Repair>,
) -> Vec<Value> {
    repo_lessons::repair_candidates(workers, repo, repair)
        .iter()
        .map(|peer| {
            json!({
                "name": peer.name,
                "id": peer.id,
                "folder": peer.folder,
                "eligible": peer.misses.is_none(),
                "misses": peer.misses,
                "otherwise": peer.otherwise,
                // Not yours but missing nothing else: Address now runs a round on it once its
                // owner confirms (#2889).
                "confirm": peer.confirmable(),
                "said": peer.said(),
            })
        })
        .collect()
}

pub(super) async fn get_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    shown(&s, &profile, &repo)
}

#[derive(Deserialize)]
struct SwitchBody {
    /// Development lessons on (the default) or off for the repository.
    #[serde(default)]
    on: Option<bool>,
    /// Who merges its lessons pull requests (#2462): auto, ask (the default) or off.
    #[serde(default)]
    merge: Option<MergeMode>,
    /// Whether the boss starts its lessons pull requests' repairs by itself (#2889):
    /// automatic (the default), ask or off.
    #[serde(default)]
    repairs: Option<RepairMode>,
}

/// Turns development lessons on or off for linked repository `name`, as its owner asked here:
/// while they are off, its merged pull requests aren't gathered, sent to a model or proposed.
/// It also sets who merges its lessons pull requests (`merge`, #2462), and whether the boss
/// repairs them by itself (`repairs`, #2889). Each change is audited.
pub(super) async fn set_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: SwitchBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    if body.on.is_none() && body.merge.is_none() && body.repairs.is_none() {
        return Err(bad_request(
            "say on (true or false), merge (auto, ask or off) or repairs (automatic, ask or off)",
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
    if let Some(mode) = body.repairs {
        let changed = repo_lessons::set_repairs(&profile, &repo, mode, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system("info", format!("{}: {}", repo.slug, repairs_said(mode)));
            s.send(json!({ "type": "lessons" }));
        }
    }
    shown(&s, &profile, &repo)
}

/// What repair setting `mode` does, in words.
fn repairs_said(mode: RepairMode) -> &'static str {
    match mode {
        RepairMode::Automatic => {
            "the boss has one of your workers repair its lessons pull requests by itself"
        }
        RepairMode::Ask => {
            "the boss repairs its lessons pull requests only when you ask: Address now on its row"
        }
        RepairMode::Off => "the boss doesn't repair its lessons pull requests",
    }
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
    shown(&s, &profile, &repo)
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
    shown(&s, &profile, &repo)
}

#[derive(Deserialize, Default)]
struct RepairBody {
    /// The linked repository whose open lessons pull request it is, `owner/name` or its name:
    /// needed only when two have one with the same number.
    #[serde(default)]
    repository: Option<String>,
    /// The worker to repair it, by name or endpoint id; none: the first that may.
    #[serde(default)]
    worker: Option<String>,
    /// The owner confirms the worker though it isn't theirs.
    #[serde(default)]
    confirm: bool,
}

/// Runs one repair round of open lessons pull request `number` now, as its owner asked here
/// with Address now on its row (#2889), whatever its repository's repair setting: the boss
/// follows it first, and the round starts only while it needs a repair and none runs; it
/// counts toward its rounds. A worker that isn't theirs runs it only once they confirm it:
/// refused with 409 and `confirm` until then. Audited.
pub(super) async fn repair_lessons_pull(
    State(s): State<AppState>,
    Path(number): Path<u64>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    let body: RepairBody = match body {
        Some(Json(body)) => {
            serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?
        }
        None => RepairBody::default(),
    };
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let mut found = Vec::new();
    for repo in &repos.repos {
        if body.repository.as_deref().is_some_and(|named| {
            !named.eq_ignore_ascii_case(&repo.slug) && !named.eq_ignore_ascii_case(&repo.name)
        }) {
            continue;
        }
        let listing =
            repo_lessons::listing(&profile, repo).map_err(|e| internal(format!("{e:#}")))?;
        if listing.on
            && listing
                .pull_request
                .is_some_and(|pull| pull.number == number)
        {
            found.push(repo.clone());
        }
    }
    let repo = match found.as_slice() {
        [] => {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({
                    "error": format!("no linked repository has open lessons pull request #{number}"),
                })),
            ));
        }
        [repo] => repo.clone(),
        _ => {
            return Err(bad_request(format!(
                "more than one linked repository has open lessons pull request #{number}: say \
                 which in repository"
            )));
        }
    };
    let boss = By {
        name: s.agent.name().to_owned(),
        id: s.agent.id().to_string(),
    };
    let asked = RepairAsk {
        worker: body.worker.filter(|worker| !worker.trim().is_empty()),
        confirmed: body.confirm,
    };
    let workers = agent_workers(&s);
    let (said, answer) = repo_lessons::repair_now(
        &profile,
        &boss,
        &workers,
        &repo,
        number,
        &asked,
        &owner(&s),
        "the web UI",
    )
    .await
    .map_err(|e| internal(format!("{e:#}")))?;
    for line in said {
        s.system("info", line);
    }
    s.send(json!({ "type": "lessons" }));
    match answer {
        Answer::Refused { why, confirm } => Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": why, "confirm": confirm })),
        )),
        Answer::Started { worker, round } => {
            let Json(mut shown) = shown(&s, &profile, &repo)?;
            shown["started"] = json!({ "worker": worker, "round": round });
            Ok(Json(shown))
        }
    }
}

/// The open lessons pull request of each linked repository, with its merge setting and why it
/// waits, for the Merging card (#2462), and each connected peer that might repair it, with the
/// first condition it misses: those that may first (#2854).
pub(super) async fn lessons_pulls(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let mut workers = None;
    let mut pulls = Vec::new();
    for repo in &repos.repos {
        let listing =
            repo_lessons::listing(&profile, repo).map_err(|e| internal(format!("{e:#}")))?;
        if let Some(pull) = listing.pull_request.filter(|_| listing.on) {
            let workers: &AgentWorkers = workers.get_or_insert_with(|| agent_workers(&s));
            let peers = workers_shown(workers, repo, pull.repair.as_ref());
            pulls.push(json!({
                "name": repo.name,
                "repository": listing.repository,
                "merge": listing.merge,
                "repairs": listing.repairs,
                "pull_request": pull,
                "workers": peers,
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
    let workers = agent_workers(s);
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

/// The workers of the web UI `s`'s agent, as its profile is now.
fn agent_workers(s: &AppState) -> AgentWorkers {
    AgentWorkers {
        agent: s.agent.clone(),
        recipients: crate::plan::Recipients::of(&s.agent, &s.profile_now()),
        ui: Arc::downgrade(s),
    }
}

/// The shortest time between two of a repair's progress updates the page is told of: its end
/// is told at once.
const REPAIR_TOLD: Duration = Duration::from_secs(5);

/// The full name `repo` is linked by in shares: `owner/name` on github.com.
fn linked_name(repo: &Repo) -> String {
    if repo.host.eq_ignore_ascii_case("github.com") {
        repo.slug.clone()
    } else {
        format!("{}/{}", repo.host, repo.slug)
    }
}

/// The condition `share`, linked to a repository, misses to repair its pull requests: pull
/// request steps on, worktrees and edit access.
fn share_misses(share: &ShareInfo) -> Option<Misses> {
    if !share.pull_requests {
        Some(Misses::PullRequestsOff)
    } else if !share.worktrees {
        Some(Misses::NoWorktrees)
    } else if share.access < crate::llm::Access::WorkspaceWrite {
        Some(Misses::ReadOnly)
    } else {
        None
    }
}

/// The folder `peer` shares linked to `repo` that comes nearest to repairing its pull
/// requests, the first of those that may, with what it misses.
fn nearest_folder<'a>(peer: &'a PeerInfo, repo: &Repo) -> Option<(&'a ShareInfo, Option<Misses>)> {
    let full = linked_name(repo);
    let mut nearest: Option<(&ShareInfo, Option<Misses>)> = None;
    let rank = |misses: Option<Misses>| misses.map_or(u8::MAX, |misses| misses as u8);
    for share in peer.shares.iter().filter(|share| {
        share
            .repo
            .as_deref()
            .is_some_and(|linked| linked.eq_ignore_ascii_case(&full))
    }) {
        let misses = share_misses(share);
        if nearest.is_none_or(|(_, best)| rank(misses) > rank(best)) {
            nearest = Some((share, misses));
        }
    }
    nearest
}

/// The folder `peer` shares that may repair `repo`'s pull requests: linked to it, with pull
/// request steps on, worktrees and edit access.
fn repair_folder<'a>(peer: &'a PeerInfo, repo: &Repo) -> Option<&'a ShareInfo> {
    nearest_folder(peer, repo)
        .filter(|(_, misses)| misses.is_none())
        .map(|(share, _)| share)
}

/// The first condition connected `peer`, its owner's own or not (`owns`), misses to repair
/// `repo`'s pull requests now (#2854), in [`Misses`]'s order: it shares a folder for it (see
/// [`repair_folder`]), is its owner's own, then the rest (see [`misses_besides_owner`]).
fn misses(peer: &PeerInfo, repo: &Repo, owns: bool) -> Option<Misses> {
    match misses_besides_owner(peer, repo) {
        Some(Misses::NoFolder) => Some(Misses::NoFolder),
        _ if !owns => Some(Misses::NotYours),
        besides => besides,
    }
}

/// The first condition connected `peer` misses to repair `repo`'s pull requests now, whoever
/// owns it, in [`Misses`]'s order: it shares a folder for it, says its release, which knows
/// the repair, isn't paused, serves Copilot to run its rounds, and has a free slot.
fn misses_besides_owner(peer: &PeerInfo, repo: &Repo) -> Option<Misses> {
    let Some((_, folder)) = nearest_folder(peer, repo) else {
        return Some(Misses::NoFolder);
    };
    if peer.version.is_none() || peer.older_than(crate::pulls::LESSONS_REPAIR_SINCE) {
        // A peer that doesn't say its release may not know the repair: it gets none.
        Some(Misses::Older)
    } else if peer.pause().is_some() {
        Some(Misses::Paused)
    } else if !peer.capabilities.contains(&Provider::Copilot) {
        // A peer without Copilot, which runs every round (see `assign`), can't run them,
        // while another may.
        Some(Misses::NoCopilot)
    } else if folder.is_some() {
        folder
    } else if peer.load.is_some_and(|load| load.queue_full()) {
        Some(Misses::NoFreeSlot)
    } else {
        None
    }
}

/// Connected `peer`, its owner's own or not (`owns`), as a candidate to repair `repo`'s pull
/// requests: one not theirs also says what else it misses, so that its owner may confirm a
/// round on it when nothing else is missing (#2889).
fn candidate(peer: &PeerInfo, repo: &Repo, owns: bool) -> Candidate {
    let misses = misses(peer, repo, owns);
    Candidate {
        name: peer.name.clone(),
        id: peer.id.to_string(),
        folder: nearest_folder(peer, repo).map(|(share, _)| share.name.clone()),
        otherwise: if misses == Some(Misses::NotYours) {
            misses_besides_owner(peer, repo)
        } else {
            None
        },
        misses,
    }
}

impl repo_lessons::Workers for AgentWorkers {
    fn peers(&self, repo: &Repo) -> Vec<Candidate> {
        let trust = &self.recipients.trust;
        self.agent
            .peers()
            .iter()
            .map(|peer| candidate(peer, repo, trust.owns(&self.recipients.own, &peer.id)))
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

    fn app() -> Repo {
        Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: std::path::PathBuf::from("app"),
            branch: "main".into(),
        }
    }

    /// A peer that shares a folder for the repair but doesn't serve Copilot, which runs its
    /// rounds, gets none, even with other models, so another that serves it does.
    #[test]
    fn a_peer_without_a_model_may_not_repair_a_lessons_pull_request() {
        let repo = app();
        assert_eq!(misses(&peer(vec![Provider::Copilot]), &repo, true), None);
        assert_eq!(
            misses(&peer(Vec::new()), &repo, true),
            Some(Misses::NoCopilot)
        );
        assert_eq!(
            misses(&peer(vec![Provider::Claude, Provider::Codex]), &repo, true),
            Some(Misses::NoCopilot)
        );
    }

    /// A connected peer that meets every condition of the repair but isn't its owner's own
    /// (#2854) misses only that: it is named as not yours, with how to make it yours, and
    /// gets no repair.
    #[test]
    fn a_peer_that_meets_everything_but_isnt_yours_misses_only_that() {
        let repo = app();
        let ready = peer(vec![Provider::Copilot]);
        let other = candidate(&ready, &repo, false);
        assert_eq!(other.misses, Some(Misses::NotYours));
        assert_eq!(other.folder.as_deref(), Some("app"));
        assert!(
            other
                .said()
                .starts_with("shares app but isn't yours: mark it yours in Settings › Peers"),
            "{}",
            other.said()
        );
        assert_eq!(candidate(&ready, &repo, true).misses, None);
        // Missing nothing else, its owner may confirm it for a round they ask for (#2889);
        // one that is also paused may not, and says so.
        assert!(other.confirmable());
        assert_eq!(other.otherwise, None);
        let mut paused = peer(vec![Provider::Copilot]);
        paused.paused = true;
        let paused = candidate(&paused, &repo, false);
        assert_eq!(
            (paused.misses, paused.otherwise),
            (Some(Misses::NotYours), Some(Misses::Paused))
        );
        assert!(!paused.confirmable());
        assert_eq!(candidate(&ready, &repo, true).otherwise, None);
    }

    /// Each condition of the repair a peer misses is named, the first in their order (#2854):
    /// an older release, a pause, a folder's settings, a full queue; a peer that shares no
    /// folder linked to the repository is named for that before it is for not being yours.
    #[test]
    fn each_peer_is_named_with_the_first_repair_condition_it_misses() {
        let repo = app();
        let ready = || peer(vec![Provider::Copilot]);
        let with = |change: &dyn Fn(&mut PeerInfo)| {
            let mut peer = ready();
            change(&mut peer);
            peer
        };
        let cases: [(PeerInfo, Misses); 9] = [
            (
                with(&|p| p.shares[0].repo = Some("acme/other".into())),
                Misses::NoFolder,
            ),
            (with(&|p| p.version = Some("0.56.21".into())), Misses::Older),
            (with(&|p| p.version = None), Misses::Older),
            (with(&|p| p.paused = true), Misses::Paused),
            (
                with(&|p| p.shares[0].pull_requests = false),
                Misses::PullRequestsOff,
            ),
            (
                with(&|p| p.shares[0].worktrees = false),
                Misses::NoWorktrees,
            ),
            (
                with(&|p| p.shares[0].access = Access::ReadOnly),
                Misses::ReadOnly,
            ),
            (
                with(&|p| {
                    p.load = Some(crate::agent::PeerLoad {
                        running: 2,
                        slots: 2,
                        queued: 4,
                        queue_limit: Some(4),
                        ..Default::default()
                    })
                }),
                Misses::NoFreeSlot,
            ),
            // Older and paused: older comes first.
            (
                with(&|p| {
                    p.version = Some("0.1.0".into());
                    p.paused = true;
                }),
                Misses::Older,
            ),
        ];
        for (peer, expected) in &cases {
            assert_eq!(misses(peer, &repo, true), Some(*expected), "{peer:?}");
        }
        let elsewhere = &cases[0].0;
        assert_eq!(misses(elsewhere, &repo, false), Some(Misses::NoFolder));

        // Of two folders linked to it, the one nearest to the repair is named, and one that
        // may repair it is used.
        let mut two = ready();
        let mut off = two.shares[0].clone();
        off.name = "app-off".into();
        off.pull_requests = false;
        two.shares.insert(0, off);
        assert_eq!(candidate(&two, &repo, true).folder.as_deref(), Some("app"));
        assert_eq!(repair_folder(&two, &repo).unwrap().name, "app");
        two.shares[1].worktrees = false;
        let nearest = candidate(&two, &repo, true);
        assert_eq!(
            (nearest.folder.as_deref(), nearest.misses),
            (Some("app"), Some(Misses::NoWorktrees))
        );
        assert!(repair_folder(&two, &repo).is_none());
    }
}
