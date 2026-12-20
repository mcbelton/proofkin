//! The web UI's API for a Factory release's work (#3049): what it did in a time window, its
//! time-saved baselines, and the comparable work done without it the owner measures one from.
//! Behind the web UI's token, like the rest of the factory's API.
//!
//! - `GET /api/factory/agents/{name}/releases/{version}/work?since=|from=&to=`: its
//!   [`work::Metrics`], unknowns as null with each count's evidence refs.
//! - `GET|PUT|DELETE /api/factory/agents/{name}/releases/{version}/baselines`: its baselines;
//!   `PUT {skill?, duration_ms}` enters one, `PUT {skill?, tasks: [{run, step}]}` measures
//!   one, `DELETE ?skill=` clears one.
//! - `GET /api/factory/agents/{name}/comparable?skill=&since=`: the comparable work of the
//!   agent, newest first, with its median.

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};

use super::releases::{known, refused};
use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::factory::baselines;
use crate::factory::store::FactoryStore;
use crate::factory::work::{self, ReleaseRef, Window};
use crate::factory::work_view::{self, Ask, BaselinesView};
use crate::profile::Profile;

/// A time window as a query names it, as `proofkin factory work` does.
#[derive(Debug, Default, Deserialize)]
pub(super) struct WindowQuery {
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
    /// For comparable work: only that of this skill.
    #[serde(default)]
    skill: Option<String>,
}

impl WindowQuery {
    fn window(&self, default_since: &str) -> Result<Window, ApiError> {
        work_view::window_of(
            self.since.as_deref(),
            self.from.as_deref(),
            self.to.as_deref(),
            default_since,
            Utc::now(),
        )
        .map_err(refused)
    }
}

/// The profile, and release `version` of agent `name` once both are known.
fn release_of(s: &Shared, name: &str, version: &str) -> Result<(Profile, ReleaseRef), ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    known(&store, name)?;
    let release = work_view::release_of(&store, name, Some(version)).map_err(refused)?;
    Ok((profile, release))
}

fn view(found: BaselinesView) -> Result<Json<Value>, ApiError> {
    Ok(Json(serde_json::to_value(found).map_err(internal)?))
}

pub(super) async fn get_work(
    State(s): State<AppState>,
    Path((name, version)): Path<(String, String)>,
    Query(query): Query<WindowQuery>,
) -> Result<Json<Value>, ApiError> {
    let (profile, release) = release_of(&s, &name, &version)?;
    let window = query.window(work_view::DEFAULT_SINCE)?;
    let store = FactoryStore::of(&profile);
    // Baselines that can't be read are null; the work's gaps say why, and the rest still shows.
    let baselines = work_view::baselines_of(&store, &release).ok();
    let found = tokio::task::spawn_blocking(move || work::of(&profile, &release, window))
        .await
        .map_err(internal)?;
    let mut answer = serde_json::to_value(found).map_err(internal)?;
    answer["baselines"] = serde_json::to_value(baselines).map_err(internal)?;
    Ok(Json(answer))
}

pub(super) async fn get_baselines(
    State(s): State<AppState>,
    Path((name, version)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (profile, release) = release_of(&s, &name, &version)?;
    view(work_view::baselines_of(&FactoryStore::of(&profile), &release).map_err(refused)?)
}

/// A task picked for a measured baseline.
#[derive(Debug, Deserialize)]
pub(super) struct TaskBody {
    run: String,
    step: String,
}

/// A baseline as the owner sets it: entered, or measured from tasks they picked.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BaselineBody {
    #[serde(default)]
    skill: Option<String>,
    #[serde(default)]
    duration_ms: Option<u64>,
    #[serde(default)]
    tasks: Option<Vec<TaskBody>>,
}

pub(super) async fn set_baseline(
    State(s): State<AppState>,
    Path((name, version)): Path<(String, String)>,
    Json(body): Json<BaselineBody>,
) -> Result<Json<Value>, ApiError> {
    let (profile, release) = release_of(&s, &name, &version)?;
    let ask = match (body.duration_ms, body.tasks) {
        (Some(duration_ms), None) => Ask::Entered { duration_ms },
        (None, Some(tasks)) => Ask::Measured {
            tasks: tasks.into_iter().map(|t| (t.run, t.step)).collect(),
        },
        _ => {
            return Err(bad_request(
                "give duration_ms, or the tasks to measure it from, not both",
            ));
        }
    };
    let skill = body.skill;
    let by = profile.name.clone();
    let (set, release) = tokio::task::spawn_blocking(move || {
        let set = work_view::set_baseline(&profile, &release, skill.as_deref(), ask, &by);
        (set, release)
    })
    .await
    .map_err(internal)?;
    let set = set.map_err(refused)?;
    s.system("info", format!("Time-saved baselines of {release} changed"));
    s.send(json!({ "type": "factory", "agent": name }));
    view(set)
}

/// Which baseline to clear: a skill's, or the release's own.
#[derive(Debug, Default, Deserialize)]
pub(super) struct SkillQuery {
    #[serde(default)]
    skill: Option<String>,
}

pub(super) async fn clear_baseline(
    State(s): State<AppState>,
    Path((name, version)): Path<(String, String)>,
    Query(query): Query<SkillQuery>,
) -> Result<Json<Value>, ApiError> {
    let (profile, release) = release_of(&s, &name, &version)?;
    let store = FactoryStore::of(&profile);
    let left =
        work_view::clear_baseline(&store, &release, query.skill.as_deref()).map_err(refused)?;
    s.system("info", format!("Time-saved baselines of {release} changed"));
    s.send(json!({ "type": "factory", "agent": name }));
    view(left)
}

pub(super) async fn get_comparable(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(query): Query<WindowQuery>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    known(&FactoryStore::of(&profile), &name)?;
    let window = query.window(work_view::COMPARABLE_SINCE)?;
    let skill = query.skill;
    if let Some(skill) = &skill {
        baselines::check_skill(skill).map_err(refused)?;
    }
    let runs = profile.runs_dir();
    let agent = name.clone();
    let found = {
        let skill = skill.clone();
        tokio::task::spawn_blocking(move || {
            baselines::comparable(&runs, &agent, skill.as_deref(), window)
        })
        .await
        .map_err(internal)?
    };
    let mut answer = serde_json::to_value(found).map_err(internal)?;
    answer["skill"] = json!(skill);
    answer["window"] = json!(window);
    Ok(Json(answer))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::super::{Access, UiInfo, start};
    use super::*;
    use crate::agent::{Agent, AgentConfig, Network};
    use crate::factory::release::tests::Fixture;
    use crate::factory::work::tests::{HOUR, MIN, done, evidence, failed, placed, record};
    use crate::run_ledger::RunLedger;

    const PLAN: &str = "a @w agent=fin-analyst@1.0.0 skill=review Review it\n\
                        b @w agent=fin-analyst@1.0.0 Do b\n\
                        c @w agent=fin-analyst@1.0.0 Do c\n\
                        d @w agent=fin-analyst@1.0.0 Do d\n\
                        h @w skill=review Review it by hand";

    /// #3049: through the API, the owner reads a release's work in a window, with timed out
    /// and lost contact apart from failed and its time saved unknown until a baseline is
    /// set; lists comparable work done without the agent with its median; sets a skill's
    /// baseline measured from it and the release's entered; and then reads which one each
    /// task's time saved uses, the skill's or the release's as its fallback. Clearing one
    /// takes it away; what can't be done is refused with the reason.
    #[tokio::test]
    async fn the_api_reads_a_releases_work_and_sets_the_baselines_its_time_saved_uses() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(root.path(), "alice").unwrap();
        profile.save().unwrap();
        let f = Fixture::in_store(FactoryStore::of(&profile));
        let passed = f.evaluated(|v| v["approvers"] = json!([]), false);
        f.release(&passed.id, None).unwrap();

        let now = u64::try_from(Utc::now().timestamp_millis()).unwrap();
        let runs = profile.runs_dir();
        let timed_out = "cancelled: it took longer than its timeout=30m";
        let gone = "peer went offline";
        let mut run = record(
            "w1",
            PLAN,
            vec![
                ("a", done(Some(evidence(1, now - 30 * MIN)))),
                (
                    "b",
                    failed(timed_out, Some(evidence(2, now - 29 * MIN)), None),
                ),
                ("c", failed(gone, None, Some(gone))),
                ("d", done(Some(evidence(4, now - 20 * MIN)))),
                ("h", done(Some(evidence(5, now - 40 * MIN)))),
            ],
            now - HOUR,
        );
        run.plan = Some(3);
        run.save(&runs).unwrap();
        let mut ledger = RunLedger {
            run: "w1".into(),
            ..RunLedger::default()
        };
        placed(&mut ledger, "w1", "a", 10 * MIN, &[1], now - 30 * MIN, None);
        placed(&mut ledger, "w1", "b", MIN, &[2], now - 29 * MIN, None);
        placed(&mut ledger, "w1", "c", MIN, &[3], now - 25 * MIN, None);
        placed(&mut ledger, "w1", "d", MIN, &[4], now - 20 * MIN, None);
        placed(&mut ledger, "w1", "h", 30 * MIN, &[5], now - 40 * MIN, None);
        std::fs::write(
            RunLedger::path(&runs, "w1"),
            serde_json::to_vec(&ledger).unwrap(),
        )
        .unwrap();

        let mut config = AgentConfig::new("alice", profile.identity().unwrap());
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
        let at = |version: &str| Path(("fin-analyst".to_owned(), version.to_owned()));
        let window = |since: Option<&str>, from: Option<&str>, skill: Option<&str>| {
            Query(WindowQuery {
                since: since.map(Into::into),
                from: from.map(Into::into),
                to: None,
                skill: skill.map(Into::into),
            })
        };
        let work = || {
            get_work(
                State(s.clone()),
                at("1.0.0"),
                window(Some("2h"), None, None),
            )
        };
        let put = |body: Value| {
            set_baseline(
                State(s.clone()),
                at("1.0.0"),
                Json(serde_json::from_value(body).unwrap()),
            )
        };
        let task =
            |step: &str, n: u64| json!({"ref": "task", "run": "w1", "step": step, "task": n});

        let Json(m) = work().await.unwrap();
        assert_eq!(
            m["release"],
            json!({"agent": "fin-analyst", "version": "1.0.0"})
        );
        assert_eq!(m["tasks"]["value"], 4);
        let outcome = |m: &Value, o: &str| m["outcomes"][o].clone();
        assert_eq!(outcome(&m, "passed")["value"], 2);
        assert_eq!(outcome(&m, "failed")["value"], 0);
        assert_eq!(
            outcome(&m, "timed_out"),
            json!({"value": 1, "refs": [task("b", 2)]})
        );
        assert_eq!(
            outcome(&m, "lost_contact"),
            json!({"value": 1, "refs": [task("c", 3)]})
        );
        assert_eq!(m["plans"]["refs"], json!([{"ref": "plan", "plan": 3}]));
        assert_eq!(
            m["time_saved"]["total_ms"],
            Value::Null,
            "unknown, not zero"
        );
        let savings = |m: &Value| m["time_saved"]["tasks"].as_array().unwrap().clone();
        assert!(savings(&m).iter().all(|t| t["baseline"].is_null()), "{m}");
        let Json(none) = get_baselines(State(s.clone()), at("1.0.0")).await.unwrap();
        assert_eq!(
            (&none["baseline"], &none["skills"]),
            (&Value::Null, &json!({}))
        );

        let Json(listed) = get_comparable(
            State(s.clone()),
            Path("fin-analyst".to_owned()),
            window(None, None, Some("review")),
        )
        .await
        .unwrap();
        assert_eq!(listed["tasks"].as_array().unwrap().len(), 1, "{listed}");
        assert_eq!(listed["tasks"][0]["step"], "h");
        assert_eq!(listed["tasks"][0]["text"], "Review it by hand");
        assert_eq!(listed["median_ms"], 30 * MIN);
        assert_eq!(listed["skill"], "review");

        let Json(set) = put(json!({"skill": "review", "tasks": [{"run": "w1", "step": "h"}]}))
            .await
            .unwrap();
        let review = &set["skills"]["review"];
        assert_eq!(review["source"], "measured");
        assert_eq!(review["median_ms"], 30 * MIN);
        assert_eq!(review["by"], "alice");
        let Json(set) = put(json!({"duration_ms": 3 * MIN})).await.unwrap();
        assert_eq!(set["baseline"]["duration_ms"], 3 * MIN);

        // a used review's 30 minutes and took 10; d has no skill, and used the release's 3.
        let Json(m) = work().await.unwrap();
        assert_eq!(m["time_saved"]["total_ms"], 22 * MIN);
        let used = |m: &Value, step: &str| {
            let saving = savings(m)
                .into_iter()
                .find(|t| t["task"]["step"] == step)
                .unwrap();
            (
                saving["baseline"]["scope"].clone(),
                saving["saved_ms"].clone(),
            )
        };
        assert_eq!(used(&m, "a"), (json!("skill"), json!(20 * MIN)));
        assert_eq!(used(&m, "d"), (json!("release"), json!(2 * MIN)));

        // Cleared, the skill's tasks fall back to the release's.
        let Json(left) = clear_baseline(
            State(s.clone()),
            at("1.0.0"),
            Query(SkillQuery {
                skill: Some("review".into()),
            }),
        )
        .await
        .unwrap();
        assert_eq!(left["skills"], json!({}));
        let Json(m) = work().await.unwrap();
        assert_eq!(used(&m, "a"), (json!("release"), json!(-7 * MIN as i64)));
        let Json(shown) = get_baselines(State(s.clone()), at("1.0.0")).await.unwrap();
        assert_eq!(shown["baseline"]["source"], "entered");

        let refused = |r: Result<Json<Value>, ApiError>| {
            let (status, Json(why)) = r.unwrap_err();
            (status, why["error"].as_str().unwrap().to_owned())
        };
        let (status, why) = refused(put(json!({"duration_ms": 60_000, "tasks": []})).await);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
        assert_eq!(refused(put(json!({})).await).0, StatusCode::BAD_REQUEST);
        let (status, why) = refused(put(json!({"tasks": [{"run": "w1", "step": "a"}]})).await);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(why.contains("done with fin-analyst"), "{why}");
        assert_eq!(
            refused(put(json!({"duration_ms": 0})).await).0,
            StatusCode::BAD_REQUEST
        );
        let other = get_work(State(s.clone()), at("9.9.9"), window(None, None, None)).await;
        assert_eq!(refused(other).0, StatusCode::NOT_FOUND);
        let nobody = get_baselines(
            State(s.clone()),
            Path(("nobody".to_owned(), "1.0.0".to_owned())),
        )
        .await;
        assert_eq!(refused(nobody).0, StatusCode::NOT_FOUND);
        let both = get_work(
            State(s.clone()),
            at("1.0.0"),
            window(Some("1d"), Some("2d"), None),
        );
        assert_eq!(refused(both.await).0, StatusCode::BAD_REQUEST);

        // Baselines that can't be read don't hide the work: they read null, its time saved
        // unknown, and a gap says why.
        std::fs::write(baselines::path(&f.store, "fin-analyst"), "{ not json").unwrap();
        let Json(m) = work().await.unwrap();
        assert_eq!(m["tasks"]["value"], 4);
        assert_eq!(m["baselines"], Value::Null);
        assert_eq!(m["time_saved"]["total_ms"], Value::Null);
        assert!(savings(&m).iter().all(|t| t["baseline"].is_null()), "{m}");
        assert!(
            m["gaps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|g| g["kind"] == "baselines"),
            "{m}"
        );
        drop(server);
        agent.shutdown().await;
    }
}
