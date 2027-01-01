use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanSetting {
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PeerUpgradeBody {
    peer: String,
    /// Upgrade now: the peer stops its tasks and installs without waiting to be idle.
    #[serde(default)]
    now: bool,
}

pub(super) async fn request_peer_upgrade(
    State(s): State<AppState>,
    Json(body): Json<PeerUpgradeBody>,
) -> Result<StatusCode, ApiError> {
    if body.now {
        s.agent.request_peer_upgrade_now(&body.peer)
    } else {
        s.agent.request_peer_upgrade(&body.peer)
    }
    .map_err(bad_request)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ControlBody {
    pub(super) state: crate::protocol::ControlState,
    #[serde(default)]
    pub(super) now: bool,
}

pub(super) async fn request_peer_control(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ControlBody>,
) -> Result<Json<crate::protocol::ControlStatus>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    if s.agent.trusted().get(&peer).is_none() {
        return Err(bad_request("that peer is not on the allowlist"));
    }
    s.agent
        .request_peer_control(&id, body.state, body.now)
        .await
        .map(Json)
        .map_err(bad_request)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LimitsBody {
    #[serde(default)]
    memory_floor: Option<String>,
    #[serde(default)]
    disk_floor: Option<String>,
    #[serde(default)]
    cpu_ceiling: Option<u32>,
    #[serde(default)]
    machine_tasks: Option<u32>,
    #[serde(default)]
    tasks: Option<u32>,
    #[serde(default)]
    queue: Option<u32>,
    #[serde(default)]
    reset: bool,
}

impl LimitsBody {
    /// The limits it sets, sizes read as `proofkin agent limits` reads them.
    fn change(&self) -> Result<crate::protocol::ResourceLimits, ApiError> {
        Ok(crate::protocol::ResourceLimits {
            memory_floor: parse_size_field("memory floor", self.memory_floor.as_deref())?,
            disk_floor: parse_size_field("disk floor", self.disk_floor.as_deref())?,
            cpu_ceiling: self.cpu_ceiling,
            machine_tasks: self.machine_tasks,
            tasks: self.tasks,
            queue: self.queue,
        })
    }
}

/// A size such as "4GiB" from a form's field, saying which field it can't read.
fn parse_size_field(what: &str, text: Option<&str>) -> Result<Option<u64>, ApiError> {
    text.map(|text| {
        crate::resources::parse_size(text).map_err(|why| bad_request(format!("{what}: {why}")))
    })
    .transpose()
}

/// Asks a peer that lets this agent control it to set its machine limits, sizes read as
/// `proofkin agent limits` reads them; answers with the limits the peer applied.
pub(super) async fn request_peer_limits(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<LimitsBody>,
) -> Result<Json<crate::protocol::ResourceLimits>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    let change = body.change()?;
    set_peer_limits(&s.agent, peer, change, body.reset)
        .await
        .map(Json)
        .map_err(bad_request)
}

/// The one way the web UI changes a peer's machine limits, from Machine limits… and a capacity
/// proposal's Apply… alike (see [`super::capacity::apply`]): it asks `peer`, on the allowlist,
/// which checks its grant and its owner's ranges, keeps the change and records it in its audit
/// log.
pub(super) async fn set_peer_limits(
    agent: &Agent,
    peer: iroh::EndpointId,
    change: crate::protocol::ResourceLimits,
    reset: bool,
) -> anyhow::Result<crate::protocol::ResourceLimits> {
    anyhow::ensure!(
        agent.trusted().get(&peer).is_some(),
        "that peer is not on the allowlist"
    );
    agent
        .request_peer_limits(&peer.to_string(), change, reset)
        .await
}

/// This agent's own limits as This agent › Limits shows them: the owner's, the ranges a
/// controlling boss may set them within, and a boss's changes in effect.
fn own_limits_json(s: &AppState) -> Result<Value, ApiError> {
    let config = s.info.profile.reload().map_err(internal)?.config;
    Ok(limits_for(s, &config))
}

fn limits_for(s: &AppState, config: &crate::profile::ProfileConfig) -> Value {
    let effective = config.effective_limits();
    let resources = s.agent.machine_resources();
    let bounds = s
        .agent
        .limit_bounds(&config.limits, &config.limit_ranges, resources.as_ref());
    let boss = config.boss_limits.as_ref().map(|boss| {
        json!({
            "name": boss.name,
            "limits": boss.limits,
            "described": bounds.describe(&boss.limits),
        })
    });
    json!({
        "limits": config.limits,
        "ranges": config.limit_ranges,
        "effective": effective,
        "summary": effective.summary(),
        "ranges_summary": config.limit_ranges.summary(),
        "bounds": bounds,
        "boss": boss,
        "proposals": limit_proposals_json(s),
    })
}

/// The proposals controlling bosses sent for this agent's limits (#1114), each with its
/// evidence and the change in words.
fn limit_proposals_json(s: &AppState) -> Vec<Value> {
    s.agent
        .limit_proposals()
        .into_iter()
        .map(|received| {
            json!({
                "from": received.from,
                "at_ms": received.at_ms,
                "text": received.proposal.text,
                "evidence": received.proposal.evidence,
                "changed": received.proposal.limits.changed(),
                "limits": received.proposal.limits,
            })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProposalBody {
    from: String,
}

/// The owner applies a boss's proposal for this agent's limits as their own change.
pub(super) async fn apply_limit_proposal(
    State(s): State<AppState>,
    Json(body): Json<ProposalBody>,
) -> Result<Json<Value>, ApiError> {
    let received = s.agent.take_limit_proposal(&body.from).ok_or_else(|| {
        bad_request(format!(
            "no proposal from {} for this agent's limits (it was applied or dismissed)",
            body.from
        ))
    })?;
    let limits = received.proposal.limits;
    let profile = &s.info.profile;
    if let Err(error) = profile.update_limits(&limits, false) {
        s.agent.restore_limit_proposal(received);
        return Err(bad_request(error));
    }
    crate::audit::AuditLog::new(profile.audit_path()).record_limits(crate::audit::LimitsRecord {
        ts_ms: 0,
        limits_by: profile.name.clone(),
        requester: None,
        limits,
        ranges: Default::default(),
        reset: false,
    });
    s.system(
        "info",
        format!(
            "Applied {}'s proposal for this agent's limits: {}",
            received.from,
            limits.changed().join(", ")
        ),
    );
    own_limits_json(&s).map(Json)
}

/// The owner dismisses a boss's proposal for this agent's limits.
pub(super) async fn dismiss_limit_proposal(
    State(s): State<AppState>,
    Json(body): Json<ProposalBody>,
) -> Result<Json<Value>, ApiError> {
    s.agent.take_limit_proposal(&body.from);
    own_limits_json(&s).map(Json)
}

pub(super) async fn get_own_limits(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    own_limits_json(&s).map(Json)
}

/// The owner's change to this agent's limits and the ranges for a controlling boss
/// (`proofkin agent limits`); it replaces a boss's changes.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnLimitsBody {
    #[serde(default)]
    limits: Option<LimitsBody>,
    #[serde(default)]
    tasks_max: Option<u32>,
    #[serde(default)]
    queue_max: Option<u32>,
    #[serde(default)]
    machine_tasks_max: Option<u32>,
    #[serde(default)]
    cpu_ceiling_max: Option<u32>,
    #[serde(default)]
    memory_floor_min: Option<String>,
    #[serde(default)]
    disk_floor_min: Option<String>,
    /// Clears the ranges first, so a boss may only lower the load.
    #[serde(default)]
    reset_ranges: bool,
}

pub(super) async fn change_own_limits(
    State(s): State<AppState>,
    Json(body): Json<OwnLimitsBody>,
) -> Result<Json<Value>, ApiError> {
    let ranges = crate::protocol::LimitRanges {
        tasks_max: body.tasks_max,
        queue_max: body.queue_max,
        machine_tasks_max: body.machine_tasks_max,
        cpu_ceiling_max: body.cpu_ceiling_max,
        memory_floor_min: parse_size_field(
            "lowest memory floor",
            body.memory_floor_min.as_deref(),
        )?,
        disk_floor_min: parse_size_field("lowest disk floor", body.disk_floor_min.as_deref())?,
    };
    ranges.validate().map_err(bad_request)?;
    let (change, reset) = match &body.limits {
        Some(limits) => (limits.change()?, limits.reset),
        None => (crate::protocol::ResourceLimits::default(), false),
    };
    change.validate().map_err(bad_request)?;
    let profile = &s.info.profile;
    if !change.is_empty() || reset {
        profile.update_limits(&change, reset).map_err(internal)?;
    }
    if !ranges.is_empty() || body.reset_ranges {
        profile
            .update_limit_ranges(&ranges, body.reset_ranges)
            .map_err(internal)?;
    }
    if !change.is_empty() || reset || !ranges.is_empty() || body.reset_ranges {
        crate::audit::AuditLog::new(profile.audit_path()).record_limits(
            crate::audit::LimitsRecord {
                ts_ms: 0,
                limits_by: profile.name.clone(),
                requester: None,
                limits: change,
                ranges,
                reset,
            },
        );
    }
    own_limits_json(&s).map(Json)
}

/// Undoes a controlling boss's changes to this agent's limits: the owner's own are in
/// effect again.
pub(super) async fn reset_boss_limits(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = &s.info.profile;
    let boss = profile
        .reload()
        .map_err(internal)?
        .config
        .boss_limits
        .map(|boss| boss.name);
    if profile.reset_boss_limits().map_err(internal)? {
        crate::audit::AuditLog::new(profile.audit_path()).record_limits(
            crate::audit::LimitsRecord {
                ts_ms: 0,
                limits_by: profile.name.clone(),
                requester: None,
                limits: Default::default(),
                ranges: Default::default(),
                reset: true,
            },
        );
        s.system(
            "info",
            format!(
                "Undid {}'s changes to this agent's limits: your own are in effect",
                boss.as_deref().unwrap_or("the boss")
            ),
        );
    }
    own_limits_json(&s).map(Json)
}

#[derive(Deserialize)]
pub(super) struct PauseBody {
    paused: bool,
}

pub(super) async fn change_pause(
    State(shared): State<AppState>,
    Json(body): Json<PauseBody>,
) -> Result<Json<Value>, ApiError> {
    shared
        .agent
        .set_paused(&shared.info.profile, body.paused)
        .map_err(internal)?;
    Ok(Json(json!({
        "paused": shared.agent.paused(),
        "standby": shared.agent.standby(),
    })))
}

pub(super) async fn change_peer_pause(
    State(shared): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PauseBody>,
) -> Result<Json<Value>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    if shared.agent.trusted().get(&peer).is_none() {
        return Err(bad_request("that peer is not on the allowlist"));
    }
    shared
        .agent
        .set_peer_paused_from(
            &shared.info.profile,
            &id,
            body.paused,
            &crate::settings_history::Origin::web_ui(),
        )
        .map_err(internal)?;
    Ok(Json(json!({ "paused": body.paused })))
}

/// Sets the caps on what a peer's tasks may use of this agent's accounts (#1212): they
/// replace its caps and apply to its next task.
pub(super) async fn change_peer_caps(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(caps): Json<crate::peer_usage::Caps>,
) -> Result<Json<Value>, ApiError> {
    let peer = id.parse().map_err(|_| bad_request("invalid peer id"))?;
    let name = s
        .agent
        .trusted()
        .get(&peer)
        .map(|p| p.name.clone())
        .ok_or_else(|| bad_request("that peer is not on the allowlist"))?;
    crate::peer_usage::set_caps(&s.info.profile.peer_usage_path(), &peer, &name, caps)
        .map_err(|error| internal(format!("could not save {name}'s caps: {error:#}")))?;
    s.system(
        "info",
        if caps.is_empty() {
            format!("{name}'s tasks may use your accounts without caps")
        } else {
            format!(
                "Capped what {name}'s tasks may use of your accounts: {}",
                caps.describe()
            )
        },
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": name, "caps": caps })))
}

/// Serve one profile setting with the same builder used by the combined read.
pub(super) fn get_setting(read: fn(&Profile) -> Value) -> axum::routing::MethodRouter<AppState> {
    get(move |State(s): State<AppState>| async move {
        let profile = s.info.profile.reload().map_err(bad_request)?;
        Ok::<_, ApiError>(Json(read(&profile)))
    })
}

/// Read the saved settings together. The JSON caching middleware tags the whole answer,
/// including live changes such as the keep-awake status and limit proposals.
pub(super) async fn plan_settings(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let awake = keep_awake_setting(State(s.clone())).await?.0;
    tokio::task::spawn_blocking(move || {
        let profile = s.info.profile.reload().map_err(bad_request)?;
        Ok(Json(json!({
            "auto-limits": auto_limits_setting(&profile),
            "delegate-knowledge": knowledge_shares::delegate_setting(&profile),
            "fix-main-first": fix_main_first_json(&profile),
            "keep-awake": awake,
            "work-off": work_off_setting(&profile),
            "install-ci-rust": install_ci_rust_setting(&profile),
            "bring-tools": bring_tools_setting(&profile),
            "upgrade-peers": upgrade_peers_setting(&profile),
            "install-releases": install_releases_setting(&profile),
            "cancel-ci-on-conflict": cancel_ci_setting(&profile),
            "checks": checks_for(&s, &profile.config),
            "merge-queue": merge_queue_setting(&profile),
            "merge": merge_setting(&profile),
            "delegate": delegate_setting(&profile),
            "auto-resume": auto_resume_setting(&profile),
            "limits": limits_for(&s, &profile.config),
        })))
    })
    .await
    .map_err(internal)?
}

pub(super) fn upgrade_peers_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.upgrade_peers })
}

pub(super) async fn change_upgrade_peers_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_upgrade_peers(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

pub(super) fn install_releases_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.install_releases })
}

pub(super) async fn change_install_releases_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_install_releases(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

pub(super) fn auto_resume_setting(profile: &Profile) -> Value {
    json!({ "enabled": !profile.config.auto_resume_off })
}

pub(super) async fn change_auto_resume_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_auto_resume(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    // Which failed steps of the runs going the boss resumes by itself changes with it (#2961).
    queued_resume::show_all_retries(&s);
    Ok(Json(json!({ "enabled": setting.enabled })))
}

/// Whether the boss takes the open `P0` issues of its linked repositories as urgent work,
/// triages them and starts their plans on its own (#1879, Fix main first): as its owner set it,
/// else only for an agent that runs plans for its owner (#2347, see [`crate::fix_main::on`]);
/// and how long after main really broke, with no fix merged, it proposes a revert
/// (`revert_after_mins`).
pub(super) fn fix_main_first_json(profile: &Profile) -> Value {
    json!({
        "enabled": crate::fix_main::on(profile),
        "revert_after_mins": profile.config.fix_main_revert_after().as_secs() / 60,
    })
}

/// A change to Fix main first: on or off, and the revert's limit in minutes if it changes.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FixMainSetting {
    enabled: bool,
    #[serde(default)]
    revert_after_mins: Option<u32>,
}

pub(super) async fn change_fix_main_first_setting(
    State(s): State<AppState>,
    body: Result<Json<FixMainSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    if let Some(mins) = setting.revert_after_mins {
        s.info
            .profile
            .set_fix_main_revert_after(mins)
            .map_err(|e| bad_request(format!("{e:#}")))?;
    }
    s.info
        .profile
        .set_fix_main_first(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(fix_main_first_json(&profile)))
}

/// Whether no squad, `#any` or fallback step of this boss's plans goes to an agent on its
/// own machine (`proofkin machine work off`, #1050).
pub(super) fn work_off_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.work_off })
}

pub(super) fn install_ci_rust_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.install_ci_rust })
}

pub(super) async fn change_install_ci_rust_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_install_ci_rust(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

pub(super) fn bring_tools_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.bring_tools != Some(false) })
}

pub(super) async fn change_bring_tools_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_bring_tools(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

pub(super) async fn change_work_off_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_work_off(setting.enabled)
        .map_err(bad_request)?;
    s.agent.set_work_off(setting.enabled);
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

/// Whether this boss applies its own capacity proposals for its peers' limits, within
/// their owners' ranges, or only offers them to the owners (#1114). Off by default.
pub(super) fn auto_limits_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.plan_auto_limits })
}

pub(super) async fn change_auto_limits_setting(
    State(s): State<AppState>,
    Json(setting): Json<PlanSetting>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_plan_auto_limits(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeepAwakeSetting {
    mode: KeepAwake,
}

pub(super) async fn keep_awake_setting(
    State(s): State<AppState>,
) -> Result<Json<crate::keep_awake::Snapshot>, ApiError> {
    if let Some(keeper) = s.agent.keep_awake()
        && let Some(snapshot) = keeper.refresh().await
    {
        return Ok(Json(snapshot));
    }
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(crate::keep_awake::Snapshot::unavailable(
        profile.config.keep_awake,
    )))
}

pub(super) async fn change_keep_awake_setting(
    State(s): State<AppState>,
    body: Result<Json<KeepAwakeSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<crate::keep_awake::Snapshot>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_keep_awake(setting.mode)
        .map_err(bad_request)?;
    keep_awake_setting(State(s)).await
}

pub(super) fn delegate_setting(profile: &Profile) -> Value {
    json!({ "enabled": profile.config.delegate_signoffs })
}

pub(super) async fn change_delegate_setting(
    State(shared): State<AppState>,
    body: Result<Json<PlanSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    shared
        .info
        .profile
        .set_delegate_signoffs(setting.enabled)
        .map_err(bad_request)?;
    let (fresh, _) = shared
        .agent
        .reload_delegate_setting(&shared.info.profile)
        .map_err(bad_request)?;
    Ok(Json(json!({ "enabled": fresh.config.delegate_signoffs })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanMergeSetting {
    mode: crate::profile::PlanMerge,
}

pub(super) fn merge_setting(profile: &Profile) -> Value {
    json!({ "mode": profile.config.plan_merge })
}

pub(super) async fn change_merge_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanMergeSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_plan_merge(setting.mode)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "mode": setting.mode })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanMergeQueueSetting {
    mode: crate::profile::PlanMergeQueue,
    /// How many ready pull requests the strict queue tests together (#1174); kept if absent.
    #[serde(default)]
    batch: Option<u32>,
}

/// Whether automatic merges take turns in a merge queue (`proofkin plans merge-queue`), and
/// how many the strict queue tests together.
pub(super) fn merge_queue_setting(profile: &Profile) -> Value {
    json!({
        "mode": profile.config.plan_merge_queue,
        "batch": profile.config.merge_batch(),
    })
}

pub(super) async fn change_merge_queue_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanMergeQueueSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    if let Some(batch) = setting.batch {
        s.info
            .profile
            .set_plan_merge_queue_batch(batch)
            .map_err(bad_request)?;
    }
    s.info
        .profile
        .set_plan_merge_queue(setting.mode)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(Json(
        json!({ "mode": setting.mode, "batch": profile.config.merge_batch() }),
    ))
}

pub(super) fn cancel_ci_setting(profile: &Profile) -> Value {
    json!({ "enabled": !profile.config.plan_cancel_ci_on_conflict_off })
}

pub(super) async fn change_cancel_ci_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    s.info
        .profile
        .set_plan_cancel_ci_on_conflict(setting.enabled)
        .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    Ok(Json(json!({ "enabled": setting.enabled })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanChecksSetting {
    mode: crate::profile::PlanChecks,
    /// The folder whose own setting this is; absent: Where CI's checks run's, for every folder
    /// without its own.
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanChecksReset {
    /// The folder whose own setting goes, so that it inherits Where CI's checks run's again;
    /// absent: Where CI's checks run goes back to its default (on the worker).
    #[serde(default)]
    folder: Option<String>,
}

/// Where the checks a folder's pull request CI also runs go, and where that comes from
/// (#2622): `mode` and `origin`, Where CI's checks run's own (see
/// [`crate::profile::ProfileConfig::plan_checks_origin`]); and `folders`, each of `known` and
/// each folder with a setting of its own, by name, with the `mode` its steps take and its
/// `origin`.
fn plan_checks_json(
    config: &crate::profile::ProfileConfig,
    known: impl IntoIterator<Item = String>,
) -> Value {
    let mut names: std::collections::BTreeSet<String> = known
        .into_iter()
        .filter(|name| name != crate::shares::DATA_SHARE)
        .collect();
    names.extend(config.plan_checks_folders.keys().cloned());
    let folders: Vec<Value> = names
        .iter()
        .map(|folder| {
            json!({
                "folder": folder,
                "mode": config.plan_checks_in(Some(folder)),
                "origin": config.plan_checks_origin(Some(folder)),
            })
        })
        .collect();
    json!({
        "mode": config.plan_checks,
        "origin": config.plan_checks_origin(None),
        "folders": folders,
    })
}

/// [`plan_checks_json`] of this profile now, with this agent's folders and its peers'.
fn plan_checks_now(s: &AppState) -> Result<Value, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    Ok(checks_for(s, &profile.config))
}

fn checks_for(s: &AppState, config: &crate::profile::ProfileConfig) -> Value {
    let own = s.agent.shares().shares.into_iter().map(|share| share.name);
    let peers = s
        .agent
        .peers()
        .into_iter()
        .flat_map(|peer| peer.shares.into_iter().map(|share| share.name));
    plan_checks_json(config, own.chain(peers))
}

/// Where the checks a folder's pull request CI also runs go (`proofkin plan checks`), and each
/// folder's own (see [`plan_checks_json`]).
pub(super) async fn checks_setting(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    plan_checks_now(&s).map(Json)
}

pub(super) async fn change_checks_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanChecksSetting>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(setting) = body.map_err(|error| bad_request(error.body_text()))?;
    match setting.folder.as_deref() {
        Some(folder) => s
            .info
            .profile
            .set_folder_plan_checks(folder, Some(setting.mode)),
        None => s.info.profile.set_plan_checks(setting.mode),
    }
    .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    plan_checks_now(&s).map(Json)
}

/// Reset (#2622): a folder's own setting goes, so that its steps take Where CI's checks run's
/// again; without a folder, Where CI's checks run goes back to its default.
pub(super) async fn reset_checks_setting(
    State(s): State<AppState>,
    body: Result<Json<PlanChecksReset>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(reset) = body.map_err(|error| bad_request(error.body_text()))?;
    match reset.folder.as_deref() {
        Some(folder) => s.info.profile.set_folder_plan_checks(folder, None),
        None => s
            .info
            .profile
            .set_plan_checks(crate::profile::PlanChecks::default()),
    }
    .map_err(bad_request)?;
    s.send(json!({ "type": "plan-settings" }));
    plan_checks_now(&s).map(Json)
}

/// Each repository's GitHub event subscription (#2522), as Settings shows it: each linked
/// repository and each other one the agent's parts hold, listening since when with the events
/// heard, or looking and why, in [`crate::github_events::RepoStatus`]'s form.
pub(super) async fn github_events_setting(
    State(s): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(bad_request)?;
    github_events_json(&profile, crate::github_events::hub()).map(Json)
}

fn github_events_json(
    profile: &Profile,
    hub: &crate::github_events::Hub,
) -> Result<Value, ApiError> {
    let repos = github_events_shown(profile, hub).map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(json!({ "repos": repos }))
}

/// Each of `profile`'s linked repositories and each other one `hub` holds, with its GitHub
/// event subscription, as Settings' GitHub events card shows them (`events` on
/// `/api/repo-accounts`).
pub(super) fn github_events_shown(
    profile: &Profile,
    hub: &crate::github_events::Hub,
) -> anyhow::Result<Vec<crate::github_events::RepoStatus>> {
    let repos = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    let linked = repos
        .iter()
        .map(|repo| format!("{}/{}", repo.host, repo.slug));
    Ok(crate::github_events::linked(linked, &hub.statuses()))
}

pub(super) fn automatic_resumes(shared: &AppState) -> crate::resume::automatic::Retrier {
    let (launch, warn) = (Arc::downgrade(shared), Arc::downgrade(shared));
    let changed = Arc::downgrade(shared);
    crate::resume::automatic::Retrier::new(
        shared.agent.clone(),
        shared.info.profile.clone(),
        move |_, ready| {
            let s = launch.upgrade().context("the agent stopped")?;
            start_resumed(&s, ready, None).map_err(anyhow::Error::msg)?;
            Ok(())
        },
        move |line| {
            if let Some(s) = warn.upgrade() {
                s.system("warn", line);
                // A pending resume the boss gave up on leaves the plan cards.
                s.send(json!({ "type": "runs" }));
            }
        },
    )
    .on_tickets_changed(move || {
        if let Some(s) = changed.upgrade() {
            s.run_lists.changed();
            s.page_state.changed();
            // A plan that waits for the run's work may need its owner now.
            s.changed.notify_waiters();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2622: Settings gets each folder this agent or its peers share, but its data folder, and
    /// each folder with a setting of its own, once and by name, with the mode its steps take and
    /// where that comes from.
    #[test]
    fn the_checks_setting_lists_each_folder_with_its_mode_and_where_it_comes_from() {
        let mut config = crate::profile::ProfileConfig {
            plan_checks: crate::profile::PlanChecks::Ci,
            ..Default::default()
        };
        config
            .plan_checks_folders
            .insert("old".into(), crate::profile::PlanChecks::Local);
        let known = ["app", "data", "app", "docs"].map(String::from);
        let shown = plan_checks_json(&config, known);
        assert_eq!(shown["mode"], "ci");
        assert_eq!(shown["origin"]["source"], "set");
        let folders: Vec<(&str, &str, &str)> = shown["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let name = f["folder"].as_str().unwrap();
                let source = f["origin"]["source"].as_str().unwrap();
                (name, f["mode"].as_str().unwrap(), source)
            })
            .collect();
        assert_eq!(
            folders,
            [
                ("app", "ci", "inherited"),
                ("docs", "ci", "inherited"),
                ("old", "local", "set"),
            ]
        );
    }

    /// Issue #2347: `GET /api/plans/fix-main-first`, which Settings shows, says whether Fix main
    /// first is on for the agent: off by default for a worker, on by default once the agent runs
    /// plans (it has a squad), and as its owner set it, whatever the default.
    #[test]
    fn the_fix_main_first_setting_says_whether_it_is_on_for_the_agent() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "agent").unwrap();
        profile.save().unwrap();
        assert_eq!(fix_main_first_json(&profile)["enabled"], false);

        let mut squads = crate::plan::SquadStore::default();
        squads.set("devs", vec!["worker".into()]).unwrap();
        squads.save(&profile.squads_path()).unwrap();
        assert_eq!(fix_main_first_json(&profile)["enabled"], true);

        profile.set_fix_main_first(false).unwrap();
        let profile = profile.reload().unwrap();
        assert_eq!(fix_main_first_json(&profile)["enabled"], false);
    }

    /// Issue #2522: `GET /api/plans/github-events`, which Settings shows, gives each linked
    /// repository's GitHub event subscription and each other one the agent's parts hold, in the
    /// hub's form: listening since when with the events heard; looking for its host's reason
    /// (GHE.com, Azure Repos); not started while no part needs it; or why it looks, with
    /// `gh extension install cli/gh-webhook` when gh has no webhook extension.
    #[test]
    fn the_github_events_setting_shows_each_repositorys_subscription() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.save().unwrap();
        let linked = |host: &str, slug: &str| crate::github::Repo {
            name: slug.rsplit('/').next().unwrap().to_owned(),
            slug: slug.to_owned(),
            host: host.to_owned(),
            path: home.path().join(slug),
            branch: "main".to_owned(),
        };
        let store = crate::github::RepoStore {
            repos: vec![
                linked("github.com", "acme/app"),
                linked("github.com", "acme/lib"),
                linked("octo.ghe.com", "acme/app"),
                linked("dev.azure.com", "org/proj/repo"),
            ],
        };
        std::fs::write(profile.repos_path(), serde_json::to_vec(&store).unwrap()).unwrap();
        let hub = crate::github_events::Hub::default();
        let app = hub.hold("acme/app");
        let followed = hub.hold("acme/followed");
        hub.connected("acme/app", 1_765_800_000);
        hub.publish(&crate::github_events::GithubEvent {
            repo: "acme/app".to_owned(),
            event: "check_suite".to_owned(),
            action: Some("completed".to_owned()),
            pulls: vec![7],
            ..Default::default()
        });
        hub.looking(
            "acme/followed",
            crate::github_events::Why::NoExtension,
            None,
        );

        let shown = github_events_json(&profile, &hub).unwrap();
        assert_eq!(
            shown,
            json!({ "repos": [
                {
                    "repo": "dev.azure.com/org/proj/repo", "state": "looking",
                    "why": "azure_repos",
                    "says": "it's on Azure Repos, which has no gh webhook forward",
                    "holders": 0, "reconnects": 0,
                },
                {
                    "repo": "github.com/acme/app", "state": "listening", "since": 1_765_800_000,
                    "heard": { "check_suite": 1 }, "holders": 1, "reconnects": 1,
                },
                {
                    "repo": "github.com/acme/followed", "state": "looking",
                    "why": "no_extension", "says": "gh has no webhook extension",
                    "fix": "gh extension install cli/gh-webhook", "holders": 1, "reconnects": 0,
                },
                {
                    "repo": "github.com/acme/lib", "state": "looking", "why": "not_started",
                    "says": "its subscription hasn't started", "holders": 0, "reconnects": 0,
                },
                {
                    "repo": "octo.ghe.com/acme/app", "state": "looking", "why": "ghe_com",
                    "says": "gh webhook forward works only on github.com, not GitHub Enterprise",
                    "holders": 0, "reconnects": 0,
                },
            ] })
        );
        drop((app, followed));
    }
}
