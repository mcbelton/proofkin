use super::*;
use axum::http::HeaderMap;
use versioned::{Change, Collection, Since};

impl TaskView {
    pub(super) fn peer_and_folder(&self) -> (&str, Option<&str>) {
        let (target, folder) = if self.workiq {
            (self.target.as_str(), None)
        } else {
            self.target.split_once(':').map_or(
                (self.target.as_str(), self.folder.as_deref()),
                |(peer, folder)| (peer, Some(folder)),
            )
        };
        (self.card.peer.as_deref().unwrap_or(target), folder)
    }

    fn summary(&self) -> Value {
        let mut row = json!(self.fields());
        let (peer, folder) = self.peer_and_folder();
        row["peer"] = json!(peer);
        row["folder"] = json!(folder);
        row["title"] = json!(crate::llm::title_of(&self.prompt));
        row["has_output"] = json!(self.output.is_some());
        // Why a step failed or was cancelled, for the plan's card and graph before its output
        // is read: its output's first line, as the page's planGraph cuts it.
        if matches!(self.status, "failed" | "cancelled")
            && let Some(line) = self
                .output
                .as_deref()
                .and_then(|out| out.lines().map(str::trim).find(|l| !l.is_empty()))
        {
            row["reason"] = json!(crate::team::clip(line, 200));
        }
        row["counts"] = json!({
            "images": self.images.len(),
            "attachments": self.attachments.len(),
            "checks": self.card.checks.len(),
        });
        if let Some(progress) = row.get_mut("progress").and_then(Value::as_object_mut) {
            progress.remove("output");
            progress.remove("last_round");
            progress.remove("rerun");
        }
        if !self.card.is_empty() {
            // The card and Needs you compare the current CI fix's versions even after its
            // check scrolls out of latest. Don't send earlier attempts or the whole log.
            row["card"] = json!(StepCard {
                activity: self.card.activity.as_ref().map(|log| {
                    use crate::step_activity::{ActivityView, EventKind, Failure, RoundView};
                    let mut latest = log.latest.clone();
                    // Why a command failed (#4447) is long, and only the dialog shows it.
                    for line in &mut latest {
                        line.failure = Failure::default();
                    }
                    let mut view = ActivityView {
                        latest,
                        head: log.head.clone(),
                        ..ActivityView::default()
                    };
                    if let Some(round) = log.rounds.last().filter(|r| r.ci_rustc.is_some()) {
                        let check = round.lines.iter().rev().find(|line| {
                            line.kind == EventKind::Check
                                && line.toolchain.as_ref().is_some_and(|t| t.rustc.is_some())
                        });
                        view.rounds.push(RoundView {
                            ci_rustc: round.ci_rustc.clone(),
                            rust_note: round.rust_note.clone(),
                            peer: round.peer.clone(),
                            started_ms: round.started_ms,
                            lines: check.cloned().into_iter().collect(),
                            ..RoundView::default()
                        });
                    }
                    view
                }),
                ..self.card.clone()
            });
        }
        row
    }
}

/// Count the same entries as needsYouItems: a blocked plan once, a task waiting on
/// a person once, and sign-offs only through the approval list.
fn needs_you(tasks: &[TaskView]) -> usize {
    let mut plans = HashSet::new();
    let mut waiting = 0;
    for task in tasks.iter().filter(|t| !t.finished()) {
        if let Some(plan) = task.plan
            && task
                .paused
                .waits
                .iter()
                .any(|w| w.blocked || task.wait_work(&w.wait).is_some_and(|work| work.stuck))
        {
            plans.insert(plan);
        }
        if let Some(progress) = &task.progress
            && (task.held_merge_due()
                || (task.status == "running"
                    && Status::of_progress(progress, true) == Some(Status::NeedsYou)))
        {
            waiting += 1;
        }
    }
    waiting + plans.len()
}

/// Publish the task log and the rows it describes as one immutable snapshot.
pub(super) struct StateChanges {
    collection: versioned::Frozen,
    now: StateSnapshot,
    notice: Option<Value>,
}

pub(super) struct StateSnapshot {
    pub fields: Value,
    tasks: Vec<(String, Value)>,
    /// The settings the fields were read from (see [`current`]).
    read: SettingsRead,
}

/// Settings of the profile that the command line changes with no event: the saved peer
/// settings, and the allowlist and squads the agent uses.
#[derive(PartialEq)]
struct SettingsRead {
    saved: crate::trust::TrustStore,
    used: crate::trust::TrustStore,
    squads: SquadStore,
}

impl SettingsRead {
    fn now(s: &Shared) -> Self {
        Self {
            saved: s.saved_trust(),
            used: s.agent.trusted(),
            squads: s.squads.lock().unwrap().clone(),
        }
    }
}

impl PartialEq for StateChanges {
    fn eq(&self, other: &Self) -> bool {
        self.collection.version() == other.collection.version()
    }
}

pub(super) type PageState = cached::Cached<Result<Arc<StateChanges>, String>>;

/// A page often reads a list immediately after an edit. Give the refresh already
/// scheduled by the action's events a chance to catch up before acknowledging it.
/// A stuck refresh mustn't keep the action open.
pub(super) const CATCH_UP: Duration = Duration::from_secs(1);

/// How long a read of the page state waits for the refresh that shows the changes made before
/// it. A refresh that hangs, such as on a slow peer's lock, doesn't hold the read longer: it
/// answers from the last state, with `state_refreshing` true.
pub(super) const READ_WAIT: Duration = Duration::from_secs(5);

/// The least time between the end of one refresh of the page state and the next that live
/// events start: a busy agent has a steady flow of them, and each refresh reads the whole state.
const EVENT_REFRESH_GAP: Duration = Duration::from_millis(250);

/// How long after a read of the page state events still refresh it with no page stream open: a
/// page whose stream a relay holds back reads it every 10 seconds, and scripts only read it.
const READ_WATCH: Duration = Duration::from_secs(60);

/// Who follows the page state, so that events refresh it only for them.
#[derive(Default)]
pub(super) struct Watchers {
    /// Cloned by each open page stream.
    streams: Arc<()>,
    last_read: Mutex<Option<std::time::Instant>>,
}

impl Watchers {
    fn read(&self) {
        *self.last_read.lock().unwrap() = Some(std::time::Instant::now());
    }

    fn any(&self) -> bool {
        Arc::strong_count(&self.streams) > 1
            || self
                .last_read
                .lock()
                .unwrap()
                .is_some_and(|at| at.elapsed() < READ_WATCH)
    }
}

impl Shared {
    /// A live event was published, which the page state must come to cover. Before [`warm`]
    /// nobody watches, so events while the agent starts refresh nothing.
    pub(super) fn page_event(&self) {
        self.page_state
            .changed_often(EVENT_REFRESH_GAP, self.page_watchers.any());
    }
}

pub(super) async fn after_action(State(s): State<AppState>, req: Request, next: Next) -> Response {
    if matches!(
        *req.method(),
        axum::http::Method::GET | axum::http::Method::HEAD
    ) {
        return next.run(req).await;
    }
    let before = *s.event_seq.lock().unwrap();
    let response = next.run(req).await;
    if response.status().is_success() && *s.event_seq.lock().unwrap() != before {
        tokio::join!(
            s.page_state.settled_within(CATCH_UP),
            s.skills.settled_within(CATCH_UP),
            s.workers.settled_within(CATCH_UP),
        );
    }
    response
}

/// Seed the first view before advertising the link. In particular the page needs a real
/// identity, event watermark and collection version even on the very first request.
pub(super) async fn warm(s: &AppState) -> Result<()> {
    s.page_watchers.read();
    let (state, skills, workers) = tokio::join!(
        s.page_state.refreshed(),
        s.skills.refreshed(),
        s.workers.refreshed(),
    );
    state
        .value
        .context("timed out preparing the first page state")?
        .map_err(anyhow::Error::msg)?;
    skills
        .value
        .context("timed out preparing the first skills")?;
    workers
        .at_ms
        .context("timed out preparing the first workers")?;
    let notify = |kind: &'static str| {
        let weak = Arc::downgrade(s);
        move || {
            if let Some(s) = weak.upgrade() {
                s.publish(json!({ "type": kind }));
            }
        }
    };
    s.skills.on_change(notify("tools"));
    s.workers.on_change(notify("workers"));
    let weak = Arc::downgrade(s);
    s.page_state.on_change(move || {
        if let Some(s) = weak.upgrade()
            && let Some(Ok(page)) = s.page_state.peek().value
            && let Some(event) = &page.notice
        {
            s.publish(event.clone());
        }
    });
    Ok(())
}

/// State has many publishers. Compare actual summaries on the single refresh thread,
/// including changes to restored tasks, and version the other fields (including `seq`) too.
pub(super) fn kept(me: Weak<Shared>, dir: &std::path::Path, version: u64) -> PageState {
    let collection = Collection::kept_in("state", dir, version);
    cached::Cached::fallible("page state", Duration::from_secs(5), move || {
        let s = me.upgrade().ok_or("the web UI stopped")?;
        let now = snapshot(&s).map_err(|(_, Json(body))| {
            body["error"]
                .as_str()
                .unwrap_or("could not read page state")
                .to_owned()
        })?;
        let mut notice = None;
        if let Some(Ok(last)) = s.page_state.peek().value {
            let version = collection.version();
            notice = record_changes(&collection, &last.now, &now);
            // Peer settings that change nothing shown are kept too, at the same version, or
            // every read would find them changed again and wait.
            if collection.version() == version && last.now.read == now.read {
                return Ok(last);
            }
        }
        Ok(Arc::new(StateChanges {
            collection: collection.frozen(),
            now,
            notice,
        }))
    })
}

/// Records in `collection` what changed from `previous` to `now`. Answers the notice for the
/// open pages when no live event told of it: the collection's event, with `parts`, the fields
/// of `GET /api/state` beside `tasks` whose shown content changed (see [`changed_parts`]):
///
/// ```json
/// { "type": "collection", "collection": "state", "version": 43, "changes": [],
///   "truncated": false, "parts": ["approvals", "peers"] }
/// ```
///
/// `parts` is empty when only the tasks in `changes` did. A boss from before it leaves it out:
/// then any field may have changed.
fn record_changes(
    collection: &Collection,
    previous: &StateSnapshot,
    now: &StateSnapshot,
) -> Option<Value> {
    let mut before: BTreeMap<_, _> = previous.tasks.iter().map(|(id, row)| (id, row)).collect();
    let mut changes = Vec::new();
    for (id, row) in &now.tasks {
        match before.remove(id) {
            None => changes.push((id.clone(), Change::Added)),
            Some(old) if old != row => changes.push((id.clone(), Change::Changed)),
            Some(_) => {}
        }
    }
    changes.extend(before.into_keys().map(|id| (id.clone(), Change::Removed)));
    let tasks_changed = !changes.is_empty();
    // The version moves for the fields no page shows too: the answer's `ETag` covers them.
    let mut event = collection
        .record(changes)
        .or_else(|| (previous.fields != now.fields).then(|| collection.fields_changed()))?;
    // A stale read can discover an edit made outside the UI. Tell the
    // reader once, not on every live update or on our own watermark.
    if previous.fields["seq"] != now.fields["seq"] {
        return None;
    }
    let parts = changed_parts(&previous.fields, &now.fields);
    if !tasks_changed && parts.is_empty() {
        return None;
    }
    event["parts"] = json!(parts);
    Some(event)
}

/// The fields of the page state whose shown content differs, in alphabetical order. A field
/// left out while it is empty, such as `backlog_needs_you`, differs when it comes or goes.
/// The page shows neither the watermark, nor the feed page's version and totals, nor how many
/// tasks and approvals there are: the lists themselves say so.
fn changed_parts<'a>(before: &'a Value, now: &'a Value) -> Vec<&'a str> {
    let names: BTreeSet<&str> = [before, now]
        .into_iter()
        .filter_map(Value::as_object)
        .flat_map(|fields| fields.keys().map(String::as_str))
        .collect();
    names
        .into_iter()
        .filter(|&name| {
            let (old, new) = (before.get(name), now.get(name));
            let differs = |shown: &[&str]| {
                let of = |field: Option<&'a Value>, key: &str| field.and_then(|f| f.get(key));
                shown.iter().any(|key| of(old, key) != of(new, key))
            };
            match name {
                "seq" => false,
                "feed_page" => differs(&["next"]),
                "counts" => differs(&["inbox", "inbox_error", "needs_you"]),
                _ => old != new,
            }
        })
        .collect()
}

impl StateChanges {
    fn read(
        &self,
        since: Option<u64>,
        headers: &HeaderMap,
        kept: &cached::Current<Result<Arc<Self>, String>>,
    ) -> Response {
        let now = &self.now;
        let reading = self.collection.reading(since);
        if let Some(response) = reading.not_modified(headers) {
            return response;
        }
        // The cold view sends every row. Serialize the shared values directly
        // instead of deep-copying hundreds of task cards and peer listings.
        if since.is_none() {
            #[derive(Serialize)]
            struct FirstView<'a> {
                #[serde(flatten)]
                metadata: Value,
                tasks: Vec<&'a Value>,
                #[serde(flatten)]
                fields: &'a Value,
            }
            let mut metadata = reading.body([]);
            metadata.as_object_mut().unwrap().remove("items");
            kept.stamp(&mut metadata);
            return reading.respond(FirstView {
                metadata,
                tasks: now.tasks.iter().map(|(_, row)| row).collect(),
                fields: &now.fields,
            });
        }
        let listed = reading.listed();
        let items = now
            .tasks
            .iter()
            .filter(|(id, _)| listed.as_ref().is_none_or(|ids| ids.contains(id.as_str())));
        let mut body = reading.body(items.cloned());
        let fields = body.as_object_mut().unwrap();
        if let Some(removed) = fields.get_mut("removed").and_then(Value::as_array_mut) {
            // The collection log keys by string, but the page merges tasks by numeric id.
            for id in removed {
                *id = json!(id.as_str().unwrap().parse::<u64>().unwrap());
            }
        }
        fields.extend(now.fields.as_object().unwrap().clone());
        kept.stamp(&mut body);
        reading.respond(body)
    }
}

/// The page state with every change published before now, and this agent's shared folders and
/// peer settings and squads as they are now, or the last one after [`READ_WAIT`]. No event says
/// that a folder's files changed, such as when its repository gets its first CI workflow, or
/// that a command such as `proofkin peers ignore` or `squad create` changed the settings, so
/// they are compared.
async fn current(
    s: &AppState,
    refresh: &cached::Refresh,
) -> cached::Current<Result<Arc<StateChanges>, String>> {
    let until = tokio::time::Instant::now() + READ_WAIT;
    let shared = s.clone();
    let saved =
        tokio::task::spawn_blocking(move || (shared.shares_json(), SettingsRead::now(&shared)));
    let mut kept = s.page_state.read_current(refresh, READ_WAIT).await;
    let Ok(Ok((shares, read))) = tokio::time::timeout_at(until, saved).await else {
        return kept;
    };
    if let Some(Ok(page)) = &kept.snapshot.value
        && (page.now.fields["me"]["shares"] != shares || page.now.read != read)
    {
        let left = until.saturating_duration_since(tokio::time::Instant::now());
        s.page_state.refresh_current(&mut kept, left).await;
    }
    kept
}

/// `GET /api/state` keeps the original `tasks` list; `?since=` uses the collection
/// protocol with task summaries as items and current counts beside the delta. A read shows
/// every change made before it (see [`current`]).
pub(super) async fn state(
    State(s): State<AppState>,
    Query(query): Query<Since>,
    Query(refresh): Query<cached::Refresh>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let since = query.version()?;
    s.page_watchers.read();
    let kept = current(&s, &refresh).await;
    let page = kept
        .snapshot
        .value
        .as_ref()
        .ok_or_else(|| internal("no page state yet"))?
        .as_ref()
        .map_err(internal)?;
    Ok(page.read(since, &headers, &kept))
}

pub(super) fn snapshot(s: &Shared) -> Result<StateSnapshot, ApiError> {
    // Serialize the task and peer snapshots with their publishers. Read the watermark
    // before the other fields so it cannot cover an update the snapshot missed.
    let listed = s.listed_peers.lock().unwrap();
    let (seq, tasks, waiting, stopped) = {
        let tasks = s.tasks.lock().unwrap();
        let seq = *s.event_seq.lock().unwrap();
        let rows = tasks
            .iter()
            .map(|task| (task.id.to_string(), task.summary()))
            .collect::<Vec<_>>();
        (
            seq,
            rows,
            needs_you(&tasks),
            Shared::stopped_task_runs(&tasks),
        )
    };
    let read = SettingsRead::now(s);
    let listing = s.peer_listing(&read.saved);
    let mut v = s.peers_json(&listing);
    drop(listed);
    v["seq"] = json!(seq);
    v["me"] = s.me_json();
    // The feed's newest page, oldest first, and how to read the pages before it (#3182).
    let (feed, page, pruned) = {
        let mut feed = s.feed.lock().unwrap();
        let pruned = listing.prune_ignored_refusals(&mut feed, &s.feed_changes);
        let (items, page) = super::feed::first_page(&feed, &s.feed_changes)?;
        (items, page, pruned)
    };
    v["feed"] = feed;
    v["feed_page"] = page;
    if let Some(event) = pruned {
        s.send(event);
    }
    let profile = s.profile_now();
    let approvals = s.agent.approvals();
    let releases = s.release_cards.lock().unwrap().clone();
    let holds = releases
        .iter()
        .filter(|card| card["hold"].is_string() && card["enabled"] != false)
        .count();
    let backlog = s.backlog_needs_you.lock().unwrap();
    let waiting = waiting + approvals.len() + holds + backlog.len();
    if !backlog.is_empty() {
        v["backlog_needs_you"] = json!(*backlog);
    }
    drop(backlog);
    let lessons = s.lessons_need_you.lock().unwrap();
    let waiting = waiting + lessons.len();
    if !lessons.is_empty() {
        v["lessons_need_you"] = json!(*lessons);
    }
    drop(lessons);
    v["releases"] = json!(releases);
    let now = s.clock.secs();
    v["counts"] = json!({ "tasks": tasks.len(), "approvals": approvals.len() });
    if profile.config.owner.is_none() {
        v["counts"]["inbox"] = inbox::reading_status(&profile, now);
    }
    match inbox::needs_you(&profile, now) {
        Ok(inbox) => v["counts"]["needs_you"] = json!(waiting + inbox),
        Err(error) => {
            v["counts"]["needs_you"] = Value::Null;
            v["counts"]["inbox_error"] = json!(crate::redact::redact(&format!("{error:#}")).0);
        }
    }
    v["approvals"] = json!(approvals);
    let (links, auto_resumes, superseded) = s.run_lists(&profile);
    v["auto_resumes"] = auto_resumes;
    v["run_links"] = links;
    v["run_superseded"] = superseded;
    v["saved_runs"] = s.saved_runs(&profile, stopped.iter().map(String::as_str));
    v["builtin_checks"] = folder_defaults::builtin_checks_json();
    Ok(StateSnapshot {
        fields: v,
        tasks,
        read,
    })
}

/// The page's stream. The private chat's messages come on it too (see
/// [`chat::page_updates`]): its route is behind the same sign-in check as the chat's own
/// stream, so whoever may open it may read the chat. They don't go through `s.tx`, which
/// other agents' (MCP, A2A) streams follow.
pub(super) async fn events_stream(
    State(s): State<AppState>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let watching = s.page_watchers.streams.clone();
    let chat = s.private_chat.lock().unwrap().subscribe();
    // Events are numbered as they are sent, under this lock (see `Shared::publish`): the
    // stream gets every event after `seq`, and none before.
    let (rx, seq) = {
        let seq = s.event_seq.lock().unwrap();
        (s.tx.subscribe(), *seq)
    };
    // Subscribe first so later events queue while the snapshot catches up. Don't
    // hold up the response headers or the opening comment while we wait.
    let caught_up = async move {
        let state = s.page_state.settled_within(CATCH_UP).await;
        state
            .value
            .is_some_and(|page| page.is_ok_and(|page| page.now.fields["seq"].as_u64() >= Some(seq)))
    };
    live_events(rx, chat, seq, caught_up, watching)
}

/// A page's live stream: `opened`, with the number of the last event sent before it (`seq`),
/// then the messages sent from now on, with the private chat's, until both channels close or
/// the stream's lifetime is up (see [`page_stream`]). A page whose state is as new as `seq`
/// misses nothing, so it reads nothing again as the stream opens (#3182). A page too slow to
/// keep up, which missed messages, gets the stream's `reopen` at once: it opens the stream again
/// and reloads what it shows, so it misses no change no timer would read again (#3181).
/// `watching` is dropped with the stream.
fn live_events(
    rx: broadcast::Receiver<String>,
    chat: broadcast::Receiver<chat::Item>,
    seq: u64,
    caught_up: impl Future<Output = bool> + Send + 'static,
    watching: impl Send + 'static,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>> {
    let opened = SseEvent::default()
        .event("opened")
        .data(format!(r#"{{"type":"opened","seq":{seq}}}"#));
    let stream = BroadcastStream::new(rx)
        .map(|msg| msg.ok().map(|msg| SseEvent::default().data(msg)))
        .merge(chat::page_updates(chat).map(|event| event.ok()))
        .map_while(|event| event.map(Ok));
    // A page reloads only once on `opened`. If the state still predates the
    // subscription, reopen instead of silently losing that gap.
    let ready = futures_util::stream::once(async move { caught_up.await.then_some(Ok(opened)) });
    let events = ready.chain(stream.map(Some)).map_while(move |event| {
        let _watching = &watching;
        event
    });
    page_stream(events).keep_alive(page_keep_alive())
}

/// A page's stream says it is still open every 15 seconds while nothing else is sent, as a
/// `keepalive` event: a page sees an event, but not a comment, so it can tell a stream a
/// relay holds back from a quiet one (#1080).
pub(super) fn page_keep_alive() -> KeepAlive {
    KeepAlive::new().interval(Duration::from_secs(15)).event(
        SseEvent::default()
            .event("keepalive")
            .data(r#"{"type":"keepalive"}"#),
    )
}

/// How long a page waits before it opens a live stream again once it drops.
const STREAM_RETRY: Duration = Duration::from_secs(3);

/// How long a live stream stays open by default (see [`stream_lifetime`]).
const STREAM_LIFETIME: Duration = Duration::from_secs(600);

/// How long each live stream stays open before the agent ends it:
/// `PROOFKIN_UI_STREAM_SECS` seconds, or 10 minutes. A relay such as a Dev Tunnel may never
/// say that a tab went away, and would carry every event to it until the relay restarts; a
/// bounded stream stops within this time (#1080).
fn stream_lifetime() -> Duration {
    static LIFETIME: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *LIFETIME.get_or_init(|| {
        crate::profile::env_setting("UI_STREAM_SECS")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&secs| secs > 0)
            .map_or(STREAM_LIFETIME, Duration::from_secs)
    })
}

/// Every live stream (`text/event-stream`): an opening message, then `events` until the
/// stream's lifetime is up (see [`stream_lifetime`]). The opening (the comment `: open` and
/// `retry: 3000`) goes out as soon as the stream opens, before any event, so a proxy that
/// holds a response's headers until its first body chunk, such as a Dev Tunnel, passes them
/// on at once rather than with the first event (#1000). An A2A client subscribes again to a
/// task still running.
pub(super) fn live_stream<S>(events: S) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>>
where
    S: Stream<Item = Result<SseEvent, Infallible>> + Send + 'static,
{
    bounded_stream(events, None)
}

/// A page's live stream: [`live_stream`], ending with a `reopen` event, on which the page
/// opens the stream again at once and reloads what it shows, so it misses no change made
/// while the stream was closed.
pub(super) fn page_stream<S>(events: S) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>>
where
    S: Stream<Item = Result<SseEvent, Infallible>> + Send + 'static,
{
    bounded_stream(
        events,
        Some(
            SseEvent::default()
                .event("reopen")
                .data(r#"{"type":"reopen"}"#),
        ),
    )
}

fn bounded_stream<S>(
    events: S,
    last: Option<SseEvent>,
) -> Sse<impl Stream<Item = Result<SseEvent, Infallible>>>
where
    S: Stream<Item = Result<SseEvent, Infallible>> + Send + 'static,
{
    let opening = SseEvent::default().comment("open").retry(STREAM_RETRY);
    let events = futures_util::StreamExt::take_until(events, tokio::time::sleep(stream_lifetime()));
    Sse::new(
        tokio_stream::once(Ok(opening))
            .chain(events)
            .chain(tokio_stream::iter(last.map(Ok))),
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::sent_until_it_ends;
    use super::*;

    /// A UI server of a new profile `boss` in `root`, with its agent and profile.
    async fn serve(root: &std::path::Path) -> (Agent, UiServer, Profile) {
        use crate::agent::AgentConfig;

        let profile = Profile::open_in(root, "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile: profile.clone(),
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.to_path_buf(),
                providers: Vec::new(),
                accounts: Vec::new(),
                workers: None,
            },
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        (agent, server, profile)
    }

    #[tokio::test]
    async fn a_refused_backlog_draft_returns_in_needs_you_when_the_boss_restarts() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        profile.save().unwrap();
        let failed = crate::backlog::scheduler::tests::paused_with_failures(&profile).await;
        let (agent, server, _) = serve(root.path()).await;
        tokio::time::timeout(Duration::from_secs(30), async {
            while server.shared.backlog_needs_you.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let fields = snapshot(&server.shared).unwrap().fields;
        assert_eq!(fields["counts"]["needs_you"], 2);
        let items = &fields["backlog_needs_you"];
        assert_eq!(items[0]["repository"], "github.com/example/app");
        assert_eq!(items[0]["number"], 1);
        assert!(items[0]["run"].is_null());
        assert!(
            items[0]["why"]
                .as_str()
                .unwrap()
                .contains("will end unverified")
        );
        assert_eq!(
            items[1],
            json!({"repository":"github.com/example/app","number":2,
                "why":"failed: step work failed","run":failed})
        );
        // A held release waits for the owner too, unless they turned its releases off (#4742).
        for (enabled, waiting) in [(true, 3), (false, 2)] {
            *server.shared.release_cards.lock().unwrap() =
                vec![json!({ "hold": "why", "enabled": enabled })];
            let fields = snapshot(&server.shared).unwrap().fields;
            assert_eq!(fields["counts"]["needs_you"], waiting, "{enabled}");
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// `GET /api/state` sends only what the page needs as it starts (#3182): the feed's newest
    /// page, oldest first, with the cursor `GET /api/feed` takes for the items before it, and
    /// not the machines' last hour, which the page draws from the `peers` events.
    #[tokio::test]
    async fn the_state_sends_the_feeds_newest_page_and_not_the_machines_history() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let s = server.shared.clone();
        for n in 1..=45 {
            s.system("info", format!("item {n}"));
        }

        let response = state(
            State(s.clone()),
            Query(Since::default()),
            Query(cached::Refresh::default()),
            HeaderMap::new(),
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert!(v["state_refresh_in_flight"].is_boolean());
        assert!(v["state_refresh_wait_ms"].as_f64().unwrap() >= 0.0);
        let texts: Vec<&str> = v["feed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["text"].as_str().unwrap())
            .collect();
        let newest: Vec<String> = (16..=45).map(|n| format!("item {n}")).collect();
        assert_eq!(texts, newest, "the newest 30, oldest first");
        let page = &v["feed_page"];
        let total = s.feed.lock().unwrap().len();
        assert!(total >= 45, "{total}");
        assert_eq!(page["total"], json!(total));
        assert_eq!(page["limit"], json!(30));
        assert_eq!(page["version"], json!(s.feed_changes.version()));
        assert!(v.get("machine_history").is_none(), "{v}");
        assert!(v.get("now_ms").is_none(), "{v}");
        assert!(page["next"].is_string(), "a cursor to the earlier items");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A step's summary in `GET /api/state` keeps what the plan view draws from its card
    /// (planGraph.fromTasks): its model and effort, waits, failure, not-affected checks and
    /// where it was placed, and the latest events its card shows. Only its activity log by
    /// round and attempt waits for the task's detail read (#3505).
    #[tokio::test]
    async fn the_state_keeps_a_steps_plan_view_card_and_latest_events_but_not_its_whole_log() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let body = PlanBody {
            text: "retro: off\nwork approve @me Do it".to_owned(),
            images: Default::default(),
        };
        let Json(plan) = create_plan(State(s.clone()), Json(body)).await.unwrap();
        let id = plan["steps"]["work"].as_u64().unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an open sign-off");
        let shown = json!({
            "model": { "name": "gpt-5", "from": "step", "default": false },
            "effort": { "name": "high", "from": "plan", "default": true },
            "waits": [{ "kind": "ci", "since_ms": 5, "until_ms": 9 }],
            "not_affected": [{ "name": "docs", "why": "Markdown only" }],
            "failure": "w1 stopped before it finished the task",
            "placed": "moved to w1",
        });
        let latest = json!([{ "at_ms": 7, "kind": "edit", "text": "edited src/a.rs (+1/−0)" }]);
        let rounds = json!([{
            "attempt": 1, "started_ms": 5, "summary": "1 edit", "left_out": 0,
            "lines": latest,
        }]);
        s.update_task(id, |t| {
            let mut card = serde_json::to_value(&t.card).unwrap();
            card.as_object_mut()
                .unwrap()
                .extend(shown.as_object().unwrap().clone());
            card["activity"] = json!({ "latest": latest, "rounds": rounds, "rounds_left_out": 2 });
            t.card = serde_json::from_value(card).unwrap();
        });

        let now = snapshot(&s).unwrap();
        let (_, row) = now
            .tasks
            .iter()
            .find(|(t, _)| *t == id.to_string())
            .unwrap();
        for (field, value) in shown.as_object().unwrap() {
            assert_eq!(&row["card"][field], value, "{field}: {row}");
        }
        assert_eq!(
            row["card"]["activity"],
            json!({ "latest": latest, "rounds": [] }),
            "{row}"
        );
        let check = json!({
            "at_ms": 6, "kind": "check", "text": "check clippy passed", "ok": true,
            "toolchain": { "rustc": "1.100.1", "clippy": "0.1.100" },
        });
        s.update_task(id, |t| {
            let log = t.card.activity.as_mut().unwrap();
            let note = "CI ran rustc 1.101.0, this worker 1.100.1; left to CI: `clippy`";
            log.rounds.push(
                serde_json::from_value(json!({
                    "round": "CI fix 1 of 2", "ci_rustc": "1.101.0", "started_ms": 6,
                    "rust_note": note,
                    "peer": "w1", "summary": "1 check, 1 edit", "lines": [check, latest[0]],
                }))
                .unwrap(),
            );
            let summary = t.summary();
            let rounds = &summary["card"]["activity"]["rounds"];
            assert_eq!(rounds.as_array().unwrap().len(), 1);
            assert_eq!(rounds[0]["ci_rustc"], "1.101.0");
            assert_eq!(rounds[0]["rust_note"], note);
            assert_eq!(rounds[0]["lines"], json!([check]));

            // Why a command failed (#4447) waits for the detail read too.
            let failed = json!({
                "at_ms": 8, "kind": "command", "ok": false,
                "text": "ran `make`: failed (exit code 2)",
                "command": "make all", "exit_code": 2, "output": "no rule",
            });
            let log = t.card.activity.as_mut().unwrap();
            log.latest = serde_json::from_value(json!([failed])).unwrap();
            assert_eq!(json!(t.card)["activity"]["latest"], json!([failed]));
            assert_eq!(
                t.summary()["card"]["activity"]["latest"],
                json!([{
                    "at_ms": 8, "kind": "command", "ok": false,
                    "text": "ran `make`: failed (exit code 2)",
                }])
            );
        });
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    #[tokio::test]
    async fn the_pull_request_card_keeps_its_opening_warning_while_waiting_and_after_merge() {
        use crate::evidence::{CheckResult, Evidence, EvidenceKind};
        use crate::protocol::{Phase, Progress, Waiting};

        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let plan = Plan::parse("make @w:app Make it\nship after make pr @w:app").unwrap();
        let mut task = step_view(2, 1, &plan.steps[1], None);
        let warning = "`changed` timed out on this worker; CI decides.";
        let running = |progress| StepState::Running {
            peer: "w".into(),
            progress: Some(progress),
        };
        for progress in [
            Progress {
                opening_warning: Some(warning.into()),
                ..Progress::new(Phase::PullRequest, "pull request #7 is open")
            },
            Progress {
                waiting: Some(Waiting::Github),
                ..Progress::new(Phase::PullRequest, "waiting for CI")
            },
        ] {
            apply_state(&server.shared, &mut task, &running(progress));
            assert_eq!(task.summary()["note"], warning);
        }
        let mut evidence = Evidence::new(EvidenceKind::Task, "w", agent.id(), agent.id(), 2);
        evidence.checks.push(CheckResult {
            name: "changed".into(),
            command: "built-in changed".into(),
            exit_code: None,
            passed: false,
            fails_without_change: false,
            timed_out_to_ci: true,
            toolchain: Some(crate::toolchain::Versions::parse(
                "rustc 1.100.1 (abc 2026-11-20)",
                "clippy 0.1.100 (abc 2026-11-20)",
            )),
            millis: 1_800_000,
            output: "timed out after 1800s building the tests".into(),
            cost: None,
        });
        let merged = StepState::Done {
            peer: "w".into(),
            output: "Pull request #7 was merged".into(),
            evidence: Some(evidence),
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        };
        // Restoring a finished task has only its signed result, not its live progress.
        let mut restored = step_view(2, 1, &plan.steps[1], None);
        apply_state(&server.shared, &mut restored, &merged);
        let row = restored.summary();
        assert_eq!(row["note"], warning);
        assert_eq!(row["card"]["checks"][0]["timed_out_to_ci"], true);
        assert_eq!(row["card"]["checks"][0]["toolchain"]["rustc"], "1.100.1");
        assert!(row.get("output").is_none());
        // An earlier try's rejected push is history once it ended; the rest of its note stays.
        let moved = "moved by you from w1: w1 is busy";
        let unasked = "Copilot wasn't asked to review on your setting: w runs v0.1.0 (v0.2.0 asks)";
        let refused = "asked to follow the open pull request again: git push failed; rejected";
        let mut state = merged;
        for (said, shown) in [
            (refused.to_owned(), warning.to_owned()),
            (
                format!("{moved}; {refused}; {unasked}"),
                format!("{moved}; {unasked} {warning}"),
            ),
            (
                "took over the pull request from w1: git push failed".to_owned(),
                warning.to_owned(),
            ),
        ] {
            if let StepState::Done { note, .. } = &mut state {
                *note = Some(said);
            }
            apply_state(&server.shared, &mut restored, &state);
            assert_eq!(restored.summary()["note"], shown);
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    fn waiting_for_ship(tasks: &[TaskView], pending: bool, frozen: bool) -> TaskView {
        use crate::plan::{Paused, Wait, WaitOn, waits::Running};

        let wait = Wait::parse("#4170").unwrap();
        let paused = Paused {
            waits: vec![WaitOn {
                files: vec!["src/x.rs".into()],
                ..WaitOn::new(wait)
            }],
            ..Paused::default()
        };
        let mut t = super::super::tests::task(4118, "waiting", Some(4117));
        t.paused = StepPauses::of(&paused, "edit");
        t.plan_run.waits = plan_view::wait_lines(&[], &paused, |_| Some(true), |_| None);
        let running = Running {
            plan: 4269,
            run: "again".into(),
            resumes: Some("original".into()),
            pulls: vec![4170],
            ..Running::default()
        };
        plan_view::follow_work(
            &mut t.plan_run.waits[0],
            4117,
            "github.com",
            Some("acme/app"),
            tasks,
            &[running],
            frozen,
            &[],
            |id| pending && id == "original",
        );
        t
    }

    #[tokio::test]
    async fn an_overlap_wait_follows_the_automatic_resume_while_its_ship_step_runs_checks() {
        use crate::evidence::{Evidence, EvidenceKind};
        use crate::protocol::{Phase, Progress};

        let root = tempfile::tempdir().unwrap();
        let (agent, server, _) = serve(root.path()).await;
        let text = "make @w:app Change src/x.rs\nship after make pr @w:app Ship it";
        let plan = Plan::parse(text).unwrap();
        let stopped = StepState::failed(Some("w".into()), "machine stopped".into());
        let run = super::super::tests::record(
            "original",
            text,
            vec![("make", StepState::Waiting), ("ship", stopped.clone())],
            4102,
        );
        let pull = crate::pulls::retry::PullRef {
            number: 4170,
            url: "https://github.com/Acme/App/pull/4170".into(),
        };
        let mut first = step_view(4104, 4102, &plan.steps[1], None);
        first.pull = Some(pull.clone());
        first.run = Some(run.id.clone());
        apply_state(&server.shared, &mut first, &stopped);
        let pending = waiting_for_ship(std::slice::from_ref(&first), true, false);
        assert_eq!(needs_you(&[pending]), 0, "a resume is coming");

        let checkpoint = PlanProgress {
            resumes: Some(
                serde_json::from_value(json!({
                    "run": run.id,
                    "automatic": { "try_number": 1, "message": "resuming" },
                    "pulls": { "ship": { "request": {
                        "pull": pull, "from": "w", "why": "machine stopped",
                        "signed": Evidence::new(EvidenceKind::Task, "w", agent.id(), agent.id(), 1),
                    } } },
                }))
                .unwrap(),
            ),
            ..PlanProgress::default()
        };
        let mut ship = step_view(4271, 4269, &plan.steps[1], None);
        checkpoint.show_continuation(&mut ship, run.plan);
        let status = "running check clippy (2 of 3)";
        apply_state(
            &server.shared,
            &mut ship,
            &StepState::Running {
                peer: "belton-devbox2".into(),
                progress: Some(Progress::new(Phase::Checking, status)),
            },
        );
        assert_eq!(ship.summary()["card"]["continuing_pull"]["number"], 4170);
        assert!(ship.pull.is_none(), "display only, not a reported pull");
        let mut other = ship.clone();
        other.plan = Some(5000);
        other.pull = Some(crate::pulls::retry::PullRef {
            number: 4170,
            url: "https://github.com/other/app/pull/4170".into(),
        });
        let waiting = waiting_for_ship(&[ship, first, other], false, false);
        let work = json!({
            "plan": 4269, "task": 4271, "step": "ship", "resumes_plan": 4102,
            "peer": "belton-devbox2", "status": status, "running": true, "stuck": false,
        });
        for row in [waiting.summary(), json!(waiting)] {
            assert_eq!(row["paused"]["waits"][0]["work"], work);
            assert_eq!(row["paused"]["waits"][0]["files"], json!(["src/x.rs"]));
            assert_eq!(row["plan_run"]["waits"][0]["by"]["plan"], 4269);
            assert_eq!(row["plan_run"]["waits"][0]["work"], work);
        }
        assert_eq!(needs_you(&[waiting]), 0);
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Issue #4575: a held merge needs its owner, on its card and in the count, only once the
    /// hold is all that keeps it from merging.
    #[test]
    fn a_held_merge_needs_you_only_once_the_hold_alone_keeps_it_from_merging() {
        use crate::protocol::{Phase, Progress, Waiting};

        let mut ship = super::super::tests::task(1, "running", Some(1));
        ship.paused.merge = Some(PauseView {
            by: "you".into(),
            at_ms: 1,
            from: None,
        });
        for (waiting, signoff, failing, due) in [
            (None, false, None, false),
            (Some(Waiting::Github), false, None, false),
            (Some(Waiting::Merge), true, None, false),
            (Some(Waiting::Merge), false, Some(3), false),
            (Some(Waiting::Merge), false, None, true),
        ] {
            let mut progress = Progress::new(Phase::PullRequest, "pull request #7");
            progress.waiting = waiting;
            progress.merge_signoff = signoff;
            progress.main_failing = failing.map(Box::new);
            ship.progress = Some(progress);
            assert_eq!(ship.state() == Status::NeedsYou, due, "{waiting:?}");
            assert_eq!(needs_you(std::slice::from_ref(&ship)), usize::from(due));
        }
    }

    #[test]
    fn an_overlap_wait_counts_once_when_ship_needs_help_or_fails_without_a_resume() {
        use crate::protocol::{Phase, Progress, PullNeeds, Waiting};
        use crate::resume::retries::{Retry, RetryKind, RetryMode};

        let mut ship = super::super::tests::task(4271, "running", Some(4269));
        ship.step = Some("ship".into());
        ship.pull_request = true;
        ship.pull = Some(crate::pulls::retry::PullRef {
            number: 4170,
            url: "https://github.com/acme/app/pull/4170".into(),
        });
        let check_with = |tasks: &[TaskView], frozen: bool, why: Option<&str>| {
            let t = waiting_for_ship(tasks, false, frozen);
            let row = t.summary();
            let work = &row["paused"]["waits"][0]["work"];
            assert_eq!(work["stuck"], why.is_some());
            assert_eq!(work["why"].as_str(), why);
            assert_eq!(row["plan_run"]["waits"][0]["state"], "waiting");
            assert_eq!(needs_you(&[t.clone(), t]), usize::from(why.is_some()));
        };
        let check = |ship: &TaskView, why| check_with(std::slice::from_ref(ship), false, why);
        let mut p = Progress::new(Phase::PullRequest, "waiting");
        p.waiting = Some(Waiting::Person);
        p.needs = Some(PullNeeds::person("resolve the review"));
        ship.progress = Some(p.clone());
        check(&ship, Some("The step needs a person"));
        p.needs = None;
        p.merge_left = true;
        ship.progress = Some(p.clone());
        check(&ship, Some("The owner needs to merge it"));
        p.merge_left = false;
        p.merge_owner = true;
        p.waiting = Some(Waiting::Merge);
        ship.progress = Some(p.clone());
        check(&ship, Some("The owner needs to merge it"));
        p.merge_owner = false;
        p.waiting = Some(Waiting::Signoff);
        ship.progress = Some(p.clone());
        check(&ship, Some("Waiting for a sign-off"));
        // A sign-off holds the merge, but needs its owner only once it is their turn, whether
        // a peer (Merge) or the boss alone (Signoff) follows the pull request.
        let mut sign = super::super::tests::task(4272, "waiting", Some(4269));
        sign.step = Some("ok".into());
        sign.approval = true;
        p.merge_signoff = true;
        for waiting in [Waiting::Merge, Waiting::Signoff] {
            p.waiting = Some(waiting);
            ship.progress = Some(p.clone());
            for (status, asked, why) in [
                ("waiting", None, None),
                ("waiting", Some(false), None),
                ("waiting", Some(true), Some("Waiting for a sign-off")),
                ("failed", None, Some("Waiting for a sign-off")),
                ("done", None, None),
            ] {
                sign.status = status;
                sign.approval_wait = asked.map(|owner| ApprovalWait::Answer { owner });
                // Holding the merge too, its own hold or Hold all merges, isn't due before it (#4575).
                let mut held = ship.clone();
                held.paused.merge = Some(PauseView {
                    by: "you".into(),
                    at_ms: 1,
                    from: None,
                });
                check_with(&[ship.clone(), sign.clone()], false, why);
                check_with(&[ship.clone(), sign.clone()], true, why);
                check_with(&[held, sign.clone()], false, why);
            }
        }
        p.merge_signoff = false;
        p.waiting = Some(Waiting::Merge);
        ship.progress = Some(p.clone());
        check(&ship, None);
        // Hold all merges stops it only once it is ready.
        check_with(std::slice::from_ref(&ship), true, Some("The merge is held"));
        // Nor while its repository's failing main holds it too (#4575).
        p.main_failing = Some(Box::new(3));
        ship.progress = Some(p.clone());
        check_with(std::slice::from_ref(&ship), true, None);
        p.main_failing = None;
        p.waiting = Some(Waiting::Github);
        ship.progress = Some(p);
        check_with(std::slice::from_ref(&ship), true, None);
        let pause = PauseView {
            by: "you".into(),
            at_ms: 1,
            from: None,
        };
        ship.paused.step = Some(pause.clone());
        check(&ship, Some("The step is paused"));
        ship.paused.step = None;
        ship.paused.plan = Some(pause);
        check(&ship, Some("The plan is paused"));
        ship.paused.plan = None;
        // A resumed step its paused peer didn't take, unlike one whose branch's peer is away.
        ship.status = "waiting";
        let mut p = Progress::new(Phase::PeerPaused, "waiting for w to resume");
        ship.progress = Some(p.clone());
        check(&ship, Some("The step is waiting for its peer"));
        p.waiting = Some(Waiting::Holder);
        ship.progress = Some(p);
        check(&ship, None);
        ship.status = "failed";
        ship.progress = None;
        ship.run = Some("again".into());
        check(&ship, Some("The step failed with no resume"));
        // Skipped as `make` failed: while the run goes on, `make` says whether a resume follows.
        ship.status = "skipped";
        ship.run = None;
        let mut make = super::super::tests::task(4270, "failed", Some(4269));
        make.step = Some("make".into());
        for (kind, why) in [
            (None, None),
            (Some(RetryKind::Automatic), None),
            (Some(RetryKind::Queued), None),
            (
                Some(RetryKind::Offer),
                Some("The step was skipped with no resume"),
            ),
        ] {
            make.retry = kind.map(|kind| Retry {
                kind,
                run: "again".into(),
                waits_for: Vec::new(),
                mode: RetryMode::Again,
                send_back: Vec::new(),
                time_factor: 1,
                timeout_secs: None,
                next_timeout_secs: None,
                automatic_n: None,
                automatic_of: None,
                kept: false,
                now: false,
            });
            check_with(&[make.clone(), ship.clone()], false, why);
        }
    }

    /// A waiting plan's `paused.waits[0].work` in `GET /api/state` as the pull request's step,
    /// its run and that run's resumes change. It needs its owner once nothing follows the pull
    /// request any more, never while a run that ended is saved or a resume is coming or going.
    #[tokio::test]
    async fn the_state_follows_a_pull_wait_until_nothing_resumes_its_step() {
        use crate::plan::{Wait, WaitOn, waits::Running};
        use crate::protocol::{Phase, Progress, PullNeeds, Waiting};

        const FIRST: (u64, u64) = (90_002, 90_004);
        const AGAIN: (u64, u64) = (90_012, 90_014);

        let root = tempfile::tempdir().unwrap();
        let (agent, server, profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let body = PlanBody {
            text: "retro: off\nok approve @me Go on?".to_owned(),
            images: Default::default(),
        };
        let Json(plan) = create_plan(State(s.clone()), Json(body)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the plan started");
        let pauses = s.plans.lock().unwrap()[&plan["plan"].as_u64().unwrap()]
            .pauses
            .clone();
        assert!(pauses.wait_for(WaitOn {
            files: vec!["src/x.rs".into()],
            ..WaitOn::new(Wait::parse("acme/app#4170").unwrap())
        }));
        let ok = plan["steps"]["ok"].to_string();
        // Each stage has a status of its own, so one that must not need its owner fails if it
        // says so even for a moment.
        let shows = async |task: u64, status: &str, why: Option<&str>| {
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let now = snapshot(&s).unwrap();
                    let row = &now.tasks.iter().find(|(id, _)| *id == ok).unwrap().1;
                    let work = &row["paused"]["waits"][0]["work"];
                    if work["task"] == task && work["status"] == status {
                        if work["why"] == json!(why) {
                            assert_eq!(work["stuck"], why.is_some(), "{status}: {work}");
                            return;
                        }
                        assert!(why.is_some(), "{status}: {work}");
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("never showed: {status}, {why:?}"));
        };

        let text = "make @w:app Change src/x.rs\nship after make pr @w:app Ship it";
        let parsed = Plan::parse(text).unwrap();
        let add = |(plan, task): (u64, u64)| {
            let mut ship = step_view(task, plan, &parsed.steps[1], None);
            ship.pull = Some(crate::pulls::retry::PullRef {
                number: 4170,
                url: "https://github.com/acme/app/pull/4170".into(),
            });
            s.add_task(&ship);
        };
        let ends = |task: u64, status: &'static str, run: Option<&str>, says: &str| {
            s.update_task(task, |t| {
                t.status = status;
                t.progress = None;
                t.run = run.map(str::to_owned);
                t.card.failure = Some(says.to_owned());
            });
        };
        let done: StepState = serde_json::from_value(json!({
            "status": "done", "peer": "w", "output": "made"
        }))
        .unwrap();

        add(FIRST);
        s.update_task(FIRST.1, |t| {
            t.status = "running";
            t.progress = Some(Progress::new(Phase::Checking, "running checks"));
        });
        shows(FIRST.1, "running checks", None).await;
        // As its run ends: its record isn't saved yet.
        let settling = s.settling.mark(Running {
            plan: FIRST.0,
            run: "original".into(),
            ..Running::default()
        });
        s.update_task(FIRST.1, |t| {
            let mut p = Progress::new(Phase::PullRequest, "waiting");
            p.waiting = Some(Waiting::Person);
            p.needs = Some(PullNeeds::person("resolve the review"));
            t.progress = Some(p);
        });
        let why = "The step needs a person";
        shows(FIRST.1, "resolve the review", Some(why)).await;
        ends(FIRST.1, "failed", None, "the run is ending");
        shows(FIRST.1, "the run is ending", None).await;
        let stopped = StepState::Failed {
            peer: Some("w".into()),
            error: "machine stopped".into(),
            evidence: None,
            verified: false,
            model: None,
            note: None,
            machine_stop: Some("machine stopped".into()),
            judged: None,
        };
        let states = vec![("make", done.clone()), ("ship", stopped)];
        let run = super::super::tests::record("original", text, states, FIRST.0);
        run.save(&profile.runs_dir()).unwrap();
        ends(FIRST.1, "failed", Some("original"), "saved, no ticket yet");
        shows(FIRST.1, "saved, no ticket yet", None).await;
        let ticket = profile
            .runs_dir()
            .join("original")
            .join("auto-resume.pending");
        std::fs::write(&ticket, "").unwrap();
        s.runs_changed();
        drop(settling);
        ends(FIRST.1, "failed", Some("original"), "a resume is coming");
        shows(FIRST.1, "a resume is coming", None).await;

        // The resume goes on, then ends without merging the pull request.
        let going = profile.runs_in_progress_dir();
        PlanProgress {
            run_id: "again".into(),
            text: text.into(),
            plan: AGAIN.0,
            resumes: Some(
                serde_json::from_value(json!({
                    "run": "original",
                    "automatic": { "try_number": 1, "message": "resuming" },
                }))
                .unwrap(),
            ),
            ..PlanProgress::default()
        }
        .keep(&going)
        .unwrap();
        s.runs_changed();
        std::fs::remove_file(&ticket).unwrap();
        s.runs_changed();
        ends(FIRST.1, "failed", Some("original"), "its resume goes on");
        shows(FIRST.1, "its resume goes on", None).await;
        let cancelled = StepState::Cancelled {
            peer: None,
            by: "boss".into(),
            why: None,
        };
        let states = vec![("make", done), ("ship", cancelled)];
        let mut run = super::super::tests::record("again", text, states, AGAIN.0);
        run.resumes = Some("original".into());
        run.save(&profile.runs_dir()).unwrap();
        std::fs::remove_file(PlanProgress::path(&going, AGAIN.0)).unwrap();
        // No task changes: the saved run alone has the plan look again.
        s.runs_changed();
        let why = "The step failed with no resume";
        shows(FIRST.1, "its resume goes on", Some(why)).await;

        add(AGAIN);
        ends(AGAIN.1, "cancelled", Some("again"), "cancelled by you");
        let why = "The step was cancelled with no resume";
        shows(AGAIN.1, "cancelled by you", Some(why)).await;
        ends(AGAIN.1, "skipped", Some("again"), "make did not succeed");
        let why = "The step was skipped with no resume";
        shows(AGAIN.1, "make did not succeed", Some(why)).await;
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    #[test]
    fn a_whole_plan_overlap_follows_its_resumed_ship_or_an_owner_signoff() {
        use crate::plan::{Paused, Wait, WaitOn, waits::Running};
        use crate::protocol::{Phase, Progress};

        let mut ship = super::super::tests::task(4271, "running", Some(4269));
        ship.step = Some("ship".into());
        ship.pull_request = true;
        ship.pull = Some(crate::pulls::retry::PullRef {
            number: 4170,
            url: "https://github.com/acme/app/pull/4170".into(),
        });
        ship.progress = Some(Progress::new(Phase::Checking, "running checks"));
        let mut sign = super::super::tests::task(4272, "waiting", Some(4269));
        sign.step = Some("sign".into());
        let paused = Paused {
            waits: vec![WaitOn {
                files: vec!["src/x.rs".into()],
                ..WaitOn::new(Wait::Plan(4102))
            }],
            ..Paused::default()
        };
        let running = Running {
            plan: 4269,
            resumes: Some("original".into()),
            ..Running::default()
        };
        let follow = |sign: &TaskView| {
            let tasks = [ship.clone(), sign.clone()];
            let mut lines = plan_view::wait_lines(
                &[],
                &paused,
                |_| None,
                |_| Some(plan_view::plan_seen(&running, &tasks)),
            );
            plan_view::follow_work(
                &mut lines[0],
                4117,
                "github.com",
                None,
                &tasks,
                std::slice::from_ref(&running),
                false,
                &[],
                |_| false,
            );
            lines.remove(0).work.unwrap()
        };
        let work = follow(&sign);
        assert_eq!(work.pull, Some(4170));
        assert!(!work.stuck);
        sign.approval_wait = Some(ApprovalWait::Answer { owner: true });
        let work = follow(&sign);
        assert_eq!(work.task, 4272);
        assert_eq!(work.why, Some("Waiting for a sign-off"));
        sign.approval_wait = None;
        assert_eq!(follow(&sign).task, 4271);
        // A paused step that can't start holds the plan up; once it ended, it doesn't.
        sign.paused.step = Some(PauseView {
            by: "you".into(),
            at_ms: 1,
            from: None,
        });
        let work = follow(&sign);
        assert_eq!((work.task, work.why), (4272, Some("The step is paused")));
        sign.status = "done";
        assert_eq!(follow(&sign).task, 4271);
    }

    /// Issue #4163: a plan waits for another plan it overlaps, whose step waits for the peer it
    /// is pinned to: for its upgrade, the step goes on by itself, so the waiting plan doesn't
    /// need its owner; for a paused peer, it does.
    #[test]
    fn a_whole_plan_overlap_isnt_stuck_while_a_step_waits_for_its_peers_upgrade() {
        use crate::plan::{Paused, Wait, WaitOn, waits::Running};
        use crate::protocol::{Phase, Progress, Waiting};

        let mut build = super::super::tests::task(4271, "waiting", Some(4269));
        build.step = Some("build".into());
        let paused = Paused {
            waits: vec![WaitOn {
                files: vec!["src/x.rs".into()],
                ..WaitOn::new(Wait::Plan(4269))
            }],
            ..Paused::default()
        };
        let running = Running {
            plan: 4269,
            ..Running::default()
        };
        for (waiting, why) in [
            (Some(Waiting::Upgrade), None),
            (None, Some("The step is waiting for its peer")),
        ] {
            build.progress = Some(Progress {
                waiting,
                ..Progress::new(Phase::PeerPaused, "waits for w1")
            });
            let tasks = std::slice::from_ref(&build);
            let mut lines = plan_view::wait_lines(
                &[],
                &paused,
                |_| None,
                |_| Some(plan_view::plan_seen(&running, tasks)),
            );
            plan_view::follow_work(
                &mut lines[0],
                4117,
                "github.com",
                None,
                tasks,
                std::slice::from_ref(&running),
                false,
                &[],
                |_| false,
            );
            let work = lines.remove(0).work.unwrap();
            assert_eq!(
                (work.task, work.stuck, work.why),
                (4271, why.is_some(), why)
            );
        }
    }

    /// A failed or cancelled step's summary in `GET /api/state` says why it stopped (`reason`):
    /// its output's first line, cut at 200 characters, without its output (#3505). From those
    /// summaries alone the plan graph's card draws why a step failed, its model and its waits,
    /// and a plan whose work goes on elsewhere says "Earlier, work was cancelled by you at …"
    /// (tests/state_summaries.test.cjs, run in node).
    #[tokio::test]
    async fn the_plan_view_draws_why_a_step_stopped_from_the_states_summaries() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let plan = |text: &str| {
            let body = PlanBody {
                text: format!("retro: off\n{text}"),
                images: Default::default(),
            };
            create_plan(State(s.clone()), Json(body))
        };
        let Json(stopped) = plan("work approve @me Do it").await.unwrap();
        cancel_at_signoff(&s, &stopped["steps"]["work"]).await;
        let Json(broken) = plan("build approve @me Build it").await.unwrap();
        let failed = broken["steps"]["build"].as_u64().unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an open sign-off");
        let why = format!("check test failed: {}", "the parser panicked ".repeat(15));
        s.update_task(failed, |t| {
            t.status = "failed";
            t.finished_ms = Some(t.started_ms + 1000);
            t.output = Some(format!("\n  {why}\nThe model had changed two files."));
            let mut card = serde_json::to_value(&t.card).unwrap();
            card["model"] = json!({ "name": "gpt-5", "from": "step", "default": false });
            card["waits"] = json!([{ "kind": "ci", "since_ms": 5, "until_ms": 9 }]);
            t.card = serde_json::from_value(card).unwrap();
        });

        let now = snapshot(&s).unwrap();
        let row = |id: &Value| {
            let id = id.as_u64().unwrap().to_string();
            now.tasks.iter().find(|(t, _)| *t == id).unwrap().1.clone()
        };
        let (failed, cancelled) = (
            row(&broken["steps"]["build"]),
            row(&stopped["steps"]["work"]),
        );
        let reason = failed["reason"].as_str().unwrap();
        assert_eq!(reason.chars().count(), 200, "{failed}");
        assert_eq!(
            reason,
            format!("{}…", why.trim().chars().take(199).collect::<String>())
        );
        assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
        assert!(
            cancelled["reason"]
                .as_str()
                .is_some_and(|r| r.starts_with("Cancelled by ")),
            "{cancelled}"
        );

        let cases =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/state_summaries.test.cjs");
        let mut node = std::process::Command::new("node")
            .arg(&cases)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("node must be installed to draw the plan view");
        let rows = json!({ "failed": failed, "cancelled": cancelled }).to_string();
        std::io::Write::write_all(&mut node.stdin.take().unwrap(), rows.as_bytes()).unwrap();
        let out = node.wait_with_output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert_eq!(said.trim(), "ok");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Cancels plan step `task` once a sign-off is open; the id of the run saved.
    async fn cancel_at_signoff(s: &AppState, task: &Value) -> String {
        tokio::time::timeout(Duration::from_secs(10), async {
            while s.agent.approvals().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an open sign-off");
        let counts = &snapshot(s).unwrap().fields["counts"];
        assert_eq!(counts["approvals"], 1);
        assert_eq!(counts["needs_you"], 1, "not both sign-off and step");
        let task = task.as_u64().unwrap();
        let Json(cancelled) = cancel_task(State(s.clone()), Path(task), Default::default())
            .await
            .unwrap();
        cancelled["run"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn older_resumes_name_the_original_plan_only_for_steps_that_never_started_here() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let text = "build @one Build";
        let done = serde_json::from_value(json!({
            "status": "done", "peer": "one", "output": "done"
        }))
        .unwrap();
        let run = super::super::tests::record("first", text, vec![("build", done)], 1);
        run.save(&profile.runs_dir()).unwrap();
        let task = |id, plan, run: &str, resumes: &str, step: &str| {
            json!({
                "id": id, "plan": plan, "run": run, "resumes": resumes, "step": step,
                "status": "done", "provider": Provider::Copilot, "prompt": step,
                "target": "one", "started_ms": 100, "finished_ms": 101, "card": {"peer": "one"}
            })
        };
        // The first plan's tasks are gone. The second did its own review.
        let mut review = task(5, 3, "second", "first", "review");
        review["card"]["started_ms"] = json!(100);
        let saved = json!({ "tasks": [
            task(4, 3, "second", "first", "build"), review,
            task(7, 6, "third", "second", "build"), task(8, 6, "third", "second", "review")
        ] });
        std::fs::write(profile.tasks_path(), saved.to_string()).unwrap();
        let (agent, server, _) = serve(root.path()).await;
        {
            let tasks = server.shared.tasks.lock().unwrap();
            let origin = json!({ "plan": 1, "run": "first", "task": null });
            for build in [&tasks[0], &tasks[2]] {
                assert_eq!(build.summary()["carried_from"], origin);
                assert!(build.card.started_ms.is_none());
            }
            assert!(tasks[1].carried_from.is_none());
            assert_eq!(
                tasks[3].summary()["carried_from"],
                json!({ "plan": 3, "run": "second", "task": 5 })
            );
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    #[tokio::test]
    async fn resumed_steps_keep_their_original_tasks_times_waits_and_attempts_across_resumes() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let text = "track: off\nretro: off\ncode @one Code\ndocs @two Docs\n\
                    join after code,docs @three Join\nok after join approve @me Ready?";
        let mut states = Vec::new();
        let mut tasks = Vec::new();
        for (id, step, peer, start, end) in [
            (11, "code", "one", 100, 400),
            (12, "docs", "two", 150, 300),
            (13, "join", "three", 410, 600),
            (14, "ok", "you", 620, 700),
        ] {
            let status = if step == "ok" { "cancelled" } else { "done" };
            let state = json!({ "status": status, "peer": peer, "output": step, "by": "boss" });
            states.push((step, serde_json::from_value(state).unwrap()));
            tasks.push(json!({
                "id": id, "plan": 10, "run": "original", "step": step, "status": status,
                "provider": Provider::Copilot, "prompt": step, "target": peer,
                "started_ms": start + 1, "finished_ms": end,
                "card": {
                    "peer": peer, "started_ms": start, "attempt": 2, "attempts": 3,
                    "waits": [{ "kind": "slot", "since_ms": start, "until_ms": start + 10 }]
                }
            }));
        }
        let mut run = super::super::tests::record("original", text, states, 10);
        run.boss_id = profile.identity().unwrap().public().to_string();
        run.save(&profile.runs_dir()).unwrap();
        std::fs::write(profile.tasks_path(), json!({ "tasks": tasks }).to_string()).unwrap();

        let (agent, server, profile) = serve(root.path()).await;
        let s = &server.shared;
        let mut previous = run.id;
        for round in 1..=2 {
            let ready =
                crate::resume::start(&agent, &profile, &previous, &Default::default()).unwrap();
            let started = start_resumed(s, ready, None).unwrap();
            // Before the runner gets a turn, only the reused steps have any history.
            {
                let views = s.tasks.lock().unwrap();
                for old in &tasks {
                    let id = started.steps[old["step"].as_str().unwrap()];
                    let view = views.iter().find(|t| t.id == id).unwrap();
                    let task = json!(view);
                    assert_eq!(task["resumes"], previous);
                    if old["step"] == "ok" {
                        assert_eq!(task["status"], "waiting");
                        assert!(task.get("carried_from").is_none());
                        assert!(task["finished_ms"].is_null());
                        for key in ["peer", "started_ms", "waits", "attempt", "attempts"] {
                            assert!(task["card"].get(key).is_none(), "{key}: {task}");
                        }
                        continue;
                    }
                    let origin = json!({ "plan": 10, "run": "original", "task": old["id"] });
                    for row in [task, view.summary()] {
                        assert_eq!(row["carried_from"], origin);
                        assert_eq!(row["started_ms"], old["started_ms"]);
                        assert_eq!(row["finished_ms"], old["finished_ms"]);
                        for key in ["peer", "started_ms", "waits", "attempt", "attempts"] {
                            assert_eq!(row["card"][key], old["card"][key], "{key}: {row}");
                        }
                        assert!(row["plan_run"]["started_ms"].as_u64().unwrap() > 700);
                    }
                }
            }
            previous = cancel_at_signoff(s, &json!(started.steps["ok"])).await;
            if round == 1 {
                // Resume again with only the saved copies, not the original plan's tasks.
                let restored = tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        let (mut saved, _, _) = load_tasks(&profile.tasks_path(), s.clock);
                        saved.retain(|t| t.run.as_ref() == Some(&previous));
                        if saved.len() == tasks.len() {
                            break saved;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .expect("the resumed tasks were saved");
                // With no room left, pruning must still keep the new plan's done steps
                // together with its last, waiting one.
                let mut views = s.tasks.lock().unwrap();
                *views = restored;
                let live = |n| super::super::tests::task(1000 + n, "running", None);
                views.extend((0..TASK_LIMIT as u64).map(live));
            }
        }
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// `GET /api/state` keeps the run links and pending automatic resumes (#1003): two calls
    /// with no run change between them read the runs once, and a run resumed, then saved,
    /// between calls is in the next call's links, which `GET /api/runs` answers too, and
    /// `GET /api/runs?lists=true` alone, without the saved runs (#3182).
    #[tokio::test]
    async fn the_state_reads_the_runs_once_until_a_run_is_resumed_or_saved() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let reads = || s.run_lists.reads.load(Ordering::Relaxed);
        let lists = || {
            let s = s.clone();
            async move {
                let state = snapshot(&s).unwrap().fields;
                (state["run_links"].clone(), state["auto_resumes"].clone())
            }
        };

        let text = "retro: off\nwork approve @me Do it".to_owned();
        let body = PlanBody {
            text,
            images: Default::default(),
        };
        let Json(plan) = create_plan(State(s.clone()), Json(body)).await.unwrap();
        let first = cancel_at_signoff(&s, &plan["steps"]["work"]).await;
        // A background refresh can already have read the saved run. Start the count
        // at a known invalidation, with no earlier refresh still filling the lists.
        s.page_state.refreshed().await;
        s.run_lists.changed();
        let before = reads();
        assert_eq!(lists().await, (json!([]), json!([])));
        assert_eq!(lists().await, (json!([]), json!([])));
        assert_eq!(reads(), before + 1, "the second call reads no run");

        let Json(resumed) = resume_run(
            State(s.clone()),
            Path(first.clone()),
            Json(crate::resume::Ask::default()),
        )
        .await
        .unwrap();
        let next = resumed["run"].as_str().unwrap().to_owned();
        let links = json!([
            { "id": next, "resumes": first },
            { "id": first, "resumed_by": [next] },
        ]);
        assert_eq!(lists().await, (links.clone(), json!([])), "resumed");
        assert_eq!(reads(), before + 2);

        assert_eq!(cancel_at_signoff(&s, &resumed["steps"]["work"]).await, next);
        let going = std::fs::read_dir(profile.runs_in_progress_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .count();
        assert_eq!(going, 0, "the links come from the saved run");
        // Saving updates the index and ending invalidates the lists separately. A
        // background snapshot can land between them. Check the saved run itself,
        // then count reads of the same generation as above.
        let saved = s.page_state.refreshed().await.value.unwrap().unwrap();
        assert!(
            saved.now.fields["saved_runs"]
                .as_array()
                .unwrap()
                .contains(&json!(next))
        );
        assert!(reads() > before + 2);
        s.run_lists.changed();
        let after_save = reads();
        assert_eq!(lists().await, (links.clone(), json!([])), "saved");
        let Json(runs) = list_runs(State(s.clone()), Query(Default::default()))
            .await
            .unwrap();
        assert_eq!(runs["run_links"], links);
        assert_eq!(runs["auto_resumes"], json!([]));
        assert_eq!(reads(), after_save + 1);
        // Asked for the lists alone (#3182), it answers them, with no saved run.
        let query = serde_json::from_value(json!({ "lists": "true" })).unwrap();
        let Json(only) = list_runs(State(s.clone()), Query(query)).await.unwrap();
        assert_eq!(only["run_links"], links);
        assert_eq!(only["auto_resumes"], json!([]));
        assert_eq!(only["resuming"], json!([]));
        assert!(only.get("runs").is_none(), "no saved run: {only}");
        assert_eq!(reads(), after_save + 1, "the lists are kept");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A page reads the saved runs a page at a time (#3505), so `GET /api/state` and
    /// `GET /api/runs?lists=true` say which stopped tasks' runs are saved, for their cards' Try
    /// again; and `GET /api/runs/stats?saved=true` which of its runs are, with their titles,
    /// for Performance's links, while without it the stats are what the command prints.
    #[tokio::test]
    async fn the_state_and_the_stats_say_which_runs_are_saved_beyond_the_pages_read() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let body = PlanBody {
            text: "retro: off\nwork approve @me Do it".to_owned(),
            images: Default::default(),
        };
        let Json(plan) = create_plan(State(s.clone()), Json(body)).await.unwrap();
        let run = cancel_at_signoff(&s, &plan["steps"]["work"]).await;

        assert_eq!(snapshot(&s).unwrap().fields["saved_runs"], json!([run]));
        let query = serde_json::from_value(json!({ "lists": "true" })).unwrap();
        let Json(lists) = list_runs(State(s.clone()), Query(query)).await.unwrap();
        assert_eq!(lists["saved_runs"], json!([run]));

        let title = s
            .runs_index
            .runs()
            .iter()
            .find(|r| r.id == run)
            .unwrap()
            .title
            .clone();
        let query = serde_json::from_value(json!({ "saved": "true" })).unwrap();
        let Json(stats) = runs_stats(State(s.clone()), Query(query)).await.unwrap();
        assert_eq!(stats["runs"][0]["run"], json!(run), "{stats}");
        assert_eq!(stats["saved_runs"], json!({ run.as_str(): title }));
        let Json(plain) = runs_stats(
            State(s.clone()),
            Query(serde_json::from_value(json!({})).unwrap()),
        )
        .await
        .unwrap();
        assert!(plain.get("saved_runs").is_none(), "{plain}");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// The state's notice (#5173) names exactly the parts whose shown content changed, beside
    /// the tasks that did, and there is none when nothing shown changed. A new field of the
    /// state fails this until it is listed here.
    #[tokio::test]
    async fn the_state_notice_names_each_changed_part_and_only_shown_changes_send_one() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let mut fields = snapshot(&server.shared).unwrap().fields;
        fields["backlog_needs_you"] = json!([{ "number": 1 }]);
        fields["lessons_need_you"] = json!([{ "repository": "example/app" }]);
        let all = [
            "approvals",
            "auto_resumes",
            "backlog_needs_you",
            "builtin_checks",
            "counts",
            "feed",
            "feed_page",
            "ignored",
            "lessons_need_you",
            "me",
            "peer_names",
            "peers",
            "projects",
            "releases",
            "run_links",
            "run_superseded",
            "saved_runs",
            "squads",
            "trusted",
        ];
        let mut sent: Vec<&str> = fields
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        sent.retain(|name| *name != "seq");
        sent.sort_unstable();
        assert_eq!(sent, all);

        let task = |id: &str, title: &str| (id.to_owned(), json!({ "id": id, "title": title }));
        let tasks = vec![task("1", "one"), task("2", "two")];
        let state = |fields: &Value, tasks: &[(String, Value)]| StateSnapshot {
            fields: fields.clone(),
            tasks: tasks.to_vec(),
            read: SettingsRead::now(&server.shared),
        };
        let collection = Collection::new("state");
        let before = state(&fields, &tasks);
        let notice = |now: &Value, rows: &[(String, Value)]| {
            record_changes(&collection, &before, &state(now, rows))
        };
        let change = |fields: &mut Value, part: &str| match part {
            "counts" => fields[part]["needs_you"] = json!(99),
            "feed_page" => fields[part]["next"] = json!("older"),
            _ => fields[part] = json!("changed"),
        };
        let wire = |changes: Value, parts: &[&str]| {
            json!({
                "type": "collection", "collection": "state", "version": collection.version(),
                "changes": changes, "truncated": false, "parts": parts,
            })
        };

        for part in all {
            let mut now = fields.clone();
            change(&mut now, part);
            assert_eq!(notice(&now, &tasks), Some(wire(json!([]), &[part])));
        }
        for part in ["inbox", "inbox_error"] {
            let mut now = fields.clone();
            now["counts"][part] = json!("changed");
            assert_eq!(notice(&now, &tasks), Some(wire(json!([]), &["counts"])));
        }
        for part in ["backlog_needs_you", "lessons_need_you"] {
            let mut now = fields.clone();
            now.as_object_mut().unwrap().remove(part);
            assert_eq!(notice(&now, &tasks), Some(wire(json!([]), &[part])));
        }

        let mut several = fields.clone();
        for part in ["releases", "me", "peers", "approvals"] {
            change(&mut several, part);
        }
        let parts = ["approvals", "me", "peers", "releases"];
        assert_eq!(notice(&several, &tasks), Some(wire(json!([]), &parts)));
        let rows = [task("2", "new"), task("3", "three")];
        let changes = json!([
            { "id": "2", "kind": "changed" },
            { "id": "3", "kind": "added" },
            { "id": "1", "kind": "removed" },
        ]);
        assert_eq!(notice(&several, &rows), Some(wire(changes.clone(), &parts)));
        let mut counted = fields.clone();
        counted["counts"]["tasks"] = json!(99);
        assert_eq!(notice(&counted, &rows), Some(wire(changes, &[])));

        let version = collection.version();
        assert_eq!(notice(&fields, &tasks), None);
        assert_eq!(collection.version(), version, "the same snapshot");
        for (part, key) in [
            ("counts", "tasks"),
            ("counts", "approvals"),
            ("feed_page", "version"),
            ("feed_page", "total"),
            ("feed_page", "limit"),
        ] {
            let mut now = fields.clone();
            now[part][key] = json!(99);
            let version = collection.version();
            assert_eq!(notice(&now, &tasks), None, "{part}.{key}");
            assert!(
                collection.version() > version,
                "its ETag covers {part}.{key}"
            );
        }
        // The live events that moved the watermark told of the rest.
        several["seq"] = json!(fields["seq"].as_u64().unwrap() + 1);
        assert_eq!(notice(&several, &rows), None);

        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A change no live event told of reaches the open pages as a notice with its part.
    #[tokio::test]
    async fn a_change_without_an_event_sends_its_part_to_the_open_pages() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let mut sent = s.tx.subscribe();
        // An event of the agent's start can come between two snapshots, which then send no
        // notice: change it again until one does.
        tokio::time::timeout(Duration::from_secs(30), async {
            for n in 0.. {
                s.page_state.refreshed().await;
                *s.release_cards.lock().unwrap() = vec![json!({ "repository": n })];
                s.page_state.refreshed().await;
                while let Ok(text) = sent.try_recv() {
                    let event: Value = serde_json::from_str(&text).unwrap();
                    if event["collection"] == "state" && event["parts"] == json!(["releases"]) {
                        assert_eq!(event["changes"], json!([]));
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a notice that names releases");
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// Events rebuild the page state on their own only while something follows it: with no page
    /// stream open and no recent read they leave it alone, a stream that opens catches it up,
    /// and from then on it follows them until the stream closes.
    #[tokio::test]
    async fn events_refresh_the_page_state_only_while_a_page_follows_it() {
        let root = tempfile::tempdir().unwrap();
        let (agent, server, _profile) = serve(root.path()).await;
        let s = server.shared.clone();
        let sent = || *s.event_seq.lock().unwrap();
        let shown = || {
            let page = s.page_state.peek().value.unwrap().unwrap();
            page.now.fields["seq"].as_u64().unwrap()
        };
        let unwatched = async || {
            *s.page_watchers.last_read.lock().unwrap() = None;
            // A refresh due from before that ends first.
            tokio::time::sleep(EVENT_REFRESH_GAP * 2).await;
            s.page_state.refreshed().await;
            let before = shown();
            for n in 0..5 {
                s.system("info", format!("unwatched {n}"));
            }
            tokio::time::sleep(EVENT_REFRESH_GAP * 3).await;
            assert_eq!(shown(), before, "nobody follows the state");
            assert!(sent() >= before + 5);
        };
        unwatched().await;

        let before = sent();
        let stream = events_stream(State(s.clone())).await.into_response();
        let mut body = stream.into_body().into_data_stream();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let chunk = futures_util::StreamExt::next(&mut body).await;
                let chunk = chunk.expect("the stream is open").unwrap();
                if String::from_utf8_lossy(&chunk).contains("event: opened") {
                    break;
                }
            }
        })
        .await
        .expect("the stream's opened");
        assert!(shown() >= before, "opening the stream caught the state up");
        s.system("info", "watched");
        let wanted = sent();
        tokio::time::timeout(Duration::from_secs(10), async {
            while shown() < wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an event refreshes the state a page follows");

        drop(body);
        unwatched().await;
        agent.shutdown().await;
        server.stopped().await.unwrap();
    }

    /// A page's live stream ends once its channels close rather than trying them again (#855),
    /// with the `reopen` that tells the page to open it again and reload what it shows (#1080);
    /// a page too slow to keep up gets that `reopen` at once, so it reads again what it missed
    /// (#3181).
    #[tokio::test]
    async fn the_live_stream_tells_a_slow_page_to_reopen_and_ends_when_its_channel_closes() {
        let reopen = "event: reopen\ndata: {\"type\":\"reopen\"}\n\n";
        let opened = "event: opened\ndata: {\"type\":\"opened\",\"seq\":7}\n\n";
        let (tx, rx) = broadcast::channel(2);
        for message in ["one", "two"] {
            tx.send(message.to_owned()).unwrap();
        }
        drop(tx);
        let chat = broadcast::channel(1).1;
        assert_eq!(
            sent_until_it_ends(live_events(rx, chat, 7, std::future::ready(true), ())).await,
            format!(": open\nretry: 3000\n\n{opened}data: one\n\ndata: two\n\n{reopen}")
        );

        let (tx, rx) = broadcast::channel(2);
        for message in ["one", "two", "three"] {
            tx.send(message.to_owned()).unwrap();
        }
        let chat = broadcast::channel(1);
        assert_eq!(
            sent_until_it_ends(live_events(rx, chat.1, 7, std::future::ready(true), ())).await,
            format!(": open\nretry: 3000\n\n{opened}{reopen}"),
            "missed one: reopen at once, though the channels are still open"
        );
        drop((tx, chat.0));

        let rx = broadcast::channel(1).1;
        let chat = broadcast::channel(1).1;
        assert_eq!(
            sent_until_it_ends(live_events(rx, chat, 7, std::future::ready(false), ())).await,
            format!(": open\nretry: 3000\n\n{reopen}"),
            "don't announce a watermark the snapshot can't cover"
        );
    }
}
