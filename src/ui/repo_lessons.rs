//! The web UI's API for development lessons from verified work (#1550): whether they are on
//! for a linked repository and who merges its lessons pull requests (#2462), its lessons with
//! their evidence and state (waiting, in its open lessons pull request, or rejected), the
//! owner's approval of a merge the boss asks for, and each linked repository's open lessons
//! pull request for the Merging card; see [`crate::repo_lessons`]. The web UI checks open
//! pulls on GitHub events and a short timer, separately from the hourly look for lessons due.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::Provider;
use crate::agent::PeerInfo;
use crate::github::{Repo, RepoStore};
use crate::github_events::{self, Hub, Subject, Subscription};
use crate::llm::LlmTask;
use crate::profile::Profile;
use crate::repo_lessons::{
    self, Answer, By, Candidate, LessonsPull, MergeMode, Misses, RepairAsk, RepairMode, Worker,
};
use crate::shares::ShareInfo;

/// What the page shows of linked repository `repo`'s development lessons, as web UI `s`'s
/// agent sees them: while lessons are on and it has an open lessons pull request, each
/// connected peer that might repair it, with the first condition it misses (#2854). When the
/// attempts to make room in its development skill failed, how many in a row, why the last did
/// and when the next may start (#4732).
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

/// A linked repository's open lessons pull request whose repair waits for its owner to pick a
/// worker, as Needs you lists it (#3995).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct Attention {
    name: String,
    repository: String,
    number: u64,
}

/// Works out which lessons pull requests wait for their owner to pick a worker, for the page's
/// state, and tells the pages when that changed, so they read no lessons list for it (#3995).
/// One whose repository can't be read stays as it was.
fn needs_you(s: &Shared) {
    let profile = s.profile_now();
    // Held while they are read, so an older answer never replaces a newer one.
    let mut shown = s.lessons_need_you.lock().unwrap();
    let repos = match RepoStore::load(&profile.repos_path()) {
        Ok(repos) => repos,
        Err(error) => {
            eprintln!("Couldn't tell which lessons pull requests need you: {error:#}");
            return;
        }
    };
    let mut items = Vec::new();
    for repo in &repos.repos {
        match repo_lessons::listing(&profile, repo) {
            Ok(listing) => {
                let waits = listing
                    .pull_request
                    .filter(|pull| listing.on && pull.waits_for_worker);
                items.extend(waits.map(|pull| Attention {
                    name: repo.name.clone(),
                    repository: listing.repository,
                    number: pull.number,
                }));
            }
            Err(error) => {
                eprintln!("{}: couldn't read its lessons: {error:#}", repo.slug);
                items.extend(shown.iter().filter(|kept| kept.name == repo.name).cloned());
            }
        }
    }
    if *shown != items {
        *shown = items;
        s.send(json!({ "type": "lessons-need-you", "lessons_need_you": *shown }));
    }
}

/// Tells the pages that the lessons pull requests changed, and which now need their owner. A
/// repair round's progress can't change those, so it sends only `lessons`.
fn lessons_changed(s: &Shared) {
    s.send(json!({ "type": "lessons" }));
    needs_you(s);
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
            lessons_changed(&s);
        }
    }
    if let Some(mode) = body.merge {
        let changed = repo_lessons::set_mode(&profile, &repo, mode, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system("info", format!("{}: {}", repo.slug, merge_said(mode)));
            lessons_changed(&s);
        }
    }
    if let Some(mode) = body.repairs {
        let changed = repo_lessons::set_repairs(&profile, &repo, mode, &by, "the web UI")
            .map_err(|e| internal(format!("{e:#}")))?;
        if changed {
            s.system("info", format!("{}: {}", repo.slug, repairs_said(mode)));
            lessons_changed(&s);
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
    lessons_changed(&s);
    if let Some(pull) = repo_lessons::open_pull(&profile, &repo).map_err(internal)? {
        s.lessons.soon(&repo, &pull);
    }
    shown(&s, &profile, &repo)
}

pub(super) async fn decline_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let url = body["url"]
        .as_str()
        .filter(|url| !url.is_empty())
        .ok_or_else(|| bad_request("say which lessons compaction to decline in url"))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let notice = repo_lessons::decline_compaction(&profile, &repo, url, &owner(&s))
        .await
        .map_err(|e| internal(repo_lessons::error_line(&format!("{e:#}"))))?
        .ok_or_else(|| {
            (
                StatusCode::CONFLICT,
                Json(json!({ "error": "This compaction is no longer available to decline." })),
            )
        })?;
    s.system("info", notice.clone());
    lessons_changed(&s);
    let Json(mut answer) = shown(&s, &profile, &repo)?;
    // One retargeted meanwhile is left open: the page says what happened.
    answer["notice"] = json!(notice);
    Ok(Json(answer))
}

/// Has the boss follow linked repository `name`'s open lessons compaction at `url`, which it
/// only watches, from its branch's head, as its owner asked here (#4460): audited. One it can't
/// follow, as another boss's, is refused with the reason. The boss then looks at it at once,
/// and it still merges only once its owner approves it.
pub(super) async fn follow_lessons(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let url = body["url"]
        .as_str()
        .filter(|url| !url.is_empty())
        .ok_or_else(|| bad_request("say which lessons compaction to follow in url"))?;
    let profile = s.profile_now();
    let repo = super::repo_skill::linked(&profile, &name)?;
    let followed = repo_lessons::follow_compaction(&profile, &repo, url, &owner(&s)).await;
    // A refusal can change it too: the boss drops one retargeted meanwhile.
    lessons_changed(&s);
    let notice = followed.map_err(|e| {
        let why = repo_lessons::error_line(&format!("{e:#}"));
        (StatusCode::CONFLICT, Json(json!({ "error": why })))
    })?;
    s.system("info", notice.clone());
    if let Some(pull) = repo_lessons::open_pull(&profile, &repo).map_err(internal)? {
        s.lessons.soon(&repo, &pull);
    }
    let Json(mut answer) = shown(&s, &profile, &repo)?;
    answer["notice"] = json!(notice);
    Ok(Json(answer))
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
        lessons_changed(&s);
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
    lessons_changed(&s);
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

/// Check now joins an in-flight look rather than queuing a second one.
pub(super) async fn check_lessons_pull(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let slug = body["repo"]
        .as_str()
        .filter(|slug| crate::github::valid_repo_slug(slug))
        .ok_or_else(|| bad_request("say which repository in repo (owner/name)"))?;
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let mut found = None;
    for repo in repos
        .repos
        .iter()
        .filter(|r| r.slug.eq_ignore_ascii_case(slug))
    {
        if let Some(pull) = repo_lessons::open_pull(&profile, repo).map_err(internal)? {
            if found.is_some() {
                return Err(bad_request("more than one linked repository matches repo"));
            }
            found = Some((repo, pull));
        }
    }
    let (repo, pull) = found.ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("no open lessons pull request for {slug}") })),
        )
    })?;
    let started = s.lessons.track(repo, pull.number, &pull.branch, |look| {
        look.start(&s, Utc::now())
    });
    Ok((StatusCode::ACCEPTED, Json(json!({ "started": started }))))
}

/// The open lessons pull request of each linked repository, with its merge setting and why it
/// waits even before the first look (#3448), and each connected peer that might repair it,
/// with the first condition it misses: those that may first (#2854).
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
            let next = s
                .lessons
                .track(repo, pull.number, &pull.branch, |look| look.next);
            let merge = listing.merge.for_pull(pull.compaction);
            let mut pull = json!(pull);
            pull["next_look"] = json!(next.to_rfc3339());
            pulls.push(json!({
                "name": repo.name,
                "repository": listing.repository,
                "merge": merge,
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

const EVENTS: &[&str] = &[
    "check_suite.completed",
    "pull_request_review.submitted",
    "push",
];
const DEBOUNCE: TimeDelta = TimeDelta::seconds(1);

pub(super) struct Schedule {
    draft: Option<TimeDelta>,
    pull: TimeDelta,
    wake: Arc<Notify>,
    looks: Mutex<HashMap<String, Look>>,
    /// Repositories whose draft tend runs: the next draft tick doesn't queue another.
    drafting: Mutex<HashSet<String>>,
    /// The last look at what own peers say of each repository's compaction (#4732): what it
    /// was, when, and whether it still runs.
    named: Mutex<HashMap<String, Named>>,
}

struct Named {
    due: String,
    at: DateTime<Utc>,
    running: bool,
}

struct Look {
    repo: Repo,
    number: u64,
    events: Subscription,
    next: DateTime<Utc>,
    running: bool,
    /// Not looked at since it was tracked: the scan that finds it looks at once.
    fresh: bool,
}

impl Schedule {
    pub(super) fn new() -> Self {
        Self::with_settings(|name| crate::profile::env_setting(name)?.parse().ok())
    }

    fn with_settings(seconds: impl Fn(&str) -> Option<u32>) -> Self {
        let draft = seconds("REPO_LESSONS_SECS").unwrap_or(3600);
        let pull = seconds("REPO_LESSONS_PR_SECS")
            .filter(|&n| n > 0)
            .unwrap_or(300);
        Self {
            draft: (draft > 0).then(|| TimeDelta::seconds(draft.into())),
            pull: TimeDelta::seconds(pull.into()),
            wake: Arc::new(Notify::new()),
            looks: Mutex::default(),
            drafting: Mutex::default(),
            named: Mutex::default(),
        }
    }

    fn track<T>(
        &self,
        repo: &Repo,
        number: u64,
        branch: &str,
        use_look: impl FnOnce(&mut Look) -> T,
    ) -> T {
        let mut looks = self.looks.lock().unwrap();
        if looks
            .get(&repo.name)
            .is_some_and(|l| l.number != number || l.repo != *repo)
        {
            looks.remove(&repo.name);
        }
        let look = looks.entry(repo.name.clone()).or_insert_with(|| {
            self.wake.notify_one();
            Look::new(github_events::hub(), self, repo, number, branch)
        });
        use_look(look)
    }

    /// A pull the scan finds, at startup or opened later by this or another process, is
    /// looked at once; one already looked at keeps its deadline.
    fn found(&self, repo: &Repo, number: u64, branch: &str) {
        self.track(repo, number, branch, |look| {
            if look.fresh {
                look.next = look.next.min(Utc::now());
            }
        });
    }

    /// Reserves `repo`'s draft tend: false while an earlier one still runs.
    fn start_draft(&self, repo: &Repo) -> bool {
        self.drafting.lock().unwrap().insert(repo.name.clone())
    }

    fn draft_done(&self, repo: &Repo) {
        self.drafting.lock().unwrap().remove(&repo.name);
    }

    /// Reserves a look at what own peers say of `repo`'s compaction, `due`: false while an
    /// earlier one runs, or if it said the same less than a pull request's timed look ago.
    fn start_named(&self, repo: &Repo, due: String, now: DateTime<Utc>) -> bool {
        let mut named = self.named.lock().unwrap();
        if (named.get(&repo.name))
            .is_some_and(|last| last.running || (last.due == due && now < last.at + self.pull))
        {
            return false;
        }
        let look = Named {
            due,
            at: now,
            running: true,
        };
        named.insert(repo.name.clone(), look);
        true
    }

    fn named_done(&self, repo: &Repo) {
        if let Some(last) = self.named.lock().unwrap().get_mut(&repo.name) {
            last.running = false;
        }
    }

    /// An approval or a returning repair worker needs a fresh look even if one is running.
    fn soon(&self, repo: &Repo, pull: &LessonsPull) {
        self.track(repo, pull.number, &pull.branch, |look| {
            look.next = Utc::now()
        });
        self.wake.notify_one();
    }

    /// A worker can resolve the last thread after the check suite event, without a push.
    /// Don't revive a pull that closed or was replaced while the worker ran.
    fn repair_finished(&self, repo: &Repo, number: u64) {
        if let Some(look) = self.looks.lock().unwrap().get_mut(&repo.name)
            && look.repo == *repo
            && look.number == number
        {
            look.next = look.next.min(Utc::now() + DEBOUNCE);
            self.wake.notify_one();
        }
    }

    fn next(&self, draft_at: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
        self.looks
            .lock()
            .unwrap()
            .values()
            .filter(|look| !look.running)
            .map(|look| look.next)
            .chain(draft_at)
            .min()
    }
}

impl Look {
    fn new(hub: &Hub, schedule: &Schedule, repo: &Repo, number: u64, branch: &str) -> Self {
        let events = hub.observe(
            &linked_name(repo),
            EVENTS,
            Subject::PullRequest(number),
            schedule.wake.clone(),
        );
        events.set_branch(Some(branch));
        Self {
            repo: repo.clone(),
            number,
            events,
            next: Utc::now() + schedule.pull,
            running: false,
            fresh: true,
        }
    }

    fn heard(&mut self) -> bool {
        let again = self.events.reconnected();
        !self.events.heard().is_empty() || again
    }

    fn due(&mut self, now: DateTime<Utc>) -> bool {
        // Bound the burst from its first event: continuous deliveries cannot postpone a look.
        if self.heard() {
            self.next = self.next.min(now + DEBOUNCE);
        }
        !self.running && self.next <= now
    }

    fn reserve(&mut self, now: DateTime<Utc>, every: TimeDelta) -> bool {
        if self.running {
            return false;
        }
        // Check now covers any deliveries already queued for this pull.
        self.heard();
        self.running = true;
        self.fresh = false;
        self.next = now + every;
        true
    }

    fn start(&mut self, s: &AppState, now: DateTime<Utc>) -> bool {
        if !self.reserve(now, s.lessons.pull) {
            return false;
        }
        let (s, repo, number) = (s.clone(), self.repo.clone(), self.number);
        tokio::spawn(async move {
            tend(&s, &repo, Some(number)).await;
            let mut looks = s.lessons.looks.lock().unwrap();
            if let Some(look) = looks.get_mut(&repo.name)
                && look.number == number
                && look.repo == repo
            {
                look.running = false;
                s.lessons.wake.notify_one();
            }
        });
        true
    }
}

/// Reconcile the subscriptions at startup, when a plan changes the open pulls and on
/// timed looks. Only the draft clock can propose waiting lessons.
fn refresh(s: &AppState, draft: bool) -> anyhow::Result<()> {
    let profile = s.profile_now();
    let repos = RepoStore::load(&profile.repos_path())?;
    let mut open = HashSet::new();
    let now = crate::runs::unix_now();
    let workers = agent_workers(s);
    if let Err(error) = repo_lessons::end_unlinked(&profile, &workers, now) {
        eprintln!("couldn't end the lessons repairs of unlinked repositories: {error:#}");
    }
    for repo in repos.repos {
        if let Err(error) = repo_lessons::drop_untended(&profile, &repo, &workers) {
            eprintln!(
                "{}: couldn't drop a lessons compaction it doesn't follow: {error:#}",
                repo.slug
            );
        }
        // Whether or not this agent tends the repository: an own peer opened its compaction.
        if let Ok(Some(due)) = repo_lessons::takeover_due(&profile, &repo, &workers)
            && s.lessons.start_named(&repo, due, Utc::now())
        {
            let (s, repo) = (s.clone(), repo.clone());
            tokio::spawn(async move {
                tend_named(&s, &repo).await;
                s.lessons.named_done(&repo);
                // What peers said meanwhile, and the timed looks of one it took over.
                repo_lessons::pulls_changed(&s.info.profile.dir);
            });
        }
        match repo_lessons::scheduled(&profile, &repo, now) {
            Ok((Some(pull), _)) => {
                open.insert(repo.name.clone());
                s.lessons.found(&repo, pull.number, &pull.branch);
            }
            Ok((None, true)) if draft => {
                if s.lessons.start_draft(&repo) {
                    let s = s.clone();
                    tokio::spawn(async move {
                        tend(&s, &repo, None).await;
                        s.lessons.draft_done(&repo);
                    });
                }
            }
            Ok((None, _)) => {}
            Err(error) => {
                eprintln!("{}: couldn't read its lessons: {error:#}", repo.slug);
                open.insert(repo.name);
            }
        }
    }
    s.lessons
        .looks
        .lock()
        .unwrap()
        .retain(|name, _| open.contains(name));
    needs_you(s);
    Ok(())
}

pub(super) fn watch(shared: &AppState) {
    // The first state a page reads has them already.
    needs_you(shared);
    let mut changed = repo_lessons::pull_changes(&shared.info.profile.dir);
    let weak = Arc::downgrade(shared);
    let wake = shared.lessons.wake.clone();
    tokio::spawn(async move {
        let mut draft_at = None;
        let mut scan_at = Utc::now();
        loop {
            let Some(s) = weak.upgrade() else { break };
            let schedule = &s.lessons;
            let now = Utc::now();
            let draft = schedule.draft.is_some() && draft_at.is_none_or(|at| at <= now);
            if now >= scan_at || draft {
                if let Err(error) = refresh(&s, draft) {
                    eprintln!("Couldn't follow lessons pull requests: {error:#}");
                }
                // Also discover pulls opened by a separate process, without asking GitHub.
                scan_at = now + schedule.pull;
                if draft {
                    draft_at = schedule.draft.map(|every| now + every);
                }
            }
            let now = Utc::now();
            for look in schedule.looks.lock().unwrap().values_mut() {
                if look.due(now) {
                    look.start(&s, now);
                }
            }
            let next = schedule
                .next(draft_at)
                .map_or(scan_at, |at| at.min(scan_at));
            drop(s);
            let wait = (next - Utc::now()).to_std().unwrap_or_default();
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = wake.notified() => {}
                _ = changed.changed() => {
                    scan_at = Utc::now();
                    if let Some(s) = weak.upgrade() {
                        s.send(json!({ "type": "lessons" }));
                    }
                }
            }
        }
    });
}

async fn tend(s: &AppState, repo: &Repo, number: Option<u64>) {
    let (by, profile, workers) = (boss_of(s), s.profile_now(), agent_workers(s));
    let tended = repo_lessons::tend_scheduled(&profile, repo, &by, &workers, number).await;
    say_tended(s, repo, tended);
}

/// Follows what own peers say of `repo`'s compaction (#4732).
async fn tend_named(s: &AppState, repo: &Repo) {
    let (by, profile, workers) = (boss_of(s), s.profile_now(), agent_workers(s));
    let tended = repo_lessons::tend_named(&profile, repo, &by, &workers).await;
    say_tended(s, repo, tended);
}

fn boss_of(s: &AppState) -> By {
    By {
        name: s.agent.name().to_owned(),
        id: s.agent.id().to_string(),
    }
}

fn say_tended(s: &AppState, repo: &Repo, tended: anyhow::Result<Vec<String>>) {
    match tended {
        Ok(said) => {
            for line in said {
                s.system("info", line);
            }
        }
        Err(error) => eprintln!(
            "{}: couldn't tend its development lessons: {}",
            repo.slug,
            repo_lessons::error_line(&format!("{error:#}"))
        ),
    }
    // The Merging card's lessons pull requests change, their repairs too, even when the boss
    // says nothing of them (a repair's round ended and its next waits).
    lessons_changed(s);
}

/// The repair tasks of lessons pull requests this process sent or rejoined, while they run
/// (#2816): one it doesn't have after a restart is rejoined.
static REPAIRING: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Default::default);

/// Once peer `id` connects, tends the lessons at once if a repair round sent before this
/// process restarted waits for it (#2848): it rejoins the round its worker kept running, rather
/// than wait for the next timed look.
pub(super) fn peer_connected(s: &AppState, id: iroh::EndpointId) {
    let profile = s.profile_now();
    let peer = id.to_string();
    let now = crate::runs::unix_now();
    let repos = match RepoStore::load(&profile.repos_path()) {
        Ok(repos) => repos,
        Err(error) => {
            eprintln!("Couldn't find lessons repairs to rejoin: {error:#}");
            return;
        }
    };
    for repo in &repos.repos {
        match repo_lessons::open_pull(&profile, repo) {
            Ok(Some(pull))
                if pull.repair.as_ref().is_some_and(|r| {
                    r.worker_id == peer
                        && r.waited(now)
                        && !REPAIRING.lock().unwrap().contains(&r.task)
                }) =>
            {
                s.lessons.soon(repo, &pull);
            }
            Ok(_) => {}
            Err(error) => eprintln!("{}: couldn't read its lessons: {error:#}", repo.slug),
        }
    }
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

    fn opened(&self) -> Vec<repo_lessons::Opened> {
        self.agent.lessons_opened()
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
        let (ask, prompt) = repo_lessons::repair_request(pull, head, round);
        let mut llm = LlmTask::new(Provider::Copilot, prompt).in_share(folder);
        llm.title = Some(ask.title.clone());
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
                        if let Some(s) = ui.upgrade() {
                            s.send(json!({ "type": "lessons" }));
                        }
                    }
                })
                .await;
            let outcome = match finished {
                Ok(done) if done.ok => Ok(done.output),
                Ok(done) => Err(done.stopped.unwrap_or(done.output)),
                Err(error) => Err(format!("{error:#}")),
            };
            let now = crate::runs::unix_now();
            // Until the end is saved, another look must not rejoin this round.
            let saved = repo_lessons::repair_ended(&profile, &repo, number, round, outcome, now);
            REPAIRING.lock().unwrap().remove(&id);
            if let Err(error) = saved {
                eprintln!("{}: couldn't save its lessons repair: {error:#}", repo.slug);
            } else if let Some(s) = ui.upgrade() {
                s.lessons.repair_finished(&repo, number);
                lessons_changed(&s);
            }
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

    #[test]
    fn open_pulls_shorten_the_wait_without_moving_the_draft_clock() {
        for (settings, draft, pull) in [(None, 3600, 300), (Some(42), 3600, 42)] {
            let schedule = Schedule::with_settings(|name| match name {
                "REPO_LESSONS_PR_SECS" => settings,
                _ => None,
            });
            let now = Utc::now();
            let draft_at = schedule.draft.map(|d| now + d);
            assert_eq!(
                schedule.next(draft_at),
                Some(now + TimeDelta::seconds(draft))
            );
            let look = Look::new(&Hub::default(), &schedule, &app(), 31, "proofkin/lessons-1");
            let after = Utc::now();
            schedule.looks.lock().unwrap().insert("app".into(), look);
            let next = schedule.next(draft_at).unwrap();
            let every = TimeDelta::seconds(pull);
            assert!((now + every..=after + every).contains(&next));
            schedule.looks.lock().unwrap().clear();
            assert_eq!(schedule.next(draft_at), draft_at);
        }
    }

    #[test]
    fn a_pull_found_after_startup_is_looked_at_once_without_moving_tracked_ones() {
        let schedule = Schedule::with_settings(|_| None);
        let next = |schedule: &Schedule| schedule.looks.lock().unwrap()["app"].next;
        // The web UI's list tracked it first; the scan still finds it unlooked at.
        schedule.track(&app(), 31, "proofkin/lessons-1", |_| ());
        assert!(next(&schedule) > Utc::now() + DEBOUNCE);
        schedule.found(&app(), 31, "proofkin/lessons-1");
        assert!(next(&schedule) <= Utc::now());
        let now = Utc::now();
        let looked = |look: &mut Look| look.reserve(now, schedule.pull);
        assert!(schedule.track(&app(), 31, "proofkin/lessons-1", looked));
        schedule.found(&app(), 31, "proofkin/lessons-1");
        assert_eq!(next(&schedule), now + schedule.pull);
        // Its replacement, opened by another process, is new to the scan.
        schedule.found(&app(), 32, "proofkin/lessons-2");
        assert!(next(&schedule) <= Utc::now());
    }

    #[test]
    fn a_draft_tick_starts_no_second_tend_while_the_first_runs() {
        let schedule = Schedule::with_settings(|_| None);
        let other = Repo {
            name: "web".into(),
            ..app()
        };
        assert!(schedule.start_draft(&app()));
        assert!(!schedule.start_draft(&app()));
        assert!(schedule.start_draft(&other));
        schedule.draft_done(&app());
        assert!(schedule.start_draft(&app()));
    }

    /// #4732: what a peer says of a compaction is looked at once when it changes, never twice at
    /// a time, and the same word again only at the pull request's next timed look.
    #[test]
    fn a_peers_new_word_is_looked_at_once_and_the_same_word_waits_for_the_timed_look() {
        let schedule = Schedule::with_settings(|_| None);
        let now = Utc::now();
        let start = |due: &str, at| schedule.start_named(&app(), due.into(), at);
        assert!(start("a", now));
        assert!(!start("b", now));
        schedule.named_done(&app());
        assert!(!start("a", now));
        assert!(start("b", now));
        schedule.named_done(&app());
        assert!(start("b", now + schedule.pull));
    }

    #[tokio::test]
    async fn a_finished_repair_wakes_its_pull_even_during_a_look_but_not_its_replacement() {
        let schedule = Schedule::with_settings(|_| None);
        let repo = app();
        let mut look = Look::new(&Hub::default(), &schedule, &repo, 31, "proofkin/lessons-1");
        assert!(look.reserve(Utc::now(), schedule.pull));
        let later = look.next;
        schedule
            .looks
            .lock()
            .unwrap()
            .insert(repo.name.clone(), look);
        schedule.repair_finished(&repo, 30);
        assert_eq!(schedule.looks.lock().unwrap()["app"].next, later);
        schedule.repair_finished(&repo, 31);
        tokio::time::timeout(Duration::ZERO, schedule.wake.notified())
            .await
            .unwrap();
        let now = Utc::now() + DEBOUNCE;
        let mut looks = schedule.looks.lock().unwrap();
        let look = looks.get_mut("app").unwrap();
        assert!(!look.due(now), "no concurrent second look");
        look.running = false;
        assert!(look.due(now), "recheck without another GitHub event");
    }

    #[tokio::test]
    async fn only_matching_check_review_and_push_events_wake_one_look_per_burst() {
        use crate::github_events::GithubEvent;

        let hub = Hub::default();
        let schedule = Schedule::with_settings(|_| None);
        let mut look = Look::new(&hub, &schedule, &app(), 31, "proofkin/lessons-1");
        assert!(hub.statuses().is_empty(), "no new forward or relay");
        let forward = hub.hold("acme/app");
        hub.connected("acme/app", 1);
        assert_eq!(forward.status().unwrap().holders, 1);
        assert!(look.events.reconnected());
        tokio::time::timeout(Duration::ZERO, schedule.wake.notified())
            .await
            .unwrap();
        let event = |name: &str, action: &str, pulls: Vec<u64>, branch: &str| GithubEvent {
            repo: "acme/app".into(),
            event: name.into(),
            action: Some(action.into()),
            pulls,
            reference: Some(branch.into()),
            ..Default::default()
        };
        let branch = "refs/heads/proofkin/lessons-1";
        for ignored in [
            event("check_suite", "requested", vec![31], branch),
            event("pull_request_review", "edited", vec![31], branch),
            event("pull_request_review", "submitted", vec![32], branch),
            event("push", "", vec![], "refs/heads/main"),
        ] {
            assert_eq!(hub.publish(&ignored), 0);
        }
        let mut now = Utc::now();
        for wanted in [
            event("check_suite", "completed", vec![31], ""),
            event("check_suite", "completed", vec![], "proofkin/lessons-1"),
            event("pull_request_review", "submitted", vec![31], ""),
            event("push", "", vec![], branch),
        ] {
            assert_eq!(hub.publish(&wanted), 1);
            tokio::time::timeout(Duration::ZERO, schedule.wake.notified())
                .await
                .unwrap();
            assert!(!look.due(now));
            hub.publish(&wanted);
            tokio::time::timeout(Duration::ZERO, schedule.wake.notified())
                .await
                .unwrap();
            assert!(!look.due(now + TimeDelta::milliseconds(500)));
            now += TimeDelta::seconds(1);
            assert!(look.due(now));
            assert!(look.reserve(now, schedule.pull));
            look.running = false;
            now += TimeDelta::seconds(2);
            assert!(!look.due(now), "no second look for {wanted:?}");
        }
        drop(forward);
        assert!(hub.status("acme/app").is_none());
    }

    fn save_open(profile: &Profile) {
        RepoStore { repos: vec![app()] }
            .save(&profile.repos_path())
            .unwrap();
        let saved = json!({
            "repository": "github.com/acme/app",
            "pull": {
                "number": 31, "url": "https://github.com/acme/app/pull/31",
                "branch": "proofkin/lessons-1", "base": "d4".repeat(20), "at_unix": 1,
                "file": ".proofkin/skills/app-dev.md", "lessons": []
            }
        });
        crate::store::write_atomic(
            &profile.dir.join("repo-lessons").join("app.json"),
            &serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn lessons_pulls_explains_an_older_pull_saved_before_its_first_look() {
        let boss = super::super::images::tests::boss().await;
        let s = &boss.server.shared;
        let mut profile = s.profile_now();
        save_open(&profile);
        let (status, body) = boss.get("/api/lessons/pulls").await;
        assert_eq!(status, 200, "{body}");
        let pull = &body["pulls"][0]["pull_request"];
        assert_eq!(pull["waiting"], "waiting for GitHub checks to finish");
        assert_eq!(pull["repair_needed"], false);
        assert!(pull.get("repair").is_none());
        let next = DateTime::parse_from_rfc3339(pull["next_look"].as_str().unwrap()).unwrap();

        // Turning lessons off changes the open pull through Store::update. The same
        // repository in another profile must not prompt this boss's first look.
        let root = tempfile::tempdir().unwrap();
        let other = Profile::open_in(root.path(), "boss").unwrap();
        let boss_changes = repo_lessons::pull_changes(&profile.dir);
        let other_changes = repo_lessons::pull_changes(&other.dir);
        save_open(&other);
        assert!(repo_lessons::set_on(&other, &app(), false, &owner(s), "test").unwrap());
        assert!(other_changes.has_changed().unwrap());
        assert!(!boss_changes.has_changed().unwrap());
        let (_, again) = boss.get("/api/lessons/pulls").await;
        assert_eq!(
            again["pulls"][0]["pull_request"]["next_look"],
            next.to_rfc3339()
        );
        assert!(s.lessons.looks.lock().unwrap()["app"].fresh);

        // The boss's own change must wake the scan, even via another path to its folder.
        profile.dir = profile.dir.join("repo-lessons").join("..");
        assert!(repo_lessons::set_on(&profile, &app(), false, &owner(s), "test").unwrap());
        assert!(boss_changes.has_changed().unwrap());
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.lessons.looks.lock().unwrap().contains_key("app") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the boss should stop tracking its disabled pull");
    }

    /// Issue #3995: the page's state lists and counts the lessons pull request whose repair
    /// waits for its owner to pick a worker, and an event brings each change once, so no page
    /// reads the lessons list for it.
    #[tokio::test]
    async fn the_state_brings_the_lessons_pulls_that_wait_for_a_worker_as_they_change() {
        let boss = super::super::images::tests::boss().await;
        let s = &boss.server.shared;
        let profile = s.profile_now();
        save_open(&profile);
        let fields = || super::super::live::snapshot(s).unwrap().fields;
        let count = |state: &Value| state["counts"]["needs_you"].as_u64().unwrap();
        needs_you(s);
        let before = fields();
        assert!(before.get("lessons_need_you").is_none());

        let mut events = s.tx.subscribe();
        let mut news = || {
            let mut news = Vec::new();
            while let Ok(event) = events.try_recv() {
                let event: Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "lessons-need-you" {
                    news.push(event["lessons_need_you"].clone());
                }
            }
            news
        };
        let path = profile.dir.join("repo-lessons").join("app.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        saved["pull"]["following"] = json!({
            "waiting": "1 review thread open", "repairing": "1 review thread open",
            "choose_worker": true
        });
        crate::store::write_atomic(&path, &serde_json::to_vec(&saved).unwrap()).unwrap();
        lessons_changed(s);
        lessons_changed(s);
        let waits = json!([{ "name": "app", "repository": "acme/app", "number": 31 }]);
        assert_eq!(news(), std::slice::from_ref(&waits));
        let waiting = fields();
        assert_eq!(waiting["lessons_need_you"], waits);
        assert_eq!(count(&waiting), count(&before) + 1);

        // Held, it waits for its release instead.
        assert!(repo_lessons::hold(&profile, &app(), true, &owner(s), "test").unwrap());
        lessons_changed(s);
        assert_eq!(news(), [json!([])]);
        let held = fields();
        assert!(held.get("lessons_need_you").is_none());
        assert_eq!(count(&held), count(&before));
    }

    #[tokio::test]
    async fn check_now_requires_the_owner_and_joins_an_in_flight_pull_look() {
        let boss = super::super::images::tests::boss().await;
        let s = &boss.server.shared;
        let path = "/api/lessons/pulls/check";
        let body = json!({"repo": "acme/app"});
        let url = reqwest::Url::parse(&boss.server.url)
            .unwrap()
            .join(path)
            .unwrap();
        let reply = crate::workiq::client::http_client_builder(Duration::from_secs(60))
            .unwrap()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status().as_u16(), 401);
        assert_eq!(boss.post(path, json!({"repo": "app"})).await.0, 400);
        assert_eq!(boss.post(path, body.clone()).await.0, 404);
        save_open(&s.profile_now());
        let reserve = |look: &mut Look| look.reserve(Utc::now(), s.lessons.pull);
        assert!(s.lessons.track(&app(), 31, "proofkin/lessons-1", reserve));
        let (status, joined) = boss.post(path, body.clone()).await;
        assert_eq!(status, 202, "{joined}");
        assert_eq!(joined["started"], false);
        s.lessons
            .track(&app(), 31, "proofkin/lessons-1", |l| l.running = false);
        let (status, started) = boss.post(path, body).await;
        assert_eq!(status, 202, "{started}");
        assert_eq!(started["started"], true);
    }

    /// Issue #4460: Follow it, through the web UI's API, has the boss follow a compaction on
    /// its own branch from the head GitHub has. The row's data gave the reason and offered it
    /// before; afterwards it does neither, and nothing is approved.
    #[tokio::test]
    async fn follow_it_has_the_boss_follow_the_compaction_on_its_own_branch() {
        let boss = super::super::images::tests::boss().await;
        let profile = boss.server.shared.profile_now();
        let watched = repo_lessons::watched_compaction(&profile, true).await;
        let row = async || {
            let (status, body) = boss.get("/api/lessons/pulls").await;
            assert_eq!(status, 200, "{body}");
            body["pulls"][0]["pull_request"].clone()
        };
        let before = row().await;
        assert_eq!(before["unfollowed"], "head_moved");
        assert_eq!(before["can_follow"], true);
        assert_eq!(before["can_decline"], true);
        let path = "/api/repos/app/lessons/follow";
        assert_eq!(boss.post(path, json!({})).await.0, 400);

        let (status, body) = boss.post(path, json!({"url": watched.url})).await;
        assert_eq!(status, 200, "{body}");
        let notice = body["notice"].as_str().unwrap();
        assert!(notice.contains(&watched.head[..12]), "{notice}");
        for pull in [body["pull_request"].clone(), row().await] {
            for gone in ["can_follow", "can_decline", "unfollowed", "approved"] {
                assert!(pull.get(gone).is_none(), "{gone}: {pull}");
            }
            assert_eq!(pull["own_branch"], true);
        }
        let pull = repo_lessons::open_pull(&profile, &watched.repo)
            .unwrap()
            .unwrap();
        assert_eq!(pull.commit, watched.head);
        let audit = std::fs::read_to_string(profile.audit_path()).unwrap();
        assert!(audit.contains("followed again at"), "{audit}");
    }

    /// Issue #4460: the web UI's API doesn't offer to follow another boss's compaction, and
    /// refuses to with the reason, leaving it as it was.
    #[tokio::test]
    async fn follow_it_is_refused_with_the_reason_for_another_bosss_compaction() {
        let boss = super::super::images::tests::boss().await;
        let profile = boss.server.shared.profile_now();
        let watched = repo_lessons::watched_compaction(&profile, false).await;
        let listed = async || boss.get("/api/repos/app/lessons").await.1["pull_request"].clone();
        let before = listed().await;
        assert_eq!(before["unfollowed"], "other_boss");
        assert_eq!(before["can_decline"], true);
        assert!(before.get("can_follow").is_none(), "{before}");

        let path = "/api/repos/app/lessons/follow";
        let (status, body) = boss.post(path, json!({"url": watched.url})).await;
        assert_eq!(status, 409, "{body}");
        let why = body["error"].as_str().unwrap();
        assert!(why.starts_with("Another boss's compaction"), "{why}");
        assert_eq!(listed().await, before);
        let pull = repo_lessons::open_pull(&profile, &watched.repo)
            .unwrap()
            .unwrap();
        assert!(pull.commit.is_empty());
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
    /// gets no repair. It promises no round on it (#3995): that depends on its pull request.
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
        assert_eq!(paused.said(), "shares app but isn't yours, and is paused");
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
