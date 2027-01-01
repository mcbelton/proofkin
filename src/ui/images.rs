//! Images sent with a message in the web UI's boxes (#1401): Run task, Chat, Develop and the
//! stand-in's Try it. A box's request carries them with its message, each as
//! `{"name": "shot.png", "data": "<base64>"}`, a full message's (see
//! [`crate::images::MAX_MESSAGE_REQUEST`]), checked as [`crate::images::check`] does. They go
//! only to the runner of the turn or task the message asks for (this agent's, or the one peer
//! that runs it: a squad's or `#any`'s member that takes them), and only when its provider's
//! model takes images; otherwise the message is refused, saying why, and can be sent without
//! them. `GET /api/images/takes` tells a box beforehand.
//!
//! The images of a task (Run task, Chat) and of a lead session's message (Develop) are kept
//! with it in the profile (see [`crate::images`]), and returned with it, each with a link
//! that serves it, with the type its content was checked to be, to the profile's own web UI
//! only (behind its sign-in). Try it keeps nothing, so it keeps no image either. The Plan
//! box's and From an idea's images, and a plan's steps', are in [`super::plan_images`].

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::develop::{Session, Sessions};
use crate::images::{ImageRef, Kind, LIMITS, MAX_IMAGE_BYTES, MAX_IMAGES, NewImage};
use crate::llm::{LlmTask, Provider};

/// The images of a message, refused (saying the limits) unless they keep to them: what is told
/// of them.
pub(super) fn checked(images: &[NewImage]) -> Result<Vec<ImageRef>, ApiError> {
    crate::images::check(images).map_err(|e| bad_request(format!("{e:#}")))
}

/// Why a message is refused for its images (`why`), and that it can be sent without them.
pub(super) fn refusal(why: impl std::fmt::Display) -> String {
    format!(
        "{why}. Send the message without its images, or choose a provider and model that take \
         them."
    )
}

/// A message refused for its images because of `why` (see [`refusal`]).
pub(super) fn refused(why: impl std::fmt::Display) -> ApiError {
    bad_request(refusal(why))
}

/// Lists `provider`'s models, if this agent hasn't yet: Copilot's list says which take images.
pub(super) async fn learn_models(s: &Shared, provider: Provider) {
    super::models::listed(s, &s.profile_now(), &[provider]).await;
}

/// Refuses images with a turn or task this agent runs with `provider` on `model` (none: its
/// default for the provider) unless that model takes them, as this agent's model lists say
/// (see [`learn_models`] and [`crate::llm::images::takes`]).
pub(super) fn here(s: &Shared, provider: Provider, model: Option<&str>) -> anyhow::Result<()> {
    crate::llm::images::peer_takes(
        "this agent",
        true,
        &s.agent.models(),
        &s.agent.listed(),
        provider,
        model,
    )
}

/// Refuses images with a turn of lead session `session` unless where its turns run takes
/// them: this agent's runner, or the peer that runs its turns.
pub(super) async fn session_takes(s: &Shared, session: &Session) -> anyhow::Result<()> {
    let model = session.model.as_deref();
    match &session.peer {
        Some(name) => {
            let peer = s
                .agent
                .peers()
                .into_iter()
                .find(|peer| &peer.name == name)
                .ok_or_else(|| anyhow::anyhow!("{name} isn't connected"))?;
            s.agent.takes_images(peer.id, session.provider, model)
        }
        None => {
            learn_models(s, session.provider).await;
            here(s, session.provider, model)
        }
    }
}

/// Refuses images with a task (Run task, Chat) for `provider` on `model` sent to `target`, as
/// those boxes name it: `local`, `auto` (a connected peer that serves the provider), `#squad`
/// (a member of the squad, or of `#any`) or a peer's endpoint id; unless where it would go
/// takes them. For `auto` and a squad, it is enough that one peer does: the task goes to it.
pub(super) async fn task_takes(
    s: &Shared,
    target: &str,
    provider: Provider,
    model: Option<&str>,
) -> anyhow::Result<()> {
    match target {
        "local" => {
            learn_models(s, provider).await;
            here(s, provider, model)
        }
        "auto" => {
            let mut why = None;
            for peer in s.agent.peers() {
                if !peer.capabilities.contains(&provider) {
                    continue;
                }
                match s.agent.takes_images(peer.id, provider, model) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        why.get_or_insert(e);
                    }
                }
            }
            Err(why.unwrap_or_else(|| anyhow::anyhow!("no connected peer serves {provider}")))
        }
        squad if squad.starts_with('#') => {
            let squads = s.agent.squads(&s.info.profile);
            let mut task = LlmTask::new(provider, "");
            task.model = model.map(str::to_owned);
            crate::plan::squad_choice_with(
                &s.agent,
                &squads,
                &squad[1..],
                &task,
                &Default::default(),
                true,
            )
            .map(drop)
        }
        id => {
            let peer = s
                .agent
                .peers()
                .into_iter()
                .find(|p| p.id.to_string() == id)
                .ok_or_else(|| anyhow::anyhow!("that peer is not connected"))?;
            s.agent.takes_images(peer.id, provider, model)
        }
    }
}

/// Refuses images with a question the stand-in's Try it asks unless the model that answers
/// for the stand-in takes them (it runs on this agent).
pub(super) async fn standin_takes(s: &Shared) -> anyhow::Result<()> {
    let profile = s.profile_now();
    let standin = crate::standin::StandIn::load(&profile.standin_path())?;
    let answerer = standin.answerer(&profile)?;
    learn_models(s, answerer.provider).await;
    here(s, answerer.provider, answerer.model.as_deref())
}

#[derive(Deserialize)]
pub(super) struct TakesQuery {
    /// A lead session (Develop).
    #[serde(default)]
    session: Option<String>,
    /// The stand-in's Try it.
    #[serde(default)]
    standin: bool,
    /// Run task and Chat: where the task goes, its provider and model.
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    provider: Option<Provider>,
    #[serde(default)]
    model: Option<String>,
}

/// `GET /api/images/takes?session=…`, `?standin=true` or `?target=…&provider=…&model=…`:
/// whether images can go with a message of that box as it is now set (`takes`), and if not
/// why (`reason`); and the limits images keep to.
pub(super) async fn takes(
    State(s): State<AppState>,
    Query(query): Query<TakesQuery>,
) -> Result<Json<Value>, ApiError> {
    let model = query
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    let answer = if let Some(id) = &query.session {
        session_takes(&s, &super::develop::find_session(&s, id)?).await
    } else if query.standin {
        standin_takes(&s).await
    } else {
        let (Some(target), Some(provider)) = (query.target.as_deref(), query.provider) else {
            return Err(bad_request(
                "name a lead session, the stand-in, or a task's target and provider",
            ));
        };
        task_takes(&s, target, provider, model).await
    };
    Ok(Json(json!({
        "takes": answer.is_ok(),
        "reason": answer.err().map(|e| format!("{e:#}")),
        "limits": {
            "images": MAX_IMAGES,
            "image_bytes": MAX_IMAGE_BYTES,
            "types": ["image/png", "image/jpeg", "image/gif", "image/webp"],
            "text": LIMITS,
        },
    })))
}

/// `GET /api/tasks/{id}/images/{n}`: image `n` (from 0) sent with task `id` (Run task, Chat).
pub(super) async fn task_image(
    State(s): State<AppState>,
    Path((id, at)): Path<(u64, usize)>,
) -> Result<Response, ApiError> {
    serve(s.info.profile.task_images().read(&id.to_string(), at))
}

/// `GET /api/develop/sessions/{id}/messages/{message}/images/{n}`: image `n` (from 0) sent with
/// message `message` (from 0) of lead session `id`.
pub(super) async fn develop_image(
    State(s): State<AppState>,
    Path((id, message, at)): Path<(String, usize, usize)>,
) -> Result<Response, ApiError> {
    super::develop::find_session(&s, &id)?;
    let store = Sessions::of(&s.info.profile)
        .images(&id)
        .map_err(|_| no_image())?;
    serve(store.read(&message.to_string(), at))
}

pub(super) fn no_image() -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "there is no such image" })),
    )
}

/// An image kept with a message, as read (see [`crate::images::ImageStore::read`]), served as
/// the type its content is, which the page shows as it is (a thumbnail or full size), never
/// sniffed as another, cached only by the owner's browser.
pub(super) fn serve(
    read: anyhow::Result<Option<(ImageRef, Vec<u8>)>>,
) -> Result<Response, ApiError> {
    let (_, data) = read.map_err(internal)?.ok_or_else(no_image)?;
    let kind = Kind::of(&data).ok_or_else(|| internal("a kept image isn't an image"))?;
    Ok((
        [
            (header::CONTENT_TYPE, kind.media_type()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, max-age=3600"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
        ],
        data,
    )
        .into_response())
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::Result;
    use async_trait::async_trait;
    use axum::http::header;
    use serde_json::{Value, json};

    use super::super::develop::tests::{git, trusted};
    use super::super::{TaskView, UiInfo, UiServer, start};
    use crate::agent::{Agent, AgentConfig, Network};
    use crate::audit::AuditLog;
    use crate::images::tests::png;
    use crate::llm::copilot::fake_cli::{FakeCli, Sent};
    use crate::llm::{Access, Executor, LlmTask, Provider, Ran, TaskContext};
    use crate::models::Offered;
    use crate::profile::Profile;
    use crate::shares::{DATA_SHARE, ShareStore};
    use crate::trust::TrustedPeer;

    /// A Copilot model as Copilot lists it, saying whether it takes images.
    pub(crate) fn model(id: &str, vision: bool) -> Offered {
        Offered {
            id: id.into(),
            vision: Some(vision),
            ..Offered::default()
        }
    }

    /// A screenshot of 3 MB, past a request's default limit, as a box sends it.
    pub(crate) fn screenshot() -> (Vec<u8>, Value) {
        let data = png(3 * 1024 * 1024);
        let sent = json!({
            "name": "C:\\Users\\ada\\Pictures\\screen.png",
            "data": data_encoding::BASE64.encode(&data),
        });
        (data, sent)
    }

    /// A model that records the tasks it is given, and says how many images each had.
    #[derive(Default)]
    pub(crate) struct Recorder {
        pub(crate) got: Mutex<Vec<LlmTask>>,
    }

    #[async_trait]
    impl Executor for Recorder {
        fn providers(&self) -> Vec<Provider> {
            vec![Provider::Copilot]
        }

        async fn execute(&self, task: &LlmTask, _: &TaskContext) -> Result<Ran> {
            self.got.lock().unwrap().push(task.clone());
            Ok(Ran::new(
                format!("I was given {} images", task.images.len()),
                None,
            ))
        }
    }

    /// The owner's agent and its web UI, sharing Git folder `app`, whose own model is Copilot
    /// through a fake CLI that lists `sees`, which takes images, and `blind`, which doesn't.
    pub(crate) struct Boss {
        _root: tempfile::TempDir,
        pub(crate) agent: Agent,
        pub(crate) server: UiServer,
        /// What each message its fake CLI got attached.
        pub(crate) sent: Sent,
    }

    /// A peer of the boss's, allowed to run its tasks in its `data` folder, whose Copilot
    /// lists `offered`.
    pub(crate) struct Peer {
        _root: tempfile::TempDir,
        _events: tokio::sync::mpsc::UnboundedReceiver<crate::agent::Event>,
        pub(crate) agent: Agent,
        pub(crate) audit: std::path::PathBuf,
    }

    pub(crate) async fn boss() -> Boss {
        boss_with(None).await
    }

    /// [`boss`], its own model `own` when given.
    pub(crate) async fn boss_with(own: Option<Arc<dyn Executor>>) -> Boss {
        let root = tempfile::tempdir().unwrap();
        let share = root.path().join("app");
        std::fs::create_dir(&share).unwrap();
        std::fs::write(share.join("README.md"), "# App\n").unwrap();
        git(&share, &["init", "-q"]);
        git(&share, &["add", "-A"]);
        git(&share, &["commit", "-q", "-m", "first"]);
        let profile = Profile::open_in(root.path(), "boss").unwrap();
        let mut config = AgentConfig::new("boss", profile.identity().unwrap());
        config.network = Network::Local;
        config.bind = Some("127.0.0.1:0".parse().unwrap());
        config.shares.add("app", &share, Access::ReadOnly).unwrap();
        let (agent, events) = Agent::bind(config).await.unwrap();
        let models = vec![model("sees", true), model("blind", false)];
        agent.set_offers(Provider::Copilot, models.clone());
        let (executor, sent) = FakeCli::start(root.path().to_path_buf(), false, models).executor();
        let server = start(
            agent.clone(),
            events,
            UiInfo {
                profile,
                network: Network::Local,
                serving: false,
                access: Access::Full,
                workspace: root.path().to_path_buf(),
                providers: vec![Provider::Copilot],
                accounts: Vec::new(),
                workers: None,
            },
            Some(own.unwrap_or(executor)),
            "127.0.0.1:0".parse().unwrap(),
        )
        .await
        .unwrap();
        Boss {
            _root: root,
            agent,
            server,
            sent,
        }
    }

    impl Boss {
        /// Connects peer `name`, which runs Copilot with `executor` and lists `offered`.
        pub(crate) async fn peer(
            &self,
            name: &str,
            executor: Arc<dyn Executor>,
            offered: Vec<Offered>,
        ) -> Peer {
            self.peer_with(name, executor, offered, Access::ReadOnly)
                .await
        }

        /// [`Self::peer`], with `access` to its `data` folder.
        pub(crate) async fn peer_with(
            &self,
            name: &str,
            executor: Arc<dyn Executor>,
            offered: Vec<Offered>,
            access: Access,
        ) -> Peer {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("data");
            std::fs::create_dir(&data).unwrap();
            let audit = root.path().join("audit.jsonl");
            let mut config = AgentConfig::new(name, iroh::SecretKey::generate());
            config.network = Network::Local;
            config.bind = Some("127.0.0.1:0".parse().unwrap());
            config.shares = ShareStore::with_data(data);
            config.shares.shares[0].max_access = access;
            config.worktrees_dir = root.path().join("worktrees");
            config.executor = Some(executor);
            config.audit = Some(Arc::new(AuditLog::new(audit.clone())));
            config.trust.allow(TrustedPeer {
                access,
                ..trusted("boss", self.agent.id(), vec![DATA_SHARE.to_owned()])
            });
            let (agent, events) = Agent::bind(config).await.unwrap();
            agent.set_offers(Provider::Copilot, offered);
            self.agent.allow(trusted(name, agent.id(), Vec::new()));
            self.agent.connect(agent.addr()).await.unwrap();
            tokio::time::timeout(Duration::from_secs(30), async {
                while !self
                    .agent
                    .peers()
                    .iter()
                    .any(|peer| peer.name == name && !peer.offers.is_empty())
                {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the peer connects, with its models");
            Peer {
                _root: root,
                _events: events,
                agent,
                audit,
            }
        }

        fn url(&self, path: &str) -> String {
            let port = self
                .server
                .shared
                .port
                .load(std::sync::atomic::Ordering::Relaxed);
            format!("http://127.0.0.1:{port}{path}")
        }

        fn client() -> reqwest::Client {
            crate::workiq::client::http_client_builder(Duration::from_secs(60))
                .unwrap()
                .no_proxy()
                .build()
                .unwrap()
        }

        /// The web UI's answer to `method` `path` with `body`, as the page sends it: its
        /// status and JSON.
        pub(crate) async fn call(
            &self,
            method: reqwest::Method,
            path: &str,
            body: Value,
        ) -> (u16, Value) {
            let mut request = Self::client()
                .request(method, self.url(path))
                .bearer_auth(&self.server.shared.token);
            if !body.is_null() {
                request = request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.to_string());
            }
            let reply = request.send().await.unwrap();
            let status = reply.status().as_u16();
            let text = reply.text().await.unwrap();
            (status, serde_json::from_str(&text).unwrap_or(json!(text)))
        }

        pub(crate) async fn post(&self, path: &str, body: Value) -> (u16, Value) {
            self.call(reqwest::Method::POST, path, body).await
        }

        pub(crate) async fn get(&self, path: &str) -> (u16, Value) {
            self.call(reqwest::Method::GET, path, Value::Null).await
        }

        /// The image at `url`, as the page reads it (with its token, or not): its status,
        /// type, `nosniff` and bytes.
        pub(crate) async fn image(&self, url: &str, token: bool) -> (u16, String, String, Vec<u8>) {
            let mut request = Self::client().get(self.url(url));
            if token {
                request = request.bearer_auth(&self.server.shared.token);
            }
            let reply = request.send().await.unwrap();
            let header = |name| {
                reply
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned()
            };
            let kind = header(header::CONTENT_TYPE);
            let sniff = header(header::X_CONTENT_TYPE_OPTIONS);
            let status = reply.status().as_u16();
            (status, kind, sniff, reply.bytes().await.unwrap().to_vec())
        }

        /// Lead session `id` once its lead has answered and it has `n` messages.
        async fn session(&self, id: &str, n: usize) -> Value {
            for _ in 0..600 {
                let (_, session) = self.get(&format!("/api/develop/sessions/{id}")).await;
                if session["messages"].as_array().is_some_and(|m| m.len() >= n)
                    && session["turn"].is_null()
                {
                    return session;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("session {id} never had {n} messages");
        }

        /// Task `id` once it has finished.
        async fn finished(&self, id: u64) -> TaskView {
            for _ in 0..600 {
                let tasks = self.server.shared.tasks.lock().unwrap().clone();
                if let Some(task) = tasks.into_iter().find(|t| t.id == id)
                    && task.status != "running"
                {
                    return task;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("task {id} never finished");
        }

        /// A lead session in folder `app`, run by this agent's Copilot on `model`.
        async fn lead_session(&self, model: &str) -> String {
            let (status, made) = self
                .post(
                    "/api/develop/sessions",
                    json!({ "folder": "app", "provider": "copilot", "model": model }),
                )
                .await;
            assert_eq!(status, 200, "{made}");
            made["id"].as_str().unwrap().to_owned()
        }
    }

    /// The one attachment of the last message the fake CLI `sent` got: its name, what its file
    /// held while the model ran, and whether that file was in a temp folder.
    fn attached(sent: &Sent) -> (Value, Value, bool) {
        let sent = sent.lock().unwrap();
        let last = sent.last().expect("the CLI got a message");
        assert_eq!(last.len(), 1, "one attachment: {last:?}");
        let attachment = &last[0]["attachment"];
        assert_eq!(attachment["type"], "file");
        let path = attachment["path"].as_str().unwrap();
        (
            attachment["displayName"].clone(),
            last[0]["held"].clone(),
            path.contains(crate::llm::policy::TEMP_DIR),
        )
    }

    /// #1401: an image sent in Develop, in the request its box sends (`POST
    /// /api/develop/sessions/{id}/messages` with `{"text", "images": [{"name", "data"}]}`,
    /// larger than a request's default limit), is kept with the owner's message and reaches
    /// the lead's runner, this agent's Copilot, as a file attachment (the CLI's
    /// `--attachment`), and the lead's answer in the conversation refers to it. It is served
    /// to the profile's own web UI only, as its type. A second peer gets nothing of it. A
    /// session on a model without image support is told so and refuses the message, keeping
    /// nothing, until it is sent without them.
    #[tokio::test]
    async fn an_image_sent_in_develop_reaches_the_leads_runner_and_its_answer_refers_to_it() {
        let boss = boss().await;
        let other = Arc::new(Recorder::default());
        let peer = boss
            .peer("other", other.clone(), vec![model("sees", true)])
            .await;
        let id = boss.lead_session("sees").await;
        let (_, takes) = boss.get(&format!("/api/images/takes?session={id}")).await;
        assert_eq!(takes["takes"], true, "{takes}");
        assert_eq!(takes["limits"]["images"], 5);

        let (data, image) = screenshot();
        let hash = crate::evidence::sha256_hex(&data);
        let (status, asked) = boss
            .post(
                &format!("/api/develop/sessions/{id}/messages"),
                json!({ "text": "What is wrong on this screen?", "images": [image] }),
            )
            .await;
        assert_eq!(status, 200, "{asked}");
        let url = format!("/api/develop/sessions/{id}/messages/0/images/0");
        assert_eq!(
            asked["messages"][0]["images"],
            json!([{
                "name": "screen.png",
                "media_type": "image/png",
                "size": data.len(),
                "sha256": hash,
                "url": url,
            }])
        );
        let session = boss.session(&id, 2).await;
        let answer = session["messages"][1]["text"].as_str().unwrap();
        assert!(
            answer.contains(&format!("screen.png (sha256 {hash})")),
            "the lead's answer refers to the image: {answer}"
        );
        let (name, held, in_temp) = attached(&boss.sent);
        assert_eq!((name, held), (json!("screen.png"), json!(hash)));
        assert!(in_temp, "in its run's temp folder");
        assert_eq!(session["messages"][0]["images"][0]["url"], url.as_str());

        let (status, kind, sniff, served) = boss.image(&url, true).await;
        assert_eq!(
            (status, kind.as_str(), sniff.as_str()),
            (200, "image/png", "nosniff")
        );
        assert!(served == data, "served as it was sent");
        assert_eq!(boss.image(&url, false).await.0, 401, "the owner's UI only");
        let (status, _, _, _) = boss
            .image(
                &format!("/api/develop/sessions/{id}/messages/0/images/1"),
                true,
            )
            .await;
        assert_eq!(status, 404);

        // The second peer got nothing of it.
        assert!(other.got.lock().unwrap().is_empty());
        assert!(
            AuditLog::read(&peer.audit, 10)
                .unwrap_or_default()
                .is_empty()
        );

        // A model without image support: told so, and refused until sent without them.
        let blind = boss.lead_session("blind").await;
        let (_, takes) = boss
            .get(&format!("/api/images/takes?session={blind}"))
            .await;
        assert_eq!(takes["takes"], false);
        let why = "this agent can't take images: blind doesn't take images";
        assert_eq!(takes["reason"], why);
        let (_, image) = screenshot();
        let path = format!("/api/develop/sessions/{blind}/messages");
        let (status, refused) = boss
            .post(&path, json!({ "text": "And this one?", "images": [image] }))
            .await;
        assert_eq!(status, 400);
        let error = refused["error"].as_str().unwrap();
        assert!(
            error.starts_with(why) && error.contains("Send the message without its images"),
            "{error}"
        );
        let (_, kept) = boss.get(&format!("/api/develop/sessions/{blind}")).await;
        assert_eq!(kept["messages"], json!([]), "nothing is kept");
        let store = crate::develop::Sessions::of(&boss.server.shared.info.profile);
        assert!(store.images(&blind).unwrap().messages().unwrap().is_empty());
        let (status, asked) = boss.post(&path, json!({ "text": "And this one?" })).await;
        assert_eq!(status, 200, "{asked}");
        let session = boss.session(&blind, 2).await;
        assert_eq!(session["messages"][1]["text"], "done");
        assert!(boss.sent.lock().unwrap().last().unwrap().is_empty());
        peer.agent.shutdown().await;
        boss.agent.shutdown().await;
    }

    /// #1401: an image sent with Run task (`POST /api/tasks` with `{"provider", "prompt",
    /// "target": "#any", "model", "images": [{"name", "data"}]}`) is kept with the task and goes
    /// only to the member of `#any` whose model takes it, reaching its Copilot as a file
    /// attachment, and its answer refers to it; the other member gets nothing of it. Sent to
    /// that other peer, whose model doesn't take images, the task is refused, keeping nothing,
    /// until it is sent without them.
    #[tokio::test]
    async fn a_run_task_image_goes_only_to_the_peer_whose_model_takes_it() {
        let boss = boss().await;
        let root = tempfile::tempdir().unwrap();
        let (seer, seen) =
            FakeCli::start(root.path().to_path_buf(), false, vec![model("sees", true)]).executor();
        let seer = boss.peer("seer", seer, vec![model("sees", true)]).await;
        let other = Arc::new(Recorder::default());
        let blind = boss
            .peer("blind", other.clone(), vec![model("sees", false)])
            .await;
        let takes = |target: String| {
            let boss = &boss;
            async move {
                boss.get(&format!(
                    "/api/images/takes?target={target}&provider=copilot&model=sees"
                ))
                .await
                .1
            }
        };
        assert_eq!(takes("%23any".into()).await["takes"], true);
        let to_blind = takes(blind.agent.id().to_string()).await;
        let why = "blind can't take images: sees doesn't take images";
        assert_eq!(
            (&to_blind["takes"], &to_blind["reason"]),
            (&json!(false), &json!(why))
        );

        let (data, image) = screenshot();
        let hash = crate::evidence::sha256_hex(&data);
        let task = |target: String, images: Value| {
            json!({
                "provider": "copilot",
                "prompt": "What is wrong on this screen?",
                "target": target,
                "model": "sees",
                "images": images,
            })
        };
        let (status, view) = boss
            .post("/api/tasks", task("#any".into(), json!([image])))
            .await;
        assert_eq!(status, 200, "{view}");
        assert_eq!(view["target"], "seer");
        let id = view["id"].as_u64().unwrap();
        let url = format!("/api/tasks/{id}/images/0");
        assert_eq!(view["images"][0]["url"], url.as_str());
        assert_eq!(view["images"][0]["name"], "screen.png");
        let done = boss.finished(id).await;
        assert_eq!(done.status, "done", "{:?}", done.output);
        let output = done.output.unwrap();
        assert!(
            output.contains(&format!("screen.png (sha256 {hash})")),
            "the answer refers to the image: {output}"
        );
        let (name, held, in_temp) = attached(&seen);
        assert_eq!((name, held), (json!("screen.png"), json!(hash)));
        assert!(in_temp, "in its run's temp folder");
        assert!(
            other.got.lock().unwrap().is_empty(),
            "the other peer got nothing"
        );
        let audited = AuditLog::read(&seer.audit, 10).unwrap();
        assert_eq!(audited[0].images[0].sha256, hash, "named in its audit");
        let (status, kind, _, served) = boss.image(&url, true).await;
        assert_eq!((status, kind.as_str()), (200, "image/png"));
        assert!(served == data);

        // To the peer whose model doesn't take images: refused until sent without them.
        let (_, image) = screenshot();
        let target = blind.agent.id().to_string();
        let (status, refused) = boss
            .post("/api/tasks", task(target.clone(), json!([image])))
            .await;
        assert_eq!(status, 400);
        let error = refused["error"].as_str().unwrap();
        assert!(
            error.starts_with(why) && error.contains("Send the message without its images"),
            "{error}"
        );
        let kept = boss.server.shared.info.profile.task_images();
        assert_eq!(
            kept.messages().unwrap(),
            [id.to_string()],
            "nothing more kept"
        );
        let (status, view) = boss.post("/api/tasks", task(target, json!([]))).await;
        assert_eq!(status, 200, "{view}");
        let done = boss.finished(view["id"].as_u64().unwrap()).await;
        assert!(done.images.is_empty());
        assert!(done.output.unwrap().contains("I was given 0 images"));
        let got = other.got.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert!(got[0].images.is_empty(), "it got no image");
        seer.agent.shutdown().await;
        blind.agent.shutdown().await;
        boss.agent.shutdown().await;
    }
}
