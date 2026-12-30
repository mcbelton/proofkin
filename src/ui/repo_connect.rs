//! The web UI's API for Connect a repository (#1396, see [`crate::repo_connect`]): the account
//! a repository uses, then each stage, which answers what it found and changes nothing until
//! the owner confirms it.
//!
//! - `POST /api/repo-connect/accounts` `{url}`: the accounts the flow offers for the URL's
//!   host (`choices`, each with its `kind` and the `fields` the owner gives), the one the
//!   repository uses already (`kept`), and the `stages` (see
//!   [`crate::repo_connect::account_choices`]). Changes nothing.
//! - `POST /api/repo-connect/account` `{url, account, token?}`: connects the repository to the
//!   account (`{"kind": "gh-auth", "user": "..."}` or `{"kind": "github-token"}` with `token`
//!   on GitHub; `{"kind": "az-login", "user": "..."}` or `{"kind": "azure-token"}` with `token`
//!   on Azure DevOps) once the account reaches it.
//! - `POST /api/repo-connect/{stage}` (`clone`, `checks`, `skill`, `ci`, `plan`)
//!   `{url, workers, squad?, folder?, provider?}`: what the stage found (`found`: its `lines`,
//!   the `ask` to confirm, or null when there is nothing to change, and its `detail`). With
//!   `"confirm": true` it makes its change (`done`): the checks stage saves `checks` (`name`
//!   to command), the skill and plan stages save `text` if given, else what they found, and
//!   the CI stage adds the starter pipeline on Azure Repos only as it showed it: `text` its
//!   YAML and `committed` whether it was on the branch already (it refuses them changed).
//!   Members that are the owner's own peers are asked through this agent (#2191).
//! - `POST /api/repo-connect/member` `{peer, ask}`: asks the owner's own peer `peer` (see
//!   [`crate::repo_connect::member`]) and answers its `answer`, for `proofkin repo connect`.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, factory};
use crate::llm::Provider;
use crate::repo_account::{Cli, OsCredentialStore, RepoAccount, RepoHost, az_signed_in};
use crate::repo_connect::member::{MemberAsk, Members};
use crate::repo_connect::{Answer, Connector, Model, Request, Stage, cli_for};

#[derive(Deserialize)]
struct UrlBody {
    url: String,
}

/// The accounts the flow offers for a repository's URL, by its host: the GitHub CLI's
/// accounts for a GitHub repository, the Azure CLI's signed-in user for an Azure DevOps one.
pub(super) async fn accounts(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: UrlBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let repo =
        crate::repo_connect::recognize(&body.url).map_err(|e| bad_request(format!("{e:#}")))?;
    let (gh, az) = match repo.host_kind() {
        RepoHost::Github => {
            let gh = tokio::task::spawn_blocking(crate::github::gh_accounts)
                .await
                .unwrap_or_default();
            (gh, None)
        }
        RepoHost::AzureRepos => (Vec::new(), az_signed_in(&Cli::az()).await),
    };
    let offered = crate::repo_connect::account_choices(&profile.dir, &body.url, &gh, az.as_deref())
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!(offered)))
}

#[derive(Deserialize)]
struct AccountBody {
    url: String,
    account: RepoAccount,
    #[serde(default)]
    token: Option<String>,
}

/// Connects a repository to the account it uses (see [`crate::repo_account::connect`]).
pub(super) async fn connect_account(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: AccountBody =
        serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let store = OsCredentialStore::new(profile.clone());
    let cli = cli_for(&body.url).map_err(|e| bad_request(format!("{e:#}")))?;
    let connector = Connector::new(&profile, s.agent.id(), &store, &cli);
    let (repo, reach) = connector
        .connect_account(&body.url, body.account, body.token.as_deref())
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    s.system("info", format!("Connected {repo} to the account it uses"));
    s.repo_accounts.changed();
    // Which projects' documents can be read.
    s.broadcast_peers();
    Ok(Json(json!({ "repo": repo, "reach": reach })))
}

#[derive(Deserialize)]
struct StageBody {
    #[serde(flatten)]
    request: Request,
    /// The owner confirms what the stage found: it makes its change.
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    checks: Option<BTreeMap<String, String>>,
    #[serde(default)]
    text: Option<String>,
    /// The CI stage showed the starter pipeline's YAML on the branch already.
    #[serde(default)]
    committed: Option<bool>,
    /// The provider whose model runs the checks stage's task and drafts the skill.
    #[serde(default)]
    provider: Option<Provider>,
}

/// What stage `stage` found for the repository the body names; with `confirm`, its change.
pub(super) async fn stage(
    State(s): State<AppState>,
    Path(stage): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let stage = Stage::parse(&stage).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let body: StageBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let profile = s.profile_now();
    let store = OsCredentialStore::new(profile.clone());
    let cli = cli_for(&body.request.url).map_err(|e| bad_request(format!("{e:#}")))?;
    let connector = Connector::new(&profile, s.agent.id(), &store, &cli).with_members(&s.agent);
    let refused = |e: anyhow::Error| bad_request(format!("{e:#}"));
    if body.confirm {
        let answer = Answer {
            checks: body.checks,
            text: body.text,
            committed: body.committed,
        };
        let done = connector
            .apply(stage, &body.request, &answer)
            .await
            .map_err(refused)?;
        s.system("info", done.lines.join(" "));
        return Ok(Json(json!({ "done": done })));
    }
    let provider = if matches!(stage, Stage::Checks | Stage::Skill) {
        match crate::plan_draft::provider_for(&profile, body.provider) {
            Ok(provider) => Some(provider),
            // The checks stage proposes its build files' checks without a model.
            Err(_) if stage == Stage::Checks => None,
            Err(e) => {
                return Err((
                    StatusCode::CONFLICT,
                    Json(json!({ "error": format!("{e:#}") })),
                ));
            }
        }
    } else {
        None
    };
    let started = match provider {
        Some(provider) => Some((provider, factory::executor_for(&s, provider).await?)),
        None => None,
    };
    let model = started.as_ref().map(|(provider, (executor, _))| Model {
        executor: executor.as_ref(),
        provider: *provider,
    });
    let progress = |line: String| {
        s.send(json!({ "type": "repo-connect", "stage": stage.id(), "progress": line }));
    };
    let by = factory::owner(&s);
    let found = connector
        .find(stage, &body.request, model.as_ref(), &by, &progress)
        .await;
    if let Some((_, (_, Some(own)))) = &started {
        own.stop().await;
    }
    Ok(Json(json!({ "found": found.map_err(refused)? })))
}

#[derive(Deserialize)]
struct MemberBody {
    peer: String,
    ask: MemberAsk,
}

/// Asks the owner's own peer `peer` what Connect a repository asks it (see
/// [`crate::repo_connect::member`]), for `proofkin repo connect`, which runs the stages itself
/// but reaches peers only through this agent: its `answer`, or why it can't be asked.
pub(super) async fn member(
    State(s): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let body: MemberBody = serde_json::from_value(body).map_err(|e| bad_request(format!("{e}")))?;
    let answer = Members::ask(&s.agent, &body.peer, body.ask)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "answer": answer })))
}
