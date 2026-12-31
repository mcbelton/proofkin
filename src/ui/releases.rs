//! The web UI's API for released agents (docs/agent-factory.md, sections 8 to 11), as its
//! contract says (docs/agent-factory/spec/openapi.json): releases and their sign-offs (the
//! owner's own come under **Waiting for your approval**, asked by the factory's sign-off
//! driver), deployments and their canary, rollback, deprecation and retirement, metrics,
//! budgets and drift watches. Behind the web UI's token; over MCP every one of these stays
//! with the owner.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, internal};
use crate::factory::blueprint::Budgets;
use crate::factory::deploy::{self, DeployAsk, Host};
use crate::factory::lifecycle::{self, LifecycleRequest};
use crate::factory::release::{self, Asked, Release};
use crate::factory::store::{DeploymentRecord, DriftWatch, FactoryStore, Lifecycle};
use crate::factory::{RefusalKind, drift, metrics, observe, refusal_kind};
use crate::workers::Process;

/// A factory refusal with the status code its contract gives it.
pub(super) fn refused(e: anyhow::Error) -> ApiError {
    let code = match refusal_kind(&e) {
        Some(RefusalKind::NotFound) => StatusCode::NOT_FOUND,
        Some(RefusalKind::Invalid) => StatusCode::BAD_REQUEST,
        Some(RefusalKind::Conflict) => StatusCode::CONFLICT,
        Some(RefusalKind::Unprocessable) => StatusCode::UNPROCESSABLE_ENTITY,
        None => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (code, Json(json!({ "error": format!("{e:#}") })))
}

fn not_found(name: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("the factory has no agent '{name}'") })),
    )
}

/// Checks `name` names one of the factory's agents.
pub(super) fn known(store: &FactoryStore, name: &str) -> Result<(), ApiError> {
    if crate::profile::validate_name(name).is_err() || store.state(name).ok().flatten().is_none() {
        return Err(not_found(name));
    }
    Ok(())
}

/// A release as the contract shows it, with what the page shows of it (and the folders its
/// deployments work in unless they're told others).
pub(super) fn release_view(store: &FactoryStore, r: &Release) -> Result<Value, ApiError> {
    let m = &r.manifest;
    let report = release::report_of(store, &m.agent, &m.version).map_err(internal)?;
    let folders = release::blueprint_of(store, &m.agent, &m.version)
        .map(|bp| bp.deploy.folders)
        .unwrap_or_default();
    Ok(json!({
        "agent": m.agent,
        "version": m.version,
        "build": m.build,
        "state": r.state,
        "manifest_sha256": r.manifest_sha256,
        "signer_id": m.signer_id,
        "signer": m.signer,
        "approvals": r.approvals.iter().map(|a| json!({
            "approver": a.approver,
            "approved": a.approved,
            "note": a.note,
            "at": a.at,
            "covers": a.covers,
        })).collect::<Vec<_>>(),
        "increases": m.increases,
        "pending": r.pending().into_iter().map(|a| json!({ "approver": a.approver, "covers": a.covers })).collect::<Vec<_>>(),
        "why": r.why,
        "decided": r.decided,
        "title": m.title,
        "evaluation": m.evaluation,
        "repetitions": report.repetitions,
        "eval_summary": release::eval_summary(&report),
        "change": m.change,
        "change_why": m.change_why,
        "previous": m.previous,
        "note": m.note,
        "created": m.created,
        "model": m.model.chosen,
        "capabilities": release::capabilities_text(&m.capabilities),
        "origin": m.origin,
        "files": m.files,
        "folders": folders,
    }))
}

/// A deployment as the contract shows it, with whether its worker runs here.
pub(super) fn deployment_view(s: &Shared, d: &DeploymentRecord) -> Value {
    let process = s.info.workers.as_ref().and_then(|w| {
        crate::workers::worker_of(&s.info.profile, &d.worker)
            .ok()
            .map(|p| w.process(&p))
    });
    json!({
        "worker": d.worker,
        "version": d.version,
        "state": d.state,
        "previous_version": d.previous_version,
        "canary": d.canary,
        "folders": d.folders,
        "followed": d.followed,
        "budgets": d.budgets,
        "note": d.note,
        "at": d.at,
        "running": matches!(process, Some(Process::Running { .. })),
    })
}

/// The agent as the contract summarizes it (see [`super::factory`]'s full view).
fn summary(s: &Shared, name: &str) -> Result<Value, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    let state = store
        .state(name)
        .map_err(internal)?
        .ok_or_else(|| not_found(name))?;
    let title = store
        .draft(name)
        .ok()
        .flatten()
        .and_then(|d| {
            d.blueprint
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    Ok(json!({
        "name": name,
        "title": title,
        "state": state.state,
        "active_version": state.active_version,
        "versions": state.versions,
        "replacement": state.replacement,
        "purge_after": state.purge_after,
        "deployments": state.deployments.iter().map(|d| deployment_view(s, d)).collect::<Vec<_>>(),
    }))
}

/// What a release asks for.
#[derive(Debug, Deserialize)]
pub(super) struct ReleaseBody {
    pub evaluation: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

pub(super) async fn request_release(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ReleaseBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    known(&store, &name)?;
    let key = profile.identity().map_err(internal)?;
    let made = release::request(
        &store,
        &profile.name,
        &key,
        &name,
        &Asked {
            evaluation: body.evaluation,
            version: body.version,
            note: body.note,
            by: profile.name.clone(),
            ..Asked::default()
        },
    )
    .map_err(refused)?;
    let waiting: Vec<String> = made
        .pending()
        .into_iter()
        .map(|a| {
            if a.approver == release::OWNER {
                "your sign-off".to_owned()
            } else {
                a.approver
            }
        })
        .collect();
    s.system(
        "info",
        if waiting.is_empty() {
            format!("Released {name} {}", made.manifest.version)
        } else {
            format!(
                "Release {name} {} waits for {}",
                made.manifest.version,
                waiting.join(", ")
            )
        },
    );
    s.send(json!({ "type": "factory", "agent": name }));
    Ok((StatusCode::ACCEPTED, Json(release_view(&store, &made)?)))
}

pub(super) async fn get_release(
    State(s): State<AppState>,
    Path((name, version)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let store = FactoryStore::of(&s.info.profile);
    known(&store, &name)?;
    let found = release::load(&store, &name, &version).map_err(refused)?;
    let mut view = release_view(&store, &found)?;
    if let Some(previous) = found.manifest.previous.as_deref() {
        view["diff"] = json!(release::diff(&store, &name, previous, &version).unwrap_or_default());
    }
    Ok(Json(view))
}

/// What a deployment asks for.
#[derive(Debug, Default, Deserialize)]
pub(super) struct DeployBody {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub folders: Option<Vec<String>>,
    #[serde(default)]
    pub start: Option<bool>,
    #[serde(default)]
    pub canary: Option<bool>,
}

pub(super) async fn deploy_agent(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<DeployBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    known(&store, &name)?;
    let supervisor = s.info.workers.clone().ok_or_else(|| {
        refused(crate::factory::conflict(
            "this agent can't run digital workers (a digital worker can't own workers)",
        ))
    })?;
    let start = body.start.unwrap_or(true);
    let canary = body.canary.unwrap_or(true);
    let ask = DeployAsk {
        version: body.version,
        folders: body.folders,
        canary,
        start_with_owner: start.then_some(true),
        by: profile.name.clone(),
    };
    let (addr, trusted, agent) = (s.agent.addr(), s.agent.trusted(), name.clone());
    // Off the async threads: the shared folders may be locked a while.
    let placed =
        tokio::task::spawn_blocking(move || deploy::deploy(&profile, addr, &trusted, &agent, &ask))
            .await
            .map_err(internal)?
            .map_err(refused)?;
    if let Some(entry) = &placed.entry {
        s.allow_saved_peer(entry.clone())?;
        s.broadcast_peers();
    }
    let worker = placed.record.worker.clone();
    if start {
        // Started again, so it runs with what it was just given (its memory and role).
        let started = match supervisor.stop(&worker).await {
            Ok(_) => supervisor.start(&worker).await,
            Err(why) => Err(why),
        };
        started.map_err(|e| refused(crate::factory::conflict(format!("{e:#}"))))?;
    }
    s.system(
        "info",
        format!(
            "Deployed {name} {} on worker {worker}{}",
            placed.record.version,
            if canary && start {
                ": its canary runs first"
            } else {
                ""
            }
        ),
    );
    s.send(json!({ "type": "factory", "agent": name }));
    Ok((
        StatusCode::ACCEPTED,
        Json(deployment_view(&s, &placed.record)),
    ))
}

/// What a rollback asks for.
#[derive(Debug, Deserialize)]
pub(super) struct RollbackBody {
    #[serde(default)]
    pub to_version: Option<String>,
    pub reason: String,
}

pub(super) async fn rollback_agent(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<RollbackBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    known(&store, &name)?;
    let was = store
        .state(&name)
        .ok()
        .flatten()
        .and_then(|st| st.active_version);
    let (owner, agent, reason) = (profile.clone(), name.clone(), body.reason.clone());
    // Off the async threads: the shared folders may be locked a while.
    let (state, workers) = tokio::task::spawn_blocking(move || {
        let to = body.to_version.as_deref();
        deploy::rollback(&owner, &agent, to, &reason, &owner.name)
    })
    .await
    .map_err(internal)?
    .map_err(refused)?;
    // Its workers take the earlier release within seconds; those running here start again,
    // for its memory and role too.
    if let Some(supervisor) = &s.info.workers {
        for worker in &workers {
            if let Ok(p) = crate::workers::worker_of(&profile, worker)
                && matches!(supervisor.process(&p), Process::Running { .. })
            {
                match supervisor.stop(worker).await {
                    Ok(_) => {
                        let _ = supervisor.start(worker).await;
                    }
                    Err(why) => s.system("warn", format!("{worker} isn't started again: {why:#}")),
                }
            }
        }
    }
    let now = state.active_version.as_deref().unwrap_or("none");
    let version = |v: &str| v.parse::<release::Version>().ok();
    // Back to an earlier release, or forward again to a newer one after a rollback.
    let way = match (was.as_deref().and_then(version), version(now)) {
        (Some(was), Some(now)) if now > was => "forward",
        _ => "back",
    };
    s.system(
        "warn",
        format!("Rolled {name} {way} to {now}: {}", body.reason.trim()),
    );
    s.send(json!({ "type": "factory", "agent": name }));
    Ok(Json(summary(&s, &name)?))
}

pub(super) async fn set_lifecycle(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<LifecycleRequest>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    known(&store, &name)?;
    let was = store.state(&name).ok().flatten().map(|st| st.state);
    let (state, stopped) =
        lifecycle::set(&profile, &name, &body, &profile.name).map_err(refused)?;
    if let Some(supervisor) = &s.info.workers {
        for worker in &stopped {
            if let Err(why) = supervisor.stop(worker).await {
                s.system("warn", format!("{why:#}"));
            }
        }
    }
    // A retired agent given its deletion date later stays retired.
    let line = match (was, &state.purge_after) {
        (Some(Lifecycle::Retired), Some(after)) => {
            format!("{name}'s releases, reports and builds go after {after}")
        }
        _ => format!("{name} is {} now", state.state),
    };
    s.system("info", line);
    s.send(json!({ "type": "factory", "agent": name }));
    Ok(Json(summary(&s, &name)?))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct Since {
    #[serde(default)]
    pub since: Option<String>,
}

pub(super) async fn get_metrics(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(query): Query<Since>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    known(&FactoryStore::of(&profile), &name)?;
    let since = metrics::parse_since(query.since.as_deref().unwrap_or("7d"), chrono::Utc::now())
        .map_err(|e| super::bad_request(format!("{e:#}")))?;
    let found = metrics::metrics(&profile, &name, since).map_err(refused)?;
    Ok(Json(serde_json::to_value(found).map_err(internal)?))
}

pub(super) async fn set_budgets(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Budgets>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    known(&FactoryStore::of(&profile), &name)?;
    let now = deploy::set_budgets(&profile, &name, body, &profile.name).map_err(refused)?;
    s.system(
        "info",
        format!("Budgets of {name}: {}", release::budgets_text(&now)),
    );
    s.send(json!({ "type": "factory", "agent": name }));
    Ok(Json(serde_json::to_value(now).map_err(internal)?))
}

/// A drift watch as the contract has it.
#[derive(Debug, Deserialize)]
pub(super) struct WatchBody {
    when: String,
    fail_after: u32,
    enabled: bool,
}

pub(super) async fn set_watch(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<WatchBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    known(&FactoryStore::of(&profile), &name)?;
    let ask = drift::WatchAsk {
        when: body.when,
        fail_after: body.fail_after,
        enabled: body.enabled,
    };
    let set = drift::set(&profile, &name, &ask, &profile.name).map_err(refused)?;
    s.system(
        "info",
        if set.enabled {
            format!(
                "Drift watch of {name}: {}, an incident after {} failed runs in a row",
                set.when, set.fail_after
            )
        } else {
            format!("Drift watch of {name} paused")
        },
    );
    s.send(json!({ "type": "factory", "agent": name }));
    s.send(json!({ "type": "ops" }));
    Ok(Json(
        json!({ "when": set.when, "fail_after": set.fail_after, "enabled": set.enabled }),
    ))
}

/// How many days of a drift watch's runs its page shows (its SLO's window).
const TREND_DAYS: u64 = 28;

/// Turning an agent's failure monitoring on or off. Turning it on answers its estimated
/// budget impact and changes nothing until it is sent again with `confirm` (and the
/// `estimate` the owner was shown: if it changed since, the new one is answered again).
#[derive(Debug, Deserialize)]
pub(super) struct MonitoringBody {
    enabled: bool,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    estimate: Option<observe::BudgetImpact>,
}

pub(super) async fn set_monitoring(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<MonitoringBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let store = FactoryStore::of(&profile);
    known(&store, &name)?;
    let (set, status) = {
        let (profile, name) = (profile.clone(), name.clone());
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let mut set = observe::set(
                &profile,
                &name,
                body.enabled,
                body.confirm,
                body.estimate.as_ref(),
                &profile.name,
            )?;
            if set.monitoring.enabled && body.confirm && !set.confirm_needed {
                // Its first look goes back as far as its estimate did.
                observe::scan(&profile, &name)?;
                set.monitoring = observe::monitoring(&FactoryStore::of(&profile), &name)?;
            }
            let state = FactoryStore::of(&profile).state(&name)?;
            let status = observe::status(state.as_ref(), &set.monitoring);
            Ok((set, status))
        })
        .await
        .map_err(internal)?
        .map_err(refused)?
    };
    if !set.confirm_needed {
        s.system(
            "info",
            if set.monitoring.enabled {
                format!(
                    "Failure monitoring of {name} on: {} observation{} so far",
                    set.monitoring.observations.len(),
                    if set.monitoring.observations.len() == 1 {
                        ""
                    } else {
                        "s"
                    }
                )
            } else {
                format!("Failure monitoring of {name} off")
            },
        );
        s.send(json!({ "type": "factory", "agent": name }));
    }
    Ok(Json(json!({
        "enabled": set.monitoring.enabled,
        "confirm_needed": set.confirm_needed,
        "estimate": set.estimate,
        "watch_status": status,
    })))
}

/// A drift watch for the page: the watch, when it runs next, its last run, its trend (each
/// run's pass rate over [`TREND_DAYS`] days) and its incidents.
pub(super) fn watch_view(profile: &crate::profile::Profile, name: &str, w: &DriftWatch) -> Value {
    let ops = profile.ops_store();
    let monitor = drift::monitor(name);
    let since = crate::runs::unix_now().saturating_sub(TREND_DAYS * 86_400);
    let samples: Vec<_> = ops
        .samples(since)
        .into_iter()
        .filter(|x| x.monitor == monitor)
        .collect();
    let passed = samples.iter().filter(|x| x.ok).count();
    let trend: Vec<Value> = samples
        .iter()
        .rev()
        .take(30)
        .rev()
        .map(|x| json!({ "ts": x.ts, "ok": x.ok, "pass_rate": x.pass_rate }))
        .collect();
    let incidents: Vec<Value> = ops
        .incidents(since)
        .into_iter()
        .filter(|e| e.monitor == monitor)
        .rev()
        .take(20)
        .map(|e| json!({ "ts": e.ts, "incident": e.incident, "kind": e.kind, "text": e.text }))
        .collect();
    json!({
        "when": w.when,
        "fail_after": w.fail_after,
        "enabled": w.enabled,
        "next_run": drift::next_run(w).map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        "last": w.last,
        "failures": w.failures,
        "incident_open": w.incident.is_some(),
        "monitor": monitor,
        "trend": trend,
        "runs": samples.len(),
        "passed": passed,
        "incidents": incidents,
    })
}

/// Starts the factory's drivers for the owner's agent: sign-off requests for waiting
/// releases, the trash of deleted agents, deployment canaries, drift watches and telemetry.
/// A digital worker owns no factory of its own.
pub(super) fn start(s: &AppState) {
    let profile = &s.info.profile;
    if profile.config.owner.is_some() {
        return;
    }
    if let Err(e) = FactoryStore::of(profile).recover_drafts(|name, reason| {
        super::factory::draft_event(
            s,
            name,
            &crate::factory::store::DraftStatus::Failed {
                reason: reason.into(),
            },
        );
    }) {
        s.system("error", format!("Could not recover factory drafts: {e:#}"));
    }
    if let Err(e) = FactoryStore::of(profile).recover_web_work(
        profile,
        |name, status| super::factory::improvement_event(s, name, status),
        |evaluation| super::factory::evaluation_event(s, evaluation),
    ) {
        s.system("error", format!("Could not recover factory work: {e:#}"));
    }
    let shared = s.clone();
    let changed: Arc<dyn Fn(&str) + Send + Sync> =
        Arc::new(move |name: &str| shared.send(json!({ "type": "factory", "agent": name })));
    crate::factory::signoff::spawn(FactoryStore::of(profile), s.agent.clone(), changed.clone());
    // Agents deleted from the web UI go for good once their Undo time ends.
    tokio::spawn(crate::factory::lifecycle::purge_trash(FactoryStore::of(
        profile,
    )));
    tokio::spawn(watch_gone(FactoryStore::of(profile), s.clone()));
    // Reads records only: it needs no worker supervisor.
    tokio::spawn(observe::drive(profile.clone(), changed.clone()));
    if let (Some(supervisor), Ok(key)) = (s.info.workers.clone(), profile.identity()) {
        let host = Arc::new(Host {
            owner: profile.clone(),
            agent: s.agent.clone(),
            key,
            supervisor,
            ready_wait: crate::factory::runner::READY_WAIT,
        });
        tokio::spawn(crate::factory::manage::drive_canaries(
            host.clone(),
            changed.clone(),
        ));
        // Drift incidents reach the owner as monitors' do: on the page, and peers by chat.
        let shared = s.clone();
        let notify: crate::factory::drift::Notify =
            Arc::new(move |e: &crate::ops::IncidentEvent| {
                let line = e.text.lines().next().unwrap_or_default();
                let opened = e.kind == crate::ops::IncidentKind::Opened;
                shared.system(if opened { "warn" } else { "info" }, line.to_owned());
                shared.agent.alert(format!(
                    "[{} alert] {} {}: {line}",
                    shared.agent.name(),
                    e.monitor,
                    format!("{:?}", e.kind).to_lowercase()
                ));
                shared.send(json!({ "type": "ops" }));
            });
        tokio::spawn(crate::factory::drift::drive(host, changed, notify));
        tokio::spawn(crate::factory::telemetry::drive(profile.clone()));
    }
}

/// How often [`watch_gone`] reads the names of the factory's agents.
const GONE_LOOK: std::time::Duration = std::time::Duration::from_secs(2);

/// Tells the open pages of each agent that leaves the factory while Proofkin runs, deleted
/// here or by another process (`proofkin factory delete`): a `factory` event that says
/// `deleted`, so its list drops it and its open dialog closes. One deleted here is heard of
/// from its route first. Its deletion is in the audit log, so one made and deleted between
/// two looks is heard of too.
async fn watch_gone(store: FactoryStore, s: AppState) {
    // The names listed now, and the agents of the audit log's lines from `from` (from its end
    // with `None`), with where they end.
    let look = |store: FactoryStore, from: Option<u64>| async move {
        tokio::task::spawn_blocking(move || {
            let (lines, end) = match from {
                Some(from) => store.audit_since(from).ok()?,
                None => (
                    Vec::new(),
                    std::fs::metadata(store.audit_path()).map_or(0, |m| m.len()),
                ),
            };
            let names = store.names().ok()?;
            Some((names, lines, end))
        })
        .await
        .ok()
        .flatten()
    };
    let (mut known, mut read) = match look(store.clone(), None).await {
        Some((names, _, end)) => (names, Some(end)),
        None => (Vec::new(), None),
    };
    loop {
        tokio::time::sleep(GONE_LOOK).await;
        let Some((now, lines, end)) = look(store.clone(), read).await else {
            continue;
        };
        let gone: std::collections::BTreeSet<&String> = known
            .iter()
            .chain(lines.iter().map(|l| &l.agent))
            .filter(|n| !now.contains(n))
            .collect();
        for name in gone {
            s.send(json!({ "type": "factory", "agent": name, "deleted": true }));
        }
        (known, read) = (now, Some(end));
    }
}
