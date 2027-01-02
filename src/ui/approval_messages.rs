//! The web UI's API for the messages that ask code owners for their approval (#4783): each
//! repository's settings with what limits them, their changes, a preview, a test message to the
//! owner alone, and the account's teams and channels to choose from; and what a pull request's
//! card says of its message, with the owner's Not this one and Don't remind; the owner's Ask for
//! approval of pull requests they name; and who the owner confirmed code owners are. The rules
//! and their words are [`crate::approval_messages`]'s.
//!
//! What changes or sends something, or reads the owner's Teams, is only for the owner in a page
//! open at this machine: a page opened through another address and a digital worker are
//! refused. Peers and MCP tools have no request that leads here, and a model's step doesn't
//! have the page's access token.

use axum::Json;
use axum::extract::{FromRequest, Path, Query, Request, State};
use axum::http::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, internal, is_local_request};
use crate::approval_messages as messages;
use crate::approval_messages::desk::{Desk, Last};
use crate::approval_messages::settings::{
    ApprovalMessages, Change, Connections, Listed, WorkIq, owners_only,
};
use crate::approval_messages::{NotAgreed, ask, people};
use crate::inbox::repos::{ChannelRef, Invalid};
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoHost, RepoRef};
use crate::runs::one_line;
use crate::settings_history::Origin;
use crate::standin::channels::{self, Named};
use crate::tracker::parse_named_repository;
use crate::workiq::client::Client;
use crate::workiq::context::client_for_profile;

const NOT_HERE: &str = "Only the owner at this machine may change messages to code owners or who \
                        those are, ask for an approval, leave a pull request out of them, stop its \
                        reminder or send a test: open Proofkin on the machine it runs on.";

/// A repository and the values the page has for it: one left out stays as it is saved, and
/// null is its default.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Body {
    /// `HOST/SLUG`, as the list gives it.
    repo: String,
    #[serde(default, deserialize_with = "nullable")]
    on: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    channel: Option<Option<ChannelRef>>,
    #[serde(default, deserialize_with = "nullable")]
    mention_channel: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    mail: Option<Option<bool>>,
    /// `off`, or `1h` to `40h`.
    #[serde(default, deserialize_with = "nullable")]
    remind: Option<Option<String>>,
    /// Such as `mon-fri 09:00-17:00 Europe/Berlin`, without a zone for the boss's.
    #[serde(default, deserialize_with = "nullable")]
    working_hours: Option<Option<String>>,
    /// For [`put`]: what the owner agreed to, as its `agree` said it.
    #[serde(default)]
    agreed: Vec<String>,
}

/// Reads a field that may be left out (`None`, with `#[serde(default)]`), null
/// (`Some(None)`) or given.
fn nullable<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    de: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(de).map(Some)
}

/// The answer to a change that makes messages reach more than now, until the owner agrees to
/// exactly what it does: 409 with that in sentences as `agree`, which the page asks in and sends
/// back as `agreed`. None for another `error`.
pub(super) fn asks_first(error: &anyhow::Error) -> Option<ApiError> {
    let NotAgreed(effects) = error.downcast_ref()?;
    let answer = json!({ "error": one_line(&error.to_string()), "agree": effects });
    Some((StatusCode::CONFLICT, Json(answer)))
}

/// A refusal in the words of `error`, with the field it is about when it names one.
fn refused(error: anyhow::Error) -> ApiError {
    if let Some(asked) = asks_first(&error) {
        return asked;
    }
    let mut answer = json!({ "error": one_line(&format!("{error:#}")) });
    if let Some(field) = Invalid::field_of(&error) {
        answer["field"] = field.into();
    }
    (StatusCode::BAD_REQUEST, Json(answer))
}

/// The profile as it is saved now, only when `local`, that is when the owner asks at this
/// machine, and not for a digital worker.
pub(super) fn owner_here(s: &Shared, local: bool) -> Result<Profile, ApiError> {
    let forbidden = |why: String| (StatusCode::FORBIDDEN, Json(json!({ "error": why })));
    if !local {
        return Err(forbidden(NOT_HERE.to_owned()));
    }
    let profile = s.info.profile.reload().map_err(refused)?;
    for profile in [&s.info.profile, &profile] {
        owners_only(profile).map_err(|e| forbidden(format!("{e:#}")))?;
    }
    if s.agent.owner_id().is_some() {
        return Err(forbidden(
            "A digital worker's messages to code owners are set in its owner's own Proofkin."
                .to_owned(),
        ));
    }
    Ok(profile)
}

/// The profile (see [`owner_here`]) and the JSON body of `req`.
async fn from_the_owner_here<T: DeserializeOwned>(
    s: &Shared,
    req: Request,
) -> Result<(Profile, T), ApiError> {
    let profile = owner_here(s, is_local_request(s, &req))?;
    let Json(body) = Json::<T>::from_request(req, &())
        .await
        .map_err(|e| bad_request(e.body_text()))?;
    Ok((profile, body))
}

/// The folders the agent knows to be connected to repositories now.
pub(super) fn connections(s: &Shared, profile: &Profile) -> Result<Connections, ApiError> {
    Connections::of(profile, &s.agent.peers()).map_err(failed)
}

fn failed(error: anyhow::Error) -> ApiError {
    internal(format!("{error:#}"))
}

impl Body {
    /// The repository it names, and the change it makes to its settings.
    fn read(
        self,
        profile: &Profile,
        connections: &Connections,
    ) -> Result<(RepoRef, Change), ApiError> {
        let saved = ApprovalMessages::load(profile).map_err(failed)?;
        let repo = saved.named(connections, &self.repo).map_err(refused)?;
        let change = Change {
            on: self.on,
            channel: self.channel,
            mention_channel: self.mention_channel,
            mail: self.mail,
            remind: self.remind,
            working_hours: self.working_hours,
        };
        Ok((repo, change))
    }
}

/// `GET /api/approval-messages`: every repository that can have messages, each with its values,
/// their origins, what limits them and whether they are sent, and its last `messages`, and
/// whether they can be changed from this page. While the messages can't be read, none is listed
/// and `messages_unread` says why.
pub(super) async fn list(State(s): State<AppState>, req: Request) -> Result<Json<Value>, ApiError> {
    let why_not = owner_here(&s, is_local_request(&s, &req)).err();
    let profile = s.profile_now();
    let connections = connections(&s, &profile)?;
    let workiq = WorkIq::of(&profile, None);
    let (last, unread) = Last::read(&profile);
    let with_messages = |listed: &Listed| {
        let mut shown = listed.to_json();
        shown["messages"] = last.to_json(&listed.settings.repo).into();
        shown
    };
    let repos: Vec<Value> = ApprovalMessages::load(&profile)
        .map_err(failed)?
        .listed(&connections, &workiq)
        .iter()
        .map(with_messages)
        .collect();
    Ok(Json(json!({
        "repos": repos,
        "messages_unread": unread,
        "can_change": why_not.is_none(),
        "why_not": why_not.map(|(_, Json(answer))| answer["error"].clone()),
    })))
}

/// `PUT /api/approval-messages {repo, on?, channel?, mention_channel?, mail?, remind?,
/// working_hours?, agreed?}`: sets the values given and resets those that are null. Turning
/// messages on checks the channel first, and
/// messages reach more only once the owner agreed to what that does (see [`messages::change`]
/// and [`asks_first`]). Answers the repository as the list does, with what to warn of.
pub(super) async fn put(State(s): State<AppState>, req: Request) -> Result<Json<Value>, ApiError> {
    let (profile, mut body) = from_the_owner_here::<Body>(&s, req).await?;
    let agreed = std::mem::take(&mut body.agreed);
    let connections = connections(&s, &profile)?;
    let (repo, change) = body.read(&profile, &connections)?;
    let origin = Origin::web_ui();
    let changed = messages::change(&profile, &connections, &repo, change, &origin, &agreed)
        .await
        .map_err(refused)?;
    Ok(Json(changed.to_json(&profile, &connections)))
}

/// `GET /api/approval-messages/connections`: the folders the agent knows to be connected to
/// repositories now, for `proofkin repo notify`, which can't ask the peers itself.
pub(super) async fn connected(State(s): State<AppState>) -> Result<Json<Connections>, ApiError> {
    connections(&s, &s.profile_now()).map(Json)
}

/// `POST /api/approval-messages/preview`, with the body of [`put`]: how the messages would look
/// with these values, which aren't saved. It sends nothing.
pub(super) async fn preview(
    State(s): State<AppState>,
    Json(body): Json<Body>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let connections = connections(&s, &profile)?;
    let (repo, change) = body.read(&profile, &connections)?;
    let preview = messages::preview(&profile, &connections, &repo, change).map_err(refused)?;
    Ok(Json(json!(preview)))
}

/// `POST /api/approval-messages/test`, with the body of [`put`]: mails the made-up message to
/// the owner alone, with these values, which aren't saved. How it ended is the answer, a
/// refusal by Work IQ too.
pub(super) async fn test(State(s): State<AppState>, req: Request) -> Result<Json<Value>, ApiError> {
    let (profile, body) = from_the_owner_here::<Body>(&s, req).await?;
    let connections = connections(&s, &profile)?;
    let (repo, change) = body.read(&profile, &connections)?;
    // Its own task: a page that closes meanwhile doesn't cut the call off, and the activity
    // still says how it ended.
    let state = s.clone();
    let sending = tokio::spawn(async move {
        let report = messages::send_test(&profile, &connections, &repo, change).await?;
        let level = if report.sent() { "info" } else { "warn" };
        let line = format!("Test message for {repo}: {}", report.line);
        state.system(level, one_line(&line));
        anyhow::Ok(report)
    });
    let report = sending.await.map_err(internal)?.map_err(refused)?;
    Ok(Json(json!(report)))
}

/// A pull request: its repository as `HOST/SLUG`, and its number.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pull {
    repo: String,
    number: u64,
}

impl Pull {
    /// Its repository, also while no folder of it is connected.
    fn repo(&self) -> Result<RepoRef, ApiError> {
        match self.repo.split_once('/') {
            Some((host, slug)) if RepoHost::of_host(host) == RepoHost::AzureRepos => {
                AzureRepo::of_linked(host, slug).map(|azure| azure.repo_ref())
            }
            _ => parse_named_repository(&self.repo, "github.com"),
        }
        .map_err(refused)
    }
}

/// `GET /api/approval-messages/pull?repo=HOST/SLUG&number=N`: what the card of that pull
/// request says of the message that asks for its approval (see [`Desk::card`]).
pub(super) async fn card(
    State(s): State<AppState>,
    Query(pull): Query<Pull>,
) -> Result<Json<Value>, ApiError> {
    let repo = pull.repo()?;
    let desk = Desk::of(&s.info.profile);
    desk.card(&repo, pull.number).map(Json).map_err(failed)
}

/// `POST /api/approval-messages/leave-out {repo, number}`: the owner's Not this one, with which
/// no message asks for that pull request's approval any more. Answers as [`card`] does.
pub(super) async fn leave_out(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (_, pull) = from_the_owner_here::<Pull>(&s, req).await?;
    let repo = pull.repo()?;
    let desk = Desk::of(&s.info.profile);
    desk.leave_out(&repo, pull.number).map_err(refused)?;
    desk.card(&repo, pull.number).map(Json).map_err(failed)
}

/// `POST /api/approval-messages/dont-remind {repo, number}`: the owner's Don't remind, with which
/// no reminder about that pull request is sent any more. Answers as [`card`] does.
pub(super) async fn dont_remind(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (_, pull) = from_the_owner_here::<Pull>(&s, req).await?;
    let repo = pull.repo()?;
    let desk = Desk::of(&s.info.profile);
    desk.dont_remind(&repo, pull.number).map_err(refused)?;
    desk.card(&repo, pull.number).map(Json).map_err(failed)
}

/// The pull requests the owner asks for, by their links.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Links {
    links: Vec<String>,
}

/// `POST /api/approval-messages/ask {links}`: the message that would ask for the approval of
/// these open pull requests, and what of them isn't ready (see [`ask::Preview`]). It sends
/// nothing: [`confirm`] does.
pub(super) async fn ask(State(s): State<AppState>, req: Request) -> Result<Json<Value>, ApiError> {
    let (profile, body) = from_the_owner_here::<Links>(&s, req).await?;
    let preview = ask::preview(&profile, s.agent.peers(), &body.links)
        .await
        .map_err(refused)?;
    Ok(Json(json!(preview)))
}

/// The preview the owner confirms.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Shown {
    id: String,
}

/// `POST /api/approval-messages/ask/confirm {id}`: posts and mails exactly what [`ask`] showed
/// with that `id`, once. Answers how it ended, as a card says it, or `{state: "changed", text,
/// preview}` when nothing was sent because the message would be another one now.
pub(super) async fn confirm(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (profile, Shown { id }) = from_the_owner_here::<Shown>(&s, req).await?;
    // Its own task, as in [`test`].
    let state = s.clone();
    let sending = tokio::spawn(async move {
        let confirmed = ask::confirm(&profile, state.agent.peers(), &id).await;
        let (level, line) = match &confirmed {
            Ok(confirmed) if confirmed.sent() => ("info", confirmed.line().to_owned()),
            Ok(confirmed) => ("warn", confirmed.line().to_owned()),
            Err(error) => ("warn", format!("{error:#}")),
        };
        state.system(level, one_line(&format!("Ask for approval: {line}")));
        confirmed
    });
    let confirmed = sending.await.map_err(internal)?.map_err(refused)?;
    Ok(Json(confirmed.to_json()))
}

/// The repository whose owners [`people_list`] counts, as `HOST/SLUG`.
#[derive(Deserialize)]
pub(super) struct OfRepo {
    repo: Option<String>,
}

/// `GET /api/approval-messages/people?repo=HOST/SLUG`: who the owner confirmed code owners are,
/// with `repo` how far the ones its CODEOWNERS names are confirmed, and whether they can be
/// changed from this page.
pub(super) async fn people_list(
    State(s): State<AppState>,
    Query(OfRepo { repo }): Query<OfRepo>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let why_not = owner_here(&s, is_local_request(&s, &req)).err();
    let profile = s.profile_now();
    let repo = match repo {
        Some(text) => {
            let saved = ApprovalMessages::load(&profile).map_err(failed)?;
            let connections = connections(&s, &profile)?;
            Some(saved.named(&connections, &text).map_err(refused)?)
        }
        None => None,
    };
    let listing = people::list(&profile, repo.as_ref())
        .await
        .map_err(failed)?;
    let mut shown = json!(listing);
    shown["can_change"] = why_not.is_none().into();
    shown["why_not"] = why_not.map_or(Value::Null, |(_, Json(answer))| answer["error"].clone());
    Ok(Json(shown))
}

/// Who the owner says a login is.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PersonBody {
    host: String,
    login: String,
    name: String,
    #[serde(default)]
    address: Option<String>,
    /// What the owner confirmed, as the answer's `agree` said it.
    #[serde(default)]
    agreed: Vec<String>,
}

/// `PUT /api/approval-messages/people {host, login, name, address?, agreed?}`: saves who that
/// login is, in place of who it was. The first answer is 409 with what the owner confirms as
/// `agree`, and only that, sent back as `agreed`, saves it.
pub(super) async fn people_put(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (profile, body) = from_the_owner_here::<PersonBody>(&s, req).await?;
    let given = people::Given {
        host: body.host,
        login: body.login,
        name: body.name,
        address: body.address,
    };
    let checked = people::check(&profile, &given).await.map_err(refused)?;
    if body.agreed != [checked.says.as_str()] {
        let error = format!(
            "nothing was changed, as you haven't confirmed it: {}",
            checked.says
        );
        let answer = json!({ "error": one_line(&error), "agree": [checked.says] });
        return Err((StatusCode::CONFLICT, Json(answer)));
    }
    let saved = people::save(&profile, checked, &Origin::web_ui()).map_err(refused)?;
    Ok(Json(json!(saved)))
}

/// Whose person [`people_remove`] removes.
#[derive(Deserialize)]
pub(super) struct Login {
    host: String,
    login: String,
}

/// `DELETE /api/approval-messages/people?host=H&login=L`: removes that person and deletes their
/// address, also from the settings history.
pub(super) async fn people_remove(
    State(s): State<AppState>,
    Query(Login { host, login }): Query<Login>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let profile = owner_here(&s, is_local_request(&s, &req))?;
    let removed = people::remove(&profile, &host, &login, &Origin::web_ui()).map_err(refused)?;
    Ok(Json(people::removed_json(&removed)))
}

/// A client for the owner's own Work IQ account, only for the owner at this machine.
fn client_here(s: &Shared, req: &Request) -> Result<Client, ApiError> {
    let profile = owner_here(s, is_local_request(s, req))?;
    profile.workiq_account().map_err(refused)?;
    client_for_profile(&profile).map_err(refused)
}

fn choices(what: &str, (found, more): (Vec<Named>, bool)) -> Json<Value> {
    Json(json!({ (what): found, "more": more }))
}

/// `GET /api/approval-messages/teams`: the teams the owner's account is a member of, and
/// whether there are more than were read.
pub(super) async fn teams(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let client = client_here(&s, &req)?;
    let found = channels::teams_to_choose(&client).await.map_err(refused)?;
    Ok(choices("teams", found))
}

/// `GET /api/approval-messages/teams/{id}/channels`: that team's channels, as [`teams`] gives
/// the teams.
pub(super) async fn channels_of(
    State(s): State<AppState>,
    Path(team): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let client = client_here(&s, &req)?;
    let found = channels::channels_to_choose(&client, &team)
        .await
        .map_err(refused)?;
    Ok(choices("channels", found))
}
