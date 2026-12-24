//! The web UI's stand-in (see [`crate::standin`] and docs/stand-in.md): its configuration as
//! `proofkin standin show` gives it, whether it would be active now and why not, the away
//! state, with where it comes from and until when, and when the agent last polled the Teams
//! chats, when it wasn't running, and whether it runs as a sign-in service; changes to every
//! setting the
//! `proofkin standin` commands change, checked as they check them, saying which field is
//! wrong, the owner's name among them (see [`super::profile_name`]); trying a question as
//! `proofkin standin ask` does, keeping nothing, and saying what is missing for an answer; and
//! the queue and
//! the log, as `proofkin standin queue` and `log` give them, with marking a taken message done
//! and answering it, as `proofkin standin queue answer` does.
//! Each handler reads the profile as it is now, and each change holds the configuration's (or
//! the log's) lock. The log serves only the owner's web UI: nothing of it goes to peers.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use clap::ValueEnum;
use serde_json::{Map, Value, json};

use super::pages::Page;
use super::standin_pages;
use super::standin_versions::{self, Asked};
use super::{ApiError, AppState, bad_request, internal, versioned};
use crate::mcp::McpServer;
use crate::plan::timeout_text;
use crate::profile::Profile;
use crate::settings_history::Origin;
use crate::shares::ShareStore;
use crate::standin::answers::{self, Answer, Refused};
use crate::standin::away::{self, Absence, Replies};
use crate::standin::listening::{Listed, Place};
use crate::standin::log::{self, Entry, Mark};
use crate::standin::polls::{self, Polls};
use crate::standin::practice::{self, Grade, Grading};
use crate::standin::remembering::{self, Remember, To};
use crate::standin::{
    Away, Emoji, Inactive, MAX_AWAY_MESSAGE_CHARS, MAX_STYLE_CHARS, NOTHING_YET, Reactions,
    StandIn, Tone, Topic, TopicMode, TryFiles, UNTIL_UNKNOWN, Via, hosting_warning, owner_name,
    parse_asker, parse_cooldown, parse_mcp_via, parse_retention,
};
use crate::standin::{confidence, digest, drafting, drafts, teams_html};

/// Refuses a request because of its field `field`, in `error`'s words.
pub(super) fn refused(field: &str, error: impl std::fmt::Display) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": error.to_string(), "field": field })),
    )
}

/// The stand-in's configuration, whether it would be active now and why not, the away state,
/// and what topics can pick from.
pub(super) async fn state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    Ok(Json(state_of(
        &profile,
        &standin,
        s.clock.utc().timestamp(),
    )))
}

/// The state [`state`] answers, of `standin`, `profile`'s stand-in.
fn state_of(profile: &Profile, standin: &StandIn, now: i64) -> Value {
    let absence = Absence::for_profile(standin.away, profile, now);
    let inactive: Vec<Value> = standin
        .inactive_when(&absence)
        .into_iter()
        .map(|why| {
            let id = match why {
                Inactive::Off => "off",
                Inactive::NotAway => "not-away",
                Inactive::NoTopics => "no-topics",
            };
            json!({ "id": id, "reason": why.reason() })
        })
        .collect();
    let label = standin.label(profile);
    let kb = profile.knowledge();
    let labels = standin.labels();
    let topics: Vec<Value> = standin
        .topics
        .iter()
        .map(|topic| {
            json!({
                "name": topic.name,
                "description": topic.description,
                "knowledge": topic.knowledge,
                "skills": topic.skills,
                "mcp": topic.mcp,
                "mode": topic.mode,
                "expert": topic.expert,
                "post_at": topic.post_at,
                "draft_at": topic.draft_at,
                "fresh_days": topic.fresh_days,
                "tone": topic.tone,
                "style": topic.style,
                "tone_shown": topic.tone_set().map(|tone| tone.describe()),
                "sources": topic
                    .sources
                    .iter()
                    .map(super::standin_sources::source_view)
                    .collect::<Vec<_>>(),
                "confidence_shown": topic.thresholds().describe(),
                "warning": topic.not_allowed(&kb, &labels).map(|why| why.describe()),
                "only_takes_messages": topic.has_nothing_to_answer_from().then(|| {
                    format!("{NOTHING_YET}: until it has some, it only takes messages")
                }),
                "shown": topic.describe(),
            })
        })
        .collect();
    let (uses, problem) = match standin.model_for(profile) {
        Ok((provider, model)) => (
            json!({ "provider": provider.to_string(), "model": model }),
            None,
        ),
        Err(e) => (Value::Null, Some(format!("{e:#}"))),
    };
    let escalation = standin.escalation.as_ref().map(|contact| {
        json!({
            "name": contact.name,
            "teams_user": contact.teams_user,
            "shown": contact.describe(),
        })
    });
    // The allow list stores addresses or Teams IDs, not display names. As in parse_asker,
    // use the address itself when the owner hasn't named the person.
    let allow_people: Vec<Value> = standin
        .audience
        .allow
        .iter()
        .map(|id| {
            let name = if let Some(contact) = &standin.escalation
                && let Some(user) = &contact.teams_user
                && user.eq_ignore_ascii_case(id)
                && !contact.name.contains(['<', '>'])
            {
                &contact.name
            } else {
                id
            };
            let email = parse_asker(id)
                .ok()
                .filter(|asker| asker.is(id))
                .and_then(|asker| asker.email);
            json!({ "id": id, "name": name, "email": email })
        })
        .collect();
    let limits = &standin.limits;
    json!({
        "profile": profile.name,
        "enabled": standin.enabled,
        "active": inactive.is_empty(),
        "inactive": inactive,
        "away": away_of(profile, standin.away, &absence),
        "polls": polls_of(profile, standin, &absence, now),
        "label": {
            "text": label.text,
            "set": standin.label,
            "default": label.default,
            "ai_added": label.ai_added,
            "default_text": StandIn::default().label(profile).text,
            "shown": label.describe(),
        },
        "name": super::profile_name::view(profile),
        "away_message": away_message_of(profile, standin, &absence),
        "audience": {
            "everyone": standin.audience.everyone,
            "allow": standin.audience.allow,
            "allow_people": allow_people,
            "allow_count": allow_people.len(),
            "deny": standin.audience.deny,
            "shown": standin.audience.describe(),
        },
        "escalation": escalation,
        "limits": {
            "per_asker_per_day": limits.per_asker_per_day(),
            "chat_cooldown": timeout_text(limits.cooldown_secs()),
            "chat_cooldown_secs": limits.cooldown_secs(),
            "shown": limits.describe(),
        },
        "go_live": super::standin_listening::go_live_of(&standin.go_live),
        "draft_sources": draft_sources_of(profile, standin),
        "labels": {
            "labels": labels,
            "default": standin.labels.is_none(),
            "shown": standin.describe_labels(),
        },
        "model": {
            "set": standin.model,
            "shown": standin.describe_model(),
            "uses": uses,
            "problem": problem,
        },
        "agent": {
            "set": standin.agent,
            "shown": standin.describe_agent(profile),
        },
        "retention": {
            "days": standin.retention(),
            "default": standin.retention_days.is_none(),
            "shown": standin.describe_retention(),
        },
        "never": {
            "subjects": standin.never_subjects(),
            "default": standin.never.is_none(),
            "shown": standin.describe_never(),
        },
        "digest": {
            "daily": standin.digest_daily,
            "shown": digest::describe_setting(standin, profile),
        },
        "confidence": {
            "label": standin.shows_confidence_label(),
            "post_at": confidence::DEFAULT_POST_AT,
            "draft_at": confidence::DEFAULT_DRAFT_AT,
            "fresh_days": confidence::DEFAULT_FRESH_DAYS,
            "max_fresh_days": confidence::MAX_FRESH_DAYS,
            "shown": standin.describe_confidence(),
        },
        "writing": {
            "tones": tones(),
            "max_style_chars": MAX_STYLE_CHARS,
        },
        "reactions": {
            "options": reactions(),
            "emoji": Emoji::ALL.iter().map(|emoji| json!({
                "id": emoji,
                "emoji": emoji.character(),
                "means": emoji.means(),
            })).collect::<Vec<_>>(),
            "refused_ms": standin.reactions_refused.map(ms),
            "shown": standin.describe_reactions(&profile.name),
        },
        "topics": topics,
        "listening": super::standin_listening::view(profile, standin),
        "offer": offer(profile),
        "shown": standin.describe(profile),
    })
}

/// Seconds since the Unix epoch in milliseconds, as the page shows times.
fn ms(secs: i64) -> i64 {
    secs.saturating_mul(1000)
}

/// Each tone a reply may be written in, with its ID and its words.
pub(super) fn tones() -> Vec<Value> {
    Tone::value_variants()
        .iter()
        .map(|tone| json!({ "id": tone, "shown": tone.describe() }))
        .collect()
}

/// Each reaction setting a place may have, with its ID and its words.
pub(super) fn reactions() -> Vec<Value> {
    Reactions::value_variants()
        .iter()
        .map(|setting| json!({ "id": setting, "shown": setting.describe() }))
        .collect()
}

/// `value`, the field `field`, as a tone, by its ID whatever its case; null, none: the
/// default.
pub(super) fn tone_of(field: &str, value: Option<&Value>) -> Result<Option<Tone>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let given = text(field, value)?;
            Tone::from_str(given.trim(), true).map(Some).map_err(|_| {
                refused(
                    field,
                    format!("{field} is professional, friendly or brief, not {given:?}"),
                )
            })
        }
    }
}

/// The owner's away message in `standin`, `profile`'s stand-in, with the owner away or not as
/// `absence` says: the message as set (`set`, null for the default), the most characters it
/// may have, its placeholders, what `{name}` says (`owner`), what `{until}` says (`until`, the
/// end of the absence, null when it has none) and says without one, the default line a
/// message replaces (`default_line`), the away line as each conversation hears it first now
/// (`line`), the first take-a-message reply that says it (`first_reply`), and what later ones
/// there say instead (`later_reply`).
fn away_message_of(profile: &Profile, standin: &StandIn, absence: &Absence) -> Value {
    let owner = owner_name(profile);
    let until = absence.until.as_deref();
    json!({
        "set": standin.away_message,
        "max_chars": MAX_AWAY_MESSAGE_CHARS,
        "placeholders": ["{name}", "{until}"],
        "owner": owner,
        "until": until,
        "until_unknown": UNTIL_UNKNOWN,
        "default_line": StandIn::default_away_line(&owner, until),
        "line": standin.away_line(&owner, until),
        "first_reply": standin.take_message_reply(&owner, until),
        "later_reply": standin.saved_reply(&owner),
        "shown": standin.describe_away_message(&owner),
    })
}

/// When the agent last polled `profile`'s Teams chats and whether it ran as the sign-in
/// service, the chats and channels the polls read and when (those read last first, named as
/// `show` names them), when the poll overdue now was due while it should poll, when it wasn't
/// running while polls were due (newest first), why the times can't be read, if they can't,
/// and the warning `show` gives when it should poll but doesn't run as a sign-in service.
fn polls_of(profile: &Profile, standin: &StandIn, absence: &Absence, now: i64) -> Value {
    let polling = standin.should_poll(profile, absence, now);
    let (polls, problem) = match Polls::load(&polls::path(profile)) {
        Ok(polls) => (polls, None),
        Err(e) => (Polls::default(), Some(format!("{e:#}"))),
    };
    let gaps: Vec<Value> = polls
        .gaps
        .iter()
        .rev()
        .map(|gap| json!({ "from_ms": ms(gap.from), "to_ms": ms(gap.to) }))
        .collect();
    let read: Vec<Value> = polls
        .read
        .iter()
        .map(|place| {
            json!({
                "id": place.id,
                "team": place.team,
                "kind": place.kind,
                "name": place.name(standin),
                "at_ms": ms(place.at),
            })
        })
        .collect();
    json!({
        "last_ms": polls.last.map(ms),
        "service": polls.service,
        "overdue_ms": polls.overdue(now).filter(|_| polling).map(ms),
        "read": read,
        "gaps": gaps,
        "problem": problem,
        "hosting": polling.then(|| hosting_warning(profile)).flatten(),
    })
}

/// Whether the owner counts as away (`absence`, from `setting`), where that comes from (the
/// setting, or with `auto` the Outlook automatic replies as the agent last read them), until
/// when, and why reading them fails, if it does.
fn away_of(profile: &Profile, setting: Away, absence: &Absence) -> Value {
    let auto = setting == Away::Auto;
    let state = auto
        .then(|| away::State::load(&away::path(profile)).ok())
        .flatten();
    let read = state.and_then(|state| state.read);
    let failing = state.and_then(|state| state.failing);
    let until_ms = match read.map(|read| read.replies) {
        Some(Replies::Scheduled { end, .. }) if auto && absence.away => Some(ms(end)),
        _ => None,
    };
    let replies = |replies: Replies| match replies {
        Replies::Disabled => json!({ "status": "disabled" }),
        Replies::AlwaysEnabled => json!({ "status": "alwaysEnabled" }),
        Replies::Scheduled { start, end } => json!({
            "status": "scheduled",
            "start_ms": ms(start),
            "end_ms": ms(end),
        }),
    };
    json!({
        "setting": setting,
        "setting_shown": setting.describe(),
        "from": if auto { "automatic-replies" } else { "setting" },
        "away": absence.away,
        "until": absence.until,
        "until_ms": until_ms,
        "shown": absence.shown,
        "read": read.map(|read| json!({ "at_ms": ms(read.at), "replies": replies(read.replies) })),
        "failing": failing.map(|failing| json!({
            "since_ms": ms(failing.since),
            "why": failing.why.describe(),
        })),
    })
}

/// What a topic can pick from in `profile`: its knowledge base topics (with the sensitivity
/// labels of those made from Microsoft 365 content), its skills, and its MCP servers but Work
/// IQ, each with the tools it lets tasks call (none: all of its tools, to be named one by one).
fn offer(profile: &Profile) -> Value {
    let kb = profile.knowledge();
    let marks: BTreeMap<String, Option<Vec<String>>> = kb
        .list()
        .into_iter()
        .map(|topic| (topic.name, topic.workiq))
        .collect();
    let knowledge: Vec<Value> = kb
        .names()
        .into_iter()
        .map(|name| {
            let labels = marks.get(&name).cloned().flatten();
            json!({ "name": name, "m365_labels": labels })
        })
        .collect();
    let skills: Vec<Value> = profile
        .skills()
        .list()
        .into_iter()
        .map(|skill| {
            json!({
                "name": skill.name,
                "description": skill.description,
                "source": skill.source,
            })
        })
        .collect();
    let shares = profile.shares().unwrap_or_default();
    let mcp: Vec<Value> = shared_mcp(&shares)
        .into_iter()
        .map(|(name, server)| {
            json!({
                "name": name,
                "description": server.description,
                "tools": server.tools,
                "paused": server.paused || server.plugin_off,
            })
        })
        .collect();
    json!({ "knowledge": knowledge, "skills": skills, "mcp": mcp })
}

/// The MCP servers `shares` configure but Work IQ, by name: the first shared folder's of each
/// name.
fn shared_mcp(shares: &ShareStore) -> BTreeMap<&str, &McpServer> {
    let mut servers = BTreeMap::new();
    for (name, server) in shares.shares.iter().flat_map(|share| &share.mcp) {
        if !server.workiq && !name.eq_ignore_ascii_case(crate::workiq::gateway::SERVER) {
            servers.entry(name.as_str()).or_insert(server);
        }
    }
    servers
}

/// What `standin`'s drafts may use of `profile` besides the thread and the question's topic
/// (see [`crate::standin::draft_sources`]): `memory` and `knowledge`, each tool of each shared
/// MCP server (`mcp`), on or off, and the `skills` that are on, as [`offer`] lists every skill
/// already. A tool or skill that is on but can't be used says `why`. A server that lets tasks call all its tools (`all_tools`) doesn't
/// name them: only those that are on are listed. `problem` says why the servers can't be
/// read, if they can't.
fn draft_sources_of(profile: &Profile, standin: &StandIn) -> Value {
    let set = &standin.draft_sources;
    let (shares, problem) = match profile.shares() {
        Ok(shares) => (shares, None),
        Err(e) => (
            ShareStore::default(),
            Some(format!("the MCP settings couldn't be read: {e:#}")),
        ),
    };
    let mut picked: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for tool in set.tools(profile).1 {
        let shown = json!({ "name": tool.tool, "on": true, "why": tool.why });
        picked.entry(tool.server).or_default().push(shown);
    }
    let mut mcp: Vec<Value> = shared_mcp(&shares)
        .into_iter()
        .map(|(name, server)| {
            let mut on = picked.remove(name).unwrap_or_default();
            let mut tools: Vec<Value> = server
                .tools
                .iter()
                .map(|tool| {
                    let at = on.iter().position(|on| on["name"] == tool.as_str());
                    at.map(|at| on.remove(at))
                        .unwrap_or_else(|| json!({ "name": tool, "on": false, "why": null }))
                })
                .collect();
            // Those the server doesn't name: it allows all of them, or this one no longer.
            tools.append(&mut on);
            json!({
                "server": name,
                "description": server.description,
                "paused": server.paused || server.plugin_off,
                "all_tools": server.tools.is_empty(),
                "tools": tools,
            })
        })
        .collect();
    // The servers left have tools that are on, but aren't set up any more.
    mcp.extend(picked.into_iter().map(|(name, tools)| {
        json!({
            "server": name,
            "description": "",
            "paused": false,
            "all_tools": false,
            "tools": tools,
        })
    }));
    let skills: Vec<Value> = set
        .picked_skills(profile)
        .into_iter()
        .map(|skill| json!({ "name": skill.name, "on": true, "why": skill.why }))
        .collect();
    json!({
        "memory": set.uses_memory(),
        "knowledge": set.uses_knowledge(),
        "mcp": mcp,
        "skills": skills,
        "problem": problem,
        "shown": set.describe(),
    })
}

/// Changes `profile`'s stand-in with `change`, holding its lock, and answers its state. When
/// `change` fails, nothing is saved, and the request is refused for the field it last named
/// in its second argument; a failure with no field named is the server's.
fn save(
    profile: &Profile,
    now: i64,
    change: impl FnOnce(&mut StandIn, &mut String) -> anyhow::Result<()>,
) -> Result<Json<Value>, ApiError> {
    let mut field = String::new();
    let saved = StandIn::update_from(&profile.standin_path(), &Origin::web_ui(), |standin| {
        change(standin, &mut field)?;
        field.clear();
        Ok(())
    });
    match saved {
        Ok(standin) => Ok(Json(state_of(profile, &standin, now))),
        Err(e) if field.is_empty() => Err(internal(format!("{e:#}"))),
        Err(e) => Err(refused(&field, format!("{e:#}"))),
    }
}

/// A change to one of the stand-in's settings.
pub(super) enum Change {
    Enabled(bool),
    Away(Away),
    Label(String),
    AwayMessage(String),
    Everyone,
    Allow(Vec<String>),
    Deny(Vec<String>),
    Escalation(Option<(String, Option<String>)>),
    PerAskerPerDay(u32),
    ChatCooldown(u64),
    LeastGraded(u32),
    SharePassed(u8),
    Labels(Vec<String>),
    Model(String),
    Agent(String),
    Retention(u32),
    DigestDaily(bool),
    ConfidenceLabel(bool),
    DraftMemory(bool),
    DraftKnowledge(bool),
    DraftMcp(BTreeMap<String, Vec<String>>),
    DraftSkills(Vec<String>),
}

impl Change {
    /// Makes the change to `standin`, `profile`'s stand-in, as the `proofkin standin` command
    /// that makes it does.
    pub(super) fn apply(self, profile: &Profile, standin: &mut StandIn) -> anyhow::Result<()> {
        match self {
            Self::Enabled(on) => standin.enabled = on,
            Self::Away(away) => standin.away = away,
            Self::Label(text) => standin.set_label(&text)?,
            Self::AwayMessage(text) => standin.set_away_message(&text)?,
            Self::Everyone => standin.audience.set_everyone(),
            Self::Allow(people) => standin.audience.set_allow(&people)?,
            Self::Deny(people) => standin.audience.set_deny(&people)?,
            Self::Escalation(None) => standin.escalation = None,
            Self::Escalation(Some((name, teams_user))) => {
                standin.set_escalation(&name, teams_user.as_deref())?;
            }
            Self::PerAskerPerDay(n) => standin.limits.set(Some(n), None)?,
            Self::ChatCooldown(secs) => standin.limits.set(None, Some(secs))?,
            Self::LeastGraded(n) => standin.go_live.set(Some(n), None)?,
            Self::SharePassed(share) => standin.go_live.set(None, Some(share))?,
            Self::Labels(labels) => standin.set_labels(&labels)?,
            Self::Model(model) => standin.set_model(&model)?,
            Self::Agent(name) => {
                standin.set_agent(profile, &name)?;
            }
            Self::Retention(days) => standin.set_retention(days)?,
            Self::DigestDaily(on) => standin.digest_daily = on,
            Self::ConfidenceLabel(on) => standin.confidence_label = Some(on),
            Self::DraftMemory(on) => standin.draft_sources.memory = Some(on),
            Self::DraftKnowledge(on) => standin.draft_sources.knowledge = Some(on),
            Self::DraftMcp(mcp) => standin.draft_sources.set_mcp(profile, mcp)?,
            Self::DraftSkills(skills) => standin.draft_sources.set_skills(profile, &skills)?,
        }
        Ok(())
    }
}

/// `value`, the field `field`, as text.
pub(super) fn text(field: &str, value: &Value) -> Result<String, ApiError> {
    match value {
        Value::String(text) => Ok(text.clone()),
        _ => Err(refused(field, format!("{field} is text"))),
    }
}

/// `value`, the field `field`, as a list: an array of texts, or a text with its entries
/// separated by commas, as the `proofkin standin` commands take them.
pub(super) fn list(field: &str, value: &Value) -> Result<Vec<String>, ApiError> {
    match value {
        Value::String(text) => Ok(text.split(',').map(str::to_owned).collect()),
        Value::Array(items) => items.iter().map(|item| text(field, item)).collect(),
        _ => Err(refused(
            field,
            format!("{field} is a list: an array of texts, or a text separated by commas"),
        )),
    }
}

/// `value`, the field `field`, as an object.
pub(super) fn object<'a>(
    field: &str,
    value: &'a Value,
) -> Result<&'a Map<String, Value>, ApiError> {
    value
        .as_object()
        .ok_or_else(|| refused(field, format!("{field} is an object")))
}

/// Refuses the keys of `object`, the field `field`, other than `known`.
pub(super) fn only(
    field: &str,
    object: &Map<String, Value>,
    known: &[&str],
) -> Result<(), ApiError> {
    match object.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => Err(refused(
            &format!("{field}.{key}"),
            format!("{field} has no field '{key}' (it has {})", known.join(", ")),
        )),
        None => Ok(()),
    }
}

/// The changes a request to `PUT /api/standin` asks for (see [`changes_in`]).
struct Changes {
    /// The owner's name, checked (empty to clear it), when the request names one: the
    /// profile's, not the stand-in's.
    name: Option<String>,
    /// Each change to a stand-in setting, with the field it changes, in a fixed order.
    settings: Vec<(String, Change)>,
}

/// The changes `body` asks for (see [`Changes`]). Refused, naming the field, when a value
/// isn't one the setting takes.
fn changes_in(body: &Value) -> Result<Changes, ApiError> {
    const SETTINGS: [&str; 17] = [
        "enabled",
        "away",
        "label",
        "name",
        "away_message",
        "audience",
        "escalation",
        "limits",
        "go_live",
        "labels",
        "model",
        "agent",
        "retention",
        "digest_daily",
        "confidence_label",
        "draft_sources",
        "never",
    ];
    let body = body
        .as_object()
        .ok_or_else(|| bad_request("send the settings to change as a JSON object"))?;
    if let Some(key) = body.keys().find(|key| !SETTINGS.contains(&key.as_str())) {
        return Err(refused(key, format!("the stand-in has no setting '{key}'")));
    }
    if body.contains_key("never") {
        return Err(refused(
            "never",
            "add a never-answer subject with POST /api/standin/never, and remove one with \
             DELETE /api/standin/never/{subject}",
        ));
    }
    let mut changes = Vec::new();
    let mut add = |field: &str, change: Change| changes.push((field.to_owned(), change));
    if let Some(value) = body.get("enabled") {
        let on = value
            .as_bool()
            .ok_or_else(|| refused("enabled", "enabled is true or false"))?;
        add("enabled", Change::Enabled(on));
    }
    if let Some(value) = body.get("away") {
        let given = text("away", value)?;
        let away = Away::from_str(given.trim(), true)
            .map_err(|_| refused("away", format!("away is auto, on or off, not {given:?}")))?;
        add("away", Change::Away(away));
    }
    if let Some(value) = body.get("label") {
        add("label", Change::Label(text("label", value)?));
    }
    if let Some(value) = body.get("away_message") {
        let message = match value {
            Value::Null => String::new(),
            message => text("away_message", message)?,
        };
        add("away_message", Change::AwayMessage(message));
    }
    if let Some(value) = body.get("audience") {
        let (field, change) = audience(value)?;
        add(field, change);
    }
    if let Some(value) = body.get("escalation") {
        let (field, change) = escalation_change(value)?;
        add(field, change);
    }
    if let Some(value) = body.get("limits") {
        let limits = object("limits", value)?;
        only("limits", limits, &["per_asker_per_day", "chat_cooldown"])?;
        let per_asker = limits.get("per_asker_per_day");
        let cooldown = limits.get("chat_cooldown");
        if per_asker.is_none() && cooldown.is_none() {
            return Err(refused(
                "limits",
                "give --per-asker-per-day N, --chat-cooldown DURATION or both",
            ));
        }
        if let Some(value) = per_asker {
            let field = "limits.per_asker_per_day";
            let n = value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| refused(field, "replies per asker per day are a whole number"))?;
            add(field, Change::PerAskerPerDay(n));
        }
        if let Some(value) = cooldown {
            let field = "limits.chat_cooldown";
            let secs = parse_cooldown(&text(field, value)?).map_err(|e| refused(field, e))?;
            add(field, Change::ChatCooldown(secs));
        }
    }
    if let Some(value) = body.get("go_live") {
        let bar = object("go_live", value)?;
        only("go_live", bar, &["least_graded", "share_passed"])?;
        let least = bar.get("least_graded");
        let share = bar.get("share_passed");
        if least.is_none() && share.is_none() {
            return Err(refused(
                "go_live",
                "give least_graded, share_passed or both",
            ));
        }
        if let Some(value) = least {
            let field = "go_live.least_graded";
            let n = value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    refused(
                        field,
                        "the least number of graded answers is a whole number",
                    )
                })?;
            add(field, Change::LeastGraded(n));
        }
        if let Some(value) = share {
            let field = "go_live.share_passed";
            let share = value
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or_else(|| {
                    refused(
                        field,
                        "the share passed is a whole number of percent, 1 to 100",
                    )
                })?;
            add(field, Change::SharePassed(share));
        }
    }
    if let Some(value) = body.get("labels") {
        add("labels", Change::Labels(list("labels", value)?));
    }
    if let Some(value) = body.get("model") {
        add("model", Change::Model(text("model", value)?));
    }
    if let Some(value) = body.get("agent") {
        add("agent", Change::Agent(text("agent", value)?));
    }
    if let Some(value) = body.get("retention") {
        let days =
            parse_retention(&text("retention", value)?).map_err(|e| refused("retention", e))?;
        add("retention", Change::Retention(days));
    }
    if let Some(value) = body.get("digest_daily") {
        let on = value
            .as_bool()
            .ok_or_else(|| refused("digest_daily", "digest_daily is true or false"))?;
        add("digest_daily", Change::DigestDaily(on));
    }
    if let Some(value) = body.get("confidence_label") {
        let on = value
            .as_bool()
            .ok_or_else(|| refused("confidence_label", "confidence_label is true or false"))?;
        add("confidence_label", Change::ConfidenceLabel(on));
    }
    if let Some(value) = body.get("draft_sources") {
        for (field, change) in draft_source_changes(value)? {
            add(field, change);
        }
    }
    let name = body
        .get("name")
        .map(super::profile_name::checked)
        .transpose()?;
    Ok(Changes {
        name,
        settings: changes,
    })
}

/// The changes to what drafts may use that `value`, the field `draft_sources`, asks for, each
/// with the field a refusal of it names: `memory` and `knowledge` true or false, `mcp` an
/// object of each server's tools that are on, and `skills` a list of those that are on. What
/// it doesn't name stays.
fn draft_source_changes(value: &Value) -> Result<Vec<(&'static str, Change)>, ApiError> {
    const KEYS: [&str; 4] = ["memory", "knowledge", "mcp", "skills"];
    let given = object("draft_sources", value)?;
    only("draft_sources", given, &KEYS)?;
    if given.is_empty() {
        return Err(refused(
            "draft_sources",
            "give one or more of memory, knowledge, mcp and skills",
        ));
    }
    let on = |field: &str, value: &Value| {
        value
            .as_bool()
            .ok_or_else(|| refused(field, format!("{field} is true or false")))
    };
    let mut changes = Vec::new();
    if let Some(value) = given.get("memory") {
        let field = "draft_sources.memory";
        changes.push((field, Change::DraftMemory(on(field, value)?)));
    }
    if let Some(value) = given.get("knowledge") {
        let field = "draft_sources.knowledge";
        changes.push((field, Change::DraftKnowledge(on(field, value)?)));
    }
    if let Some(value) = given.get("mcp") {
        let field = "draft_sources.mcp";
        let mcp = object(field, value)?
            .iter()
            .map(|(server, tools)| Ok((server.clone(), list(field, tools)?)))
            .collect::<Result<_, ApiError>>()?;
        changes.push((field, Change::DraftMcp(mcp)));
    }
    if let Some(value) = given.get("skills") {
        let field = "draft_sources.skills";
        changes.push((field, Change::DraftSkills(list(field, value)?)));
    }
    Ok(changes)
}

/// The change to the escalation contact `value`, the field `escalation`, asks for, with the
/// field a refusal of it names: null for none, or `{"name", "teams_user"}`.
pub(super) fn escalation_change(value: &Value) -> Result<(&'static str, Change), ApiError> {
    let change = if value.is_null() {
        Change::Escalation(None)
    } else {
        let contact = object("escalation", value)?;
        only("escalation", contact, &["name", "teams_user"])?;
        let name = match contact.get("name") {
            Some(name) => text("escalation.name", name)?,
            None => String::new(),
        };
        let teams_user = match contact.get("teams_user") {
            None | Some(Value::Null) => None,
            Some(user) => {
                Some(text("escalation.teams_user", user)?).filter(|user| !user.trim().is_empty())
            }
        };
        Change::Escalation(Some((name, teams_user)))
    };
    // The contact's name is checked first: the field is the Teams user's only when the name
    // passes (see [`StandIn::set_escalation`]).
    let field = match &change {
        Change::Escalation(Some((name, Some(_))))
            if !name.trim().is_empty() && !name.chars().any(char::is_control) =>
        {
            "escalation.teams_user"
        }
        Change::Escalation(Some(_)) => "escalation.name",
        _ => "escalation",
    };
    Ok((field, change))
}

/// The change to who the stand-in answers `value` asks for, and the field it changes:
/// `{"everyone": true}`, `{"allow": people}` or `{"deny": people}`.
fn audience(value: &Value) -> Result<(&'static str, Change), ApiError> {
    let audience = object("audience", value)?;
    only("audience", audience, &["everyone", "allow", "deny"])?;
    if audience.len() > 1 {
        return Err(refused(
            "audience",
            "give everyone, allow or deny, only one of them",
        ));
    }
    if let Some(everyone) = audience.get("everyone") {
        return match everyone {
            Value::Bool(true) => Ok(("audience.everyone", Change::Everyone)),
            _ => Err(refused(
                "audience.everyone",
                "everyone is true: to answer only some people, give allow",
            )),
        };
    }
    if let Some(people) = audience.get("allow") {
        let field = "audience.allow";
        return Ok((field, Change::Allow(list(field, people)?)));
    }
    if let Some(people) = audience.get("deny") {
        let field = "audience.deny";
        return Ok((field, Change::Deny(list(field, people)?)));
    }
    Err(refused(
        "audience",
        "give everyone, --allow PEOPLE or --deny PEOPLE",
    ))
}

/// Changes the settings the body names (see [`changes_in`]), all of them or, when one is
/// refused, none. The owner's name (`name`) is the profile's, not the stand-in's: it is
/// checked with the rest, and saved once they are.
pub(super) async fn change(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let Changes { name, settings } = changes_in(&body)?;
    let profile = s.profile_now();
    // Only the owner's name changes nothing of the stand-in: its file stays as it is.
    let saved = match (&name, settings.is_empty()) {
        (Some(_), true) => None,
        _ => Some(save(
            &profile,
            s.clock.utc().timestamp(),
            |standin, field| {
                for (name, change) in settings {
                    *field = name;
                    change.apply(&profile, standin)?;
                }
                Ok(())
            },
        )?),
    };
    let Some(name) = name else {
        return saved.ok_or_else(|| internal("nothing was saved"));
    };
    profile
        .set_display_name(&name)
        .map_err(|e| internal(format!("{e:#}")))?;
    s.owner_name_changed();
    let profile = s.profile_now();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    Ok(Json(state_of(
        &profile,
        &standin,
        s.clock.utc().timestamp(),
    )))
}

/// Adds the topic `name`, or replaces the topic of that name, as `proofkin standin topic add`
/// does: `{"about", "knowledge", "skills", "mcp", "mode", "expert", "post_at", "draft_at",
/// "fresh_days", "tone", "style"}`, the MCP tools either as an object of each server's tools
/// or as a list of `server=tool1,tool2`, the expert a name, or null or empty for none, the
/// thresholds (0 to 100) and the freshness (in days) numbers, or null for the defaults, and
/// the tone of its replies (`professional`, `friendly` or `brief`, or null for the place's or
/// the default) with a style note (null or empty for none). Unlike the command line, it takes a
/// topic with no knowledge (and no sources) yet, which only takes messages until it has some,
/// and its refusals name no command line option or command (see [`Via::Web`]).
pub(super) async fn put_topic(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("topic", &body)?;
    only(
        "topic",
        body,
        &[
            "about",
            "knowledge",
            "skills",
            "mcp",
            "mode",
            "expert",
            "post_at",
            "draft_at",
            "fresh_days",
            "tone",
            "style",
        ],
    )?;
    let about = match body.get("about") {
        Some(about) => text("about", about)?,
        None => String::new(),
    };
    let names = |field: &str| match body.get(field) {
        Some(value) => list(field, value),
        None => Ok(Vec::new()),
    };
    let knowledge = names("knowledge")?;
    let skills = names("skills")?;
    let mcp = mcp_of(body.get("mcp"))?;
    let mode = match body.get("mode") {
        None | Some(Value::Null) => TopicMode::default(),
        Some(mode) => {
            let given = text("mode", mode)?;
            TopicMode::from_str(given.trim(), true).map_err(|_| {
                refused(
                    "mode",
                    format!("a topic's mode is answer or take-message, not {given:?}"),
                )
            })?
        }
    };
    let expert = match body.get("expert") {
        None | Some(Value::Null) => String::new(),
        Some(expert) => text("expert", expert)?,
    };
    let thresholds = confidence::Thresholds {
        post_at: score("post_at", body.get("post_at"))?,
        draft_at: score("draft_at", body.get("draft_at"))?,
    };
    let fresh_days = match body.get("fresh_days") {
        None | Some(Value::Null) => None,
        Some(days) => Some(
            days.as_u64()
                .and_then(|days| u32::try_from(days).ok())
                .ok_or_else(|| refused("fresh_days", "fresh_days is a whole number of days"))?,
        ),
    };
    let tone = tone_of("tone", body.get("tone"))?;
    let style = match body.get("style") {
        None | Some(Value::Null) => String::new(),
        Some(style) => text("style", style)?,
    };
    let topic = Topic::of(&name, &about, &knowledge, &skills, mcp, mode)
        .with_expert(&expert)
        .with_confidence(thresholds, fresh_days)
        .with_tone(tone, &style);
    let profile = s.profile_now();
    topic
        .check_fields_via(&profile, Via::Web)
        .map_err(|(field, e)| refused(field, format!("{e:#}")))?;
    save(&profile, s.clock.utc().timestamp(), |standin, field| {
        // The checks passed: what can still fail is whether the askers may get the topic's
        // knowledge (see [`StandIn::add_topic`]).
        *field = "knowledge".to_owned();
        standin.add_topic_via(&profile, topic, Via::Web)?;
        Ok(())
    })
}

/// `value`, a topic's field `mcp`, as the MCP tools it names: an object of each server's tools,
/// or a list of `server=tool1,tool2`; left out or null, none.
pub(super) fn mcp_of(value: Option<&Value>) -> Result<BTreeMap<String, Vec<String>>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(servers)) => servers
            .iter()
            .map(|(server, tools)| Ok((server.clone(), list(&format!("mcp.{server}"), tools)?)))
            .collect(),
        Some(specs) => {
            // Each spec is `server=tool1,tool2`, so its commas don't separate specs.
            let specs: Vec<String> = match specs {
                Value::String(spec) => vec![spec.clone()],
                Value::Array(items) => items
                    .iter()
                    .map(|item| text("mcp", item))
                    .collect::<Result<_, _>>()?,
                _ => {
                    return Err(refused(
                        "mcp",
                        "mcp is an object of each server's tools, or a list of \
                         server=tool1,tool2",
                    ));
                }
            };
            parse_mcp_via(&specs, Via::Web).map_err(|e| refused("mcp", format!("{e:#}")))
        }
    }
}

/// `value`, the field `field`, as a confidence score threshold: a whole number from 0 to 100;
/// left out or null, none.
pub(super) fn score(field: &str, value: Option<&Value>) -> Result<Option<u8>, ApiError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|n| *n <= 100)
            .map(|n| Some(n as u8))
            .ok_or_else(|| refused(field, format!("{field} is a score from 0 to 100"))),
    }
}

/// Removes the topic `name`, as `proofkin standin topic remove` does.
pub(super) async fn delete_topic(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    save(&profile, s.clock.utc().timestamp(), |standin, field| {
        *field = "name".to_owned();
        standin.remove_topic(&name)?;
        Ok(())
    })
}

/// Adds `{"subject"}` to the never-answer subjects, as `proofkin standin never add` does; a
/// subject the list has already changes nothing.
pub(super) async fn add_never(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("never", &body)?;
    only("never", body, &["subject"])?;
    let subject = match body.get("subject") {
        Some(subject) => text("subject", subject)?,
        None => String::new(),
    };
    let profile = s.profile_now();
    save(&profile, s.clock.utc().timestamp(), |standin, field| {
        *field = "subject".to_owned();
        standin.add_never(&subject)?;
        Ok(())
    })
}

/// Removes the never-answer subject `subject` (whatever its case), as `proofkin standin never
/// remove` does.
pub(super) async fn remove_never(
    State(s): State<AppState>,
    Path(subject): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    save(&profile, s.clock.utc().timestamp(), |standin, field| {
        *field = "subject".to_owned();
        standin.remove_never(&subject)?;
        Ok(())
    })
}

/// The place the owner listed that `value`, Try it's field `place`, names: `{"chat": id}`, a
/// group or meeting chat; `{"team": id}`, a team's channels but those listed on their own; or
/// `{"team": id, "channel": id}`, a channel listed on its own.
pub(super) fn listed_of(value: &Value) -> Result<Listed, ApiError> {
    let place = object("place", value)?;
    only("place", place, &["chat", "team", "channel"])?;
    let id = |key: &str| -> Result<Option<String>, ApiError> {
        match place.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => Ok(Some(
                text(&format!("place.{key}"), value)?.trim().to_owned(),
            )),
        }
    };
    match (id("chat")?, id("team")?, id("channel")?) {
        (Some(chat), None, None) => Ok(Listed::Chat(chat)),
        (None, Some(team), None) => Ok(Listed::Team(team)),
        (None, Some(team), Some(channel)) => Ok(Listed::Channel { team, channel }),
        _ => Err(refused(
            "place",
            "place is a chat you listed ({\"chat\": id}), a team ({\"team\": id}) or a channel \
             ({\"team\": id, \"channel\": id})",
        )),
    }
}

/// Check both fields before reading attachments. Keep the first refusal for clients that
/// show only one field, and give both messages by field when both are wrong.
fn try_fields(body: &Map<String, Value>) -> Result<(crate::standin::Asker, String), ApiError> {
    let required = |field: &str, empty: &str| {
        let value = match body.get(field) {
            None => "",
            Some(Value::String(value)) => value.as_str(),
            Some(_) => return Err(format!("{field} is text")),
        };
        if value.trim().is_empty() {
            Err(empty.to_owned())
        } else {
            Ok(value)
        }
    };
    let asker = required("asker", "Enter who asks, as Name <email>").and_then(parse_asker);
    let question = required("question", "Enter a question");
    match (asker, question) {
        (Ok(asker), Ok(question)) => Ok((asker, question.to_owned())),
        (Err(asker), Err(question)) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "field": "asker", "error": asker,
                "errors": { "asker": asker, "question": question },
            })),
        )),
        (Err(why), _) => Err(refused("asker", why)),
        (_, Err(why)) => Err(refused("question", why)),
    }
}

/// Judges `{"asker", "question"}` as `proofkin standin ask` does: as if the stand-in were on
/// and the owner away, with what answers for the stand-in (its model, or its stand-in agent
/// release's), on the running agent's executor when it runs that provider (else one started
/// for the question), keeping nothing and counting toward no reply limit. Answers the decision,
/// why, and the reply as the asker would see it, as `proofkin standin ask --json` gives them,
/// and as it prints them (`shown`). The question may carry `images` (see
/// [`super::images`]), given to the model only, refused unless it takes them; the answer tells
/// of them (`images`) but nothing keeps them. Documents and links in `attachments` go only
/// to routing and answering, as data alongside the question. With `place` (see [`listed_of`]),
/// it is judged as if asked there (see [`StandIn::ask_in`]): routing offers only
/// the place's topics, and the answer gives the place, the topic it routed to, or that the
/// question is off the place's subject (`off_subject`, what the place does then). It still
/// never replies there and never queues a message. A place the owner hasn't listed is
/// refused. When it takes a message for want of a topic or of knowledge, the answer says what
/// is missing and where to add it (`missing`: `what`, `subject`, `shown`, the views it names
/// as `links`, and `add_topic`, prefilled, when a topic is what to add; see
/// [`crate::standin::Missing`]).
pub(super) async fn try_question(
    State(s): State<AppState>,
    Json(mut request): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("try", &request)?;
    only(
        "try",
        body,
        &["asker", "question", "images", "attachments", "place"],
    )?;
    let (asker, question) = try_fields(body)?;
    let listed = match body.get("place") {
        None | Some(Value::Null) => None,
        Some(place) => Some(listed_of(place)?),
    };
    let images: Vec<crate::images::NewImage> = match request.get_mut("images") {
        Some(images) => serde_json::from_value(images.take())
            .map_err(|e| refused("images", format!("the images: {e}")))?,
        None => Vec::new(),
    };
    let told = crate::images::check(&images).map_err(|e| refused("images", format!("{e:#}")))?;
    let images = crate::images::as_told(&images, &told);
    if !images.is_empty() {
        super::images::standin_takes(&s)
            .await
            .map_err(|e| refused("images", super::images::refusal(format!("{e:#}"))))?;
    }
    let profile = s.profile_now();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let place = match &listed {
        Some(listed) => standin
            .listed_place(listed)
            .map_err(|e| refused("place", format!("{e:#}")))?,
        None => Place::default(),
    };
    let attachments: crate::attachments::Attachments = match request.get_mut("attachments") {
        Some(value) => serde_json::from_value(value.take())
            .map_err(|e| refused("attachments", format!("the attachments: {e}")))?,
        None => Default::default(),
    };
    let attached = standin
        .try_attachments(&profile, &attachments)
        .await
        .map_err(|e| refused("attachments", format!("{e:#}")))?;
    drop(attachments);
    let files = TryFiles {
        images: &images,
        attached: &attached,
    };
    let mut answer = trial_of(&s, &profile, &standin, asker, &question, &place, files).await?;
    if !told.is_empty() {
        answer["images"] = json!(told);
    }
    Ok(Json(answer))
}

/// What [`try_question`] answers for `question`, asked by `asker` in `place`, judged by
/// `standin`, `profile`'s stand-in, with what answers for it (on the running agent's executor
/// when it runs that provider, else one started for the question), keeping nothing: the trial
/// as `proofkin standin ask --json` gives it, as it prints it (`shown`), with what the
/// writing step did. The Try it step of setting up answering in a place judges its questions
/// with it too.
pub(super) async fn trial_of(
    s: &AppState,
    profile: &Profile,
    standin: &StandIn,
    asker: crate::standin::Asker,
    question: &str,
    place: &Place,
    files: TryFiles<'_>,
) -> Result<Value, ApiError> {
    let ours = match (standin.answerer(profile), &s.executor) {
        (Ok(answerer), Some(executor)) if executor.providers().contains(&answerer.provider) => {
            Some((executor.clone(), answerer))
        }
        _ => None,
    };
    let trial = match ours {
        Some((executor, answerer)) => {
            let mut asking = answerer.asking(executor.as_ref());
            asking.images = files.images;
            standin
                .try_attached(profile, asker, question, place, &asking, files.attached)
                .await
        }
        None => {
            let bridge = crate::setup::resolve_bridge(
                crate::profile::env_setting_os("BRIDGE").map(PathBuf::from),
            );
            standin
                .ask_in_with_files(profile, asker, question, place, bridge, files)
                .await
        }
    };
    let mut answer = serde_json::to_value(&trial).map_err(internal)?;
    answer["shown"] = json!(trial.describe());
    with_writing(&mut answer);
    Ok(answer)
}

/// `value`, a trial or a log entry as the API gives it, with what the writing step did in
/// words (`writing.shown`) and the written reply's nodes (`writing.parts`, see
/// [`teams_html::parts`]), which the page builds the reply from as it would post.
fn with_writing(value: &mut Value) {
    let Some(writing) = value
        .get_mut("writing")
        .filter(|writing| writing.is_object())
    else {
        return;
    };
    let parts = writing
        .get("html")
        .and_then(Value::as_str)
        .map(teams_html::parts);
    writing["parts"] = json!(parts);
    let shown = serde_json::from_value::<crate::standin::writing::Writing>(writing.clone())
        .map(|writing| writing.describe())
        .ok();
    writing["shown"] = json!(shown);
    if let Some(tone) = writing.get("tone").cloned() {
        let tone = serde_json::from_value::<crate::standin::writing::AppliedTone>(tone);
        writing["tone_shown"] = json!(tone.map(|tone| tone.describe()).ok());
    }
}

/// `entry` as the page shows it: as `proofkin standin log --json` gives it, with when it was
/// asked (`at_ms`) and marked done (`done_ms`) in milliseconds, the question as it reads
/// (`question_shown`: one blank line at most between its paragraphs, see
/// [`Entry::question_shown`]), where it was asked, named, never by a raw Teams ID
/// (`chat_name`, see [`Entry::chat_shown`]), whether it waits in the queue at `now`
/// (`waits`), and where sending the owner's answer posts it (`send_to`: its `place`,
/// `chat` or `thread`, and in words, `shown`; or no place, and why it can't be sent); each of
/// the owner's answers with when it was written (`at_ms`); the question's formatting as
/// sanitized Teams HTML (`question_html`, sanitized again as it is given, see
/// [`teams_html::question_html`]), for the reading pane to show inert, or null for a question
/// in plain text; and the stand-in's draft answer when it still waits for the owner
/// (`held_draft`: its `text`, its sanitized Teams HTML `html`, which Send posts, its `topic`
/// and `sources`), which the answer dialog opens with; and the questions the stand-in's drafts
/// asked the owner about it (see [`drafting`]), those still open (`questions`, each with
/// `question` and `from`, and the `kind` and `why` of the draft that asked it when it was
/// kept) and those answered (`kept_answers`, see [`kept_answers_of`]), for the dialog to
/// refill, and for the owner to remember once the question is done.
pub(super) fn entry_of(entry: &Entry, now: u64) -> Value {
    let mut value = json!(entry);
    let (kept, open): (Vec<_>, Vec<_>) = entry
        .asked_owner
        .iter()
        .partition(|asked| asked.answer.is_some());
    value["questions"] = json!(open);
    value["kept_answers"] = kept_answers_of(kept);
    value["question_shown"] = json!(entry.question_shown());
    value["question_html"] = json!(
        entry
            .question_html
            .as_deref()
            .map(teams_html::question_html)
    );
    value["chat_name"] = json!(entry.chat_shown());
    let draft_html = |draft: &crate::standin::drafts::Draft| {
        draft
            .html
            .as_deref()
            .map(|html| teams_html::html(&teams_html::parts(html)))
    };
    if let Some(html) = entry.draft.as_ref().and_then(draft_html) {
        value["draft"]["html"] = json!(html);
    }
    value["held_draft"] = match entry.draft.as_ref().filter(|draft| draft.held()) {
        Some(draft) => json!({
            "text": draft.answer,
            "html": draft_html(draft),
            "topic": draft.topic,
            "sources": draft.sources,
        }),
        None => Value::Null,
    };
    value["at_ms"] = json!(entry.at.saturating_mul(1000));
    value["done_ms"] = json!(entry.done.map(|done| done.saturating_mul(1000)));
    value["waits"] = json!(entry.waits(now));
    value["send_to"] = match answers::send_to(entry) {
        Ok(to) => json!({ "place": to.place(), "shown": to.describe() }),
        Err(why) => json!({ "place": null, "shown": why }),
    };
    if let Some(answers) = value.get_mut("answers").and_then(Value::as_array_mut) {
        for (shown, answer) in answers.iter_mut().zip(&entry.answers) {
            shown["at_ms"] = json!(answer.at.saturating_mul(1000));
        }
    }
    with_writing(&mut value);
    if let Some(reaction) = &entry.reaction {
        value["reaction"]["shown"] = json!(reaction.describe());
        value["reaction"]["emoji_shown"] = json!(reaction.emoji.character());
        value["reaction"]["means"] = json!(reaction.emoji.means());
        value["reaction"]["waits"] = json!(reaction.waits());
    }
    value
}

/// The questions drafts asked the owner that they answered, `kept`, each with its `question`,
/// `from` and `answer`, and, once the owner chose to remember it, where it went (`remembered`:
/// its `labels`, and the memory `item`'s ID or the topic it was `saved` to) and when, in
/// milliseconds (`at_ms`).
fn kept_answers_of<'a>(kept: impl IntoIterator<Item = &'a log::AskedOwner>) -> Value {
    kept.into_iter()
        .map(|asked| {
            let mut value = json!(asked);
            if let Some(remembered) = &asked.remembered {
                value["remembered"]["at_ms"] = json!(remembered.at.saturating_mul(1000));
            }
            value
        })
        .collect()
}

/// The questions in `profile`'s log whose suggested reaction waits for the owner at `now`
/// (see [`log::suggested`]), oldest first.
pub(super) fn suggested_of(profile: &Profile, now: u64) -> Result<Vec<Value>, ApiError> {
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let suggested = log::suggested(profile, now, standin.retention_secs())
        .map_err(|e| internal(format!("{e:#}")))?;
    Ok(suggested.iter().map(|entry| entry_of(entry, now)).collect())
}

/// The questions waiting in `profile`'s queue at `now`, oldest first (see [`log::queue`]),
/// each with why the stand-in's model gives it no draft (`no_draft`, see [`drafting::never`]),
/// or null.
pub(super) fn queue_of(profile: &Profile, now: u64) -> Result<Vec<Value>, ApiError> {
    let queue = log::queue(profile, now).map_err(|e| internal(format!("{e:#}")))?;
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    Ok(queue
        .iter()
        .map(|entry| waiting_entry(&standin, entry, now))
        .collect())
}

fn waiting_entry(standin: &StandIn, entry: &Entry, now: u64) -> Value {
    let mut value = entry_of(entry, now);
    value["no_draft"] = json!(drafting::never(standin, entry));
    value
}

/// The questions waiting for the owner, as `proofkin standin queue` lists them: the taken
/// messages not marked done, for at most [`log::QUEUE_DAYS`] days, oldest first; and the
/// reactions the stand-in suggested for questions that mention the owner, which wait until
/// the owner dismisses them (`reactions`). A collection with its version (see
/// [`standin_versions`]): with `?since=` a version, what changed since. With `limit`,
/// `cursor`, `q`, `decision` or `list`, a page of one of its lists, each question as its row's
/// summary (#3182, see [`super::standin_pages`]).
pub(super) async fn queue_list(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let since = versioned::Since::of(&query).version()?;
    let profile = s.profile_now();
    match Page::asked(&query, &standin_pages::QUEUE_FILTERS, since)? {
        Some(page) => {
            let filters = standin_pages::Filters::of(&query)?;
            standin_versions::queue_page(&s, &profile, since, (&page, &filters), &headers)
        }
        None => standin_versions::queue(&s, &profile, since, &headers),
    }
}

/// The question `id` waiting for the owner in full, as `GET /api/standin/queue` lists it
/// whole (#3182): the message waiting, with why the model gives it no draft (`no_draft`), or
/// else the question whose suggested reaction waits. Not found when neither waits.
pub(super) async fn queue_entry(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let now = s.clock.secs();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let entries = log::entries(&profile, now, standin.retention_secs(), None)
        .map_err(|e| internal(format!("{e:#}")))?;
    if let Some(entry) = entries.iter().find(|entry| entry.id == id) {
        if entry.waits(now) {
            return Ok(Json(waiting_entry(&standin, entry, now)));
        }
        if entry.reaction.as_ref().is_some_and(|r| r.waits()) {
            return Ok(Json(entry_of(entry, now)));
        }
    }
    Err(no_question(&id, "waits for you"))
}

/// Not found: no question `id` that `is` so.
fn no_question(id: &str, is: &str) -> ApiError {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("no question {id:?} {is}"), "field": "id" })),
    )
}

/// Dismisses the reaction the stand-in suggested for the question `id`, as `proofkin standin
/// queue dismiss <id>` does: it no longer waits in Waiting for you, and stays in the log.
/// Refuses a question without a suggested reaction that waits, naming the field `id`.
/// Answers the entry as changed (`dismissed`) and the suggestions that still wait.
pub(super) async fn reaction_dismiss(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry =
        log::dismiss_reaction(&profile, &id, now).map_err(|e| refused("id", format!("{e:#}")))?;
    Ok(Json(json!({
        "dismissed": entry_of(&entry, now),
        "reactions": suggested_of(&profile, now)?,
    })))
}

/// Marks the taken message `id` done, as `proofkin standin queue done <id>` does: it leaves
/// the queue and stays in the log. Refuses an ID the log doesn't have and a question the
/// stand-in didn't take a message for, in its words, naming the field `id`, and changes
/// nothing then. Answers the entry as changed (`done`) and the queue now.
pub(super) async fn queue_done(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry = log::mark_done(&profile, &id, now).map_err(|e| refused("id", format!("{e:#}")))?;
    Ok(Json(json!({
        "done": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// Answers the question `id` waiting in the queue with `{"text", "send", "topic",
/// "drafted"}`, as `proofkin standin queue answer <id>` does: `send` posts the answer as the
/// owner where the question was asked (its entry's `send_to`: the Teams chat, quoting it, or
/// the watched channel's thread), and `topic` (a stand-in topic's name, or null)
/// saves it there as an FAQ entry; either marks the question done. `drafted` (true when the
/// answer started from the stand-in model's draft, see [`queue_draft`]) gives the sent and
/// saved answer the stand-in's AI label and a line saying the owner reviewed it. Refuses what
/// can't be done as asked, in its words, naming the field (`id`, `text`, `send`, `topic` or
/// `drafted`), changing nothing; a send that fails is logged and answered 502, naming `send`.
/// Answers the entry as changed (`answered`) and the queue now.
pub(super) async fn queue_answer(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("answer", &body)?;
    only("answer", body, &["text", "send", "topic", "drafted"])?;
    let text = match body.get("text") {
        Some(given) => self::text("text", given)?,
        None => String::new(),
    };
    let send = match body.get("send") {
        Some(Value::Bool(send)) => *send,
        None | Some(Value::Null) => false,
        Some(_) => return Err(refused("send", "send is true or false")),
    };
    let drafted = match body.get("drafted") {
        Some(Value::Bool(drafted)) => *drafted,
        None | Some(Value::Null) => false,
        Some(_) => return Err(refused("drafted", "drafted is true or false")),
    };
    let save_to = match body.get("topic") {
        None | Some(Value::Null) => None,
        Some(topic) => {
            let topic = self::text("topic", topic)?;
            (!topic.trim().is_empty()).then_some(topic)
        }
    };
    let answer = Answer {
        text,
        send,
        save_to,
        drafted,
    };
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let connect = || answers::connect(&profile);
    let entry = answers::answer(&profile, &id, &answer, connect, now)
        .await
        .map_err(refusal_of)?;
    Ok(Json(json!({
        "answered": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// What a draft of the owner's answer to the question `id` waiting in the queue would read,
/// for the answer dialog's reading pane (see [`drafting::context`]): each source (`key`,
/// `kind`, `label` with its count, `on`, `default_on` and `why` it goes without), the
/// thread's messages it gets (`thread`, each with `id`, `at`, `by`, `text` and `when`), how
/// the thread's read went (`reading`: how many it keeps `before` and `after` the question, and
/// where it `stopped` early and `why`, if it did), what it goes without (`without`), how many
/// came `since` the question, and the line of what it uses (`used`). `allowed` lists, in the
/// form of `sources`, what else the owner's settings let the draft use (see
/// [`drafting::allowed`]): apart, since what a draft takes from it is known only once it
/// looks. It reads the thread through Work IQ once, a chat's earlier pages one more read each,
/// and asks no model. Refuses what can't be drafted as Draft does, naming the field.
pub(super) async fn queue_context(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let request = drafting::request(&profile, &id, None, None, now).map_err(draft_refusal)?;
    let reach = drafting::WorkIq::for_profile(&profile);
    let context = drafting::context(&profile, &request, &reach).await;
    let mut answer = serde_json::to_value(&context).map_err(internal)?;
    answer["used"] = json!(context.used());
    answer["allowed"] = json!(drafting::allowed(&profile, &request).sources);
    Ok(Json(answer))
}

/// Drafts the owner's answer to the question `id` waiting in the queue with the stand-in's
/// model, `{"note", "text", "context", "kind"}` all optional, as `proofkin standin queue draft
/// <id>` does (see [`drafting`]): from the question, understood with its thread, the topic's
/// knowledge, skills, searches and MCP tools, the owner's earlier answers, and what it looks
/// up in the other topics allowed there, the knowledge base, the owner's memory and the skills
/// on for drafts, as `note` asks; or, given `text` and `note`, rewrites the text as the note
/// asks. `context` is the owner's
/// choice of what it reads (`off`, `left_out` and `added`, see [`drafting::context`]'s keys).
/// `kind`, only `"answer"`, asks for a written answer whatever kind of response the message
/// needs (Draft a reply anyway), and asks the owner no questions. `answers`, a list of
/// `{"question", "answer"}`, gives the owner's answers to the questions drafts asked them
/// (see [`drafting::Answering`]): kept with the question, also once it is answered or done, and
/// given to the model as the owner's own facts; an empty answer leaves its question open. One
/// call of the stand-in's model, on the running agent's executor when it runs that provider
/// (else one started for the draft). Nothing is sent.
/// Answers the suggestion: its `kind` (answer, confirm, ack, react, fyi or owner, see
/// [`drafting::Kind`]), `why` in one line, the `emoji` of a react (with `emoji_shown`, the
/// character, and `emoji_means`), and the draft (`answer`, also as `text`, empty for a kind
/// that sends no text and while it asks questions), the questions for the owner still open
/// (`questions`, each with `question` and `from`, the message it comes from) and the answers
/// kept (`kept_answers`, see [`kept_answers_of`]), its `sources`, each with `shown`,
/// `left_out`, `used`, `model` and `model_use`. Refuses what can't be drafted, in its words,
/// naming the field (`id`, `note`, `text`, `context`, `kind`, `answers`, or `never` for a
/// question about a subject the stand-in never answers), without asking the model; a model
/// call that fails is answered 502 with its error, changing nothing.
pub(super) async fn queue_draft(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("draft", &body)?;
    only(
        "draft",
        body,
        &["note", "text", "context", "kind", "answers"],
    )?;
    let given = |field: &str| -> Result<Option<String>, ApiError> {
        match body.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(given) => Ok(Some(self::text(field, given)?)),
        }
    };
    let (note, text) = (given("note")?, given("text")?);
    let written = match given("kind")? {
        None => false,
        Some(kind) if drafting::Kind::of(&kind) == Some(drafting::Kind::Answer) => true,
        Some(_) => {
            return Err(refused(
                "kind",
                "kind is \"answer\", to draft a written answer whatever the message needs, or \
                 left out",
            ));
        }
    };
    let choice = match body.get("context") {
        None | Some(Value::Null) => crate::draft_context::Choice::default(),
        Some(given) => serde_json::from_value(given.clone()).map_err(|e| {
            refused(
                "context",
                format!("context is {{\"off\", \"left_out\", \"added\"}}, each a list: {e}"),
            )
        })?,
    };
    choice.check().map_err(|why| refused("context", why))?;
    let answers = answers_given(body)?;
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let request = drafting::request(&profile, &id, note.as_deref(), text.as_deref(), now)
        .and_then(|request| request.answering(answers))
        .map_err(draft_refusal)?
        .choosing(choice);
    let request = if written { request.written() } else { request };
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let drafted = match (standin.answerer(&profile), &s.executor) {
        (Ok(answerer), Some(executor)) if executor.providers().contains(&answerer.provider) => {
            let asking = answerer.asking(executor.as_ref());
            let reach = drafting::WorkIq::for_profile(&profile);
            drafting::draft_requested(&profile, request, &asking, &reach).await
        }
        _ => {
            let bridge = crate::setup::resolve_bridge(
                crate::profile::env_setting_os("BRIDGE").map(PathBuf::from),
            );
            drafting::draft_with_model(&profile, request, bridge).await
        }
    }
    .map_err(draft_refusal)?;
    let mut answer = serde_json::to_value(&drafted).map_err(internal)?;
    if let Some(sources) = answer.get_mut("sources").and_then(Value::as_array_mut) {
        for (shown, source) in sources.iter_mut().zip(&drafted.sources) {
            shown["shown"] = json!(source.describe());
        }
    }
    answer["model_use"]["shown"] = json!(drafted.model_use.describe());
    answer["answer"] = json!(drafted.text);
    answer["kept_answers"] = kept_answers_of(&drafted.kept_answers);
    if let Some(emoji) = drafted.emoji {
        answer["emoji_shown"] = json!(emoji.character());
        answer["emoji_means"] = json!(emoji.means());
    }
    Ok(Json(answer))
}

/// The owner's answers in `body`'s `answers`, none when it has none; refused naming the field
/// when it isn't a list of `{"question", "answer"}`.
fn answers_given(body: &Map<String, Value>) -> Result<Vec<drafting::Answering>, ApiError> {
    match body.get("answers") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(given) => serde_json::from_value(given.clone()).map_err(|e| {
            refused(
                "answers",
                format!("answers is a list of {{\"question\", \"answer\"}}, each text: {e}"),
            )
        }),
    }
}

/// Keeps the owner's answers to the questions drafts asked them about the question `id`
/// waiting in the queue, `{"answers"}` as [`queue_draft`] takes them, without asking the model
/// (see [`drafting::save_answers`]): the page saves them as the owner types, and the next
/// draft uses them. An empty answer opens its question again, and the questions not named stay
/// as they are. Refuses what can't be saved, in its words, naming the field (`id` or
/// `answers`), changing nothing. Answers the entry as changed (`saved`), as
/// `GET /api/standin/queue/{id}` gives it.
pub(super) async fn queue_answers(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("answers", &body)?;
    only("answers", body, &["answers"])?;
    let answers = answers_given(body)?;
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry = drafting::save_answers(&profile, &id, &answers, now).map_err(refusal_of)?;
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    Ok(Json(
        json!({ "saved": waiting_entry(&standin, &entry, now) }),
    ))
}

/// Remember for later: saves the owner's answer to the `question` a draft asked them about the
/// message `id`, waiting, answered or done, with `{"question", "labels", "to", "topic"}` (see
/// [`remembering`]): `to` is `memory`, a memory item, or `topic`, an FAQ entry of the
/// stand-in topic `topic`. `labels`, the sensitivity labels the owner picked, is always given:
/// an empty list for none. Only this request saves an answer, as the log keeps it. Refuses
/// what can't be done as asked, in its words, naming the field (`id`, `question`, `labels`,
/// `to` or `topic`), changing nothing. Answers the entry as changed (`remembered`) and the
/// queue now.
pub(super) async fn queue_remember(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("remember", &body)?;
    only("remember", body, &["question", "labels", "to", "topic"])?;
    let question = match body.get("question") {
        Some(given) => self::text("question", given)?,
        None => return Err(refused("question", "say whose answer to remember")),
    };
    let labels = match body.get("labels") {
        Some(given @ Value::Array(_)) => list("labels", given)?,
        _ => {
            return Err(refused(
                "labels",
                "labels is the list of sensitivity labels you picked, empty for none",
            ));
        }
    };
    let topic = match body.get("topic") {
        None | Some(Value::Null) => None,
        Some(given) => Some(self::text("topic", given)?),
    };
    let to = match (body.get("to").and_then(Value::as_str), topic) {
        (Some("memory"), None) => To::Memory,
        (Some("memory"), Some(_)) => {
            return Err(refused("topic", "a memory item goes to no topic"));
        }
        (Some("topic"), topic) => To::Topic(topic.unwrap_or_default()),
        _ => {
            return Err(refused(
                "to",
                "to is \"memory\", for a memory item, or \"topic\", for an FAQ entry of a topic",
            ));
        }
    };
    let in_topic = matches!(to, To::Topic(_));
    let chosen = Remember {
        question,
        labels,
        to,
    };
    let profile = s.profile_now();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let squads = s.squads.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let now = crate::runs::unix_now();
    let entry = remembering::remember(&profile, &id, &chosen, &recipients, &squads, now)
        .map_err(refusal_of)?;
    if in_topic {
        // The knowledge list is part of the ops view.
        s.send(json!({ "type": "ops" }));
    }
    Ok(Json(json!({
        "remembered": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// `item` as the page shows it, with when the owner remembered it in milliseconds (`at_ms`).
fn memory_item_of(item: &remembering::Item) -> Value {
    let mut value = json!(item);
    value["at_ms"] = json!(item.at.saturating_mul(1000));
    value
}

/// The answers the owner chose to remember as memory items (`items`), oldest first.
pub(super) async fn memory_list(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let items = remembering::items(&s.profile_now()).map_err(|e| internal(format!("{e:#}")))?;
    let items: Vec<Value> = items.iter().map(memory_item_of).collect();
    Ok(Json(json!({ "items": items })))
}

/// Forgets the memory item `id` (see [`remembering::forget`]): the item as it was
/// (`forgotten`). Refuses an ID no item has, naming the field `id`.
pub(super) async fn memory_forget(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let item = remembering::forget(&s.profile_now(), &id).map_err(refusal_of)?;
    Ok(Json(json!({ "forgotten": memory_item_of(&item) })))
}

/// Reacts to the question `id` waiting in the queue instead of replying, with `{"emoji",
/// "why"}` both optional (see [`answers::react`]): `emoji` (the character, such as "👍", or
/// its name, such as "thumbs-up", one of the stand-in's reactions) is the draft's suggestion
/// the owner chose; without it, the reaction the stand-in suggested for the question. It adds
/// the reaction to the question's Teams message through Work IQ as the owner, logs it on the
/// entry, where the digest counts it, and marks the question done. Where Work IQ refuses
/// reactions, nothing is added: the reaction stays a suggestion and the question waits.
/// Refuses what can't be done as asked, in its words, naming the field (`id`, `emoji`, `why`
/// or `react`), changing nothing; a reaction that fails otherwise is logged and answered 502,
/// naming `react`. Answers whether it was added (`reacted`), why not (`why`), the entry as
/// changed (`entry`) and the queue now.
pub(super) async fn queue_react(
    State(s): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map_or(Value::Null, |Json(body)| body);
    let (emoji, why) = match &body {
        Value::Null => (None, None),
        body => {
            let body = object("react", body)?;
            only("react", body, &["emoji", "why"])?;
            let given = |field: &str| -> Result<Option<String>, ApiError> {
                match body.get(field) {
                    None | Some(Value::Null) => Ok(None),
                    Some(given) => Ok(Some(self::text(field, given)?)),
                }
            };
            let emoji = match given("emoji")? {
                None => None,
                Some(emoji) => Some(drafting::emoji_of(&emoji).ok_or_else(|| {
                    refused(
                        "emoji",
                        "emoji is one of the stand-in's reactions: 👀, 👍, ✅, 🙏 or 🎉",
                    )
                })?),
            };
            (emoji, given("why")?)
        }
    };
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let connect = || answers::connect(&profile);
    let reacting = answers::react(&profile, &id, emoji, why.as_deref(), connect, now)
        .await
        .map_err(refusal_of)?;
    let mut answer = json!({
        "reacted": reacting.reacted,
        "entry": entry_of(&reacting.entry, now),
        "queue": queue_of(&profile, now)?,
    });
    if let Some(why) = reacting.why {
        answer["why"] = json!(why);
    }
    Ok(Json(answer))
}

/// The refusal of a draft as the API answers it: a model call that failed is answered 502
/// with its error, the rest as [`refusal_of`] answers them.
fn draft_refusal(e: anyhow::Error) -> ApiError {
    match e.downcast_ref::<drafting::DraftFailed>() {
        Some(failed) => (StatusCode::BAD_GATEWAY, Json(json!({ "error": failed.0 }))),
        None => refusal_of(e),
    }
}

/// Answers the questions of a knowledge gap of the digest (its `waiting` IDs) with one answer,
/// `{"ids", "text", "topic"}`: saves it once to the stand-in topic `topic` as an FAQ entry
/// for the oldest of them, and marks each done, recording the answer (see
/// [`answers::answer_gap`]). Nothing is sent to the askers. Refuses what can't be done as
/// asked, in its words, naming the field (`ids`, `text` or `topic`), changing nothing.
/// Answers the entries as changed (`answered`) and the queue now.
pub(super) async fn gap_answer(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("answer", &body)?;
    only("answer", body, &["ids", "text", "topic"])?;
    let ids = match body.get("ids") {
        Some(Value::Array(ids)) => ids
            .iter()
            .map(|id| self::text("ids", id))
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(refused("ids", "ids is a list of the gap's question IDs")),
    };
    let text = match body.get("text") {
        Some(given) => self::text("text", given)?,
        None => String::new(),
    };
    let topic = match body.get("topic") {
        None | Some(Value::Null) => String::new(),
        Some(topic) => self::text("topic", topic)?,
    };
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entries = answers::answer_gap(&profile, &ids, &text, &topic, now).map_err(refusal_of)?;
    let answered: Vec<Value> = entries.iter().map(|entry| entry_of(entry, now)).collect();
    Ok(Json(json!({
        "answered": answered,
        "queue": queue_of(&profile, now)?,
    })))
}

/// The refusal of a change to a held draft, or of an answer, as the API answers it: in its
/// words, naming its field; a send that failed (and was logged) is answered 502.
fn refusal_of(e: anyhow::Error) -> ApiError {
    match e.downcast_ref::<Refused>() {
        Some(refusal) if refusal.sent => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": refusal.reason, "field": refusal.field })),
        ),
        Some(refusal) => refused(refusal.field, &refusal.reason),
        None => internal(format!("{e:#}")),
    }
}

/// The optional `text` of a request to change a held draft, `{"text"}`, refusing other keys.
fn draft_text(field: &str, body: &Value) -> Result<Option<String>, ApiError> {
    let body = object(field, body)?;
    only(field, body, &["text"])?;
    match body.get("text") {
        None | Some(Value::Null) => Ok(None),
        Some(given) => Ok(Some(self::text("text", given)?)),
    }
}

/// Sends the stand-in's draft answer to the question `id` waiting in the queue, as `proofkin
/// standin queue send <id>` does: posts it as the stand-in's answer where the question was
/// asked (its entry's `send_to`), quoting it in a Teams chat, with `{"text"}` edited first,
/// and marks the question done. Refuses what can't be done, in its words, naming the field
/// (`id`, `text` or `send`), changing nothing; a send that fails is logged and answered 502,
/// naming `send`. Answers the entry as changed (`draft`) and the queue now.
pub(super) async fn draft_send(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let text = draft_text("send", &body)?;
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let connect = || answers::connect(&profile);
    let entry = drafts::send(&profile, &id, text.as_deref(), connect, now)
        .await
        .map_err(refusal_of)?;
    Ok(Json(json!({
        "draft": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// Changes the stand-in's draft answer to the question `id` waiting in the queue to
/// `{"text"}`, as `proofkin standin queue edit <id>` does, sending nothing. Refuses what can't
/// be done, naming the field (`id` or `text`), changing nothing. Answers the entry as changed
/// (`draft`) and the queue now.
pub(super) async fn draft_edit(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let text = draft_text("edit", &body)?.unwrap_or_default();
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry = drafts::edit(&profile, &id, &text, now).map_err(refusal_of)?;
    Ok(Json(json!({
        "draft": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// Discards the stand-in's draft answer to the question `id` waiting in the queue, as
/// `proofkin standin queue discard <id>` does: the message stays taken, and the question still
/// waits. Refuses a question without a draft that waits, naming the field `id`. Answers the
/// entry as changed (`draft`) and the queue now.
pub(super) async fn draft_discard(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry = drafts::discard(&profile, &id, now).map_err(refusal_of)?;
    Ok(Json(json!({
        "draft": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// Grades the answer the stand-in would have given to the question `id` where it practices,
/// waiting in the queue as "Would have answered", with `{"grade", "text", "note", "topic"}`,
/// as `proofkin standin queue grade <id>` does: `grade` is `good`, `small-edits` (with `text`,
/// the answer as edited) or `wrong` (with an optional `note`), and `topic` (a stand-in topic's
/// name, or null) saves a good or edited answer, as edited, there as an FAQ entry. The
/// question becomes an eval case of the place's topics and is done. Refuses what can't be
/// done as asked, in its words, naming the field (`id`, `grade`, `text`, `note` or `topic`),
/// changing nothing. Answers the entry as changed (`graded`) and the queue now.
pub(super) async fn queue_grade(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("grade", &body)?;
    only("grade", body, &["grade", "text", "note", "topic"])?;
    let given = match body.get("grade") {
        Some(given) => self::text("grade", given)?,
        None => return Err(refused("grade", "grade is good, small-edits or wrong")),
    };
    let grade = Grade::from_str(given.trim(), true).map_err(|_| {
        refused(
            "grade",
            format!("grade is good, small-edits or wrong, not {given:?}"),
        )
    })?;
    let optional = |field: &str| -> Result<Option<String>, ApiError> {
        match body.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(given) => Ok(Some(self::text(field, given)?)),
        }
    };
    let grading = Grading {
        grade,
        text: optional("text")?,
        note: optional("note")?,
        save_to: optional("topic")?,
    };
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry = practice::grade(&profile, &id, &grading, now).map_err(refusal_of)?;
    Ok(Json(json!({
        "graded": entry_of(&entry, now),
        "queue": queue_of(&profile, now)?,
    })))
}

/// Marks the answer `id` in the log `{"mark": "right"}` or `"wrong"`, or clears its mark with
/// `null`, as `proofkin standin mark <id>` does: the confidence score of its topic's next
/// answers counts it. Refuses a question the stand-in didn't answer, naming the field `id`,
/// and another mark, naming `mark`. Answers the entry as changed (`marked`).
pub(super) async fn log_mark(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("mark", &body)?;
    only("mark", body, &["mark"])?;
    let mark = match body.get("mark") {
        None => {
            return Err(refused(
                "mark",
                "give the mark: right, wrong, or null to clear it",
            ));
        }
        Some(Value::Null) => None,
        Some(value) => {
            let given = text("mark", value)?;
            Some(Mark::from_str(given.trim(), true).map_err(|_| {
                refused(
                    "mark",
                    format!("a mark is right or wrong, or null to clear it, not {given:?}"),
                )
            })?)
        }
    };
    let profile = s.profile_now();
    let now = crate::runs::unix_now();
    let entry = log::mark(&profile, &id, mark).map_err(|e| refused("id", format!("{e:#}")))?;
    Ok(Json(json!({ "marked": entry_of(&entry, now) })))
}

/// The stand-in's log, as `proofkin standin log` gives it but newest first, a collection with
/// its version (see [`standin_versions`]): with `?since=` a version, what changed since; with
/// `?since=` a time (a number and a unit, like `2d`), only the questions asked within that
/// time. Answers the retention period and how long a taken message may wait too. With
/// `limit`, `cursor`, `q` or `decision`, a page of it, each question as its row's summary
/// (#3182, see [`super::standin_pages`]); not with `?since=` a time.
pub(super) async fn log_list(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let profile = s.profile_now();
    let asked = standin_versions::asked(query.get("since"))?;
    let version = match asked {
        Asked::Version(version) => version,
        Asked::Within(_) => None,
    };
    if let Some(page) = Page::asked(&query, &standin_pages::LOG_FILTERS, version)? {
        if let Asked::Within(_) = asked {
            return Err(refused(
                "since",
                "a page of the log is asked since a version, a whole number, not a time",
            ));
        }
        let filters = standin_pages::Filters::of(&query)?;
        return standin_versions::log_page(&s, &profile, version, (&page, &filters), &headers);
    }
    let since = match asked {
        Asked::Version(version) => {
            return standin_versions::log(&s, &profile, version, &headers);
        }
        Asked::Within(secs) => secs,
    };
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let now = s.clock.secs();
    let mut entries = log::entries(&profile, now, standin.retention_secs(), Some(since))
        .map_err(|e| internal(format!("{e:#}")))?;
    entries.reverse();
    let shown: Vec<Value> = entries.iter().map(|entry| entry_of(entry, now)).collect();
    Ok(Json(json!({
        "log": shown,
        "since": since,
        "retention": {
            "days": standin.retention(),
            "shown": standin.describe_retention(),
        },
        "queue_days": log::QUEUE_DAYS,
    }))
    .into_response())
}

/// The question `id` of the stand-in's log in full, as `GET /api/standin/log` lists it whole
/// (#3182). Not found when the log doesn't keep it.
pub(super) async fn log_entry(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let now = s.clock.secs();
    let entries = log::entries(&profile, now, standin.retention_secs(), None)
        .map_err(|e| internal(format!("{e:#}")))?;
    match entries.iter().find(|entry| entry.id == id) {
        Some(entry) => Ok(Json(entry_of(entry, now))),
        None => Err(no_question(&id, "is in the stand-in's log")),
    }
}

/// The digest of the owner's time away, as `proofkin standin digest` gives it (see
/// [`digest::View`]), a collection of one item with its version (see [`standin_versions`]):
/// with `?since=` a version, whether it changed since; with `?since=` a time (a number and a
/// unit, like `7d`), of that time. Answers whether the daily digest is on and where digests go
/// too: the profile's sign-off notices, or null for the web UI only. With `summary=1` the
/// card gets the period and counts only; omit it to read the details when opened.
pub(super) async fn digest_view(
    State(s): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let summary = match query.get("summary").map(String::as_str) {
        None | Some("0" | "false") => false,
        Some("1" | "true") => true,
        Some(_) => return Err(refused("summary", "summary must be true or false")),
    };
    let profile = s.profile_now();
    match standin_versions::asked(query.get("since"))? {
        Asked::Version(version) => {
            standin_versions::digest(&s, &profile, version, summary, &headers)
        }
        Asked::Within(secs) => {
            let mut digest = digest_of(&profile, Some(secs), summary, s.clock.utc().timestamp())?;
            if summary {
                summarize_digest(&mut digest);
            }
            Ok(Json(digest).into_response())
        }
    }
}

/// The digest of `profile`'s stand-in now, as [`digest_view`] answers it: of the last `since`
/// seconds, if given; else of the owner's time away. Even for a summary, keep the lists until
/// the collection has checked for changes, but don't render the full text.
pub(super) fn digest_of(
    profile: &Profile,
    since: Option<u64>,
    summary: bool,
    now: i64,
) -> Result<Value, ApiError> {
    let standin = StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))?;
    let view = digest::View::of(profile, now, since, &chrono::Local)
        .map_err(|e| internal(format!("{e:#}")))?;
    let mut answer = view.to_json();
    answer["daily"] = json!(standin.digest_daily);
    answer["notices"] = crate::workiq::notice::Setting::of(profile).to_json();
    if !summary {
        let owner = owner_name(profile);
        answer["shown"] = json!(view.describe(&owner, &profile.name, &chrono::Local));
    }
    Ok(answer)
}

/// Keep delivery settings and the last delivery, but no question, place or gap details.
pub(super) fn summarize_digest(answer: &mut Value) {
    answer["summary"] = json!(true);
    let digest = &mut answer["digest"];
    if !digest.is_null() {
        let count = |field: &str| digest[field].as_array().map_or(0, Vec::len);
        *digest = json!({
            "from": digest["from"],
            "to": digest["to"],
            "counts": digest["counts"],
            "waiting_count": count("waiting"),
            "failed_count": count("failed"),
            "reaction_count": count("reactions"),
            "place_count": count("places"),
            "gap_count": count("gaps"),
            "not_running_count": count("not_running"),
            "not_running_since": digest["not_running_since"],
            "budget_spent_count": count("budget_spent"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The queue's and the log's entries give a Teams question's formatting and a held draft's
    /// HTML for the reading pane sanitized again as they are served (#2825): the question's
    /// bold, link and list stay, and a script, an event handler, a style or a remote image the
    /// log holds never reaches the page; a question in plain text, and a draft saved without
    /// HTML, give none.
    #[test]
    fn an_entry_gives_its_questions_and_its_drafts_html_sanitized_again() {
        let unsafe_html = "<script>alert(1)</script><style>p { color: red }</style>\
                           <img src=\"https://tracker.example/t.png\" onerror=\"z()\">";
        let entry = |question_html: Option<String>, draft_html: Option<String>| {
            let entry = json!({
                "id": "a1a1a1a1",
                "at": 1_800_000_000_u64,
                "asker": { "id": "megan@contoso.com", "name": "Megan Bowen" },
                "where": "19:design@thread.v2",
                "question": "Is it ready? one",
                "question_html": question_html,
                "decision": "take-message",
                "rule": 8,
                "reason": "held",
                "draft": { "topic": "payments-release", "answer": "Friday.", "html": draft_html },
            });
            entry_of(&serde_json::from_value(entry).unwrap(), 1_800_000_000)
        };
        let question = format!(
            "<p><b>Is</b> it <a href=\"https://wiki.contoso.com/x\" onclick=\"y()\">ready</a>?\
             </p><ul><li>one</li></ul>{unsafe_html}"
        );

        let shown = entry(Some(question), Some(format!("<p>Friday.</p>{unsafe_html}")));

        assert_eq!(
            shown["question_html"],
            "<p><b>Is</b> it <a href=\"https://wiki.contoso.com/x\">ready</a>?</p>\
             <ul><li>one</li></ul>"
        );
        assert_eq!(shown["held_draft"]["html"], "<p>Friday.</p>");
        assert_eq!(shown["draft"]["html"], "<p>Friday.</p>");
        let plain = entry(None, None);
        assert_eq!(plain["question_html"], Value::Null);
        assert_eq!(plain["held_draft"]["html"], Value::Null);
        assert_eq!(plain["held_draft"]["text"], "Friday.");
    }
}
