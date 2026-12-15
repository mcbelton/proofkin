//! The restore window of cleared tasks (#2672): the plans and tasks `DELETE /api/tasks` clears
//! wait here, with their images, for [`UNDO_MS`], in case the owner undoes it
//! (`POST /api/tasks/restore`); then they are gone, and their images removed. They wait in
//! memory only: a restart ends the window early, as the tasks kept across it are those of
//! Tasks, and the images of the others go (see [`super::forget_images_of_others`]).

use super::*;

/// How long cleared tasks can be brought back: as long as a deleted chat conversation can.
pub(super) const UNDO_MS: u64 = crate::develop::UNDO_MS;

/// The tasks cleared less than [`UNDO_MS`] ago, by the clearing that let them go.
#[derive(Default)]
pub(super) struct ClearedTasks {
    batches: Vec<Batch>,
    next: u64,
}

/// What one clearing let go.
struct Batch {
    id: u64,
    /// When, in ms since the Unix epoch.
    at: u64,
    tasks: Vec<TaskView>,
    /// The keys of their images (see `gone_images` in [`super::tasks`]), removed once the
    /// window ends.
    images: Vec<String>,
}

impl Batch {
    fn restorable(&self, now_ms: u64) -> bool {
        now_ms < self.at.saturating_add(UNDO_MS)
    }
}

impl ClearedTasks {
    /// Keeps `tasks`, cleared at `now_ms` with their images `images`, for [`UNDO_MS`]: the id
    /// that brings them back (see [`ClearedTasks::take`]), and the images of those cleared
    /// longer ago, to remove now.
    pub(super) fn keep(
        &mut self,
        tasks: Vec<TaskView>,
        images: Vec<String>,
        now_ms: u64,
    ) -> (u64, Vec<String>) {
        let expired = self.expire(now_ms);
        self.next += 1;
        self.batches.push(Batch {
            id: self.next,
            at: now_ms,
            tasks,
            images,
        });
        (self.next, expired)
    }

    /// The tasks clearing `id` let go, if it was less than [`UNDO_MS`] before `now_ms`: they
    /// leave the window, their images kept. None once its time is up.
    pub(super) fn take(&mut self, id: u64, now_ms: u64) -> Option<Vec<TaskView>> {
        let at = self
            .batches
            .iter()
            .position(|b| b.id == id && b.restorable(now_ms))?;
        Some(self.batches.remove(at).tasks)
    }

    /// Lets go of the clearings whose time is up at `now_ms`: the keys of their images, to
    /// remove.
    pub(super) fn expire(&mut self, now_ms: u64) -> Vec<String> {
        let (kept, gone): (Vec<Batch>, Vec<Batch>) = std::mem::take(&mut self.batches)
            .into_iter()
            .partition(|b| b.restorable(now_ms));
        self.batches = kept;
        gone.into_iter().flat_map(|b| b.images).collect()
    }
}

/// Puts `back`, cleared tasks, where they were in `tasks`, by their ids (those still there
/// stay as they are): the ids put back.
pub(super) fn put_back(tasks: &mut Vec<TaskView>, back: Vec<TaskView>) -> Vec<u64> {
    let mut ids = Vec::new();
    for task in back {
        if tasks.iter().any(|t| t.id == task.id) {
            continue;
        }
        let at = tasks
            .iter()
            .position(|t| t.id > task.id)
            .unwrap_or(tasks.len());
        ids.push(task.id);
        tasks.insert(at, task);
    }
    ids
}

/// The time now, in ms since the Unix epoch.
pub(super) fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or(u64::MAX)
}

/// Removes the images of the clearings whose time is up at `now_ms`.
pub(super) fn expire(s: &Shared, now_ms: u64) {
    let images = s.cleared.lock().unwrap().expire(now_ms);
    forget_images(&s.info.profile.task_images(), &images);
}

/// Removes the images of the clearing made now once its time is up.
pub(super) fn expire_later(s: &AppState) {
    let shared = Arc::downgrade(s);
    tokio::spawn(async move {
        // A second more: the clock that times the window may run a little behind the timer.
        tokio::time::sleep(Duration::from_millis(UNDO_MS + 1_000)).await;
        if let Some(s) = shared.upgrade() {
            expire(&s, now());
        }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreBody {
    cleared: u64,
}

/// `POST /api/tasks/restore` with `{"cleared": ID}`: puts back the plans and tasks clearing
/// `ID` let go (its `undo.cleared`), if it was less than [`UNDO_MS`] ago, where they were,
/// with their images. Its time up, they are gone: 404.
pub(super) async fn restore(
    State(s): State<AppState>,
    Json(body): Json<RestoreBody>,
) -> Result<Json<Value>, ApiError> {
    let Some(back) = s.cleared.lock().unwrap().take(body.cleared, now()) else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": format!(
                    "these tasks can't be brought back: cleared tasks can be for {} minutes",
                    UNDO_MS / 60_000
                ),
            })),
        ));
    };
    let (restored, tasks) = {
        let mut tasks = s.tasks.lock().unwrap();
        let restored = put_back(&mut tasks, back);
        s.send(json!({ "type": "tasks", "tasks": tasks.as_slice() }));
        (restored, tasks.clone())
    };
    s.unsaved.notify_one();
    Ok(Json(json!({ "restored": restored, "tasks": tasks })))
}

#[cfg(test)]
mod tests {
    use super::super::tests::task;
    use super::*;

    fn ids(tasks: &[TaskView]) -> Vec<u64> {
        tasks.iter().map(|t| t.id).collect()
    }

    /// #2672: cleared tasks can be brought back for UNDO_MS, each clearing by its own id, and
    /// only once; after that they are gone, and their images are let go with them.
    #[test]
    fn cleared_tasks_come_back_within_the_window_and_are_gone_after_it() {
        let mut cleared = ClearedTasks::default();
        let (first, expired) = cleared.keep(vec![task(4, "done", None)], vec!["4".into()], 100);
        assert!(expired.is_empty());
        let (second, _) = cleared.keep(
            vec![task(8, "done", Some(30)), task(9, "skipped", Some(30))],
            vec!["8".into(), "30".into(), "9".into()],
            200,
        );
        assert_ne!(first, second);

        let back = cleared.take(second, 200 + UNDO_MS - 1).unwrap();
        assert_eq!(ids(&back), [8, 9]);
        assert!(cleared.take(second, 201).is_none(), "brought back once");

        assert!(
            cleared.take(first, 100 + UNDO_MS).is_none(),
            "its time is up"
        );
        assert_eq!(cleared.expire(100 + UNDO_MS), ["4"]);
        assert!(cleared.expire(u64::MAX).is_empty(), "let go once");

        // A clearing after another's time is up lets that one's images go.
        cleared.keep(vec![task(11, "done", None)], vec!["11".into()], 300);
        let (_, expired) = cleared.keep(Vec::new(), Vec::new(), 300 + UNDO_MS);
        assert_eq!(expired, ["11"]);
    }

    /// Tasks brought back go where they were, by their ids, around those added since; one
    /// that is there already stays as it is.
    #[test]
    fn tasks_brought_back_go_where_they_were() {
        let mut tasks = vec![task(1, "running", None), task(5, "done", None)];
        let back = vec![
            task(2, "done", Some(3)),
            task(3, "done", Some(3)),
            task(5, "failed", None),
            task(7, "done", None),
        ];
        assert_eq!(put_back(&mut tasks, back), [2, 3, 7]);
        assert_eq!(ids(&tasks), [1, 2, 3, 5, 7]);
        assert_eq!(tasks[3].status, "done");
    }

    /// #2672: clearing tasks through the API answers how to bring them back, and keeps their
    /// images meanwhile; `POST /api/tasks/restore` puts them back, once. Once the window ends
    /// their images go, and bringing them back answers 404.
    #[tokio::test]
    async fn the_api_brings_cleared_tasks_back_until_their_window_ends() {
        use crate::agent::AgentConfig;
        use crate::images::{NewImage, tests::png};
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "owner").unwrap();
        let mut config = AgentConfig::new("owner", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        let (agent, events) = Agent::bind(config).await.unwrap();
        let info = UiInfo {
            profile,
            network: Network::Local,
            serving: false,
            access: Access::Full,
            workspace: root.path().to_path_buf(),
            providers: Vec::new(),
            accounts: Vec::new(),
            workers: None,
        };
        let server = start(
            agent.clone(),
            events,
            info,
            None,
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        let s = server.shared.clone();
        s.tasks.lock().unwrap().extend([
            task(1, "running", None),
            task(2, "done", None),
            task(3, "done", None),
        ]);
        let images = s.info.profile.task_images();
        images
            .save("2", &[NewImage::new("shot.png", png(16))])
            .unwrap();
        let clear = || clear_tasks(State(s.clone()), Bytes::from_static(br#"{"tasks":[2]}"#));
        let restore_it = |cleared: u64| restore(State(s.clone()), Json(RestoreBody { cleared }));
        let listed = || ids(&s.tasks.lock().unwrap());

        let Json(cleared) = clear().await.unwrap();
        assert_eq!(cleared["cleared"], 1);
        assert_eq!(cleared["undo"]["undo_ms"], UNDO_MS);
        assert_eq!(listed(), [1, 3]);
        assert_eq!(
            images.messages().unwrap(),
            ["2"],
            "kept while it can come back"
        );
        let id = cleared["undo"]["cleared"].as_u64().unwrap();
        let Json(back) = restore_it(id).await.unwrap();
        assert_eq!(back["restored"], json!([2]));
        assert_eq!(listed(), [1, 2, 3]);
        let (status, _) = restore_it(id).await.unwrap_err();
        assert_eq!(status, StatusCode::NOT_FOUND, "brought back once");

        let Json(cleared) = clear().await.unwrap();
        let id = cleared["undo"]["cleared"].as_u64().unwrap();
        expire(&s, now() + UNDO_MS);
        assert!(
            images.messages().unwrap().is_empty(),
            "its images go with its window"
        );
        let (status, Json(gone)) = restore_it(id).await.unwrap_err();
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            gone["error"],
            "these tasks can't be brought back: cleared tasks can be for 10 minutes"
        );
        assert_eq!(listed(), [1, 3]);

        // With nothing left to clear, there is nothing to undo.
        let Json(all) = clear_tasks(State(s.clone()), Bytes::new()).await.unwrap();
        assert_eq!(all["cleared"], 1);
        assert_eq!(listed(), [1]);
        let Json(none) = clear_tasks(State(s.clone()), Bytes::new()).await.unwrap();
        assert_eq!(none["cleared"], 0);
        assert_eq!(none["undo"], Value::Null);
        drop(server);
        agent.shutdown().await;
    }
}
