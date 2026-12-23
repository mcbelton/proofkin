//! The web UI's + menu for a message's attachments (#1840, see [`crate::attachments`]): what a
//! message may attach (the profile's knowledge topics, the repositories it links, whether Work
//! IQ is signed in to pick Word and PDF files from Microsoft 365, and the limits), a check of a
//! link or of a picked Microsoft 365 file before the message is sent, a search for such files,
//! and saving an attachment as a knowledge topic, as the plan drafter offers. Behind the web
//! UI's token, so only the owner reaches them; they name an attachment, never answer its text.

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, AppState, bad_request, internal};
use crate::attachments::{self, AttachedText, Attachments};
use crate::knowledge::scope::Scope;
use crate::workiq::audit::Purpose;

fn refused(e: anyhow::Error) -> ApiError {
    bad_request(crate::runs::one_line(&format!("{e:#}")))
}

/// `GET /api/attachments`: what the + menu offers: the profile's knowledge topics (each with
/// its size, sharing and Microsoft 365 labels), the repositories it links (whose issues, pull
/// requests and files a link may name), whether Work IQ is signed in (`m365`: Word and PDF files
/// can be picked from Microsoft 365), and the limits.
pub(super) async fn options(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let topics: Vec<Value> = profile
        .knowledge()
        .list()
        .into_iter()
        .map(|topic| {
            json!({
                "name": topic.name,
                "chars": topic.chars,
                "sharing": topic.sharing,
                "labels": topic.workiq,
            })
        })
        .collect();
    let repos: Vec<Value> = crate::github::RepoStore::load(&profile.repos_path())
        .map_err(internal)?
        .repos
        .into_iter()
        .map(|repo| json!({ "folder": repo.name, "repo": repo.slug, "host": repo.host }))
        .collect();
    Ok(Json(json!({
        "topics": topics,
        "repos": repos,
        "m365": profile.workiq_account().is_ok(),
        "limits": {
            "documents": attachments::MAX_DOCUMENTS,
            "document_bytes": attachments::MAX_DOCUMENT_BYTES,
            "topics": attachments::MAX_TOPICS,
            "links": attachments::MAX_LINKS,
            "text_chars": attachments::MAX_TEXT_CHARS,
            "types": [".pdf", ".docx", ".md", ".txt", ".plan"],
            "text": attachments::LIMITS,
            "references": attachments::REFERENCE_LIMITS,
        },
    })))
}

/// What the + menu shows of an attachment read to check it: what it is, its name, title (its
/// first line), size and labels.
fn described(read: &AttachedText) -> Value {
    let told = read.told();
    let title: Option<String> = read
        .text
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(200).collect());
    json!({
        "source": told.source,
        "name": told.name,
        "title": title,
        "chars": told.chars,
        "cut": told.cut,
        "labels": told.labels,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LinkBody {
    url: String,
}

/// `POST /api/attachments/link` with `{"url"}`: checks a link before the message is sent: it
/// must name an issue, pull request or file of a repository this profile links, and be read
/// with the profile's GitHub account (see [`crate::attachments::links`]). Answers what it is
/// (`link`), or a 400 saying why it can't be attached.
pub(super) async fn check_link(
    State(s): State<AppState>,
    Json(body): Json<LinkBody>,
) -> Result<Json<Value>, ApiError> {
    let read = attachments::links::read(&s.profile_now(), &body.url)
        .await
        .map_err(refused)?;
    Ok(Json(json!({ "link": described(&read) })))
}

#[derive(Deserialize)]
pub(super) struct M365Query {
    #[serde(default)]
    query: String,
    #[serde(default)]
    standin: bool,
}

/// `GET /api/attachments/m365?query=…`: the Word and PDF files on SharePoint and OneDrive Work
/// IQ finds for the query with this profile's account, for the owner to pick from, each by
/// name, link and label (see [`crate::attachments::m365::find`]). Not signed in to Work IQ, or
/// a Work IQ error, is a 400 saying why.
pub(super) async fn find_m365(
    State(s): State<AppState>,
    Query(query): Query<M365Query>,
) -> Result<Json<Value>, ApiError> {
    let work =
        crate::workiq::context::ClientWork::for_profile(&s.profile_now()).map_err(refused)?;
    let files = if query.standin {
        attachments::m365::find_in(&work, &query.query, Purpose::StandIn).await
    } else {
        attachments::m365::find(&work, &query.query).await
    }
    .map_err(refused)?;
    Ok(Json(json!({ "files": files })))
}

/// `POST /api/attachments/m365` with `{"url"}`: checks a Word or PDF file on SharePoint or
/// OneDrive the owner picks, through Work IQ with this profile's account, before the message
/// is sent (see [`crate::workiq::document::picked`]): its name, type, size and sensitivity
/// label (`unknown` without label information, which no peer may have), never its content.
pub(super) async fn check_m365(
    State(s): State<AppState>,
    Query(query): Query<M365Query>,
    Json(body): Json<LinkBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.profile_now();
    let work = crate::workiq::context::ClientWork::for_profile(&profile).map_err(refused)?;
    let picked = if query.standin {
        let standin = crate::standin::StandIn::load(&profile.standin_path()).map_err(internal)?;
        attachments::m365::pick_for_standin(&work, &body.url, &standin).await
    } else {
        crate::workiq::document::picked(&work, &body.url).await
    }
    .map_err(refused)?;
    Ok(Json(json!({
        "file": {
            "name": picked.name,
            "url": picked.url,
            "kind": if picked.pdf { "pdf" } else { "word" },
            "size": picked.size,
            "label": picked
                .label
                .unwrap_or_else(|| crate::workiq::content::UNKNOWN.to_owned()),
        },
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveBody {
    /// The attachment sent again, as the message sent it: one document, Microsoft 365 file or
    /// link.
    #[serde(default)]
    attachments: Attachments,
    /// Or one kept with message `message` (from 0) of lead session `session`, by its `name`.
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    message: Option<usize>,
    #[serde(default)]
    name: Option<String>,
    /// The topic to save it as.
    topic: String,
    /// Its sharing scope: `private`, `own`, `peers` (with `peers` and `squads`) or `any`.
    scope: String,
    #[serde(default)]
    peers: Vec<String>,
    #[serde(default)]
    squads: Vec<String>,
    /// Replace the topic if there is one of that name.
    #[serde(default)]
    replace: bool,
}

/// `POST /api/attachments/topic`: saves an attachment as knowledge topic `topic` with sharing
/// `scope`, as the plan drafter offers (see [`crate::attachments::topic::save`]): one sent again
/// (`attachments`, read here as the message's was), or one kept with a lead session's message.
/// A plan's steps then get it with `context=`, within that scope only. A labeled Microsoft 365
/// file keeps its label, and a scope that would share it beyond it is refused. Answers the topic
/// and its sharing.
pub(super) async fn save_topic(
    State(s): State<AppState>,
    Json(body): Json<SaveBody>,
) -> Result<Json<Value>, ApiError> {
    let scope = Scope::parse(&body.scope, &body.peers, &body.squads).map_err(refused)?;
    let profile = s.profile_now();
    let attached = match (&body.session, body.message, &body.name) {
        (None, None, None) => {
            if body.attachments.len() != 1 || !body.attachments.topics.is_empty() {
                return Err(bad_request(
                    "send the one document, Microsoft 365 file or link to save as a topic",
                ));
            }
            attachments::gather(&profile, &body.attachments)
                .await
                .map_err(refused)?
                .pop()
                .ok_or_else(|| internal("the attachment gave no text"))?
        }
        (Some(session), Some(message), Some(name)) if body.attachments.is_empty() => {
            super::develop::find_session(&s, session)?;
            crate::develop::Sessions::of(&profile)
                .images(session)
                .and_then(|store| store.attached(&message.to_string()))
                .map_err(internal)?
                .into_iter()
                .find(|attached| &attached.name == name)
                .ok_or_else(|| {
                    bad_request(format!(
                        "message {message} of this session has no attachment named {name}"
                    ))
                })?
        }
        _ => {
            return Err(bad_request(
                "send the attachment to save, or name a lead session's message and the \
                 attachment's name",
            ));
        }
    };
    let topic = body.topic.trim();
    let recipients = crate::plan::Recipients::of(&s.agent, &profile);
    let squads = s.squads.lock().unwrap().clone();
    let sharing = attachments::topic::save(
        &profile.knowledge(),
        &attached,
        topic,
        scope,
        body.replace,
        &recipients,
        &squads,
    )
    .map_err(refused)?;
    s.system(
        "info",
        format!(
            "Saved {} {} as knowledge topic {topic}: sharing scope {}",
            attached.source.named(),
            attached.name,
            sharing.scope
        ),
    );
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    Ok(Json(json!({ "topic": topic, "sharing": sharing })))
}
