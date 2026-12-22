//! Setting up answering in a place in the web UI (see [`crate::standin::setup`] and #1847): a
//! guided flow for a chat, team or channel the owner listed and saved in Where it listens,
//! whose steps each save what they set through the code of the tab that sets it. Opening it
//! starts it, or resumes it at the step where it was left; each step saves and goes on, or
//! stays where the request says `next: false`; Skip leaves what a step sets as it is, and goes
//! on. Each answers the flow as it is then, and each refusal names its field, in the server's
//! words, changing nothing.
//!
//! - `POST /api/standin/setup` (`{"place"}`) opens it.
//! - `POST /api/standin/setup/{step}` (`{"place", "next", …}`) saves a step: `subject`
//!   (`brief`, `topic`, `about`), `sources` (`source`, as Its sources adds one, or `learn`, as
//!   Learn from this place starts), `skills` (`skills`, `mcp`), `rules` (`mode`, `when`,
//!   `off_subject`, `escalation`, `expert`), `try-it` (`asker`, `questions`) or `go-live`
//!   (`status`).
//! - `POST /api/standin/setup/{step}/skip` (`{"place"}`) skips one.
//! - `POST /api/standin/setup/{step}/suggest` (`{"place"}`) suggests what `subject`, `skills`
//!   or `try-it` sets, only from the place, keeping nothing (see [`suggestions`]): Subject and
//!   Try it read the place's recent questions through Work IQ, on the stand-in's daily budget.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use clap::ValueEnum;
use serde_json::{Map, Value, json};

use super::standin::{
    escalation_change, list, listed_of, mcp_of, object, only, refused, text, trial_of,
};
use super::standin_listening::choice;
use super::{ApiError, AppState, internal};
use crate::profile::Profile;
use crate::settings_history::Origin;
use crate::standin::going_live;
use crate::standin::listening::{Listed, MAX_BRIEF_CHARS, Mode, OffSubject, PlaceStatus, When};
use crate::standin::setup::suggestions::{self, Recent};
use crate::standin::setup::{self, Done, MAX_TRY_QUESTIONS, Setup, Step};
use crate::standin::{NOTHING_YET, StandIn, Topic, TopicMode, Via, parse_asker};

/// The time now, in seconds since the Unix epoch.
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A place's progress in the flow, as Where it listens gives it on the place's row: null
/// before it was opened there, else the step it is at (`step`), whether it is `finished`, what
/// became of each step it went past (`done`), its topic, and in words (`shown`).
pub(super) fn progress_of(setup: Option<&Setup>) -> Value {
    match setup {
        None => Value::Null,
        Some(setup) => json!({
            "step": setup.step,
            "finished": setup.finished,
            "done": setup.done,
            "topic": setup.topic,
            "shown": setup.describe(),
        }),
    }
}

/// `listed` as a request names it: `{"chat": id}`, `{"team": id}` or `{"team": id,
/// "channel": id}`.
fn place_json(listed: &Listed) -> Value {
    match listed {
        Listed::Chat(id) => json!({ "chat": id }),
        Listed::Team(id) => json!({ "team": id }),
        Listed::Channel { team, channel } => json!({ "team": team, "channel": channel }),
    }
}

/// The topic `topic` as the flow shows it.
fn topic_view(topic: &Topic) -> Value {
    json!({
        "name": topic.name,
        "description": topic.description,
        "knowledge": topic.knowledge,
        "skills": topic.skills,
        "mcp": topic.mcp,
        "expert": topic.expert,
        "sources": topic.sources.len(),
        "only_takes_messages": topic.has_nothing_to_answer_from().then(|| {
            format!("{NOTHING_YET}: until it has some, it only takes messages")
        }),
    })
}

/// The flow in the place `listed` names, of `standin`, `profile`'s stand-in: the place
/// (`place`, as a request names it, and `name`), the step it is at (`step`), whether it is
/// `finished`, each step with its ID, name, what became of it (`state`: `saved`, `skipped` or
/// null) and whether it is the one it is at (`current`), the flow's topic (`topic`, null
/// without one), what the steps set there now (`brief`, `topics`, `rules`, `status`), the
/// values they take (`options`), and in words (`shown`).
fn view(profile: &Profile, standin: &StandIn, listed: &Listed) -> Result<Value, ApiError> {
    let place = standin
        .listed_place(listed)
        .map_err(|e| refused("place", format!("{e:#}")))?;
    let setup = standin
        .setup_of(listed)
        .map_err(|e| refused("place", format!("{e:#}")))?
        .cloned()
        .unwrap_or_else(|| Setup::new(0));
    let (listen, off_subject) = standin
        .listen_of(listed)
        .map_err(|e| refused("place", format!("{e:#}")))?;
    let topic = standin.setup_topic(listed);
    let steps: Vec<Value> = Step::ALL
        .iter()
        .map(|&step| {
            let state = setup.state(step).map(|done| match done {
                Done::Saved => "saved",
                Done::Skipped => "skipped",
            });
            json!({
                "id": step.id(),
                "shown": step.describe(),
                "state": state,
                "current": !setup.finished && setup.step == step,
            })
        })
        .collect();
    let escalation = standin.escalation.as_ref().map(|contact| {
        json!({ "name": contact.name, "teams_user": contact.teams_user, "shown": contact.describe() })
    });
    let topics: Vec<&str> = standin.topics.iter().map(|t| t.name.as_str()).collect();
    Ok(json!({
        "profile": profile.name,
        "place": place_json(listed),
        "name": place.name,
        "step": setup.step,
        "finished": setup.finished,
        "steps": steps,
        "topic": topic.map(topic_view),
        "brief": place.brief,
        "topics": place.topics,
        "rules": {
            "mode": listen.mode,
            "when": listen.when,
            "off_subject": off_subject,
            "off_subject_now": place.off_subject,
            "escalation": escalation,
            "expert": topic.and_then(|topic| topic.expert.clone()),
        },
        "status": place.status,
        "options": {
            "topics": topics,
            "max_brief_chars": MAX_BRIEF_CHARS,
            "max_try_questions": MAX_TRY_QUESTIONS,
        },
        "shown": setup.describe(),
    }))
}

/// The place `body` names (see [`listed_of`]); refused when it names none.
fn place_of(body: &Map<String, Value>) -> Result<Listed, ApiError> {
    match body.get("place") {
        None | Some(Value::Null) => Err(refused(
            "place",
            "choose the chat, team or channel to set up answering in",
        )),
        Some(place) => listed_of(place),
    }
}

/// The step `given` names, by its ID.
fn step_of(given: &str) -> Result<Step, ApiError> {
    Step::from_str(given.trim(), true).map_err(|_| {
        let ids: Vec<&str> = Step::ALL.iter().map(|step| step.id()).collect();
        refused(
            "step",
            format!(
                "there is no step '{given}': the steps are {}",
                ids.join(", ")
            ),
        )
    })
}

/// Whether the flow goes on to the next step once a step saved (`next`, true when left out).
fn next_of(body: &Map<String, Value>) -> Result<bool, ApiError> {
    match body.get("next") {
        None | Some(Value::Null) => Ok(true),
        Some(Value::Bool(next)) => Ok(*next),
        Some(_) => Err(refused("next", "next is true or false")),
    }
}

/// Changes `profile`'s stand-in with `change`, holding its lock, and answers it as saved. When
/// `change` fails, nothing is saved, and the request is refused for the field it last named in
/// its second argument; a failure with no field named is the server's.
fn update(
    profile: &Profile,
    change: impl FnOnce(&mut StandIn, &mut String) -> anyhow::Result<()>,
) -> Result<StandIn, ApiError> {
    let mut field = String::new();
    let saved = StandIn::update_from(&profile.standin_path(), &Origin::web_ui(), |standin| {
        change(standin, &mut field)?;
        field.clear();
        Ok(())
    });
    match saved {
        Ok(standin) => Ok(standin),
        Err(e) if field.is_empty() => Err(internal(format!("{e:#}"))),
        Err(e) => Err(refused(&field, format!("{e:#}"))),
    }
}

/// `refusal`, with its field named within `within` (`source` becomes `source.link`), unless
/// it is already.
fn named_within(within: &str, refusal: ApiError) -> ApiError {
    let (status, Json(mut body)) = refusal;
    if let Some(field) = body.get("field").and_then(Value::as_str) {
        let prefix = format!("{within}.");
        if field != within && !field.starts_with(&prefix) {
            body["field"] = json!(format!("{prefix}{field}"));
        }
    }
    (status, Json(body))
}

/// `topic` saved in `standin` as the Topics tab saves it (see [`StandIn::add_topic_via`]),
/// naming the field that fails, with `topic` for its name.
fn save_topic(
    profile: &Profile,
    standin: &mut StandIn,
    topic: Topic,
    field: &mut String,
) -> anyhow::Result<()> {
    if let Err((failed, e)) = topic.check_fields_via(profile, Via::Web) {
        *field = match failed {
            "name" => "topic".to_owned(),
            failed => failed.to_owned(),
        };
        return Err(e);
    }
    // The checks passed: what can still fail is whether the askers may get the topic's
    // knowledge, as the Topics tab says.
    *field = "knowledge".to_owned();
    standin.add_topic_via(profile, topic, Via::Web)?;
    Ok(())
}

/// Opens the flow in the place `{"place"}` names: it starts at its first step, resumes where
/// it was left, or, once finished, starts again (see [`Setup::opened`]). Refused (`place`) for
/// a place the owner hasn't listed and saved.
pub(super) async fn open(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body = object("setup", &body)?;
    only("setup", body, &["place"])?;
    let listed = place_of(body)?;
    let profile = s.profile_now();
    let standin = update(&profile, |standin, field| {
        *field = "place".to_owned();
        standin.open_setup(&listed, now())?;
        Ok(())
    })?;
    Ok(Json(view(&profile, &standin, &listed)?))
}

/// Skips the step `step` in the place `{"place"}` names, leaving what it sets as it is: the
/// flow goes on to the next step (see [`Setup::skipped`]).
pub(super) async fn skip(
    State(s): State<AppState>,
    Path(step): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let step = step_of(&step)?;
    let body = object("setup", &body)?;
    only("setup", body, &["place"])?;
    let listed = place_of(body)?;
    let profile = s.profile_now();
    let standin = update(&profile, |standin, field| {
        *field = "place".to_owned();
        standin.setup_skipped(&listed, step, now())?;
        Ok(())
    })?;
    Ok(Json(view(&profile, &standin, &listed)?))
}

/// What reading a place's recent questions did, as the flow shows it (see [`Recent`]): how
/// many questions and messages it read (`questions`, `messages`), from the last `days` days,
/// the messages from another chat or channel it dropped (`dropped`), the Work IQ calls it made
/// on the stand-in's daily budget (`calls`), what it left unread and why (`notes`), and in
/// words (`shown`). Never a message.
fn read_view(recent: &Recent) -> Value {
    json!({
        "questions": recent.questions.len(),
        "messages": recent.read,
        "dropped": recent.dropped,
        "calls": recent.calls,
        "days": suggestions::DAYS,
        "notes": recent.notes,
        "shown": recent.describe(),
    })
}

/// Suggests what the step `step` sets in the place `{"place"}` names, only from that place,
/// keeping nothing (see [`suggestions`]), and answers the flow with the suggestions as
/// `suggested`: for Subject, the subject from the place's name and its recent questions
/// (`subject`, null without either) and the subjects they ask about most (`asked`, each with
/// how many `questions` ask about it); for Skills and read-only tools, the skills (`skills`)
/// and the tools that only read (`tools`, and as the step takes them, `mcp`) that share words
/// with the flow's subject (`words`), and the MCP servers that didn't list their tools
/// (`unlisted`); for Try it, up to five of the place's recent questions (`questions`). Subject
/// and Try it read the place's recent questions through Work IQ, each call on the stand-in's
/// daily budget, and say what they read (`read`, see [`read_view`]). Refused, naming the
/// field, changing nothing: a place the owner hasn't listed (`place`), a step without
/// suggestions (`step`), Skills and read-only tools without the flow's topic (`topic`), and a
/// read the stand-in's budget leaves no room for (`budget`) or Work IQ refuses (`place`).
pub(super) async fn suggest(
    State(s): State<AppState>,
    Path(step): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let step = step_of(&step)?;
    let body = object("setup", &body)?;
    only("setup", body, &["place"])?;
    let listed = place_of(body)?;
    let profile = s.profile_now();
    let standin = load(&profile)?;
    standin
        .setup_of(&listed)
        .map_err(|e| refused("place", format!("{e:#}")))?;
    let refusal = |(field, e): (&str, anyhow::Error)| refused(field, format!("{e:#}"));
    let suggested = match step {
        Step::Subject | Step::TryIt => {
            let client = crate::standin::channels::connect(&profile)
                .map_err(|e| refused("place", format!("Proofkin can't use Work IQ: {e:#}")))?;
            let recent = suggestions::recent(&standin, &listed, &client, now())
                .await
                .map_err(refusal)?;
            let owner = suggestions::owner_names(&profile, &standin);
            if step == Step::Subject {
                let asked = suggestions::asked(&recent.questions, &owner);
                json!({
                    "subject": suggestions::subject(&recent.name, &asked),
                    "asked": asked,
                    "read": read_view(&recent),
                })
            } else {
                json!({
                    "questions": suggestions::try_questions(&recent.questions, &owner),
                    "read": read_view(&recent),
                })
            }
        }
        Step::Skills => {
            let tools = suggestions::tools(&profile, &standin, &listed)
                .await
                .map_err(refusal)?;
            json!({
                "words": tools.words,
                "skills": tools.skills,
                "tools": tools.tools,
                "mcp": tools.mcp(),
                "unlisted": tools.unlisted,
            })
        }
        Step::Sources | Step::Rules | Step::GoLive => {
            return Err(refused(
                "step",
                format!(
                    "{} suggests nothing: Subject, Skills and read-only tools, and Try it do",
                    step.describe()
                ),
            ));
        }
    };
    let mut answer = view(&profile, &standin, &listed)?;
    answer["suggested"] = suggested;
    Ok(Json(answer))
}

/// Saves the step `step` in the place `body` names, with what the request sets (see the
/// module's doc), then goes on to the next step, unless `next` is false. Refused, naming the
/// field, changing nothing.
pub(super) async fn save(
    State(s): State<AppState>,
    Path(step): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let step = step_of(&step)?;
    let body = object("setup", &body)?;
    let listed = place_of(body)?;
    let next = next_of(body)?;
    let profile = s.profile_now();
    let answer = match step {
        Step::Subject => subject(&profile, &listed, body, next)?,
        Step::Sources => sources(&s, &profile, &listed, body, next).await?,
        Step::Skills => skills(&profile, &listed, body, next).await?,
        Step::Rules => rules(&profile, &listed, body, next)?,
        Step::TryIt => try_it(&s, &profile, &listed, body, next).await?,
        Step::GoLive => go_live(&profile, &listed, body, next)?,
    };
    Ok(Json(answer))
}

/// Subject: `{"brief", "topic", "about"}`. The brief, as the owner edits the subject, becomes
/// the place's (left out, it stays as it is), and the place answers from `topic`: one the
/// stand-in has, or, when it has none of that name, one made with what it covers (`about`),
/// with no knowledge and no sources yet, as the Topics tab adds one (see
/// [`StandIn::set_place_subject`]).
fn subject(
    profile: &Profile,
    listed: &Listed,
    body: &Map<String, Value>,
    next: bool,
) -> Result<Value, ApiError> {
    only(
        "subject",
        body,
        &["place", "next", "brief", "topic", "about"],
    )?;
    let brief = match body.get("brief") {
        None | Some(Value::Null) => None,
        Some(brief) => Some(text("brief", brief)?),
    };
    let topic = match body.get("topic") {
        None | Some(Value::Null) => String::new(),
        Some(topic) => text("topic", topic)?.trim().to_owned(),
    };
    if topic.is_empty() {
        return Err(refused(
            "topic",
            "pick the place's topic, or name a new one and say what it covers",
        ));
    }
    let about = match body.get("about") {
        None | Some(Value::Null) => String::new(),
        Some(about) => text("about", about)?,
    };
    let standin = update(profile, |standin, field| {
        *field = "place".to_owned();
        standin.setup_of(listed)?;
        if standin.topic_named(&topic).is_err() {
            let made = Topic::of(&topic, &about, &[], &[], BTreeMap::new(), TopicMode::Answer);
            save_topic(profile, standin, made, field)?;
        }
        if let Err((failed, e)) = standin.set_place_subject(listed, brief.as_deref(), &topic) {
            *field = failed.to_owned();
            return Err(e);
        }
        *field = "place".to_owned();
        standin.setup_saved(listed, Step::Subject, next, now())
    })?;
    view(profile, &standin, listed)
}

/// Sources: `{"source": {"file"|"link"|"search", "weekly"}}` adds a source to the flow's topic
/// as Its sources adds one, and `{"learn": {"days", "experts"}}` starts learning from the place
/// as Learn from this place does; without either, it only goes on. A refusal names its field
/// within `source` or `learn` (like `source.link`).
async fn sources(
    s: &AppState,
    profile: &Profile,
    listed: &Listed,
    body: &Map<String, Value>,
    next: bool,
) -> Result<Value, ApiError> {
    only("sources", body, &["place", "next", "source", "learn"])?;
    let given = |key: &str| body.get(key).filter(|value| !value.is_null());
    let mut added = Value::Null;
    if let Some(source) = given("source") {
        let source = object("source", source)?;
        only("source", source, &["file", "link", "search", "weekly"])?;
        let standin = load(profile)?;
        standin
            .setup_of(listed)
            .map_err(|e| refused("place", format!("{e:#}")))?;
        let topic = standin
            .setup_topic_needed(listed)
            .map_err(|e| refused("topic", format!("{e:#}")))?;
        added = super::standin_sources::add_to(profile, &topic.name, source)
            .await
            .map_err(|e| named_within("source", e))?;
    }
    let mut learning = Value::Null;
    if let Some(learn) = given("learn") {
        let learn = object("learn", learn)?;
        only("learn", learn, &["days", "experts"])?;
        let mut start = learn.clone();
        start.insert("place".to_owned(), place_json(listed));
        learning = super::standin_learning::start_with(s, &start)
            .await
            .map_err(|e| named_within("learn", e))?;
    }
    let standin = update(profile, |standin, field| {
        *field = "place".to_owned();
        standin.setup_saved(listed, Step::Sources, next, now())
    })?;
    let mut answer = view(profile, &standin, listed)?;
    answer["sources"] = added;
    answer["learning"] = learning;
    Ok(answer)
}

/// Skills and read-only tools: `{"skills", "mcp"}`, the skills and the MCP tools the flow's
/// topic may use, each left out to keep the topic's, saved as the Topics tab saves them. Each
/// MCP tool must only read, as its server says now (see [`setup::check_reads_only`]): never one
/// that can change anything.
async fn skills(
    profile: &Profile,
    listed: &Listed,
    body: &Map<String, Value>,
    next: bool,
) -> Result<Value, ApiError> {
    only("skills", body, &["place", "next", "skills", "mcp"])?;
    let skills = match body.get("skills") {
        None | Some(Value::Null) => None,
        Some(skills) => Some(list("skills", skills)?),
    };
    let mcp = match body.get("mcp") {
        None => None,
        given => Some(mcp_of(given)?),
    };
    let standin = load(profile)?;
    standin
        .setup_of(listed)
        .map_err(|e| refused("place", format!("{e:#}")))?;
    let topic = standin
        .setup_topic_needed(listed)
        .map_err(|e| refused("topic", format!("{e:#}")))?;
    if let Some(mcp) = &mcp {
        // The topic's own checks first, so a server the profile doesn't have is refused as the
        // Topics tab refuses it, before any server is asked.
        let shaped = Topic::of(
            &topic.name,
            &topic.description,
            &[],
            &[],
            mcp.clone(),
            topic.mode,
        );
        shaped
            .check_fields_via(profile, Via::Web)
            .or_else(|(field, e)| match field {
                "mcp" => Err(refused("mcp", format!("{e:#}"))),
                _ => Ok(()),
            })?;
        setup::check_reads_only(profile, &shaped.mcp)
            .await
            .map_err(|e| refused("mcp", format!("{e:#}")))?;
    }
    let standin = update(profile, |standin, field| {
        *field = "topic".to_owned();
        let topic = standin.setup_topic_needed(listed)?;
        let shaped = Topic::of(
            &topic.name,
            &topic.description,
            &[],
            skills.as_deref().unwrap_or(topic.skills.as_slice()),
            mcp.clone().unwrap_or_else(|| topic.mcp.clone()),
            topic.mode,
        );
        let changed = Topic {
            skills: shaped.skills,
            mcp: shaped.mcp,
            ..topic
        };
        save_topic(profile, standin, changed, field)?;
        *field = "place".to_owned();
        standin.setup_saved(listed, Step::Skills, next, now())
    })?;
    view(profile, &standin, listed)
}

/// Rules: `{"mode", "when", "off_subject", "escalation", "expert"}`, each left out to keep it:
/// how the stand-in listens in the place and what it does there off its subject (null for the
/// default for its mode), as Where it listens saves them; the escalation contact, as the Who
/// and limits tab saves it (null for none); and the flow's topic's expert, as the Topics tab
/// saves it (null or empty for none).
fn rules(
    profile: &Profile,
    listed: &Listed,
    body: &Map<String, Value>,
    next: bool,
) -> Result<Value, ApiError> {
    only(
        "rules",
        body,
        &[
            "place",
            "next",
            "mode",
            "when",
            "off_subject",
            "escalation",
            "expert",
        ],
    )?;
    let mode = match body.get("mode") {
        None | Some(Value::Null) => None,
        Some(mode) => Some(choice::<Mode>("mode", mode)?),
    };
    let when = match body.get("when") {
        None | Some(Value::Null) => None,
        Some(when) => Some(choice::<When>("when", when)?),
    };
    let off_subject = match body.get("off_subject") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(off) => Some(Some(choice::<OffSubject>("off_subject", off)?)),
    };
    let escalation = body.get("escalation").map(escalation_change).transpose()?;
    let expert = match body.get("expert") {
        None => None,
        Some(Value::Null) => Some(String::new()),
        Some(expert) => Some(text("expert", expert)?),
    };
    let standin = update(profile, |standin, field| {
        *field = "place".to_owned();
        standin.set_place_listen(listed, mode, when, off_subject)?;
        if let Some((name, change)) = escalation {
            *field = name.to_owned();
            change.apply(profile, standin)?;
        }
        if let Some(expert) = &expert {
            *field = "topic".to_owned();
            let topic = standin.setup_topic_needed(listed)?.with_expert(expert);
            save_topic(profile, standin, topic, field)?;
        }
        *field = "place".to_owned();
        standin.setup_saved(listed, Step::Rules, next, now())
    })?;
    view(profile, &standin, listed)
}

/// Try it: `{"asker", "questions"}`, 1 to [`MAX_TRY_QUESTIONS`] questions asked by the asker in
/// the place, each judged as the Try it tab judges one there, all in one batch, keeping
/// nothing. Answers the flow with each trial (`tried`, as `POST /api/standin/try` answers it)
/// and how many got each decision (`judged`).
async fn try_it(
    s: &AppState,
    profile: &Profile,
    listed: &Listed,
    body: &Map<String, Value>,
    next: bool,
) -> Result<Value, ApiError> {
    only("try-it", body, &["place", "next", "asker", "questions"])?;
    let asker = match body.get("asker") {
        Some(asker) => text("asker", asker)?,
        None => String::new(),
    };
    let asker = parse_asker(&asker).map_err(|e| refused("asker", e))?;
    let questions: Vec<String> = match body.get("questions") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| text(&format!("questions[{index}]"), item))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(refused("questions", "questions is a list of questions")),
    };
    if questions.is_empty() || questions.len() > MAX_TRY_QUESTIONS {
        return Err(refused(
            "questions",
            format!(
                "give 1 to {MAX_TRY_QUESTIONS} questions to try, not {}",
                questions.len()
            ),
        ));
    }
    if let Some(index) = questions.iter().position(|q| q.trim().is_empty()) {
        return Err(refused(
            &format!("questions[{index}]"),
            "give the question to ask, like \"When does the payments release ship?\"",
        ));
    }
    let standin = load(profile)?;
    let place = standin
        .listed_place(listed)
        .map_err(|e| refused("place", format!("{e:#}")))?;
    let trials = questions.iter().map(|question| {
        trial_of(
            s,
            profile,
            &standin,
            asker.clone(),
            question,
            &place,
            Default::default(),
        )
    });
    let tried = futures_util::future::join_all(trials)
        .await
        .into_iter()
        .collect::<Result<Vec<Value>, ApiError>>()?;
    let mut judged: BTreeMap<String, usize> = BTreeMap::new();
    for trial in &tried {
        let decision = trial["decision"].as_str().unwrap_or("unknown").to_owned();
        *judged.entry(decision).or_default() += 1;
    }
    let standin = update(profile, |standin, field| {
        *field = "place".to_owned();
        standin.setup_saved(listed, Step::TryIt, next, now())
    })?;
    let mut answer = view(profile, &standin, listed)?;
    answer["tried"] = json!(tried);
    answer["judged"] = json!(judged);
    Ok(answer)
}

/// Practice, then go live: `{"status"}`, `practice`, `live` or `paused`, left out to keep it,
/// set as Where it listens sets it: going live needs Teams replies on and the place's score at
/// the bar, refused (`status`) saying what is missing (see
/// [`going_live::check_going_live`]).
fn go_live(
    profile: &Profile,
    listed: &Listed,
    body: &Map<String, Value>,
    next: bool,
) -> Result<Value, ApiError> {
    only("go-live", body, &["place", "next", "status"])?;
    let status = match body.get("status") {
        None | Some(Value::Null) => None,
        Some(status) => Some(choice::<PlaceStatus>("status", status)?),
    };
    let standin = update(profile, |standin, field| {
        *field = "place".to_owned();
        standin.setup_of(listed)?;
        if let Some(status) = status {
            let before = standin.clone();
            standin.set_place_status(listed, status)?;
            *field = "status".to_owned();
            going_live::check_going_live(profile, &before, standin)?;
        }
        *field = "place".to_owned();
        standin.setup_saved(listed, Step::GoLive, next, now())
    })?;
    view(profile, &standin, listed)
}

fn load(profile: &Profile) -> Result<StandIn, ApiError> {
    StandIn::load(&profile.standin_path()).map_err(|e| internal(format!("{e:#}")))
}
