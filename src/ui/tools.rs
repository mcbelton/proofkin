//! The web UI's "Plugins & tools" API: import plugins (fetched and reviewed before
//! anything is kept), offer MCP servers in shared folders (by hand, from an MCP
//! configuration or from a plugin) and pause, change or remove them, and add or
//! remove the profile's own skills. Values servers need (keys, tokens) are kept in
//! the profile and never sent back to the page.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use clap::ValueEnum;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal};
use crate::llm::Access;
use crate::mcp::{ArgRule, Fill, McpServer, McpTemplate};
use crate::mcp_preset::{McpPreset, PRESET_ACCESS};
use crate::plugins::{Fetched, Inspection, Plugin, Source, display_source};
use crate::shares::{DATA_SHARE, McpOffer, Share, ShareStore, parse_task_limit};
use crate::workers::follow::{self, Followed};

/// How long a fetched plugin waits to be imported, and how many may wait.
const STAGED_FOR: Duration = Duration::from_secs(30 * 60);
const MAX_STAGED: usize = 8;

struct Staged {
    at: Instant,
    fetched: Arc<Fetched>,
    /// The marketplace a plugin was picked from: its files may be in its checkout.
    _market: Option<Arc<Fetched>>,
}

/// Plugins and marketplaces fetched for review. Their temporary files go when they
/// are imported, replaced or expire.
#[derive(Default)]
pub(super) struct Staging(Mutex<HashMap<String, Staged>>);

impl Staging {
    fn put(&self, fetched: Arc<Fetched>, market: Option<Arc<Fetched>>) -> String {
        let token = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes()[..12]);
        let mut map = self.0.lock().unwrap();
        map.retain(|_, s| s.at.elapsed() < STAGED_FOR);
        while map.len() >= MAX_STAGED {
            let oldest = map.iter().min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => map.remove(&k),
                None => break,
            };
        }
        map.insert(
            token.clone(),
            Staged {
                at: Instant::now(),
                fetched,
                _market: market,
            },
        );
        token
    }

    fn get(&self, token: &str) -> Option<Arc<Fetched>> {
        let map = self.0.lock().unwrap();
        map.get(token)
            .filter(|s| s.at.elapsed() < STAGED_FOR)
            .map(|s| s.fetched.clone())
    }

    fn take(&self, token: &str) -> Option<Staged> {
        self.0
            .lock()
            .unwrap()
            .remove(token)
            .filter(|s| s.at.elapsed() < STAGED_FOR)
    }
}

pub(super) fn err400(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

fn expired() -> ApiError {
    bad_request("that review expired: fetch the plugin again")
}

/// A plugin for the page: what it holds, how to use its skills in plans and where
/// its MCP servers are offered.
fn plugin_json(
    p: &Plugin,
    skills: Option<&crate::skills::Skills>,
    shares: Option<&ShareStore>,
) -> Value {
    let listed = skills.map(|s| s.list()).unwrap_or_default();
    let agents = skills.map(|s| s.agents()).unwrap_or_default();
    json!({
        "name": p.name,
        "version": p.version,
        "description": p.description,
        "format": p.format,
        "source": display_source(&p.source),
        "commit": p.commit,
        "enabled": p.enabled,
        "installed_unix": p.installed_unix,
        "updated_unix": p.updated_unix,
        "skills": p.skills.iter().map(|s| {
            let short = skills.is_none()
                || listed.iter().any(|l| l.name == s.name && l.plugin.as_deref() == Some(p.name.as_str()));
            json!({
                "name": s.name,
                "description": s.description,
                "use": if short { s.name.clone() } else { format!("{}.{}", p.name, s.name) },
            })
        }).collect::<Vec<_>>(),
        "agents": p.agents.iter().map(|a| {
            let short = skills.is_none()
                || agents.iter().any(|l| l.name == a.name && l.plugin.as_deref() == Some(p.name.as_str()));
            json!({
                "name": a.name,
                "description": a.description,
                "skills": a.skills,
                "mcp": a.mcp,
                "use": if short { a.name.clone() } else { format!("{}.{}", p.name, a.name) },
            })
        }).collect::<Vec<_>>(),
        "mcp": p.mcp.iter().map(|(name, t)| json!({
            "name": name,
            "describe": t.describe(),
            "inputs": t.inputs,
            "tools": t.tools,
            "offered": shares.map(|sh| offered_in(sh, &p.name, name)).unwrap_or_default(),
        })).collect::<Vec<_>>(),
        "notes": p.notes,
    })
}

fn offered_in(shares: &ShareStore, plugin: &str, server: &str) -> Vec<Value> {
    shares
        .shares
        .iter()
        .flat_map(|share| {
            share
                .mcp
                .iter()
                .filter(|(_, d)| {
                    d.from
                        .as_ref()
                        .is_some_and(|f| f.plugin == plugin && f.server == server)
                })
                .map(|(name, d)| json!({ "share": share.name, "name": name, "paused": d.paused }))
        })
        .collect()
}

/// A server `share` offers, for the page, without its values. `unusable` says why no task in
/// the folder can use it, when it needs more access than the folder allows.
fn server_json(share: &Share, name: &str, d: &McpServer) -> Value {
    json!({
        "name": name,
        "describe": d.describe(),
        "access": d.access,
        "unusable": d.unusable_in(&share.name, share.max_access),
        "tools": d.tools,
        "workiq": d.workiq,
        "changes": d.changes,
        "description": d.description,
        "paused": d.paused,
        "plugin_off": d.plugin_off,
        "remote": d.url.is_some(),
        "plugin": d.from.as_ref().map(|f| json!({
            "plugin": f.plugin,
            "server": f.server,
            "values": f.values.keys().collect::<Vec<_>>(),
        })),
        "preset": d.preset.as_ref().map(|p| p.to_string()),
        "rules": d.arg_rules.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
        "peers": d.peers,
    })
}

/// For each access a server may need, why no task in `share` could use one that needs it, null
/// when the folder allows enough: the offer form warns with it before a server is offered.
fn unusable_at(share: &Share) -> Value {
    Access::value_variants()
        .iter()
        .map(|&access| {
            let server = McpServer {
                access,
                ..McpServer::local("", Vec::new())
            };
            let why = server.unusable_in(&share.name, share.max_access);
            (access.to_string(), json!(why))
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Gives the saved shared folders to the agent (peers learn what changed) and refreshes the page.
fn shares_changed(s: &Shared, note: String) {
    s.agent.publish_shares(&s.info.profile);
    s.system("info", note);
    s.send(json!({ "type": "tools" }));
}

/// Changes the profile's shared folders with `change` and has its digital workers follow (see
/// [`follow::update_shares`]), off the async threads: a worker's folders may be locked a while.
/// The caller then has the agent take them ([`crate::agent::Agent::publish_shares`]).
pub(super) async fn change_shares<T: Send + 'static>(
    s: &Shared,
    change: impl FnOnce(&mut ShareStore) -> anyhow::Result<T> + Send + 'static,
) -> Result<(T, Followed), ApiError> {
    let profile = s.info.profile.clone();
    let (out, _, followed) =
        tokio::task::spawn_blocking(move || follow::update_shares(&profile, change))
            .await
            .map_err(internal)?
            .map_err(err400)?;
    Ok((out, followed))
}

/// Says in the feed which digital workers followed a change of the shared folders, and which
/// couldn't, and adds them to the change's `answer` as `workers`, left out when there are none.
pub(super) fn say_followed(s: &Shared, followed: &Followed, mut answer: Value) -> Json<Value> {
    let notes = followed.notes();
    if notes.is_empty() {
        return Json(answer);
    }
    for note in notes {
        s.system(if note.warn { "warn" } else { "info" }, note.text);
    }
    s.send(json!({ "type": "workers" }));
    answer["workers"] = json!(followed);
    Json(answer)
}

pub(super) async fn list_plugins(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let plugins = profile.plugins().list().map_err(internal)?;
    let (skills, shares) = (profile.skills(), s.agent.shares());
    Ok(Json(json!({
        "plugins": plugins.iter().map(|p| plugin_json(p, Some(&skills), Some(&shares))).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub(super) struct PreviewBody {
    #[serde(default)]
    source: String,
    /// A marketplace fetched before, to pick `plugin` from.
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    plugin: Option<String>,
}

/// Fetches a plugin (or a marketplace's list of plugins) for review; nothing is
/// kept until it is imported with the returned token.
pub(super) async fn preview_plugin(
    State(s): State<AppState>,
    Json(body): Json<PreviewBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let store = profile.plugins();
    let creds = profile.github().ok();
    let listing = match body.token.as_deref() {
        Some(token) => s.staging.get(token).ok_or_else(expired)?,
        None => {
            let source = Source::parse(&body.source).map_err(err400)?;
            let fetched = crate::plugins::fetch(&source, &store.staging(), creds.as_ref())
                .await
                .map_err(err400)?;
            Arc::new(fetched)
        }
    };
    let pick = body.plugin.filter(|p| !p.trim().is_empty());
    match crate::plugins::inspect(&listing.root).map_err(err400)? {
        Inspection::Plugin(_) if pick.is_some() => {
            Err(bad_request("this is a plugin, not a marketplace"))
        }
        Inspection::Plugin(p) => {
            let exists = store.get(&p.name).is_ok();
            let token = s.staging.put(listing, None);
            Ok(Json(json!({
                "kind": "plugin",
                "token": token,
                "exists": exists,
                "plugin": plugin_json(&p, None, None),
            })))
        }
        Inspection::Marketplace { name, plugins } => {
            let Some(pick) = pick else {
                let token = s.staging.put(listing, None);
                return Ok(Json(json!({
                    "kind": "marketplace",
                    "token": token,
                    "name": name,
                    "plugins": plugins,
                })));
            };
            let entry = plugins.iter().find(|e| e.name == pick).ok_or_else(|| {
                bad_request(format!("marketplace '{name}' has no plugin '{pick}'"))
            })?;
            let fetched = listing
                .entry(entry, &store.staging(), creds.as_ref())
                .await
                .map_err(err400)?;
            let Inspection::Plugin(p) = crate::plugins::inspect(&fetched.root).map_err(err400)?
            else {
                return Err(bad_request(format!("'{pick}' is a marketplace itself")));
            };
            let exists = store.get(&p.name).is_ok();
            let token = s.staging.put(Arc::new(fetched), Some(listing));
            Ok(Json(json!({
                "kind": "plugin",
                "token": token,
                "exists": exists,
                "market": name,
                "plugin": plugin_json(&p, None, None),
            })))
        }
    }
}

#[derive(Deserialize)]
pub(super) struct InstallBody {
    token: String,
    #[serde(default)]
    rename: Option<String>,
}

/// Imports a reviewed plugin: its files are copied into the profile. Nothing runs.
pub(super) async fn install_plugin(
    State(s): State<AppState>,
    Json(body): Json<InstallBody>,
) -> Result<Json<Value>, ApiError> {
    let staged = s.staging.take(&body.token).ok_or_else(expired)?;
    let store = s.info.profile.plugins();
    let rename = body.rename.filter(|r| !r.trim().is_empty());
    let plugin = tokio::task::spawn_blocking(move || {
        let installed = store.install(&staged.fetched, rename.as_deref());
        drop(staged);
        installed
    })
    .await
    .map_err(internal)?
    .map_err(err400)?;
    s.system(
        "info",
        format!(
            "Imported plugin {}: {} skill(s), {} agent(s), {} MCP server template(s). Nothing in it ran.",
            plugin.name,
            plugin.skills.len(),
            plugin.agents.len(),
            plugin.mcp.len()
        ),
    );
    s.send(json!({ "type": "tools" }));
    let profile = &s.info.profile;
    Ok(Json(json!({
        "plugin": plugin_json(&plugin, Some(&profile.skills()), Some(&s.agent.shares())),
    })))
}

/// Fetches a plugin again from its source. Offered servers that now start
/// differently are paused for review.
pub(super) async fn update_plugin(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let store = profile.plugins();
    let old = store.get(&name).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let source = Source::parse(&old.source)
        .with_context(|| format!("can't update '{name}' from {}", display_source(&old.source)))
        .map_err(err400)?;
    let fetched = crate::plugins::fetch(&source, &store.staging(), profile.github().ok().as_ref())
        .await
        .map_err(err400)?;
    let ((plugin, changes), followed) =
        change_shares(&s, move |shares| store.update(&name, &fetched, shares)).await?;
    shares_changed(
        &s,
        format!(
            "Updated plugin {}: {}",
            plugin.name,
            changes.lines.join("; ")
        ),
    );
    let answer = json!({ "plugin": plugin.name, "changes": changes.lines });
    Ok(say_followed(&s, &followed, answer))
}

#[derive(Deserialize)]
pub(super) struct EnabledBody {
    enabled: bool,
}

pub(super) async fn toggle_plugin(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Result<Json<Value>, ApiError> {
    let store = s.info.profile.plugins();
    let plugin = name.clone();
    let (changes, followed) = change_shares(&s, move |shares| {
        store.set_enabled(&plugin, body.enabled, shares)
    })
    .await?;
    shares_changed(
        &s,
        format!(
            "Plugin {name} is {}",
            if body.enabled {
                "on"
            } else {
                "off: its skills and MCP servers no longer apply"
            }
        ),
    );
    let answer = json!({ "changes": changes.lines });
    Ok(say_followed(&s, &followed, answer))
}

pub(super) async fn remove_plugin(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = s.info.profile.plugins();
    let plugin = name.clone();
    let (changes, followed) =
        change_shares(&s, move |shares| store.remove(&plugin, shares)).await?;
    shares_changed(&s, format!("Removed plugin {name}"));
    let answer = json!({ "changes": changes.lines });
    Ok(say_followed(&s, &followed, answer))
}

/// The folders that can offer MCP servers, what each offers, the built-in servers' tested
/// versions, default access and tools, and the server templates of enabled plugins.
pub(super) async fn mcp_state(State(s): State<AppState>) -> Json<Value> {
    use crate::workiq::{
        changes::{ACTION_TOOL, TOOLS},
        gateway::{DISCOVERY_TOOLS, READ_TOOLS},
    };
    let shares = s.agent.shares();
    let plugins = s.info.profile.plugins().list().unwrap_or_default();
    Json(json!({
        "workiq": {
            "discovery": DISCOVERY_TOOLS,
            "read": READ_TOOLS,
            "write": TOOLS.into_iter().filter(|tool| *tool != ACTION_TOOL).collect::<Vec<_>>(),
            "actions": [ACTION_TOOL],
        },
        "azure_data_explorer": {
            "version": crate::mcp_preset::ADX_VERSION,
            "access": PRESET_ACCESS,
            "tools": crate::mcp_preset::ADX_TOOLS,
        },
        "devbox": {
            "version": crate::mcp_preset::DEVBOX_VERSION,
            "access": PRESET_ACCESS,
            "tools": crate::mcp_preset::DEVBOX_TOOLS,
        },
        "shares": shares.shares.iter().filter(|sh| sh.name != DATA_SHARE).map(|sh| json!({
            "name": sh.name,
            "path": sh.path,
            "max_access": sh.max_access,
            "unusable_at": unusable_at(sh),
            "mcp": sh.mcp.iter().map(|(n, d)| server_json(sh, n, d)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "templates": plugins.iter().filter(|p| p.enabled).flat_map(|p| p.mcp.iter().map(|(n, t)| json!({
            "plugin": p.name,
            "server": n,
            "describe": t.describe(),
            "inputs": t.inputs,
            "tools": t.tools,
        }))).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
pub(super) struct ParseBody {
    json: String,
}

fn parse_config_text(text: &str) -> anyhow::Result<(BTreeMap<String, McpTemplate>, Vec<String>)> {
    let value: Value = serde_json::from_str(text.trim().trim_start_matches('\u{feff}'))
        .context("that isn't valid JSON")?;
    crate::mcp::parse_config(&value, &BTreeMap::new())
}

/// The servers in a pasted MCP configuration, for review.
pub(super) async fn parse_mcp(Json(body): Json<ParseBody>) -> Result<Json<Value>, ApiError> {
    let (found, notes) = parse_config_text(&body.json).map_err(err400)?;
    Ok(Json(json!({
        "servers": found.iter().map(|(n, t)| json!({
            "server": n,
            "name": crate::mcp::server_name(n),
            "describe": t.describe(),
            "inputs": t.inputs,
            "tools": t.tools,
            "remote": t.url.is_some(),
        })).collect::<Vec<_>>(),
        "notes": notes,
    })))
}

fn clean(list: &[String]) -> Vec<String> {
    list.iter()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect()
}

fn filled(values: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    values
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

#[derive(Deserialize)]
pub(super) struct OfferBody {
    share: String,
    name: String,
    #[serde(default)]
    access: Option<Access>,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    values: BTreeMap<String, String>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    workiq: bool,
    #[serde(default)]
    changes: bool,
    /// The built-in Azure Data Explorer server, with its optional cluster and version.
    #[serde(default)]
    azure_data_explorer: bool,
    #[serde(default)]
    cluster_uri: Option<String>,
    #[serde(default)]
    version: Option<String>,
    /// The built-in Microsoft Dev Box server, with its optional version (#886).
    #[serde(default)]
    devbox: bool,
    /// Rules on its tools' arguments, besides those the server comes with: each as it shows
    /// and as `proofkin mcp add` takes it (`--allow-arg TOOL:ARG=VALUE[,VALUE…]`, …).
    #[serde(default)]
    rules: Vec<String>,
    /// From a plugin's template (`server`: which one).
    #[serde(default)]
    plugin: Option<String>,
    #[serde(default)]
    server: Option<String>,
    /// From an MCP configuration's text (`server`: which one).
    #[serde(default)]
    config: Option<String>,
    /// By hand: a local server's command line, or a remote server's URL.
    #[serde(default)]
    command_line: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    sse: bool,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    /// Other people's peers (allowlist names or `#squad`s) that may use it as the owner.
    #[serde(default)]
    peers: Vec<String>,
    /// The owner confirmed what those peers get as them (see [`super::ConfirmAsYou`]).
    #[serde(default)]
    confirm: bool,
}

fn nonblank(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

/// Refuses, until the request says `confirm`, a change that lets other people's peers use
/// MCP server `name` in `share` as the owner: `peers` in place of the ones it names now.
fn confirm_mcp_peers(
    s: &Shared,
    share: &str,
    name: &str,
    peers: &[String],
    confirm: bool,
) -> Result<(), ApiError> {
    let before = s
        .info
        .profile
        .shares()
        .ok()
        .and_then(|shares| {
            shares
                .get(share)
                .and_then(|sh| sh.mcp.get(name))
                .map(|server| server.peers.clone())
        })
        .unwrap_or_default();
    let as_you =
        crate::shares::profile_mcp_as_you(&s.info.profile, name, peers, &before).map_err(err400)?;
    if as_you.is_empty() || confirm {
        Ok(())
    } else {
        Err(super::ConfirmAsYou(as_you).answer())
    }
}

/// Offers an MCP server in a shared folder.
pub(super) async fn offer_mcp(
    State(s): State<AppState>,
    Json(body): Json<OfferBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    if body.changes && !body.workiq {
        return Err(bad_request(
            "Change tools are only configurable for Work IQ",
        ));
    }
    let built_in = [body.workiq, body.azure_data_explorer, body.devbox];
    if built_in.into_iter().filter(|on| *on).count() > 1 {
        return Err(bad_request(
            "Pick one built-in server: Work IQ, Azure Data Explorer or Microsoft Dev Box",
        ));
    }
    if !body.azure_data_explorer && nonblank(&body.cluster_uri).is_some() {
        return Err(bad_request(
            "A cluster URI is only for the built-in Azure Data Explorer server",
        ));
    }
    if !body.azure_data_explorer && !body.devbox && nonblank(&body.version).is_some() {
        return Err(bad_request(
            "A version is only for the built-in Azure Data Explorer and Microsoft Dev Box servers",
        ));
    }
    let arg_rules = body
        .rules
        .iter()
        .map(|rule| rule.trim())
        .filter(|rule| !rule.is_empty())
        .map(str::parse::<ArgRule>)
        .collect::<anyhow::Result<Vec<_>>>()
        .map_err(err400)?;
    let offer = McpOffer {
        share: body.share.clone(),
        name: body.name.trim().to_owned(),
        access: body.access.unwrap_or(if body.workiq {
            Access::ReadOnly
        } else if body.azure_data_explorer || body.devbox {
            PRESET_ACCESS
        } else {
            Access::Full
        }),
        tools: clean(&body.tools),
        description: body.description.clone(),
        arg_rules,
        replace: body.replace,
        peers: body.peers.clone(),
    };
    confirm_mcp_peers(&s, &offer.share, &offer.name, &offer.peers, body.confirm)?;
    let values = filled(&body.values);
    type Make = Box<dyn FnOnce(&std::path::Path) -> anyhow::Result<McpServer> + Send>;
    let make: Make = if body.workiq {
        if [
            &body.plugin,
            &body.config,
            &body.server,
            &body.command_line,
            &body.url,
        ]
        .into_iter()
        .any(|value| nonblank(value).is_some())
            || body.sse
            || !body.env.is_empty()
            || !body.headers.is_empty()
            || !values.is_empty()
        {
            return Err(bad_request(
                "Work IQ uses this agent's sign-in; do not supply a server or connection",
            ));
        }
        let mut server = McpServer::workiq(Vec::new());
        server.changes = body.changes;
        Box::new(|_| Ok(server))
    } else if body.azure_data_explorer || body.devbox {
        let what = if body.devbox {
            "Microsoft Dev Box"
        } else {
            "Azure Data Explorer"
        };
        if [
            &body.plugin,
            &body.config,
            &body.server,
            &body.command_line,
            &body.url,
        ]
        .into_iter()
        .any(|value| nonblank(value).is_some())
            || body.sse
            || !body.env.is_empty()
            || !body.headers.is_empty()
            || !values.is_empty()
        {
            return Err(bad_request(format!(
                "The {what} server starts with its own command; do not supply a server or \
                 connection"
            )));
        }
        let preset = if body.devbox {
            McpPreset::devbox(nonblank(&body.version))
        } else {
            McpPreset::azure_data_explorer(nonblank(&body.version), nonblank(&body.cluster_uri))
        }
        .map_err(err400)?;
        let server = preset.server(&offer.tools).map_err(err400)?;
        // The offer must hold before the server is made ready, a Dev Box server's package
        // installed with npm and checked (#886), and is saved once it is.
        profile
            .shares()
            .and_then(|mut shares| shares.offer_mcp(&offer, |_| Ok(server.clone())))
            .map_err(err400)?;
        preset
            .ready()
            .await
            .with_context(|| format!("MCP server '{}' wasn't added", offer.name))
            .map_err(err400)?;
        Box::new(|_| Ok(server))
    } else if let Some(plugin) = nonblank(&body.plugin) {
        let (store, plugin) = (profile.plugins(), plugin.to_owned());
        let template = store
            .get(&plugin)
            .and_then(|p| p.pick_server(nonblank(&body.server), &offer.name))
            .map_err(err400)?;
        Box::new(move |folder| store.instantiate(&plugin, &template, folder, &values))
    } else if let Some(config) = nonblank(&body.config) {
        let (mut found, _) = parse_config_text(config).map_err(err400)?;
        let server = nonblank(&body.server)
            .ok_or_else(|| bad_request("pick a server of the configuration"))?;
        let template = found
            .remove(server)
            .ok_or_else(|| bad_request(format!("the configuration has no server '{server}'")))?;
        Box::new(move |folder| {
            template.instantiate(&Fill {
                plugin_root: None,
                data_dir: None,
                folder,
                values: &values,
            })
        })
    } else {
        let mut server = match (nonblank(&body.command_line), nonblank(&body.url)) {
            (Some(line), None) => {
                let words = crate::mcp::split_command(line).map_err(err400)?;
                let (command, args) = words
                    .split_first()
                    .ok_or_else(|| bad_request("the command is empty"))?;
                McpServer::local(command.clone(), args.to_vec())
            }
            (None, Some(url)) => McpServer::remote(url, body.sse),
            (Some(_), Some(_)) => return Err(bad_request("give a command or a URL, not both")),
            (None, None) => {
                return Err(bad_request(
                    "give the server's command (a local server) or its URL (a remote server)",
                ));
            }
        };
        let pairs = |map: &BTreeMap<String, String>| -> BTreeMap<String, String> {
            map.iter()
                .filter(|(k, _)| !k.trim().is_empty())
                .map(|(k, v)| (k.trim().to_owned(), v.clone()))
                .collect()
        };
        server.env = pairs(&body.env);
        server.headers = pairs(&body.headers);
        Box::new(|_| Ok(server))
    };
    let (offer, ((server, workiq), followed)) = {
        let offer = Arc::new(offer);
        let offered = offer.clone();
        let changed = change_shares(&s, move |shares| {
            let server = shares.offer_mcp(&offered, make)?;
            let share = shares
                .get(&offered.share)
                .with_context(|| format!("no share named '{}'", offered.share))?;
            Ok((server_json(share, &offered.name, &server), server.workiq))
        })
        .await?;
        (offer, changed)
    };
    // A plugin's or a configuration's server may be Work IQ too.
    let subject = if workiq {
        "eligible tasks"
    } else {
        "peers' tasks"
    };
    shares_changed(
        &s,
        format!(
            "'{}' offers MCP server '{}' to {subject} with at least {} access",
            offer.share, offer.name, offer.access
        ),
    );
    let answer = json!({ "server": server });
    Ok(say_followed(&s, &followed, answer))
}

#[derive(Deserialize)]
pub(super) struct TeamBody {
    #[serde(default)]
    plan: Option<String>,
    /// This agent's model writes the team plan for each team step, in place of a plan.
    #[serde(default)]
    model: bool,
    /// With `model`: the owner approves each plan its model writes before it runs.
    #[serde(default)]
    approve: bool,
}

pub(super) fn no_share(name: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("this agent shares no folder named '{name}'") })),
    )
}

/// Sets the team plan of a shared folder, or has this agent's model write one for each
/// team step (`"model": true`), each approved by the owner first with `"approve": true`.
pub(super) async fn set_team(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<TeamBody>,
) -> Result<Json<Value>, ApiError> {
    if body.model {
        if body
            .plan
            .as_deref()
            .is_some_and(|plan| !plan.trim().is_empty())
        {
            return Err(bad_request(
                "send either the team plan or \"model\": true (this agent's model writes one for each team step), not both",
            ));
        }
        return set_team_model(&s, &name, body.approve);
    }
    if body.approve {
        return Err(bad_request(
            "\"approve\" is for the team plans this agent's model writes: send it with \"model\": true",
        ));
    }
    let Some(plan) = body.plan else {
        return Err(bad_request(
            "send the team plan as {\"plan\": \"...\"}, or {\"model\": true} to have this agent's model write one for each team step (with \"approve\": true, you approve each plan before it runs)",
        ));
    };
    let steps = if name == DATA_SHARE {
        0
    } else {
        crate::team::validate_template(&plan)
            .map_err(err400)?
            .steps
            .len()
    };
    let (found, _) = s
        .info
        .profile
        .update_shares(|shares| {
            if name != DATA_SHARE && shares.get(&name).is_none() {
                return Ok(false);
            }
            shares.set_team(&name, Some(plan.clone()))?;
            Ok(true)
        })
        .map_err(err400)?;
    if !found {
        return Err(no_share(&name));
    }
    shares_changed(
        &s,
        format!(
            "'{name}' takes team steps (a team plan of {steps} step{})",
            if steps == 1 { "" } else { "s" }
        ),
    );
    Ok(Json(json!({ "name": name, "steps": steps })))
}

/// Has this agent's model write the team plan for each team step shared folder `name`
/// takes, in place of a written one; with `approve`, the owner approves each plan first.
fn set_team_model(s: &Shared, name: &str, approve: bool) -> Result<Json<Value>, ApiError> {
    let (found, _) = s
        .info
        .profile
        .update_shares(|shares| {
            if name != DATA_SHARE && shares.get(name).is_none() {
                return Ok(false);
            }
            shares.set_team_model(name, approve)?;
            Ok(true)
        })
        .map_err(err400)?;
    if !found {
        return Err(no_share(name));
    }
    shares_changed(
        s,
        format!(
            "'{name}' takes team steps; its model writes the team plan for each one{}",
            if approve { ", approved by you" } else { "" }
        ),
    );
    Ok(Json(
        json!({ "name": name, "model": true, "approve": approve }),
    ))
}

/// Removes the team plan of a shared folder, or stops its model writing them.
pub(super) async fn remove_team(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (found, _) = s
        .info
        .profile
        .update_shares(|shares| {
            if shares.get(&name).is_none() {
                return Ok(false);
            }
            shares.set_team(&name, None)?;
            Ok(true)
        })
        .map_err(err400)?;
    if !found {
        return Err(no_share(&name));
    }
    shares_changed(&s, format!("'{name}' no longer takes team steps"));
    Ok(Json(json!({ "name": name })))
}

#[derive(Deserialize)]
pub(super) struct TasksBody {
    tasks: String,
}

pub(super) async fn set_task_limit(
    State(s): State<AppState>,
    Path(name): Path<String>,
    body: Result<Json<TasksBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) =
        body.map_err(|_| bad_request("send 'tasks' as a number in quotes or 'any'"))?;
    let limit = parse_task_limit(&body.tasks).map_err(err400)?;
    if s.agent.shares().get(&name).is_none() {
        return Err(no_share(&name));
    }
    let folder = name.clone();
    let (_, followed) =
        change_shares(&s, move |shares| shares.set_task_limit(&folder, limit)).await?;
    s.agent.publish_shares(&s.info.profile);
    s.broadcast_me();
    let answer = json!({ "name": name, "task_limit": limit });
    Ok(say_followed(&s, &followed, answer))
}

#[derive(Deserialize)]
pub(super) struct PullRequestsBody {
    on: bool,
    /// You approve each one before it is opened; absent keeps how it is.
    approval: Option<bool>,
    /// In a repository without CI, the boss merges on the checks this agent ran (#1153);
    /// absent keeps how it is.
    merge_without_ci: Option<bool>,
}

/// Lets peers with edit access end their plans with pull request steps in a shared
/// folder (a linked repository shared with worktrees), each opened once you approve it if
/// you like, or stops letting them. In a repository without CI, the boss may merge them on
/// the checks this agent ran, if you like.
pub(super) async fn set_pull_requests(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<PullRequestsBody>,
) -> Result<Json<Value>, ApiError> {
    if body.on {
        crate::github::RepoStore::load(&s.info.profile.repos_path())
            .map_err(err400)?
            .get(&name)
            .map_err(|_| {
                bad_request(format!(
                    "'{name}' isn't a linked GitHub repository: pull requests are opened in one (link it under Repositories)"
                ))
            })?;
    }
    let (mut approval, mut without_ci) = (false, false);
    let (found, _) = s
        .info
        .profile
        .update_shares(|shares| {
            let Some(share) = shares.get(&name) else {
                return Ok(false);
            };
            approval = body.approval.unwrap_or(share.pull_request_approval);
            without_ci = body.on && body.merge_without_ci.unwrap_or(share.merge_without_ci);
            shares.set_pull_requests(&name, body.on, approval)?;
            if body.on {
                shares.set_merge_without_ci(&name, without_ci)?;
            }
            Ok(true)
        })
        .map_err(err400)?;
    if !found {
        return Err(no_share(&name));
    }
    let approval = body.on && approval;
    let merges = if without_ci {
        "; without CI, the boss merges them on this agent's checks"
    } else {
        ""
    };
    shares_changed(
        &s,
        if approval {
            format!(
                "'{name}' takes pull request steps from peers with edit access, each once you approve it{merges}"
            )
        } else if body.on {
            format!("'{name}' takes pull request steps from peers with edit access{merges}")
        } else {
            format!("'{name}' no longer takes pull request steps")
        },
    );
    Ok(Json(json!({
        "name": name,
        "on": body.on,
        "approval": approval,
        "merge_without_ci": without_ci,
    })))
}

/// The pull request reviews this agent does for peers (#1127): what it reviews, for whom
/// and with what, and what the form offers (linked folders, peers, skills, agent roles).
/// Also whether automatic approvals are forbidden, and by what, and the peers that are
/// another person's agents, with that person's GitHub login (#1209).
fn reviews_json(s: &Shared) -> Value {
    use crate::pulls::peer_review::{PeerReviewer as _, ProfileReviewer};
    let profile = &s.info.profile;
    let shares = s.agent.shares();
    let repos = crate::github::RepoStore::load(&profile.repos_path())
        .map(|store| store.repos)
        .unwrap_or_default();
    let linked = || {
        shares
            .shares
            .iter()
            .filter(|share| share.name != DATA_SHARE && repos.iter().any(|r| r.name == share.name))
    };
    let folders: Vec<&str> = linked().map(|share| share.name.as_str()).collect();
    // The page's own shares are empty while this agent doesn't serve; the form still needs these.
    let folder_access: BTreeMap<&str, Access> = linked()
        .map(|share| (share.name.as_str(), share.max_access))
        .collect();
    let offers: Vec<Value> = shares
        .reviews
        .iter()
        .map(|offer| {
            let approve: serde_json::Map<String, Value> = offer
                .requesters
                .iter()
                .filter_map(|name| {
                    let policy = offer.approve_for(name)?;
                    Some((
                        name.clone(),
                        json!({
                            "mode": policy.mode.as_str(),
                            "never": policy.never,
                            "max_lines": policy.max_lines(),
                            "per_hour": policy.per_hour(),
                            "comment_only": policy.comment_only,
                        }),
                    ))
                })
                .collect();
            json!({
                "repo": offer.repo,
                "folder": offer.is_folder(),
                "requesters": offer.requesters,
                "engine": offer.engine.to_string(),
                "engine_label": offer.engine.label(),
                "model": offer.model,
                "approve": approve,
            })
        })
        .collect();
    let peers: Vec<String> = s
        .agent
        .trusted()
        .peers
        .iter()
        .map(|p| p.name.clone())
        .collect();
    let skills = profile.skills();
    let reviewer = ProfileReviewer::new(profile.clone(), None);
    let login = reviewer.account().map(|(_, login)| login);
    let trust = saved_trust(s);
    let owners = crate::trust::Own::of(profile);
    let people: serde_json::Map<String, Value> = trust
        .peers
        .iter()
        .filter_map(|peer| {
            let person = trust.other_person(&owners, &peer.id)?;
            Some((peer.name.clone(), Value::String(person)))
        })
        .collect();
    json!({
        "offers": offers,
        "folders": folders,
        "folder_access": folder_access,
        "peers": peers,
        "login": login,
        "skills": skills.list().into_iter().map(|skill| skill.name).collect::<Vec<_>>(),
        "agents": skills.agents().into_iter().map(|agent| agent.name).collect::<Vec<_>>(),
        "serving": s.info.serving,
        "never_approve": crate::pulls::peer_approve::DEFAULT_NEVER_APPROVE,
        "max_lines": crate::pulls::peer_approve::DEFAULT_MAX_LINES,
        "per_hour": crate::pulls::peer_approve::DEFAULT_PER_HOUR,
        "auto_forbidden_by": reviewer.auto_approvals().forbidden_by,
        "people": people,
    })
}

/// The allowlist as saved, which the CLI changes without reloading the live allowlist
/// (`peers github`, `peers own`); the live allowlist when it can't be read.
fn saved_trust(s: &Shared) -> crate::trust::TrustStore {
    s.info.profile.trust().unwrap_or_else(|_| s.agent.trusted())
}

pub(super) async fn reviews(State(s): State<AppState>) -> Json<Value> {
    Json(reviews_json(&s))
}

#[derive(Deserialize)]
pub(super) struct ReviewsBody {
    /// A shared folder linked to the repository, or `owner/repo`.
    repo: String,
    on: bool,
    #[serde(default)]
    requesters: Vec<String>,
    /// `skill:<name>`, `agent:<role>` or `copilot-review`; absent keeps how it is.
    #[serde(default)]
    engine: Option<String>,
    /// Choosing Default sends an empty string. Omitting the field keeps the saved model.
    #[serde(default)]
    model: Option<String>,
    /// `off`, `ask` or `auto` (#1128); absent keeps how it is.
    #[serde(default)]
    approve: Option<String>,
    /// Never-approve globs added to the defaults.
    #[serde(default)]
    never_approve: Vec<String>,
    #[serde(default)]
    max_lines: Option<u32>,
    #[serde(default)]
    per_hour: Option<u32>,
    /// With `auto`: post its automatic decisions as a comment review, never an approval
    /// (#1209).
    #[serde(default)]
    comment_only: bool,
    /// The GitHub logins of the people whose agents the owner confirmed approving
    /// automatically for (#1209): see [`crate::pulls::peer_approve::confirm_people`].
    #[serde(default)]
    confirm_person: Vec<String>,
}

/// Opts this agent in or out of reviewing a repository's pull requests for peers, and of
/// approving them.
pub(super) async fn set_reviews(
    State(s): State<AppState>,
    body: Result<Json<ReviewsBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    use crate::pulls::peer_approve::{ApproveMode, ApprovePolicy, confirm_people};
    use crate::pulls::peer_review::{PeerReviewer as _, ProfileReviewer};
    let Json(body) = body.map_err(|_| {
        bad_request("send the repository, on, and the peers it reviews for (requesters)")
    })?;
    let approve = body
        .approve
        .as_deref()
        .map(ApproveMode::parse)
        .transpose()
        .map_err(err400)?;
    if !body.on && approve.is_some_and(|mode| mode != ApproveMode::Off) {
        return Err(bad_request(
            "turning reviews off stops approving too: it approves only what it reviews",
        ));
    }
    if body.comment_only && !(body.on && approve == Some(ApproveMode::Auto)) {
        return Err(bad_request(
            "comment-only is for automatic approvals: choose auto, or leave it out",
        ));
    }
    let reviewer = ProfileReviewer::new(s.info.profile.clone(), None);
    if let Some(mode) = approve.filter(|_| body.on) {
        // Refused while this profile, its owner or the enterprise forbids it (#1209).
        reviewer.auto_approvals().check(mode).map_err(err400)?;
    }
    let trust = saved_trust(&s);
    let owners = crate::trust::Own::of(&s.info.profile);
    let engine = body
        .engine
        .as_deref()
        .map(str::trim)
        .filter(|engine| !engine.is_empty())
        .map(crate::pulls::peer_review::ReviewEngine::parse)
        .transpose()
        .map_err(err400)?;
    let requesters: Vec<String> = body
        .requesters
        .iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    s.info
        .profile
        .update_shares(|shares| {
            if body.on && approve == Some(ApproveMode::Auto) {
                // Another person's agent: its approvals post with this account (#1209).
                let people = shares.auto_for_other_people(&body.repo, &requesters, &trust, &owners);
                confirm_people(
                    &people,
                    &body.confirm_person,
                    "confirm_person [\"{login}\"]",
                )?;
            }
            shares.set_reviews(&body.repo, body.on, &requesters, engine, body.model.clone())?;
            if body.on && body.model.as_deref() == Some("") {
                let offer = shares
                    .reviews
                    .iter_mut()
                    .find(|o| o.repo.eq_ignore_ascii_case(body.repo.trim()))
                    .context("review offer missing after save")?;
                offer.model = None;
            }
            if let Some(mode) = approve.filter(|_| body.on) {
                let policy = ApprovePolicy {
                    mode,
                    never: body
                        .never_approve
                        .iter()
                        .map(|glob| glob.trim().to_owned())
                        .filter(|glob| !glob.is_empty())
                        .collect(),
                    max_lines: body.max_lines,
                    per_hour: body.per_hour,
                    comment_only: body.comment_only,
                };
                shares.set_approve(&body.repo, &requesters, policy)?;
            }
            Ok(())
        })
        .map_err(err400)?;
    let (repo, who) = (body.repo.trim(), requesters.join(", "));
    let approving = match approve.filter(|_| body.on) {
        Some(ApproveMode::Off) => format!("; doesn't approve them for {who}"),
        Some(ApproveMode::Auto) if body.comment_only => {
            format!("; comments automatically for {who}, never approving (comment-only)")
        }
        Some(mode) => format!("; {} for {who}", mode.describe()),
        None => String::new(),
    };
    shares_changed(
        &s,
        if body.on {
            format!("Reviews {repo}'s pull requests for {who}{approving}")
        } else {
            format!("No longer reviews {repo}'s pull requests for {who}")
        },
    );
    Ok(Json(reviews_json(&s)))
}

#[derive(Deserialize)]
pub(super) struct OfferEdit {
    #[serde(default)]
    access: Option<Access>,
    #[serde(default)]
    tools: Option<Vec<String>>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    paused: Option<bool>,
    #[serde(default)]
    changes: Option<bool>,
    /// New values for a plugin's server (blank: keep the current one).
    #[serde(default)]
    values: BTreeMap<String, String>,
    /// Other people's peers (allowlist names or `#squad`s) that may use it as the owner,
    /// in place of the ones it names; absent keeps them.
    #[serde(default)]
    peers: Option<Vec<String>>,
    /// The owner confirmed what newly named peers get as them.
    #[serde(default)]
    confirm: bool,
}

/// Changes an offered server: its access, tools, description, paused state or (a
/// plugin's server) values, which makes it again from the plugin's template.
pub(super) async fn edit_mcp(
    State(s): State<AppState>,
    Path((share, name)): Path<(String, String)>,
    Json(body): Json<OfferEdit>,
) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let store = profile.plugins();
    let values = filled(&body.values);
    let peers = body
        .peers
        .as_deref()
        .map(crate::shares::parse_mcp_peers)
        .transpose()
        .map_err(err400)?;
    if let Some(peers) = &peers {
        confirm_mcp_peers(&s, &share, &name, peers, body.confirm)?;
    }
    let (in_share, server_name) = (share.clone(), name.clone());
    let (server, followed) = change_shares(&s, move |shares| {
        let (share, name) = (in_share, server_name);
        let folder = shares
            .get(&share)
            .map(|sh| sh.path.clone())
            .with_context(|| format!("no share named '{share}'"))?;
        shares.edit_mcp(&share, &name, |server| {
            if !values.is_empty() {
                let origin = server.from.clone().context(
                    "only a plugin's servers take new values here; remove this one and add it again",
                )?;
                let mut merged = origin.values.clone();
                merged.extend(values);
                let mut fresh =
                    store.instantiate(&origin.plugin, &origin.server, &folder, &merged)?;
                fresh.access = server.access;
                fresh.tools = server.tools.clone();
                fresh.description = server.description.clone();
                fresh.paused_as(server);
                fresh.given_from = server.given_from.clone();
                fresh.add_rules(&server.arg_rules);
                *server = fresh;
            }
            if let Some(access) = body.access {
                server.access = access;
            }
            if let Some(tools) = &body.tools {
                server.tools = clean(tools);
            }
            if let Some(changes) = body.changes {
                if !server.workiq {
                    anyhow::bail!("Change tools are only configurable for Work IQ");
                }
                server.changes = changes;
            }
            if let Some(description) = &body.description {
                server.description = description.trim().to_owned();
            }
            if let Some(paused) = body.paused {
                server.set_paused(paused);
            }
            if let Some(peers) = peers {
                server.peers = peers;
            }
            Ok(())
        })?;
        Ok(shares.get(&share).and_then(|sh| {
            let server = sh.mcp.get(&name)?;
            Some((server_json(sh, &name, server), server.paused))
        }))
    })
    .await?;
    let (server, paused) = server.ok_or_else(|| internal("the server is gone"))?;
    shares_changed(
        &s,
        format!(
            "MCP server '{name}' in '{share}' {}",
            if paused { "is paused" } else { "is offered" }
        ),
    );
    let answer = json!({ "server": server });
    Ok(say_followed(&s, &followed, answer))
}

pub(super) async fn remove_mcp(
    State(s): State<AppState>,
    Path((share, name)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let (in_share, server) = (share.clone(), name.clone());
    let (_, followed) = change_shares(&s, move |shares| {
        if !shares.remove_mcp(&in_share, &server)? {
            anyhow::bail!("'{in_share}' offers no MCP server named '{server}'");
        }
        Ok(())
    })
    .await?;
    shares_changed(
        &s,
        format!("'{share}' no longer offers MCP server '{name}'"),
    );
    Ok(say_followed(&s, &followed, json!({ "removed": name })))
}

#[derive(Deserialize)]
pub(super) struct SkillBody {
    #[serde(default)]
    name: String,
    text: String,
}

/// Adds (or replaces) one of the profile's own skills; its name comes from the
/// body or the skill's front matter.
pub(super) async fn add_skill(
    State(s): State<AppState>,
    Json(body): Json<SkillBody>,
) -> Result<Json<Value>, ApiError> {
    let name = Some(body.name.trim().to_owned())
        .filter(|n| !n.is_empty())
        .or_else(|| crate::skills::front_matter_name(&body.text))
        .ok_or_else(|| bad_request("give the skill a name, or a name: line in its front matter"))?;
    let skills = s.info.profile.skills();
    let replaced = skills
        .list()
        .into_iter()
        .find(|x| x.name == name)
        .map(|x| x.source);
    skills.add(&name, &body.text).map_err(err400)?;
    s.system("info", format!("Saved skill {name}"));
    s.send(json!({ "type": "tools" }));
    Ok(Json(json!({ "name": name, "replaced": replaced })))
}

pub(super) async fn remove_skill(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match s.info.profile.skills().remove(&name) {
        Ok(true) => {
            s.system("info", format!("Removed skill {name}"));
            s.send(json!({ "type": "tools" }));
            Ok(Json(json!({ "removed": name })))
        }
        Ok(false) => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("the profile has no skill of its own named '{name}'") })),
        )),
        Err(e) => Err(err400(e)),
    }
}

/// Adds or replaces one of the profile's agents (named by the body, else its front
/// matter).
pub(super) async fn add_agent(
    State(s): State<AppState>,
    Json(body): Json<SkillBody>,
) -> Result<Json<Value>, ApiError> {
    let name = Some(body.name.trim().to_owned())
        .filter(|n| !n.is_empty())
        .or_else(|| crate::skills::front_matter_name(&body.text))
        .ok_or_else(|| bad_request("give the agent a name, or a name: line in its front matter"))?;
    let skills = s.info.profile.skills();
    let replaced = skills
        .agents()
        .into_iter()
        .find(|a| a.name == name)
        .map(|a| a.source);
    let agent = skills.add_agent(&name, &body.text).map_err(err400)?;
    s.system("info", format!("Saved agent {name}"));
    s.send(json!({ "type": "tools" }));
    Ok(Json(json!({ "agent": agent, "replaced": replaced })))
}

pub(super) async fn remove_agent(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match s.info.profile.skills().remove_agent(&name) {
        Ok(true) => {
            s.system("info", format!("Removed agent {name}"));
            s.send(json!({ "type": "tools" }));
            Ok(Json(json!({ "removed": name })))
        }
        Ok(false) => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("the profile has no agent of its own named '{name}'") })),
        )),
        Err(e) => Err(err400(e)),
    }
}
