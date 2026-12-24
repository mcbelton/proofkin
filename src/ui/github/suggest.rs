//! Suggest next (#3613). Only a POST asks for another ranking. Polling and joining
//! callers see the previous ranking, minus anything the boss has since taken on.

use super::*;
use crate::github::PullState;
use crate::plan::NamedIssue;
use crate::pulls::retry::PullRef;
use futures_util::future::BoxFuture;

/// How long a refresh waits to learn where finished steps' pull requests are now, and how
/// many it asks about at once.
const PULLS_WAIT: Duration = Duration::from_secs(20);
const PULLS_AT_ONCE: usize = 8;

type Board = Option<String>;
type Ranking = Cached<Result<Answer, String>>;
type ReadPull = dyn Fn(Profile, PullRef) -> BoxFuture<'static, Result<PullState>> + Send + Sync;

#[derive(Default)]
pub(in crate::ui) struct Suggestions {
    rankings: Mutex<HashMap<Board, Ranking>>,
    /// Reads where a pull request is now (tests set a fake).
    read_pull: std::sync::OnceLock<Box<ReadPull>>,
}

#[derive(Deserialize)]
pub(in crate::ui) struct RequestBoard {
    repo: Option<String>,
}

impl RequestBoard {
    fn key(&self, profile: &Profile) -> Result<Board, ApiError> {
        let Some(repo) = self
            .repo
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        else {
            return Ok(None);
        };
        if !crate::github::valid_repo_slug(repo) {
            return Err(bad_request(format!(
                "expected a GitHub repository as owner/repo, got {repo:?}"
            )));
        }
        // A script naming the main tracker and the page sending {} share one refresh.
        let main = TrackerConfig::load(&Slot::Main.path(profile)).map_err(internal)?;
        Ok(match main {
            Some(config) if config.repo.eq_ignore_ascii_case(repo) => None,
            _ => Some(repo.to_ascii_lowercase()),
        })
    }
}

impl Suggestions {
    pub(super) fn clear(&self) {
        self.rankings.lock().unwrap().clear();
    }
}

pub(in crate::ui) async fn tracker_suggest(
    State(s): State<AppState>,
    Json(body): Json<RequestBoard>,
) -> Result<Json<Value>, ApiError> {
    let board = body.key(&s.info.profile)?;
    let last = s
        .suggestions
        .rankings
        .lock()
        .unwrap()
        .entry(board.clone())
        .or_insert_with(|| kept(&s, board.clone()))
        .refresh_now();
    Ok(show(&s, board, last))
}

pub(in crate::ui) async fn last_suggestions(
    State(s): State<AppState>,
    Query(query): Query<RequestBoard>,
) -> Result<Json<Value>, ApiError> {
    let board = query.key(&s.info.profile)?;
    let last = s
        .suggestions
        .rankings
        .lock()
        .unwrap()
        .get(&board)
        .map(Cached::peek)
        .unwrap_or(cached::Snapshot {
            value: None,
            error: None,
            at_ms: None,
            refreshing: false,
        });
    Ok(show(&s, board, last))
}

fn kept(s: &AppState, board: Board) -> Ranking {
    let weak = Arc::downgrade(s);
    Cached::fallible("board suggestions", Duration::ZERO, move || {
        let s = weak.upgrade().ok_or("the server stopped")?;
        let mut answer =
            cached::block_on(suggest_next(&s, board.as_deref())).map_err(|(_, Json(body))| {
                crate::redact::redact(body["error"].as_str().unwrap_or("Suggestion failed")).0
            })?;
        answer.filter(&s);
        Ok(answer)
    })
}

/// Where `pull` is now, as its repository's account reads it.
async fn read_pull(profile: Profile, pull: PullRef) -> Result<PullState> {
    let (host, slug) = pull
        .repository()
        .with_context(|| format!("{} isn't a pull request's address", pull.url))?;
    let account = crate::pulls::merge_host(&profile, &host, &slug).await?;
    if let Some(github) = account.github()
        && !github.host.eq_ignore_ascii_case(&host)
    {
        bail!("this agent isn't signed in to GitHub on {host}");
    }
    // Only its number is needed: the head just tells who merged it.
    let ready = crate::protocol::ReadyPullRequest {
        url: pull.url,
        number: pull.number,
        head: String::new(),
        base: String::new(),
        base_commit: String::new(),
        without_ci: None,
    };
    account.pull_state(&slug, &ready).await
}

/// A finished step no longer follows the pull request it left open. Before a ranking
/// excludes its issues, ask whether it merged or closed since. One that can't be read
/// stays open. Only a background refresh calls this: it waits for the network.
pub(super) async fn reconcile_pulls(s: &Shared, profile: &Profile) {
    let mut left_open: HashMap<String, (PullRef, Vec<u64>)> = HashMap::new();
    for task in s.tasks.lock().unwrap().iter().filter(|t| t.finished()) {
        if let (Some(pull), Some(seen)) = (&task.pull, &task.card.pull)
            && seen.state == plan_view::PullState::Open
        {
            left_open
                .entry(pull.url.clone())
                .or_insert_with(|| (pull.clone(), Vec::new()))
                .1
                .push(task.id);
        }
    }
    let read = s
        .suggestions
        .read_pull
        .get_or_init(|| Box::new(|profile, pull| Box::pin(read_pull(profile, pull))));
    let reads = futures_util::StreamExt::for_each_concurrent(
        futures_util::stream::iter(left_open.into_values()),
        PULLS_AT_ONCE,
        |(pull, tasks)| async move {
            let state = match read(profile.clone(), pull.clone()).await {
                Ok(PullState::Merged { .. }) => plan_view::PullState::Merged,
                Ok(PullState::Closed) => plan_view::PullState::Closed,
                Ok(PullState::Open) | Err(_) => return,
            };
            for id in tasks {
                s.update_task(id, |t| {
                    // It may have been tried again during the read.
                    if t.finished()
                        && t.pull.as_ref() == Some(&pull)
                        && let Some(seen) = &mut t.card.pull
                    {
                        seen.state = state;
                    }
                });
            }
        },
    );
    let _ = tokio::time::timeout(PULLS_WAIT, reads).await;
}

fn show(
    s: &Shared,
    board: Board,
    mut last: cached::Snapshot<Result<Answer, String>>,
) -> Json<Value> {
    let mut body = match last.value.take() {
        Some(Ok(mut answer)) => {
            answer.filter(s);
            json!(answer)
        }
        _ => {
            // A first failure is a cached result, but not a ranking.
            last.at_ms = None;
            json!({
                "repo": board, "suggestions": [], "ready": 0, "notes": [],
                "provider": null, "model": null, "effort": null, "tries": 0,
            })
        }
    };
    body["untrusted"] = json!(true);
    last.stamp(&mut body);
    if let Some(error) = last.error {
        body["error"] = json!(error);
    }
    Json(body)
}

type Issue = (String, u64);

#[derive(Clone, PartialEq, Serialize)]
pub(super) struct Answer {
    repo: String,
    notes: Vec<String>,
    pub(super) ready: usize,
    pub(super) provider: Option<Provider>,
    #[serde(flatten)]
    pub(super) suggested: tracker::Suggested,
    #[serde(skip)]
    board: tracker::CacheKey,
}

impl Answer {
    pub(super) fn new(
        profile: &Profile,
        config: &TrackerConfig,
        read: &tracker::ItemsRead,
        notes: Vec<String>,
    ) -> Self {
        let board = tracker::CacheKey::new(&profile.name, config, read);
        Self {
            repo: config.repo.clone(),
            board,
            notes,
            ready: 0,
            provider: None,
            suggested: tracker::Suggested::default(),
        }
    }

    fn filter(&mut self, s: &Shared) {
        let busy = self.busy(s);
        self.suggested.retain(|repo, n| !busy.contains(repo, n));
        tracker::item_cache().retain_ready(&self.board, &mut self.suggested);
    }

    /// No GitHub calls or file-overlap analysis on the request path. A plan can start
    /// while the model runs, and its pull request can outlive the plan.
    pub(super) fn busy(&self, s: &Shared) -> Busy {
        let mut busy = Busy {
            repo: self.repo.clone(),
            issues: HashSet::new(),
        };
        let mut plans = HashSet::new();
        for (id, plan) in s.plans.lock().unwrap().iter() {
            plans.insert(*id);
            let repo = plan.wait_repo.as_deref().or(plan.repo.as_deref());
            for issue in plan_view::plan_issues(&plan.written, repo, std::iter::empty()) {
                busy.add(&issue);
            }
        }
        for task in s.tasks.lock().unwrap().iter() {
            // Not `finished_ms`: a task a restart interrupted has none.
            let active = !task.finished() || task.plan.is_some_and(|p| plans.contains(&p));
            let open = task.pull.is_some()
                && task.card.pull.as_ref().map_or(!task.finished(), |pull| {
                    pull.state == plan_view::PullState::Open
                });
            if active || open {
                for issue in task
                    .issue
                    .iter()
                    .chain(task.plan_issue.iter().filter(|_| active))
                {
                    if !tracker::is_work_item_url(&issue.url) {
                        let repo = plan_view::issue_repo(&issue.url);
                        busy.issues.insert(busy.key(repo.as_deref(), issue.number));
                    }
                }
            }
            if open {
                for issue in task.card.closes.iter().filter_map(|r| NamedIssue::parse(r)) {
                    busy.add(&issue);
                }
            }
        }
        busy
    }
}

pub(super) struct Busy {
    repo: String,
    issues: HashSet<Issue>,
}

impl Busy {
    fn key(&self, repo: Option<&str>, number: u64) -> Issue {
        (repo.unwrap_or(&self.repo).to_ascii_lowercase(), number)
    }

    fn add(&mut self, issue: &NamedIssue) {
        self.issues.insert(self.key(issue.repo(), issue.number()));
    }

    pub(super) fn contains(&self, repo: Option<&str>, number: u64) -> bool {
        self.issues.contains(&self.key(repo, number))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Ran;
    use crate::ui::images::tests::{Boss, boss_with};
    use futures_util::FutureExt;
    use tokio::sync::Notify;

    const PATH: &str = "/api/tracker/suggest";
    const TEN_SECONDS: Duration = Duration::from_secs(10);

    /// The test advances the model's clock, not the server's HTTP and agent timers.
    struct SlowModel {
        clock: watch::Receiver<Duration>,
        started: Notify,
        runs: AtomicU64,
    }

    #[async_trait::async_trait]
    impl Executor for SlowModel {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, _: &LlmTask, _: &TaskContext) -> Result<Ran> {
            let mut clock = self.clock.clone();
            let end = *clock.borrow() + TEN_SECONDS;
            let run = self.runs.fetch_add(1, Ordering::SeqCst);
            self.started.notify_one();
            clock.wait_for(|now| *now >= end).await?;
            if run == 2 {
                bail!("model unavailable");
            }
            Ok(Ran::new(
                json!({"suggestions": [
                    {"item": 1, "together": [2, 3, 4]}, {"item": 4}, {"item": 2}, {"item": 3}
                ]})
                .to_string(),
                Some(format!("model-{run}")),
            ))
        }
    }

    async fn warm_boss(project: u64) -> (Boss, Arc<SlowModel>, watch::Sender<Duration>) {
        let (ticks, clock) = watch::channel(Duration::ZERO);
        let model = Arc::new(SlowModel {
            clock,
            started: Notify::new(),
            runs: AtomicU64::new(0),
        });
        let boss = boss_with(Some(model.clone())).await;
        let mut profile = boss.server.shared.info.profile.clone();
        profile.config.copilot = Some(crate::profile::CopilotAuth::Token {
            host: "github.com".into(),
        });
        profile.save().unwrap();
        tracker::item_cache()
            .suggestion_board(&profile, project, false)
            .await;
        (boss, model, ticks)
    }

    async fn poll(boss: &Boss) -> Value {
        let (status, body) = boss.get("/api/tracker/suggest?repo=ACME%2Fapp").await;
        assert_eq!(status, 200, "{body}");
        body
    }

    async fn finish(boss: &Boss, ticks: &watch::Sender<Duration>) -> Value {
        ticks.send_modify(|now| *now += TEN_SECONDS);
        settled(boss).await
    }

    async fn settled(boss: &Boss) -> Value {
        loop {
            let body = poll(boss).await;
            if body["state_refreshing"] == false {
                return body;
            }
        }
    }

    #[tokio::test]
    async fn concurrent_posts_join_one_ten_second_model_and_polls_never_start_one() {
        let (boss, model, ticks) = warm_boss(36131).await;
        assert_eq!(poll(&boss).await["state_refreshing"], false);
        let (first, second) = tokio::join!(
            boss.post(PATH, json!({})),
            boss.post(PATH, json!({"repo":" ACME/App "})),
        );
        assert_eq!(first, second);
        let (status, body) = first;
        assert_eq!(status, 200);
        assert_eq!(
            body,
            json!({
                "repo": null, "suggestions": [], "ready": 0, "notes": [],
                "provider": null, "model": null, "effort": null, "tries": 0,
                "untrusted": true, "state_at_ms": null, "state_refreshing": true,
            })
        );
        model.started.notified().await;
        assert_eq!(poll(&boss).await, body);
        let done = finish(&boss, &ticks).await;
        assert_eq!(done["ready"], 3, "an open PR already closes #4");
        let picks = &done["suggestions"];
        assert_eq!(picks.as_array().unwrap().len(), 3);
        assert_eq!(picks[2]["item"], 3);
        assert_eq!(picks[0]["target"]["together"].as_array().unwrap().len(), 2);
        assert_eq!(poll(&boss).await, done);
        assert_eq!(boss.get(PATH).await.1, done);
        assert_eq!(model.runs.load(Ordering::SeqCst), 1);
        let (status, other) = boss.get("/api/tracker/suggest?repo=other/app").await;
        assert_eq!(status, 200);
        assert_eq!(other["suggestions"], json!([]));
        assert_eq!(other["state_at_ms"], Value::Null);
        assert_eq!(other["state_refreshing"], false);
        boss.agent.shutdown().await;
    }

    #[tokio::test]
    async fn post_serves_the_last_ranking_before_refresh_and_keeps_it_on_failure() {
        let (boss, model, ticks) = warm_boss(36132).await;
        let post = || boss.post(PATH, json!({"repo":"acme/app"}));
        assert_eq!(post().await.0, 200);
        model.started.notified().await;
        let first = finish(&boss, &ticks).await;
        assert!(first["state_at_ms"].is_u64());
        assert_eq!(first["model"], "model-0");
        // Stronger than waiting two seconds: the warm handler must return on its first
        // poll, before we let any of the model's ten seconds pass.
        let Json(mut stale) = tracker_suggest(
            State(boss.server.shared.clone()),
            Json(RequestBoard { repo: None }),
        )
        .now_or_never()
        .expect("POST waited for the refresh")
        .unwrap();
        assert_eq!(stale["state_refreshing"], true);
        model.started.notified().await;
        let start = *ticks.borrow();
        ticks.send_replace(start + Duration::from_secs(2));
        assert_eq!(
            poll(&boss).await,
            stale,
            "still ranking at the POST deadline"
        );
        stale["state_refreshing"] = json!(false);
        assert_eq!(stale, first);
        ticks.send_replace(start + TEN_SECONDS);
        let second = settled(&boss).await;
        assert_eq!(second["model"], "model-1");
        assert_eq!(post().await.0, 200);
        model.started.notified().await;
        let mut failed = finish(&boss, &ticks).await;
        let error = failed.as_object_mut().unwrap().remove("error").unwrap();
        assert!(error.as_str().unwrap().contains("model unavailable"));
        assert_eq!(failed, second);
        let retry = post().await.1;
        assert_eq!(retry["state_refreshing"], true);
        assert_eq!(retry["state_at_ms"], second["state_at_ms"]);
        model.started.notified().await;
        let recovered = finish(&boss, &ticks).await;
        assert_eq!(recovered["model"], "model-3");
        assert!(recovered.get("error").is_none());
        boss.agent.shutdown().await;
    }

    #[tokio::test]
    async fn ranking_omits_work_taken_during_the_ask_and_after_it_was_saved() {
        let (boss, model, ticks) = warm_boss(36133).await;
        let s = &boss.server.shared;
        assert_eq!(boss.post(PATH, json!({"repo":"acme/app"})).await.0, 200);
        model.started.notified().await;
        let plan = Arc::new(Plan::parse("track: #2\nwork @x issue=other/app#1 Fix it").unwrap());
        s.plans.lock().unwrap().insert(
            7,
            PlanControl {
                pauses: crate::plan::RunPauses::new(Default::default()),
                moves: crate::plan::RunMoves::new(Default::default()),
                plan: plan.clone(),
                steps: HashMap::new(),
                run: "run-7".into(),
                resumes: None,
                title: "Fix it".into(),
                repo: None,
                changed: Default::default(),
                written: plan,
                waits_for: vec![],
                wait_repo: Some("ACME/App".into()),
                order: Default::default(),
            },
        );
        let stored = finish(&boss, &ticks).await;
        s.plans.lock().unwrap().remove(&7);
        assert_eq!(poll(&boss).await, stored, "removed before saving");
        let picks = &stored["suggestions"];
        assert_eq!(picks.as_array().unwrap().len(), 2);
        assert_eq!(picks[0]["item"], 1);
        assert_eq!(picks[1]["item"], 3);
        assert_eq!(picks[0]["target"]["together"].as_array().unwrap().len(), 1);

        let mut work = crate::ui::tests::task(16, "running", Some(8));
        work.issue = Some(tracker::IssueRef {
            number: 1,
            url: "https://github.com/acme/app/issues/1".into(),
        });
        s.tasks.lock().unwrap().push(work);
        let active = poll(&boss).await;
        assert_eq!(active["suggestions"], json!([picks[1]]));
        s.tasks.lock().unwrap().pop();

        let mut ship = crate::ui::tests::task(17, "failed", Some(8));
        ship.finished_ms = Some(1);
        ship.pull_request = true;
        ship.pull = Some(crate::pulls::retry::PullRef {
            number: 30,
            url: "https://github.com/acme/code/pull/30".into(),
        });
        ship.card.pull = Some(plan_view::PullSeen {
            state: plan_view::PullState::Open,
            ..Default::default()
        });
        ship.card.closes = vec!["acme/app#3".into()];
        s.tasks.lock().unwrap().push(ship);
        let shown = poll(&boss).await;
        assert_eq!(shown["suggestions"].as_array().unwrap().len(), 1);
        assert_eq!(shown["suggestions"][0]["target"]["together"], json!([]));
        s.tasks.lock().unwrap().pop();
        assert_eq!(
            poll(&boss).await,
            stored,
            "a read only filters its own copy"
        );
        // A restart leaves an interrupted task cancelled, without a finish time.
        let mut stopped = crate::ui::tests::task(18, "cancelled", Some(8));
        stopped.issue = Some(tracker::IssueRef {
            number: 1,
            url: "https://github.com/acme/app/issues/1".into(),
        });
        stopped.pull = Some(PullRef {
            number: 31,
            url: "https://github.com/acme/code/pull/31".into(),
        });
        s.tasks.lock().unwrap().push(stopped);
        assert_eq!(poll(&boss).await, stored, "interrupted work isn't active");
        s.tasks.lock().unwrap().pop();
        // No local task: another person's open pull request now closes #1.
        tracker::item_cache()
            .suggestion_board(&s.info.profile, 36133, true)
            .await;
        assert_eq!(poll(&boss).await["suggestions"], json!([picks[1]]));
        boss.agent.shutdown().await;
    }

    #[tokio::test]
    async fn a_refresh_frees_the_issues_of_pull_requests_closed_since_their_step_ended() {
        use plan_view::PullState::{Closed, Open};

        let (boss, model, ticks) = warm_boss(36134).await;
        let s = &boss.server.shared;
        let reads = Arc::new(AtomicU64::new(0));
        let asked = reads.clone();
        let fake: Box<ReadPull> = Box::new(move |_, pull| {
            asked.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                match pull.number {
                    31 => Ok(PullState::Closed),
                    32 => bail!("GitHub is down"),
                    _ => Ok(PullState::Open),
                }
            })
        });
        assert!(s.suggestions.read_pull.set(fake).is_ok());
        for (id, status) in [(1, "failed"), (2, "cancelled"), (3, "failed")] {
            let mut ship = crate::ui::tests::task(id, status, Some(8));
            ship.finished_ms = Some(1);
            ship.pull_request = true;
            ship.pull = Some(PullRef {
                number: 30 + id,
                url: format!("https://github.com/acme/code/pull/{}", 30 + id),
            });
            ship.card.pull = Some(plan_view::PullSeen {
                state: Open,
                ..Default::default()
            });
            ship.card.closes = vec![format!("acme/app#{id}")];
            s.tasks.lock().unwrap().push(ship);
        }
        poll(&boss).await;
        assert_eq!(
            reads.load(Ordering::SeqCst),
            0,
            "a poll asks GitHub nothing"
        );
        assert_eq!(boss.post(PATH, json!({})).await.0, 200);
        model.started.notified().await;
        let done = finish(&boss, &ticks).await;
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert_eq!(done["ready"], 1);
        let picks = done["suggestions"].as_array().unwrap();
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0]["item"], 1);
        assert_eq!(picks[0]["target"]["together"], json!([]));
        let seen: Vec<_> = {
            let tasks = s.tasks.lock().unwrap();
            let states = tasks.iter().map(|t| t.card.pull.as_ref().unwrap().state);
            states.collect()
        };
        assert_eq!(seen, [Closed, Open, Open], "an unread one stays open");
        boss.agent.shutdown().await;
    }
}
