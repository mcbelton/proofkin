//! The web UI's digital workers (see [`crate::workers`]): create one on this
//! profile's sign-ins with the folders it works in, start and stop it (it starts
//! and stops with this agent if its owner wants), and delete it. Workers run on
//! their owner's sign-ins, so this profile can also sign in to Copilot here, with
//! an account of the GitHub CLI.

use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use serde_json::{Value, json};

use super::chat_actions::conflict;
use super::runs::{AuditQuery, audit_of};
use super::{ApiError, AppState, ControlBody, Shared, bad_request, cached, internal};
use crate::agent::PeerInfo;
use crate::audit::{AuditLog, WorkerEditRecord};
use crate::auth::{LoginMethod, ProviderTools};
use crate::factory::deploy;
use crate::factory::runner::is_evaluation_folder;
use crate::llm::Provider;
use crate::plan::SquadStore;
use crate::profile::{CopilotAuth, Profile};
use crate::protocol::ControlStatus;
use crate::shares::{DATA_SHARE, Share, ShareStore};
use crate::skills::Skills;
use crate::trust::TrustStore;
use crate::workers::{self, Edited, Process, Supervisor, WorkerEdit, WorkerSkills, WorkerSpec};

fn supervisor(s: &Shared) -> Result<Arc<Supervisor>, ApiError> {
    s.info.workers.clone().ok_or_else(|| {
        bad_request("this agent doesn't run digital workers (a digital worker can't own workers)")
    })
}

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

/// Which account `profile` uses for `provider`, in words.
fn account(profile: &Profile, provider: Provider) -> String {
    match (provider, &profile.config.copilot) {
        (Provider::Copilot, Some(CopilotAuth::Gh { user, host })) => format!("{user}@{host}"),
        (Provider::Copilot, Some(CopilotAuth::Token { host })) => format!("a token for {host}"),
        _ => "signed in".into(),
    }
}

/// The MCP servers `folder` offers now, as the factory's Configure tab lists them: each with its
/// tools (none: every tool it has), and whether it is Work IQ's and offers changes. A server's
/// command, address and secrets stay in the profile.
fn offers_json(folder: &Share) -> Vec<Value> {
    folder
        .mcp
        .iter()
        .filter(|(_, offer)| offer.live())
        .map(|(server, offer)| {
            json!({
                "server": server,
                "tools": offer.known_tools(),
                "workiq": offer.workiq,
                "changes": offer.changes,
            })
        })
        .collect()
}

/// The folders `worker` works in besides its data folder, each with whether its owner, whose
/// shared folders are `owners`, shares it too. The one its evaluation runs in counts as shared:
/// the owner's factory gives it, and takes it away when that ends.
fn folders_json(owner: &Profile, worker: &Profile, owners: &ShareStore) -> Vec<Value> {
    let shares = worker.shares().map(|s| s.shares).unwrap_or_default();
    shares
        .iter()
        .filter(|f| f.name != DATA_SHARE)
        .map(|f| {
            json!({
                "name": f.name,
                "path": f.path.display().to_string(),
                "shared_by_owner": workers::shared_by_owner(owners, f)
                    || is_evaluation_folder(owner, f),
            })
        })
        .collect()
}

/// `worker` as the API shows it; `offers` (the owner's folders) and `skills` are its owner's.
fn worker_json(
    sup: &Supervisor,
    (owner, offers): (&Profile, &ShareStore),
    worker: &Profile,
    skills: &Skills,
    trusted: &TrustStore,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Value {
    let memory = &worker.config.memory;
    let pin = deploy::pin_of(worker);
    // A release keeps its skills as they were built: its owner's own don't change them.
    let skills = match &pin {
        Some(pin) => WorkerSkills {
            has: deploy::skills_of(worker, pin),
            gone: Vec::new(),
        },
        None => workers::skills_of(skills, worker),
    };
    let squads: Vec<&str> = squads
        .squads
        .iter()
        .filter(|squad| squad.members.contains(&worker.name))
        .map(|squad| squad.name.as_str())
        .collect();
    // Its id is on its owner's allowlist: no need to open its secrets.
    let id = trusted.get_by_name(&worker.name).map(|t| t.id);
    json!({
        "name": worker.name,
        "id": id.map(|id| id.to_string()),
        "role": worker.config.role,
        "providers": worker.config.providers,
        // Its own model settings (for the providers it sets nothing for: its owner's).
        "models": worker.config.models,
        "folders": workers::folders(worker),
        "folder_shares": folders_json(owner, worker, offers),
        // In the form creating and editing it take.
        "mcp": workers::servers(worker),
        // What it has of them that its owner's folders don't offer now: its tasks go without.
        "mcp_gone": workers::servers_gone(offers, worker),
        // It uses its owner's Work IQ account.
        "workiq": worker.config.workiq_from_owner,
        // Its owner's skills it follows (for a deployed factory agent: its release's), and those
        // picked for it that it no longer gets.
        "skills": skills.has,
        "skills_gone": skills.gone,
        "memory": {
            "context": memory.context,
            "lessons": memory.lessons,
            "retention_days": memory.retention_days,
        },
        "squads": squads,
        "start_with_owner": worker.config.start_with_owner,
        "paused": worker.config.paused,
        // For a deployed factory agent: the release its owner pinned on it.
        "release": pin.map(|p| json!({ "agent": p.agent, "version": p.version, "state": p.state })),
        "process": sup.process(worker),
        "online": id.is_some_and(|id| peers.iter().any(|p| p.id == id)),
        "data_folder": worker.data_folder().display().to_string(),
    })
}

#[derive(Deserialize)]
pub(super) struct ListQuery {
    /// Also the GitHub CLI's accounts, to sign in to Copilot with (slower).
    #[serde(default)]
    accounts: bool,
}

pub(super) fn kept(me: Weak<Shared>) -> cached::Cached<Result<Arc<Value>, String>> {
    cached::Cached::fallible("digital workers", Duration::from_secs(5), move || {
        let s = me.upgrade().ok_or("the web UI stopped")?;
        workers_json(&s).map(Arc::new).map_err(|e| e.to_string())
    })
}

fn workers_json(s: &Shared) -> anyhow::Result<Value> {
    let me = s.info.profile.reload()?;
    let signed_in: Vec<Value> = [Provider::Copilot, Provider::Claude, Provider::Codex]
        .into_iter()
        .filter(|p| me.is_configured(*p))
        .map(|p| json!({ "provider": p, "account": account(&me, p) }))
        .collect();
    let offers = me.shares()?;
    let folders: Vec<Value> = offers
        .shares
        .iter()
        .filter(|f| f.name != DATA_SHARE)
        .map(|f| {
            json!({
                "name": f.name,
                "path": f.path.display().to_string(),
                "max_access": f.max_access,
                "mcp": offers_json(f),
            })
        })
        .collect();
    let can_own = me.config.owner.is_none() && s.info.workers.is_some();
    let list = match &s.info.workers {
        Some(sup) => {
            let (trusted, peers) = (s.agent.trusted(), s.agent.peers());
            let squads = s.squads.lock().unwrap().clone();
            let skills = me.skills();
            workers::workers_of(&me)?
                .iter()
                .map(|w| worker_json(sup, (&me, &offers), w, &skills, &trusted, &peers, &squads))
                .collect()
        }
        None => Vec::new(),
    };
    Ok(json!({
        "profile": me.name,
        "owner": me.config.owner,
        "can_own": can_own,
        "signed_in": signed_in,
        "gh_accounts": [],
        "workiq": me.workiq_account().is_ok(),
        "folders": folders,
        "workers": list,
    }))
}

/// Only the New worker dialog asks for accounts. It needs the current sign-ins, folders and
/// accounts, even before Get started has run or just after the owner signs in from a terminal,
/// so it waits for a refresh. Other requests answer at once from the last list.
pub(super) async fn list(
    State(s): State<AppState>,
    Query(query): Query<ListQuery>,
    Query(refresh): Query<cached::Refresh>,
) -> Result<Json<Value>, ApiError> {
    let kept = if query.accounts {
        s.workers.refreshed().await
    } else {
        s.workers.read(&refresh)
    };
    let mut answer = match &kept.value {
        Some(Ok(value)) => value.as_ref().clone(),
        Some(Err(error)) => return Err(internal(error)),
        None => json!({
            "profile": s.info.profile.name, "owner": s.info.profile.config.owner,
            "can_own": s.info.profile.config.owner.is_none() && s.info.workers.is_some(),
            "signed_in": [], "gh_accounts": [], "workiq": false, "folders": [], "workers": [],
        }),
    };
    kept.stamp(&mut answer);
    if query.accounts
        && answer["can_own"] == true
        && !answer["signed_in"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["provider"] == "copilot")
    {
        let accounts = tokio::task::spawn_blocking(crate::github::gh_accounts)
            .await
            .map_err(internal)?;
        answer["gh_accounts"] = Value::Array(
            accounts
                .into_iter()
                .map(|a| json!({ "login": a.login, "host": a.host, "active": a.active }))
                .collect(),
        );
    }
    Ok(Json(answer))
}

/// Creates a worker; one that starts with this agent starts now.
pub(super) async fn create(
    State(s): State<AppState>,
    Json(spec): Json<WorkerSpec>,
) -> Result<Json<Value>, ApiError> {
    let sup = supervisor(&s)?;
    let me = s.info.profile.reload().map_err(internal)?;
    let (addr, trusted, asked) = (s.agent.addr(), s.agent.trusted(), spec.clone());
    // Off the async threads: the shared folders may be locked a while.
    let created = tokio::task::spawn_blocking(move || workers::create(&me, addr, &trusted, &asked))
        .await
        .map_err(internal)?
        .map_err(refused)?;
    let name = created.worker.name.clone();
    s.allow_saved_peer(created.entry)?;
    let started = if spec.start_with_owner {
        Some(sup.start(&name).await)
    } else {
        None
    };
    s.system(
        "info",
        format!(
            "Created digital worker {name}{}",
            match &started {
                Some(Ok(())) => ", starting it",
                Some(Err(_)) => ", but it didn't start",
                None => "",
            }
        ),
    );
    s.broadcast_peers();
    s.send(json!({ "type": "workers" }));
    Ok(Json(json!({
        "name": name,
        "id": created.id.to_string(),
        "started": started.as_ref().map(Result::is_ok),
        "error": started.and_then(Result::err).map(|e| format!("{e:#}")),
    })))
}

pub(super) async fn start(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    supervisor(&s)?.start(&name).await.map_err(refused)?;
    s.system("info", format!("Starting digital worker {name}"));
    Ok(Json(json!({ "started": name })))
}

pub(super) async fn stop(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let stopped = supervisor(&s)?.stop(&name).await;
    if !stopped.map_err(|why| conflict(format!("{why:#}")))? {
        return Err(bad_request(format!(
            "'{name}' isn't running, or wasn't started by this agent"
        )));
    }
    s.system("info", format!("Stopped digital worker {name}"));
    Ok(Json(json!({ "stopped": name })))
}

pub(super) async fn control(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ControlBody>,
) -> Result<Json<ControlStatus>, ApiError> {
    supervisor(&s)?
        .set_availability(&name, body.state, body.now)
        .await
        .map(Json)
        .map_err(refused)
}

pub(super) async fn pause(
    State(shared): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    set_paused(&shared, &name, true).await
}

pub(super) async fn resume(
    State(shared): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    set_paused(&shared, &name, false).await
}

async fn set_paused(shared: &Shared, name: &str, paused: bool) -> Result<Json<Value>, ApiError> {
    supervisor(shared)?
        .set_paused(name, paused)
        .await
        .map_err(refused)?;
    Ok(Json(json!({ "paused": paused })))
}

/// Changes a worker's settings, all those asked for or none (see [`workers::edit`]), and
/// answers with the worker as it is now. `applies_on_start` says that it runs, and reads some
/// of what changed only when it next starts.
pub(super) async fn edit(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<WorkerEdit>,
) -> Result<Json<Value>, ApiError> {
    changed(&s, move |me| workers::edit(me, &name, &body)).await
}

/// Takes a folder its owner doesn't share off a worker (see [`workers::take_off`]), and
/// answers with the worker as it is now.
pub(super) async fn take_off(
    State(s): State<AppState>,
    Path((name, folder)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    changed(&s, move |me| workers::take_off(me, &name, &folder)).await
}

/// Has `change` change one of this profile's workers, records what it changed in the worker's
/// audit log and the feed, and answers with the worker.
async fn changed(
    s: &Shared,
    change: impl FnOnce(&Profile) -> anyhow::Result<Edited> + Send + 'static,
) -> Result<Json<Value>, ApiError> {
    let sup = supervisor(s)?;
    let me = s.info.profile.reload().map_err(internal)?;
    let skills = me.skills();
    let offers = me.shares().map_err(internal)?;
    let (edited, offers) = tokio::task::spawn_blocking(move || {
        let edited = change(&me)?;
        // They can have changed while it waited for its turn to change the worker.
        let offers = me.shares().unwrap_or(offers);
        if !edited.changes.is_empty() {
            AuditLog::new(edited.worker.audit_path()).record_worker_edit(WorkerEditRecord {
                ts_ms: 0,
                worker_edit: edited.changes.clone(),
                by: me.name,
            });
        }
        anyhow::Ok((edited, offers))
    })
    .await
    .map_err(internal)?
    .map_err(refused)?;
    let worker = &edited.worker;
    let on_start = edited.read_on_start
        && matches!(
            sup.process(worker),
            Process::Running { .. } | Process::Elsewhere
        );
    if !edited.changes.is_empty() {
        s.system(
            "info",
            format!(
                "Changed digital worker {}: {}{}",
                worker.name,
                edited.changes.join("; "),
                if on_start {
                    " (some of it applies when it next starts)"
                } else {
                    ""
                }
            ),
        );
    }
    s.send(json!({ "type": "workers" }));
    let squads = s.squads.lock().unwrap().clone();
    let (trusted, peers) = (s.agent.trusted(), s.agent.peers());
    let owner = (&s.info.profile, &offers);
    let mut answer = worker_json(&sup, owner, worker, &skills, &trusted, &peers, &squads);
    if on_start {
        answer["applies_on_start"] = true.into();
    }
    Ok(Json(answer))
}

/// This profile's worker `name`, as its profile is now.
fn own_worker(s: &Shared, name: &str) -> Result<Profile, ApiError> {
    supervisor(s)?;
    let me = s.info.profile.reload().map_err(internal)?;
    workers::worker_of(&me, name).map_err(refused)
}

/// The end of a worker's log, running or not: empty until this agent first starts it.
pub(super) async fn log(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let file = workers::log_path(&own_worker(&s, &name)?);
    let path = file.clone();
    let (text, cut) = tokio::task::spawn_blocking(move || workers::log_end(&path))
        .await
        .map_err(internal)?
        .map_err(|e| internal(format!("reading the log of '{name}': {e}")))?;
    Ok(Json(json!({
        "name": name,
        "file": file.display().to_string(),
        "text": text,
        "cut": cut,
    })))
}

/// A page of a worker's audit log, asked for and answered as this agent's own is.
pub(super) async fn audit(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<AuditQuery>,
) -> Result<Json<Value>, ApiError> {
    let worker = own_worker(&s, &name)?;
    audit_of(&s, worker.audit_path(), q).await
}

/// Stops a worker this agent runs, deletes it (ending a factory agent's deployment on it),
/// and takes it off the allowlist and out of the squads. Refused while it runs outside
/// this agent, or when its stop didn't finish.
pub(super) async fn delete(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let sup = supervisor(&s)?;
    let me = s.info.profile.reload().map_err(internal)?;
    let worker = workers::worker_of(&me, &name).map_err(refused)?;
    if sup.process(&worker) == Process::Elsewhere {
        return Err(conflict(format!(
            "'{name}' is running outside this agent: stop it there (/quit or Ctrl+C), then delete it"
        )));
    }
    if let Err(why) = sup.stop(&name).await {
        return Err(conflict(format!(
            "'{name}' isn't deleted, as its stop didn't finish: try again in a moment ({why:#})"
        )));
    }
    let ended = workers::delete(&me, &name).map_err(|e| conflict(format!("{e:#}")))?;
    s.edit_trust(
        |trust| Ok(trust.remove(&name)),
        |agent, _| {
            agent.remove_trusted(&name);
        },
    )
    .map_err(super::trust_edit_error)?;
    let left = {
        let mut squads = s.squads.lock().unwrap();
        let left = squads.remove_member(&name);
        if !left.is_empty() {
            squads.save(&me.squads_path()).map_err(internal)?;
        }
        left
    };
    s.system(
        "info",
        format!(
            "Deleted digital worker {name}{}{}",
            if left.is_empty() {
                String::new()
            } else {
                format!("; it left squad(s) {}", left.join(", "))
            },
            if ended.is_empty() {
                String::new()
            } else {
                format!("; its deployment of {} ended", ended.join(", "))
            }
        ),
    );
    s.broadcast_peers();
    s.send(json!({ "type": "workers" }));
    for agent in &ended {
        s.send(json!({ "type": "factory", "agent": agent }));
    }
    Ok(Json(
        json!({ "deleted": name, "squads": left, "deployments_ended": ended }),
    ))
}

#[derive(Deserialize)]
pub(super) struct SignInBody {
    user: String,
    host: String,
}

/// Signs this profile in to Copilot with a GitHub CLI account (checked before it is
/// kept), so its workers can run Copilot.
pub(super) async fn sign_in_copilot(
    State(s): State<AppState>,
    Json(body): Json<SignInBody>,
) -> Result<Json<Value>, ApiError> {
    let mut me = s.info.profile.reload().map_err(internal)?;
    me.check_can_sign_in().map_err(refused)?;
    let tools = ProviderTools::new(&crate::setup::resolve_bridge(None));
    let method = LoginMethod::GhUser {
        user: body.user,
        host: body.host,
    };
    let account = tools
        .login(&mut me, Provider::Copilot, method)
        .await
        .map_err(refused)?;
    s.system(
        "info",
        format!("Signed {} in to Copilot as {account}", me.name),
    );
    s.send(json!({ "type": "workers" }));
    Ok(Json(json!({ "account": account })))
}
