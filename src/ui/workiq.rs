//! The web UI's Work IQ account (see [`crate::workiq`] and docs/work-iq.md): the account the
//! agent uses and today's calls against its budgets, the doctor's checks, a sign-in through
//! Microsoft's Work IQ CLI (as `proofkin auth login workiq --cli`), signing out, the
//! budgets, the declarative agents a `@workiq` step can ask, and the owner's check of a Teams
//! channel (as `proofkin workiq check-writes --channel`). Each handler reads the profile as
//! it is now, so a sign-in made in another process counts.

use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{FromRequest, Request, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{ApiError, AppState, Shared, bad_request, chat, internal, is_local_request};
use crate::device::{Management, management_of};
use crate::profile::{Profile, WorkIqAccount, WorkIqConnection};
use crate::runs::one_line;
use crate::workiq::account::{account_line, logout};
use crate::workiq::audit::{Audit, set_budget};
use crate::workiq::channel_refusals;
use crate::workiq::content::read_agents;
use crate::workiq::context::client_for_profile;
use crate::workiq::doctor::Doctor;
use crate::workiq::login::CliLogin;
use crate::workiq::notice::Setting;
use crate::workiq::write_check::ChannelCheck;

/// How long the owner may take to confirm the check of a channel they were shown.
const CONFIRM_WITHIN: Duration = Duration::from_secs(10 * 60);

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(format!("{e:#}"))
}

/// Refuses to change the account of a digital worker that uses its owner's: `instead` says
/// what to do.
fn refuse_owners(profile: &Profile, instead: &str) -> Result<(), ApiError> {
    match profile.workiq_profile() {
        Ok(holder) if holder.name != profile.name => Err(bad_request(format!(
            "{} uses {}'s Work IQ account; {instead}",
            profile.name, holder.name
        ))),
        _ => Ok(()),
    }
}

/// What the page sent, unless it is empty.
fn given(text: Option<String>) -> Option<String> {
    let text = text?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// The account the agent uses (a digital worker may use its owner's), how it connects, and
/// today's calls against the budgets.
pub(super) async fn state(State(s): State<AppState>, req: Request) -> Json<Value> {
    let current = s.info.profile.reload();
    let allowed = current
        .as_ref()
        .is_ok_and(|profile| allows_people(&s, profile));
    if !allowed {
        forget_people(&s);
    }
    let people_search = allowed && is_local_request(&s, &req);
    let profile = current.unwrap_or_else(|_| s.info.profile.clone());
    let (holder, account, not_used) = match profile.workiq_profile() {
        Ok(holder) => {
            let account = holder.config.workiq.clone();
            (holder, account, None)
        }
        Err(e) => (profile.clone(), None, Some(format!("{e:#}"))),
    };
    let connection = account.as_ref().map(|account| match account.connection {
        WorkIqConnection::Hosted { .. } => "hosted",
        WorkIqConnection::Cli { .. } => "cli",
    });
    let cli = match account.as_ref().map(|account| &account.connection) {
        Some(WorkIqConnection::Cli {
            account: cli_account,
            program,
        }) => json!({
            "account": cli_account,
            "path": program.as_ref().map(|path| path.display().to_string()),
        }),
        _ => Value::Null,
    };
    let audit = Audit::for_profile(&holder).with_clock(std::sync::Arc::new(s.clock));
    let usage = match audit.report() {
        Ok(report) => json!({
            "day": report.day.to_string(),
            "today": report.today,
            "per_day": report.budget.per_day(),
            "per_run": report.budget.per_run(),
            "runs": report.runs,
        }),
        Err(_) => Value::Null,
    };
    let notices = Setting::of(&profile);
    Json(json!({
        "signed_in": account.is_some(),
        "people_search": people_search,
        "line": account.as_ref().map(account_line),
        "connection": connection,
        "user": account.as_ref().map(|account| &account.upn),
        "cli": cli,
        "holder": holder.name,
        "own": holder.name == profile.name,
        "not_used": not_used,
        "hint": holder.workiq_login_hint(),
        "usage": usage,
        // Plans of this profile may make the Microsoft 365 changes you sign off, and its
        // digital workers' tasks for you each change you sign off, waiting this long for you.
        "changes": profile.config.workiq_changes.is_some(),
        "change_wait_minutes": profile
            .config
            .workiq_changes
            .as_ref()
            .map(|changes| changes.wait_minutes()),
        // Where the sign-off notices of this profile go (its holder's setting), or null when
        // they are off.
        "notices": notices.to_json(),
        "notices_line": notices.to.is_some().then(|| notices.describe()),
        "profile": profile.name,
    }))
}

/// Only a direct tab on the owner's machine, with Next steps enabled. A digital worker
/// cannot search even if its owner shares their Work IQ sign-in with it.
fn allows_people(s: &Shared, profile: &Profile) -> bool {
    s.agent.owner_id().is_none()
        && s.info.profile.config.owner.is_none()
        && profile.config.owner.is_none()
        && profile.config.workiq.is_some()
        && profile.config.workiq_changes.is_some()
        && matches!(management_of(profile), Ok(Management::Managed))
}

/// Drops the searches' connection. A search still running drops it itself when it ends.
fn forget_people(s: &Shared) {
    if let Ok(mut kept) = s.people_search.try_lock() {
        *kept = None;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PeopleQuery {
    q: String,
}

pub(super) async fn people(State(s): State<AppState>, req: Request) -> impl IntoResponse {
    chat::no_store(find_people(&s, req).await)
}

async fn find_people(s: &Shared, req: Request) -> Result<Json<Value>, ApiError> {
    let local = is_local_request(s, &req);
    let query = Json::<PeopleQuery>::from_request(req, &()).await;
    let off = || Json(json!({ "available": false, "people": [] }));
    let current = s.info.profile.reload().ok();
    let allowed = current.filter(|profile| allows_people(s, profile));
    if allowed.is_none() {
        forget_people(s);
    }
    let Some(profile) = allowed.filter(|_| local) else {
        return Ok(off());
    };
    let Json(query) = query.map_err(|_| bad_request("Enter a name to search for."))?;
    let mut kept = s
        .people_search
        .try_lock()
        .map_err(|_| bad_request("A directory search is already running."))?;
    // Work IQ errors can echo the search or its results.
    let people = crate::workiq::people::search(&mut kept, &profile, &query.q)
        .await
        .map_err(|_| bad_request("Work IQ couldn't search the directory."));
    // A sign-out or account change can race a slow directory reply.
    if !profile.reload().is_ok_and(|current| {
        current.config.workiq == profile.config.workiq && allows_people(s, &current)
    }) {
        *kept = None;
        return Ok(off());
    }
    // With the day's searches used up, the page stops asking until it loads Work IQ again.
    Ok(people?.map_or_else(off, |people| {
        Json(json!({ "available": true, "people": people }))
    }))
}

/// Checks the Work IQ connection as `proofkin workiq doctor` does. A check that fails is part
/// of the answer, with who fixes it and how.
pub(super) async fn doctor(State(s): State<AppState>) -> Json<Value> {
    let profile = s.profile_now();
    let report = Doctor::new(&profile).run().await;
    Json(report.to_json())
}

/// The check of a channel the owner was shown and hasn't confirmed.
pub(super) struct ShownCheck {
    check: ChannelCheck,
    account: WorkIqAccount,
    at: Instant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelBody {
    /// `<team>/<channel>`, by their names or IDs, or the channel's ID.
    channel: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmBody {
    /// The `marker` of the check the owner was shown.
    marker: String,
}

/// The JSON body of `req`, with the profile and its own Work IQ account, only when the owner
/// asks at this machine: a page opened through another address, and a digital worker, may not
/// post in a channel to check it.
async fn from_the_owner_here<T: DeserializeOwned>(
    s: &Shared,
    req: Request,
) -> Result<(T, Profile, WorkIqAccount), ApiError> {
    let refused_here = |why: &str| (StatusCode::FORBIDDEN, Json(json!({ "error": why })));
    if !is_local_request(s, &req) {
        return Err(refused_here(
            "Only the owner at this machine may post in a channel to check it: open Proofkin on \
             the machine it runs on.",
        ));
    }
    let profile = s.info.profile.reload().map_err(refused)?;
    if s.agent.owner_id().is_some()
        || s.info.profile.config.owner.is_some()
        || profile.config.owner.is_some()
    {
        return Err(refused_here(
            "A digital worker may not post in a channel to check it: its owner does that in \
             their own Proofkin.",
        ));
    }
    refuse_owners(&profile, "check its channels there")?;
    let (_, account) = profile.workiq_account().map_err(refused)?;
    let Json(body) = Json::<T>::from_request(req, &())
        .await
        .map_err(|e| bad_request(e.body_text()))?;
    Ok((body, profile, account))
}

/// Shows the owner the one message the check would post in the channel they chose: exactly
/// what, where and as whom, and what isn't known until it is posted. It posts nothing.
pub(super) async fn show_channel(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (body, profile, account) = from_the_owner_here::<ChannelBody>(&s, req).await?;
    let failed = |e: anyhow::Error| bad_request(one_line(&format!("{e:#}")));
    let client = client_for_profile(&profile).map_err(failed)?;
    let check = ChannelCheck::prepare(&client, &body.channel, &account.upn)
        .await
        .map_err(failed)?;
    let shown = json!(check.preview());
    *s.channel_check.lock().unwrap() = Some(ShownCheck {
        check,
        account,
        at: Instant::now(),
    });
    Ok(Json(shown))
}

/// Posts the message the owner was shown and confirms by its marker, once: a second
/// confirmation of it posts nothing. What Work IQ answered is the reply, a refusal too.
pub(super) async fn post_channel(
    State(s): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (body, profile, account) = from_the_owner_here::<ConfirmBody>(&s, req).await?;
    let shown = s
        .channel_check
        .lock()
        .unwrap()
        .take_if(|shown| shown.check.preview().marker == body.marker)
        .filter(|shown| shown.at.elapsed() <= CONFIRM_WITHIN && shown.account == account);
    let Some(shown) = shown else {
        let error = "This check was already posted, or is no longer the one shown. Look in the \
                     channel for its message before you check the channel again.";
        return Err((StatusCode::CONFLICT, Json(json!({ "error": error }))));
    };
    let client = client_for_profile(&profile).map_err(refused)?;
    // Its own task: a page that closes meanwhile doesn't cut the post off, and the activity
    // still says how it ended.
    let state = s.clone();
    let posting = tokio::spawn(async move {
        let report = shown.check.post(&client).await;
        let level = if report.posted() { "info" } else { "warn" };
        state.system(level, one_line(&report.describe()));
        if let Err(e) = channel_refusals::keep(&profile, &shown.account, &report) {
            let error = format!("Couldn't keep the answer for messages to code owners: {e:#}");
            state.system("warn", one_line(&error));
        }
        report
    });
    let report = posting.await.map_err(internal)?;
    let mut answer = json!(report);
    answer["line"] = report.describe().into();
    Ok(Json(answer))
}

#[derive(Deserialize)]
pub(super) struct SignInBody {
    /// The account the CLI signs in with; none: the CLI's default account.
    account: Option<String>,
    /// Where the CLI is; none: looked for.
    cli_path: Option<String>,
}

/// Signs this profile in through Microsoft's Work IQ CLI, as `proofkin auth login workiq
/// --cli` does: the account is kept only once Work IQ answered through it.
pub(super) async fn sign_in(
    State(s): State<AppState>,
    Json(body): Json<SignInBody>,
) -> Result<Json<Value>, ApiError> {
    let mut profile = s.profile_now();
    refuse_owners(&profile, "sign in there")?;
    profile.check_can_sign_in().map_err(refused)?;
    let account = given(body.account);
    let mut login = CliLogin::new(account.as_deref());
    if let Some(path) = given(body.cli_path) {
        login = login.with_cli_path(path);
    }
    let who = login.run(&mut profile).await.map_err(refused)?;
    s.system(
        "info",
        format!("Work IQ signed in through the Work IQ CLI as {who}"),
    );
    let line = profile.config.workiq.as_ref().map(account_line);
    Ok(Json(json!({ "who": who, "line": line })))
}

/// Signs this profile out of Work IQ, as `proofkin auth logout workiq` does.
pub(super) async fn sign_out(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let mut profile = s.profile_now();
    refuse_owners(&profile, "sign out there")?;
    if profile.config.workiq.is_none() {
        return Err(bad_request(format!(
            "Work IQ is not signed in for profile '{}'",
            profile.name
        )));
    }
    logout(&mut profile).map_err(internal)?;
    forget_people(&s);
    s.system("info", "Work IQ signed out");
    Ok(Json(json!({ "signed_in": false })))
}

#[derive(Deserialize)]
pub(super) struct BudgetBody {
    per_day: Option<u32>,
    per_run: Option<u32>,
}

/// Changes this profile's Work IQ call budgets, as `proofkin workiq budget` does: a limit
/// left out keeps its value.
pub(super) async fn budget(
    State(s): State<AppState>,
    Json(body): Json<BudgetBody>,
) -> Result<Json<Value>, ApiError> {
    let mut profile = s.profile_now();
    refuse_owners(&profile, "set its budget there")?;
    let budget = set_budget(&mut profile, body.per_day, body.per_run).map_err(refused)?;
    Ok(Json(json!({
        "per_day": budget.per_day(),
        "per_run": budget.per_run(),
    })))
}

/// The declarative agents Work IQ offers the account this profile uses, by name and the id a
/// `@workiq` step's `agent=` takes, as `proofkin workiq agents` lists them. Not signed in,
/// or a Work IQ error, is a 400 with its message on one line: the plan builder shows it as a
/// hint under its Agent list.
pub(super) async fn agents(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let failed = |e: anyhow::Error| bad_request(one_line(&format!("{e:#}")));
    let (holder, _) = s.profile_now().workiq_account().map_err(failed)?;
    let client = client_for_profile(&holder).map_err(failed)?;
    let listed = client.list_agents().await.map_err(failed)?;
    let agents: Vec<Value> = read_agents(&listed)
        .map_err(failed)?
        .into_iter()
        .map(|agent| json!({ "name": agent.name, "id": agent.id }))
        .collect();
    Ok(Json(json!({ "agents": agents })))
}
