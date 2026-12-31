use super::*;

/// The providers whose sign-in failed on `peer` when a task of this agent's ran there (#4476),
/// for its card: which, since when, the command that signs in again there, the warning in words
/// and whether the peer still gets the provider's work, as another model there does it, until a
/// task of the provider's succeeds there.
pub(super) fn sign_in_warnings(peer: &crate::agent::PeerInfo) -> Vec<Value> {
    peer.refusals
        .iter()
        .filter(|refusal| refusal.sign_in)
        .map(|refusal| {
            json!({
                "provider": refusal.provider,
                "since_ms": refusal.at.saturating_mul(1000),
                "command": crate::model_refusals::sign_in_command(refusal.provider),
                "text": refusal.warning(&peer.name),
                "falls_back": refusal.falls_back,
            })
        })
        .collect()
}

/// Each repository whose pull requests the peer `id` offers to review for this agent, and
/// whether it can (#4770): `missing` says why not and the step to take, and is empty when
/// `usable` is true.
pub(super) fn review_offers(
    judged: &crate::agent::JudgedOffers,
    id: &iroh::EndpointId,
) -> Vec<Value> {
    judged
        .of(id)
        .iter()
        .map(|judged| match judged {
            Ok(can) => json!({ "repo": can.offer.repo, "usable": true, "missing": "" }),
            Err(cant) => json!({
                "repo": cant.offer.as_ref().map(|offer| &offer.repo),
                "usable": false,
                "missing": cant.sentence(),
            }),
        })
        .collect()
}

#[derive(Deserialize)]
pub(super) struct AllowBody {
    ticket: String,
    name: Option<String>,
    #[serde(default)]
    delegate: bool,
    /// Absent: the default for whose peer it is (see [`DefaultGrant`]), as for `access`.
    tasks_per_hour: Option<u32>,
    access: Option<Access>,
    /// Whether it is another person's peer; absent keeps what the entry this replaces had.
    other_person: Option<bool>,
    /// Whether another person's peer gets this machine's readings (#1214); absent keeps what
    /// the entry this replaces had.
    machine_readings: Option<bool>,
    /// Whether the owner's chat follow-ups to it carry the turns of their conversation it
    /// answered (#2061); absent keeps what the entry this replaces had, on for a new one.
    follow_ups: Option<bool>,
    /// The owner's explicit choice that another person's peer may run shell commands here,
    /// which its full access needs.
    #[serde(default)]
    allow_shell: bool,
    /// Folders the peer's tasks may use (default: the `data` share).
    shares: Option<Vec<String>>,
    /// The peer's Microsoft 365 grant; absent keeps the one of the entry this replaces,
    /// null gives none.
    #[serde(default, deserialize_with = "nullable")]
    m365: Option<Option<M365Body>>,
    /// The peer's GitHub account; absent keeps the one set, empty forgets it.
    github: Option<String>,
    /// Whether this is one of the owner's own peers; absent keeps the saved mark.
    own: Option<bool>,
    /// The owner confirmed what another person's peer gets as them (see [`ConfirmAsYou`]).
    #[serde(default)]
    confirm: bool,
}

/// A peer's Microsoft 365 grant as the allowlist dialog sends it: the sensitivity labels it
/// may receive (as `--m365` gives them, but never `off`) and `--m365-tools`.
#[derive(Deserialize)]
struct M365Body {
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    tools: bool,
}

/// Reads a field that may be left out (`None`, with `#[serde(default)]`), `null`
/// (`Some(None)`) or given (`Some(Some(_))`).
fn nullable<'de, T, D>(de: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(de).map(Some)
}

/// The grant `m365` gives (null: none) by the CLI's rules, through
/// [`M365Grant::from_labels`]: label names only, at least one, never `unknown` or `off` (null
/// is how a peer gets no grant), each once whatever its case. What it refuses it says in the
/// dialog's words, without the CLI's flags.
fn m365_grant(given: Option<M365Body>) -> Result<Option<M365Grant>, ApiError> {
    let Some(body) = given else {
        return Ok(None);
    };
    // A label with commas in it is several, as `--m365` and the dialog's field read them.
    let labels = body.labels.iter().flat_map(|label| label.split(','));
    M365Grant::from_labels(labels, body.tools)
        .map(Some)
        .map_err(bad_request)
}

fn github_account(given: &str) -> Result<Option<String>, ApiError> {
    let login = given.trim().trim_start_matches('@');
    if login.is_empty() {
        Ok(None)
    } else if crate::github::login_ok(login) {
        Ok(Some(login.to_owned()))
    } else {
        Err(bad_request(format!("{login:?} isn't a GitHub login")))
    }
}

#[derive(Debug)]
struct PeerNotAllowed;

impl std::fmt::Display for PeerNotAllowed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("not on the allowlist")
    }
}

impl std::error::Error for PeerNotAllowed {}

/// A change that would let other people's peers act with the owner's accounts, waiting for
/// the owner to confirm it: what each would get, one sentence each. Answered with 409 and
/// the sentences as `confirm`, until the request comes again with `confirm: true`.
#[derive(Debug)]
pub(crate) struct ConfirmAsYou(pub(crate) Vec<String>);

impl std::fmt::Display for ConfirmAsYou {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Confirm what other people's peers get as you: {}",
            self.0.join("; ")
        )
    }
}

impl std::error::Error for ConfirmAsYou {}

impl ConfirmAsYou {
    pub(crate) fn answer(&self) -> ApiError {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": self.to_string(), "confirm": self.0 })),
        )
    }
}

/// Full access for another person's peer without the choice that allows shell commands.
#[derive(Debug)]
pub(super) struct ShellConsentNeeded;

impl std::fmt::Display for ShellConsentNeeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(SHELL_CONSENT)
    }
}

impl std::error::Error for ShellConsentNeeded {}

pub(super) fn trust_edit_error(error: anyhow::Error) -> ApiError {
    if let Some(confirm) = error.downcast_ref::<ConfirmAsYou>() {
        return confirm.answer();
    }
    if error.is::<PeerNotAllowed>() {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": error.to_string() })),
        )
    } else if error.is::<ShellConsentNeeded>() {
        bad_request(error)
    } else {
        internal(format!("{error:#}"))
    }
}

pub(super) async fn allow_peer(
    State(s): State<AppState>,
    Json(body): Json<AllowBody>,
) -> Result<Json<Value>, ApiError> {
    let ticket = Ticket::parse(&body.ticket).map_err(bad_request)?;
    let name = body
        .name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .or_else(|| Some(ticket.name.clone()).filter(|n| !n.is_empty()))
        .ok_or_else(|| bad_request("a bare endpoint id has no name; enter a name"))?;
    validate_name(&name)
        .map_err(|_| bad_request("name may only use letters, digits, '-', '_' and '.'"))?;
    if ticket.addr.id == s.agent.id() {
        return Err(bad_request("that is this agent's own ticket"));
    }
    let shares = granted_shares(&s, body.delegate, body.shares)?;
    let other_person = other_person_of_change(body.own, body.other_person)?;
    let repo_notes = check_repo_grant(
        &s,
        &ticket.addr.id,
        Some(name.as_str()),
        other_person,
        body.own,
        body.delegate,
        &shares,
    )
    .await?;
    let m365 = body.m365.map(m365_grant).transpose()?;
    let github = body.github.as_deref().map(github_account).transpose()?;
    let owners = crate::trust::Own::of(&s.profile_now());
    let confirmed = body.confirm;
    let (peer, other, readings, follow_ups) = s
        .edit_trust(
            |trust| {
                let other =
                    other_person.unwrap_or_else(|| trust.other_person_of(&ticket.addr.id, &name));
                let readings = other
                    && body
                        .machine_readings
                        .unwrap_or_else(|| trust.machine_readings_of(&ticket.addr.id, &name));
                let follow_ups = body
                    .follow_ups
                    .unwrap_or_else(|| trust.follow_ups_carry_turns_of(&ticket.addr.id, &name));
                // Another person's peer gets least privilege unless chosen otherwise.
                let defaults = DefaultGrant::for_peer(other);
                let access = body.access.unwrap_or(defaults.access);
                if body.delegate && needs_shell_consent(access, other) && !body.allow_shell {
                    return Err(ShellConsentNeeded.into());
                }
                let own = body
                    .own
                    .unwrap_or_else(|| trust.own_of(&ticket.addr.id, &name));
                let peer = TrustedPeer {
                    name: name.clone(),
                    id: ticket.addr.id,
                    addrs: ticket.addr.addrs,
                    can_delegate: body.delegate,
                    can_upgrade: trust.get(&ticket.addr.id).is_some_and(|p| p.can_upgrade),
                    can_control: trust.get(&ticket.addr.id).is_some_and(|p| p.can_control),
                    paused: false,
                    tasks_per_hour: body
                        .tasks_per_hour
                        .unwrap_or(DefaultGrant::for_entry(other, own).tasks_per_hour),
                    access: if body.delegate {
                        access
                    } else {
                        Access::ReadOnly
                    },
                    shares,
                    m365: m365.unwrap_or_else(|| trust.m365_of(&ticket.addr.id, &name)),
                    own,
                    github: github.unwrap_or_else(|| trust.github_of(&ticket.addr.id, &name)),
                    agents: trust.agents_of(&ticket.addr.id, &name),
                };
                let before = trust
                    .replaced(&ticket.addr.id, &name)
                    .map(|b| (b, trust.owns(&owners, &b.id)));
                let owned = trust.owns_entry(&owners, &peer, other);
                if let Some(sentence) = peer.m365_as_you(owned, before)
                    && !confirmed
                {
                    return Err(ConfirmAsYou(vec![sentence]).into());
                }
                trust.allow(peer.clone());
                trust.set_other_person(peer.id, other);
                trust.set_machine_readings(peer.id, readings);
                trust.set_follow_ups_carry_turns(peer.id, follow_ups);
                Ok((peer, other, readings, follow_ups))
            },
            |agent, (peer, other, readings, follow_ups)| {
                agent.allow(peer.clone());
                agent.set_other_person(peer.id, *other);
                agent.set_machine_readings(peer.id, *readings);
                agent.set_follow_ups_carry_turns(peer.id, *follow_ups);
            },
        )
        .map_err(trust_edit_error)?;
    let mut words = grant_words(&peer);
    if other {
        words.insert(0, "another person's peer".to_owned());
        if readings {
            words.insert(1, "gets this machine's readings".to_owned());
        }
    }
    if !follow_ups {
        words.push(FOLLOW_UPS_ALONE.to_owned());
    }
    words.extend(repo_notes);
    s.system(
        "info",
        if words.is_empty() {
            format!("Allowlisted {name}")
        } else {
            format!("Allowlisted {name} ({})", words.join("; "))
        },
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": name })))
}

pub(super) async fn ignore_peer(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = id
        .parse::<iroh::EndpointId>()
        .map_err(|_| bad_request("give the peer's full endpoint id"))?;
    if id == s.agent.id() {
        return Err(bad_request("that is this agent's own endpoint id"));
    }
    s.edit_trust(
        |trust| {
            trust.ignore(id);
            Ok(id)
        },
        |agent, id| agent.ignore_peer(*id),
    )
    .map_err(trust_edit_error)?;
    s.broadcast_peers();
    Ok(Json(json!({ "ignored": true })))
}

/// The folders a peer's grant names (default: the `data` share), each one this agent
/// shares if the peer may delegate tasks (they only matter then).
pub(super) fn granted_shares(
    s: &AppState,
    delegate: bool,
    shares: Option<Vec<String>>,
) -> Result<Vec<String>, ApiError> {
    let shares = shares.unwrap_or_else(|| vec![crate::shares::DATA_SHARE.to_owned()]);
    let known = s.agent.shares();
    if delegate && let Some(missing) = shares.iter().find(|n| known.get(n).is_none()) {
        return Err(bad_request(format!(
            "this agent shares no folder named '{missing}'"
        )));
    }
    Ok(shares)
}

/// Whether a change makes the peer another person's: marking it as the owner's own says it
/// isn't. A change that says both is refused.
fn other_person_of_change(
    own: Option<bool>,
    other_person: Option<bool>,
) -> Result<Option<bool>, ApiError> {
    match (own, other_person) {
        (Some(true), Some(true)) => Err(bad_request(
            "a peer can't be both one of your own and another person's: untick one",
        )),
        (Some(true), _) => Ok(Some(false)),
        (_, other) => Ok(other),
    }
}

/// Before peer `peer` (named `name`, or as the allowlist names it) may delegate tasks in
/// `folders`: when this agent checks other people's peers' GitHub access (see
/// [`crate::repo_access`]), that the GitHub account it proved may read each linked
/// repository they hold. `other_person` is whether the change marks it as another person's
/// peer (absent: as marked now), which is checked whoever it is, and `own` whether it marks
/// it as the owner's own (absent: as marked now), which isn't checked. Ok: notes on the
/// folders it gets read-only; Err: why it can't have one.
pub(super) async fn check_repo_grant(
    s: &AppState,
    peer: &iroh::EndpointId,
    name: Option<&str>,
    other_person: Option<bool>,
    own: Option<bool>,
    delegate: bool,
    folders: &[String],
) -> Result<Vec<String>, ApiError> {
    let Some(access) = s.agent.repo_access().filter(|_| delegate) else {
        return Ok(Vec::new());
    };
    if own == Some(true) {
        return Ok(Vec::new());
    }
    let profile = s.info.profile.reload().map_err(internal)?;
    let mut trust = profile.trust().map_err(internal)?;
    if own == Some(false) {
        trust.set_own(peer, false);
    }
    let known = trust.get(peer);
    let Some(name) = name
        .map(str::to_owned)
        .or_else(|| known.map(|p| p.name.clone()))
    else {
        return Ok(Vec::new());
    };
    let before = known
        .filter(|p| p.can_delegate)
        .map(|p| p.shares.clone())
        .unwrap_or_default();
    let other = other_person.unwrap_or_else(|| trust.other_person_of(peer, &name));
    trust.set_other_person(*peer, other);
    let repos = crate::github::RepoStore::load(&profile.repos_path()).map_err(internal)?;
    let shares = s.agent.shares();
    access
        .check_grant(&trust, peer, &name, &before, folders, &shares, &repos.repos)
        .await
        .map_err(bad_request)
}

/// What the feed says of a peer whose chat follow-ups carry no turns (#2061).
const FOLLOW_UPS_ALONE: &str = "chat follow-ups to it carry only your question";

/// What a peer's grant lets it do, for the activity feed: "may delegate tasks, full access,
/// folders: data, repo" if it may delegate, and "Microsoft 365: General, Public (and its
/// tasks may use Work IQ)" if it may receive Microsoft 365 content.
fn grant_words(peer: &TrustedPeer) -> Vec<String> {
    let mut words = Vec::new();
    if peer.own {
        words.push("one of your own peers".to_owned());
    }
    if peer.can_delegate {
        words.push(format!(
            "may delegate tasks, {} access, folders: {}",
            peer.access,
            peer.shares.join(", ")
        ));
    }
    if let Some(grant) = &peer.m365 {
        words.push(format!(
            "Microsoft 365: {}{}",
            grant.labels.join(", "),
            if grant.tools {
                " (and its tasks may use Work IQ)"
            } else {
                ""
            }
        ));
    }
    if peer.can_upgrade {
        words.push("may upgrade this agent".to_owned());
    }
    if peer.can_control {
        words.push("may set this agent's availability".to_owned());
    }
    words
}

/// What an allowlisted peer may do, as the allowlist's Change… sets it.
#[derive(Deserialize)]
pub(super) struct PeerGrantBody {
    #[serde(default)]
    delegate: bool,
    tasks_per_hour: Option<u32>,
    #[serde(default)]
    access: Access,
    shares: Option<Vec<String>>,
    /// Omitted settings keep their saved values.
    can_upgrade: Option<bool>,
    can_control: Option<bool>,
    /// What its control grant covers; absent keeps what is set.
    control_scope: Option<crate::protocol::ControlScope>,
    /// The peer's Microsoft 365 grant; absent keeps the one set, null removes it.
    #[serde(default, deserialize_with = "nullable")]
    m365: Option<Option<M365Body>>,
    /// The peer's GitHub account; absent keeps the one set, empty forgets it.
    github: Option<String>,
    /// Whether this is one of the owner's own peers; absent keeps the saved mark.
    own: Option<bool>,
    /// The owner confirmed what another person's peer gets as them (see [`ConfirmAsYou`]).
    #[serde(default)]
    confirm: bool,
    /// Whether it is another person's peer; absent keeps what is set.
    other_person: Option<bool>,
    /// Whether another person's peer gets this machine's readings (#1214); absent keeps what
    /// is set.
    machine_readings: Option<bool>,
    /// Whether the owner's chat follow-ups to it carry the turns of their conversation it
    /// answered (#2061); absent keeps what is set.
    follow_ups: Option<bool>,
    /// The owner's explicit choice that another person's peer may run shell commands here.
    #[serde(default)]
    allow_shell: bool,
}

/// Changes what an allowlisted peer may do (with its Microsoft 365 grant and GitHub
/// account, unless the change leaves them out), keeping its name and addresses: a
/// connected peer stays connected and learns its folders at once.
pub(super) async fn change_peer(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<PeerGrantBody>,
) -> Result<Json<Value>, ApiError> {
    let shares = granted_shares(&s, body.delegate, body.shares)?;
    if body
        .control_scope
        .is_some_and(|scope| !scope.availability && !scope.limits)
        && body.can_control == Some(true)
    {
        return Err(bad_request(
            "choose what control covers: its availability, its limits or both",
        ));
    }
    let m365 = body.m365.map(m365_grant).transpose()?;
    let github = body.github.as_deref().map(github_account).transpose()?;
    let owners = crate::trust::Own::of(&s.profile_now());
    let other_person = other_person_of_change(body.own, body.other_person)?;
    // Unknown peers are refused below, as not on the allowlist.
    let repo_notes = match id.parse::<iroh::EndpointId>() {
        Ok(peer) => {
            let (own, delegate) = (body.own, body.delegate);
            check_repo_grant(&s, &peer, None, other_person, own, delegate, &shares).await?
        }
        Err(_) => Vec::new(),
    };
    let (peer, scope, other, readings, follow_ups) = s
        .edit_trust(
            |trust| {
                let found = trust
                    .peers
                    .iter()
                    .find(|peer| peer.id.to_string() == id)
                    .ok_or(PeerNotAllowed)?
                    .id;
                let other = other_person.unwrap_or_else(|| trust.is_other_person(&found));
                // Whether it was the owner's own before the change (see `TrustStore::owns`).
                let owned_before = trust.owns(&owners, &found);
                let readings = other
                    && body
                        .machine_readings
                        .unwrap_or_else(|| trust.machine_readings.contains(&found));
                if body.delegate && needs_shell_consent(body.access, other) && !body.allow_shell {
                    return Err(ShellConsentNeeded.into());
                }
                if let Some(scope) = body.control_scope {
                    trust.set_control_scope(&found, scope);
                }
                trust.set_other_person(found, other);
                trust.set_machine_readings(found, readings);
                if let Some(carry) = body.follow_ups {
                    trust.set_follow_ups_carry_turns(found, carry);
                }
                let follow_ups = trust.follow_ups_carry_turns(&found);
                if body.own == Some(false) {
                    trust.set_own(&found, false);
                }
                let index = trust
                    .peers
                    .iter()
                    .position(|peer| peer.id == found)
                    .ok_or(PeerNotAllowed)?;
                let before = trust.peers[index].clone();
                let mut changed = before.clone();
                if let Some(given) = m365 {
                    changed.m365 = given;
                }
                if let Some(given) = github {
                    changed.github = given;
                }
                if let Some(own) = body.own {
                    changed.own = own;
                }
                let owned = trust.owns_entry(&owners, &changed, other);
                if let Some(sentence) = changed.m365_as_you(owned, Some((&before, owned_before)))
                    && !body.confirm
                {
                    return Err(ConfirmAsYou(vec![sentence]).into());
                }
                let peer = &mut trust.peers[index];
                *peer = changed;
                if let Some(allowed) = body.can_upgrade {
                    peer.can_upgrade = allowed;
                }
                if let Some(allowed) = body.can_control {
                    peer.can_control = allowed;
                }
                peer.can_delegate = body.delegate;
                peer.tasks_per_hour = body
                    .tasks_per_hour
                    .unwrap_or(DefaultGrant::for_entry(other, peer.own).tasks_per_hour);
                peer.access = if body.delegate {
                    body.access
                } else {
                    Access::ReadOnly
                };
                peer.shares = shares;
                let peer = peer.clone();
                let scope = trust.control_scope(&peer.id);
                Ok((peer, scope, other, readings, follow_ups))
            },
            |agent, (peer, _, other, readings, follow_ups)| {
                agent.allow(peer.clone());
                agent.set_other_person(peer.id, *other);
                agent.set_machine_readings(peer.id, *readings);
                agent.set_follow_ups_carry_turns(peer.id, *follow_ups);
            },
        )
        .map_err(trust_edit_error)?;
    if body.can_control == Some(true) {
        // Like `peers control … on`, let controllers change an explicit Online choice.
        s.info.profile.release_online_choice().map_err(|error| {
            internal(format!(
                "permissions saved, but could not release this agent's online choice: {error:#}"
            ))
        })?;
    }
    let name = peer.name.clone();
    let mut words = grant_words(&peer);
    if peer.can_control && !scope.is_all() {
        let control = words
            .iter_mut()
            .find(|word| word.as_str() == "may set this agent's availability");
        if let Some(word) = control {
            *word = if scope.limits && !scope.availability {
                "may change this agent's limits within your ranges".to_owned()
            } else {
                "may set this agent's availability, not its limits".to_owned()
            };
        }
    }
    if !peer.can_delegate {
        let tasks = if peer.can_upgrade || peer.can_control {
            "may not delegate tasks"
        } else {
            "chat only (it may not delegate tasks)"
        };
        words.insert(0, tasks.to_owned());
    }
    if other {
        words.insert(0, "another person's peer".to_owned());
        if readings {
            words.insert(1, "gets this machine's readings".to_owned());
        }
    }
    if !follow_ups {
        words.push(FOLLOW_UPS_ALONE.to_owned());
    }
    words.extend(repo_notes);
    s.system(
        "info",
        format!("Changed what {name} may do: {}", words.join("; ")),
    );
    s.broadcast_peers();
    Ok(Json(json!({ "name": name })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResetGrantBody {
    setting: crate::overrides::PeerSetting,
}

/// Reset (#2622): gives an allowlisted peer the default of one of its grants for its kind of
/// peer, as a new entry gets (see [`crate::overrides::PeerSetting`]), and answers where each of
/// its grants comes from now (`origins`).
pub(super) async fn reset_peer_grant(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ResetGrantBody>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    let setting = body.setting;
    // Its default folder may hold a linked repository: checked as Change… checks a grant. The
    // default is given whether or not this agent shares that folder now, as a new entry gets it.
    let mut repo_notes = Vec::new();
    if setting == crate::overrides::PeerSetting::Shares
        && let Ok(peer) = id.parse::<iroh::EndpointId>()
    {
        let trust = s.profile_now().trust().map_err(internal)?;
        let delegate = trust.get(&peer).is_some_and(|p| p.can_delegate);
        let shares = [crate::shares::DATA_SHARE.to_owned()];
        repo_notes = check_repo_grant(&s, &peer, None, None, None, delegate, &shares).await?;
    }
    let (peer, other) = s
        .edit_trust(
            |trust| {
                let index = trust
                    .peers
                    .iter()
                    .position(|peer| peer.id.to_string() == id)
                    .ok_or(PeerNotAllowed)?;
                let other = trust.is_other_person(&trust.peers[index].id);
                let peer = &mut trust.peers[index];
                setting.reset(peer, other);
                Ok((peer.clone(), other))
            },
            |agent, (peer, other)| {
                agent.allow(peer.clone());
                agent.set_other_person(peer.id, *other);
            },
        )
        .map_err(trust_edit_error)?;
    let mut words = grant_words(&peer);
    words.extend(repo_notes);
    s.system(
        "info",
        format!(
            "Reset {} for {} to its default: {}",
            setting.name(),
            peer.name,
            words.join("; ")
        ),
    );
    s.broadcast_peers();
    let origins = crate::overrides::peer_origins(&peer, other, peer.can_upgrade, peer.can_control);
    Ok(Json(json!({ "name": peer.name, "origins": origins })))
}

pub(super) async fn remove_peer(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let matching = |trust: &TrustStore| {
        trust
            .peers
            .iter()
            .find(|peer| peer.id.to_string() == id || peer.name == id)
            .map(|peer| peer.name.clone())
    };
    let name = s
        .edit_trust(
            |trust| {
                let name = matching(trust)
                    .or_else(|| matching(&s.agent.trusted()))
                    .ok_or(PeerNotAllowed)?;
                trust.remove(&id);
                Ok(name)
            },
            |agent, _| {
                agent.remove_trusted(&id);
            },
        )
        .map_err(trust_edit_error)?;
    s.system("info", format!("Removed {name} from the allowlist"));
    s.broadcast_peers();
    Ok(Json(json!({ "removed": true })))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::account_proof::OwnersRecords;
    use crate::agent::JudgedOffers;
    use crate::test_peers::TestPeers;
    use crate::trust::GithubAccount;

    fn offer(login: &str) -> Value {
        json!({
            "host": "github.com", "repo": "acme/app", "engine": "copilot-review", "login": login,
        })
    }

    /// Issue #4770: `/api/state` has, with each peer, the reviews it offers, and for each
    /// whether the agent uses it or the step that is missing.
    #[tokio::test]
    async fn each_peers_state_says_of_its_review_offers_whether_they_are_used_or_whats_missing() {
        let [worker, carol] = [(); 2].map(|()| iroh::SecretKey::generate().public());
        let records = OwnersRecords {
            accounts: vec![GithubAccount::parse("ada-bot").unwrap()],
            workers: vec![worker],
        };
        let offers = [(worker, "worker", "ada-bot"), (carol, "carol", "carol-gh")]
            .map(|(id, name, login)| {
                let offer = serde_json::from_value(offer(login)).unwrap();
                (id, name.to_owned(), vec![offer])
            })
            .to_vec();
        let entries = json!([
            { "name": "worker", "id": worker, "own": true },
            { "name": "carol", "id": carol },
        ]);
        let trust: TrustStore = serde_json::from_value(json!({ "peers": entries })).unwrap();
        let judged = JudgedOffers::for_test("boss", &trust, records, offers);
        assert_eq!(
            json!(review_offers(&judged, &worker)),
            json!([{ "repo": "acme/app", "usable": true, "missing": "" }])
        );
        assert_eq!(
            json!(review_offers(&judged, &carol)),
            json!([{
                "repo": "acme/app", "usable": false,
                "missing": "carol hasn't proven it signs in to GitHub as github.com/carol-gh; on \
                            carol's machine, run for its profile: proofkin github signing-key \
                            --add; then here: proofkin peers verify carol",
            }])
        );

        // The agent's own state has them, and an empty list for a peer that offers none.
        let boss = crate::ui::images::tests::boss().await;
        let s = &boss.server.shared;
        let stand_ins: TestPeers = serde_json::from_value(json!({ "peers": [
            { "name": "worker", "hello": { "reviews": [offer("ada-bot")] } },
            { "name": "idle" },
        ] }))
        .unwrap();
        stand_ins.allow(&s.info.profile).unwrap();
        for peer in stand_ins.trusted().unwrap() {
            s.agent.allow(peer);
        }
        stand_ins.connect(&s.agent).await.unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            while s.agent.peers().len() != 2 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("both stand-ins connected");
        let listed = s.peers_json(&s.peer_listing(&s.saved_trust()));
        let of = |name: &str| {
            let peers = listed["peers"].as_array().or(listed.as_array()).unwrap();
            let peer = peers.iter().find(|p| p["name"] == name).unwrap();
            peer["review_offers"].clone()
        };
        assert_eq!(
            of("worker"),
            json!([{ "repo": "acme/app", "usable": true, "missing": "" }])
        );
        assert_eq!(of("idle"), json!([]));
        boss.agent.shutdown().await;
    }
}
