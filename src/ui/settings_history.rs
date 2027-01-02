//! The web UI's API for the settings history (#2622, see [`crate::settings_history`]): each
//! change to the Inbox handlers' policies, the stand-in's settings and instructions, chat
//! memory, the messages to code owners, who those are and the allowlist, with who made it, when
//! and from where, and Restore previous value.

use axum::Json;
use axum::extract::{FromRequest, Query, Request, State};
use axum::http::StatusCode;
use iroh::EndpointId;
use serde::Deserialize;
use serde_json::{Value, json};

use super::peers::{ShellConsentNeeded, check_repo_grant, granted_shares, trust_edit_error};
use super::{ApiError, AppState, ConfirmAsYou, bad_request, internal, is_local_request};
use crate::approval_messages::people;
use crate::approval_messages::settings::{ApprovalMessages, HISTORY_KEY};
use crate::chats::Conversations;
use crate::inbox::actions::{builtin, handlers};
use crate::profile::Profile;
use crate::settings_history::{Change, History, NotRestorable, Origin};
use crate::standin::StandIn;
use crate::trust::{Own, PEER_SETTING, PeerSettings, TrustStore, needs_shell_consent};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HistoryQuery {
    /// Only this setting's changes.
    setting: Option<String>,
}

/// `GET /api/settings/history[?setting=KEY]`: each setting's changes, newest first, with
/// whether each can be restored now and why not (see [`History::to_json`]). Who code owners are
/// comes with their addresses, so only the owner at this machine gets those changes.
pub(super) async fn list(
    State(s): State<AppState>,
    Query(query): Query<HistoryQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let local = is_local_request(&s, &req);
    listed(&s, local, query.setting.as_deref()).map(Json)
}

/// The history as a page at this machine gets it, or another one (not `local`).
fn listed(s: &AppState, local: bool, only: Option<&str>) -> Result<Value, ApiError> {
    let profile = &s.profile_now();
    let mut history = History::load(&History::path(&profile.dir)).map_err(failed)?;
    if super::approval_messages::owner_here(s, local).is_err() {
        let settings = &mut history.settings;
        settings.retain(|setting, _| !setting.starts_with(people::HISTORY_KEY));
    }
    let standin = StandIn::load(&profile.standin_path()).map_err(failed)?;
    let trust = profile.trust().map_err(failed)?;
    let mut current = crate::standin::history::values(&standin);
    current.extend(
        Conversations::of(profile)
            .settings()
            .map_err(failed)?
            .history_values(),
    );
    current.extend(trust.setting_values());
    current.extend(handlers::Handlers::load(profile).map_err(failed)?.values());
    // Messages to code owners that can't be read keep only their own changes from being
    // restored. What each last change set stands in for the value, so that it is refused below
    // with that reason, not as changed since.
    let unread = match ApprovalMessages::load(profile) {
        Ok(messages) => {
            current.extend(messages.values());
            None
        }
        Err(e) => {
            let own = history.settings.iter();
            let own = own.filter(|(setting, _)| setting.starts_with(HISTORY_KEY));
            current.extend(own.filter_map(|(setting, changes)| {
                Some((setting.clone(), changes.last()?.after.clone()))
            }));
            Some(format!("messages to code owners can't be read: {e:#}"))
        }
    };
    // No person is restored, whatever holds now: each is refused below with that reason.
    let people = history.settings.iter();
    let people = people.filter(|(setting, _)| setting.starts_with(people::HISTORY_KEY));
    current.extend(
        people.filter_map(|(key, changes)| Some((key.clone(), changes.last()?.after.clone()))),
    );
    // A change that still holds is listed as not restorable all the same where its restore
    // would be refused, saying why.
    Ok(history.to_json_checked(&current, only, |setting, change| {
        if setting.starts_with(HISTORY_KEY) {
            unread.clone()
        } else if setting.starts_with(people::HISTORY_KEY) {
            Some(people::NOT_RESTORED.to_owned())
        } else if let Some(kind) = setting
            .strip_prefix("handler.")
            .and_then(|rest| rest.strip_suffix(".policies"))
        {
            handlers::policies_restore_refused(kind, change)
        } else if let Some(id) = setting.strip_prefix(PEER_SETTING) {
            peer_restore_refused(&trust, id, change)
        } else {
            crate::standin::history::restore_refused(&standin, setting)
        }
    }))
}

/// Why restoring `change` of allowlisted peer `id`'s settings is refused though it still
/// holds: it removed the peer, which takes its ticket or an invite, or another peer has the
/// name it would get back.
fn peer_restore_refused(trust: &TrustStore, id: &str, change: &Change) -> Option<String> {
    if change.before.is_null() {
        return None;
    }
    if change.after.is_null() {
        return Some(NOT_ALLOWED.to_owned());
    }
    let peer: EndpointId = id.parse().ok()?;
    let before: PeerSettings = serde_json::from_value(change.before.clone()).ok()?;
    trust.settings_refused(&peer, &before)
}

const NOT_ALLOWED: &str =
    "that peer is no longer on the allowlist: allow it again with its ticket or an invite";

fn failed(e: anyhow::Error) -> ApiError {
    internal(format!("{e:#}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RestoreBody {
    /// The setting's key, as the history lists it.
    setting: String,
    /// The change to restore: its setting gets the value it had before.
    change: u64,
    /// For a peer: the owner confirmed what another person's peer gets as them.
    #[serde(default)]
    confirm: bool,
    /// For a peer: the owner's explicit choice that another person's peer may run shell
    /// commands here.
    #[serde(default)]
    allow_shell: bool,
    /// For messages to code owners: what the owner agreed to, as the `agree` of the answer
    /// before said it.
    #[serde(default)]
    agreed: Vec<String>,
}

/// `POST /api/settings/history/restore {setting, change}`: sets the value `setting` had before
/// the change `change` back, as the owner's change in the web UI, which the history records as
/// a restore of it; answers the setting's history then. Refused with 409, changing nothing,
/// when the setting no longer holds the value that change set, and 404 when the history no
/// longer has that change. A peer's grants are checked as the allowlist's Change… checks
/// them, and messages to code owners are restored only by the owner at this machine, once
/// their channel is checked and the owner agreed to messages that reach more, as they are
/// changed.
pub(super) async fn restore(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let local = is_local_request(&s, &req);
    let Json(body) = Json::<RestoreBody>::from_request(req, &())
        .await
        .map_err(|e| (e.status(), Json(json!({ "error": e.body_text() }))))?;
    restored(s, local, body).await
}

/// What [`restore`] does with `body`, asked at this machine or not (`local`).
pub(super) async fn restored(
    s: AppState,
    local: bool,
    body: RestoreBody,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let setting = body.setting.trim().to_owned();
    if setting.starts_with(HISTORY_KEY) {
        use super::approval_messages::{asks_first, connections, owner_here};

        let profile = owner_here(&s, local)?;
        let (connections, origin) = (connections(&s, &profile)?, Origin::web_ui());
        let (id, agreed) = (body.change, &body.agreed);
        crate::approval_messages::restore(&profile, &connections, &setting, id, origin, agreed)
            .await
            .map_err(|e| asks_first(&e).unwrap_or_else(|| not_restored(e)))?;
    } else if setting.starts_with(people::HISTORY_KEY) {
        let refused = NotRestorable::Refused(people::NOT_RESTORED.to_owned());
        return Err(not_restored(refused.into()));
    } else if matches!(setting.as_str(), "chat.memory_model" | "chat.memory_chars") {
        restore_chat(&s, &profile, &setting, body.change).await?;
    } else if setting.starts_with("standin.") {
        crate::standin::history::restore(&profile, &setting, body.change, Origin::web_ui())
            .map_err(not_restored)?;
    } else if let Some(kind) = setting
        .strip_prefix("handler.")
        .and_then(|rest| rest.strip_suffix(".policies"))
    {
        crate::inbox::owners_only(&profile).map_err(|e| {
            (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": format!("{e:#}") })),
            )
        })?;
        let builtins = builtin::all();
        handlers::restore_policies(&profile, kind, body.change, &builtins, Origin::web_ui())
            .map_err(|(_, e)| not_restored(e))?;
    } else if let Some(id) = setting.strip_prefix(PEER_SETTING) {
        restore_peer(&s, &profile, &setting, id, &body).await?;
    } else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("the settings history has no setting {setting:?}") })),
        ));
    }
    listed(&s, local, Some(&setting)).map(Json)
}

async fn restore_chat(
    s: &AppState,
    profile: &Profile,
    setting: &str,
    id: u64,
) -> Result<(), ApiError> {
    let store = Conversations::of(profile);
    let previous = |current: &crate::chats::Settings| -> anyhow::Result<Value> {
        let history = History::load(&History::path(&profile.dir))?;
        let values = current.history_values();
        Ok(history
            .restorable(setting, id, &values[setting])?
            .before
            .clone())
    };
    if setting == "chat.memory_model" {
        let target = previous(&store.settings().map_err(failed)?).map_err(not_restored)?;
        super::chats::check_memory_model(s, &target).await?;
    }
    // A change may have been saved while the provider listed its models.
    store
        .update_settings(&Origin::web_ui().restoring(id), |current| {
            let before = previous(&current)?;
            let field = setting.trim_start_matches("chat.");
            current.changed(json!({ (field): before }))
        })
        .map_err(not_restored)?;
    s.send(json!({ "type": "chats" }));
    Ok(())
}

/// A refused restore: 404 when the history no longer has the change, 409 when the setting
/// changed since or the store refused it, 400 when its value can't be set back as it is now
/// (as an agent release that no longer passes its checks).
fn not_restored(e: anyhow::Error) -> ApiError {
    let status = match e.downcast_ref::<NotRestorable>() {
        Some(NotRestorable::Unknown { .. }) => StatusCode::NOT_FOUND,
        Some(_) => StatusCode::CONFLICT,
        None => StatusCode::BAD_REQUEST,
    };
    (status, Json(json!({ "error": format!("{e:#}") })))
}

/// Restores the change `body.change` of the allowlisted peer `id`'s settings: removes the
/// peer when that change added it, else gives it the settings it had before, saved and live.
/// A peer that change removed isn't added back: that takes an invite or ticket.
async fn restore_peer(
    s: &AppState,
    profile: &Profile,
    setting: &str,
    id: &str,
    body: &RestoreBody,
) -> Result<(), ApiError> {
    let peer: EndpointId = id
        .parse()
        .map_err(|_| bad_request(format!("{id:?} isn't a peer's endpoint ID")))?;
    let history_path = History::path(&profile.dir);
    let history = History::load(&history_path).map_err(failed)?;
    let current = settings_value(profile.trust().map_err(failed)?.peer_settings(&peer));
    let change = history
        .restorable(setting, body.change, &current)
        .map_err(|e| not_restored(e.into()))?;
    let target: Option<PeerSettings> = match &change.before {
        Value::Null => None,
        before => Some(
            serde_json::from_value(before.clone())
                .map_err(|e| internal(format!("the earlier settings can't be read back: {e}")))?,
        ),
    };
    if let Some(target) = target.as_ref().filter(|t| t.can_delegate) {
        granted_shares(s, true, Some(target.shares.clone()))?;
        let (name, other, own) = (Some(target.name.as_str()), target.other_person, target.own);
        let shares = &target.shares;
        check_repo_grant(s, &peer, name, Some(other), Some(own), true, shares).await?;
    }
    let owners = Own::of(profile);
    let origin = Origin::web_ui().restoring(body.change);
    let edit = s.agent.trust_edit();
    let (raised_control, saved) = s
        .info
        .profile
        .update_trust_from(&origin, |trust| {
            // Checked again under the allowlist's lock: it may have changed meanwhile.
            let current = settings_value(trust.peer_settings_in_update(&peer));
            let history = History::load(&history_path)?;
            history.restorable(setting, body.change, &current)?;
            let Some(target) = &target else {
                trust.remove(id);
                return Ok(false);
            };
            let Some(before) = trust.get(&peer).cloned() else {
                return Err(NotRestorable::Refused(NOT_ALLOWED.to_owned()).into());
            };
            let other = target.other_person;
            if target.can_delegate && needs_shell_consent(target.access, other) && !body.allow_shell
            {
                return Err(ShellConsentNeeded.into());
            }
            let owned_before = trust.owns(&owners, &peer);
            trust.set_peer_settings(&peer, target)?;
            let changed = trust.get(&peer).cloned().unwrap_or_else(|| before.clone());
            let owned = trust.owns_entry(&owners, &changed, other);
            if let Some(sentence) = changed.m365_as_you(owned, Some((&before, owned_before)))
                && !body.confirm
            {
                return Err(ConfirmAsYou(vec![sentence]).into());
            }
            Ok(target.can_control && !before.can_control)
        })
        .map_err(|e| match e.downcast_ref::<NotRestorable>() {
            Some(_) => not_restored(e),
            None => trust_edit_error(e),
        })?;
    let name = match &target {
        None => {
            s.agent.remove_trusted(id);
            change
                .after
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned()
        }
        Some(_) => s.agent.take_saved_peer(&saved, peer).map_err(failed)?,
    };
    drop(edit);
    if raised_control {
        // As the allowlist's Change… does, let controllers change an explicit Online choice.
        s.info.profile.release_online_choice().map_err(|error| {
            internal(format!(
                "restored, but could not release this agent's online choice: {error:#}"
            ))
        })?;
    }
    s.system(
        "info",
        match target {
            None => format!("Removed {name} from the allowlist, restoring a change"),
            Some(_) => format!("Restored what {name} may do as it was before a change"),
        },
    );
    s.broadcast_peers();
    Ok(())
}

fn settings_value(settings: Option<PeerSettings>) -> Value {
    settings
        .and_then(|settings| serde_json::to_value(settings).ok())
        .unwrap_or(Value::Null)
}
