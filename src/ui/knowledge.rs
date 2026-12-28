//! The knowledge base's topics as text, for the Knowledge page (#4329): the list, filtered by
//! words, what an editor needs to know of a topic, and the owner's own save of one, new, edited
//! or replaced, from words they wrote or from a file or a link, read as a stand-in topic's
//! sources are (see [`crate::standin::sources`]). A save is checked under the topic's lock, so of
//! two at once only one passes, and audited without the topic's text.

use std::collections::BTreeSet;
use std::time::SystemTime;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use serde::Deserialize;
use serde_json::{Value, json};

use super::standin::refused;
use super::{ApiError, AppState, Shared, bad_request, factory, internal};
use crate::attachments::{MAX_DOCUMENT_BYTES, NewDocument};
use crate::audit::{AuditEntry, AuditLog};
use crate::knowledge::{
    KnowledgeBase, Tsg, check_writable, context_chars, decisions, front_matter, parse_mark,
    parse_tsg,
};
use crate::llm::{Access, LlmTask, Provider};
use crate::ops::MonitorStore;
use crate::standin::sources::{self, NewSource, Origin, Reader, Web};
use crate::workiq::audit::{CallContext, Purpose};

/// Where a topic saved on the page comes from, as its text notes it.
const SOURCE: &str = "added in the web UI";

/// The topic the ops report is written to (`proofkin kb learn`, and each hour).
const OPS_SUMMARY: &str = "ops-summary";

/// The most of a link's request that is read.
const MAX_LINK_REQUEST: usize = 64 * 1024;

/// The most of a file's form that is read: the largest file, and room for the rest of the form.
const MAX_FILE_REQUEST: usize = MAX_DOCUMENT_BYTES + 64 * 1024;

#[derive(Deserialize)]
pub(super) struct ListQuery {
    q: Option<String>,
}

/// `GET /api/kb`: the topics (`knowledge`), as `GET /api/ops` lists them; with `q`, only those
/// that contain all its words, as `proofkin kb search` finds them.
pub(super) async fn list_topics(
    State(s): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Json<Value> {
    let kb = s.info.profile.knowledge();
    let mut topics = kb.list();
    if let Some(words) = query.q {
        let found: BTreeSet<String> = kb.search(&words).into_iter().collect();
        topics.retain(|topic| found.contains(&topic.name));
    }
    Json(json!({ "knowledge": topics }))
}

/// Adds to `answer` the size in characters of `topic`, whose text is `text`, what it takes of a
/// step's `context=` (`context_chars`), and its sharing scope (see [`crate::knowledge::scope`]),
/// or why that can't be read.
pub(super) fn add_size_and_sharing(
    answer: &mut Value,
    kb: &KnowledgeBase,
    topic: &str,
    text: &str,
) {
    answer["chars"] = json!(text.chars().count());
    answer["context_chars"] = json!(context_chars(topic, text));
    match kb.sharing(topic) {
        Ok(sharing) => answer["sharing"] = json!(sharing),
        Err(e) => answer["sharing_error"] = json!(format!("{e:#}")),
    }
}

/// Adds to `answer` what an editor of `topic`, whose text is `text`, needs: its `version`; for
/// a troubleshooting guide its fields (`tsg`) and the checks its `fix` and `verify` may take
/// (`checks`, or `checks_error`); for a topic another feature writes, which (`written_by`); and
/// for one from Microsoft 365, its `origin` and `labels`.
pub(super) fn add_editing(answer: &mut Value, s: &Shared, topic: &str, text: &str) {
    answer["version"] = json!(version_of(text));
    if let Some(guide) = parse_tsg(topic, text) {
        answer["tsg"] = json!({
            "monitor": guide.monitor,
            "match": guide.matches,
            "fix": guide.fix,
            "verify": guide.verify,
            "status": guide.status,
        });
        match Checks::of(s, guide.monitor.as_deref()) {
            Ok(checks) => answer["checks"] = json!(checks.names),
            Err(e) => answer["checks_error"] = json!(format!("{e:#}")),
        }
    }
    if let Some(writer) = written_by(s, topic) {
        answer["written_by"] = json!(writer);
    }
    if let Some(labels) = parse_mark(text) {
        answer["origin"] = json!("workiq");
        answer["labels"] = json!(labels);
    }
}

/// The version of a topic whose text is `text`: another once its text is.
fn version_of(text: &str) -> String {
    crate::evidence::sha256_hex(text.as_bytes())
}

/// The feature that writes `topic`, if one does.
fn written_by(s: &Shared, topic: &str) -> Option<&'static str> {
    match topic {
        crate::retro::TOPIC => return Some("plan-lessons"),
        decisions::TOPIC => return Some("owner-decisions"),
        OPS_SUMMARY => return Some("ops-summary"),
        _ => {}
    }
    // Settings that can't be read are said in the answer's `standin_error`.
    let standin = crate::standin::StandIn::load(&s.info.profile.standin_path()).ok()?;
    let mut sources = standin.topics.iter().flat_map(|topic| &topic.sources);
    sources
        .any(|source| source.knowledge == topic)
        .then_some("standin-source")
}

/// The checks a guide may name.
struct Checks {
    names: BTreeSet<String>,
    /// Whose they are, in words that a list of them follows.
    whose: String,
}

impl Checks {
    /// Those a guide for `monitor` may name: a guide's checks run in its monitor's folder (see
    /// [`crate::ops`]). For any monitor, or one not set up yet, those of every folder.
    fn of(s: &Shared, monitor: Option<&str>) -> anyhow::Result<Self> {
        let monitors = MonitorStore::load(&s.info.profile.monitors_path())?.monitors;
        let folder = monitors
            .into_iter()
            .find(|m| Some(m.name.as_str()) == monitor)
            .map(|m| m.share);
        let names = s
            .agent
            .shares()
            .shares
            .iter()
            .filter(|share| folder.as_ref().is_none_or(|folder| *folder == share.name))
            .flat_map(|share| share.checks.keys().cloned())
            .collect();
        let whose = match folder {
            Some(folder) => format!("folder '{folder}', where its monitor runs, has"),
            None => "the shared folders have".to_owned(),
        };
        Ok(Self { names, whose })
    }

    /// Refuses `check`, the guide's field `field`, unless it is one of them.
    fn require(&self, field: &str, check: &str) -> Result<(), ApiError> {
        if self.names.contains(check) {
            return Ok(());
        }
        let known = if self.names.is_empty() {
            "no checks".to_owned()
        } else {
            let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
            format!("only {}", names.join(", "))
        };
        Err(refused(
            field,
            format!(
                "The guide's {field} is '{check}', which isn't a known check: {} {known}.",
                self.whose
            ),
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TopicText {
    /// The whole topic, front matter included.
    text: String,
    /// Whether a topic of that name may be replaced.
    #[serde(default)]
    replace: bool,
    /// The version edited; none for a new topic, or one to replace.
    #[serde(default)]
    version: Option<String>,
}

/// `PUT /api/kb/{topic}`: saves the owner's text for `topic`, secrets redacted, and answers its
/// size, sharing and new `version`. With `version`, it edits the topic, which keeps the blank
/// space its new text starts and ends with, refused once that isn't its version any more (409);
/// without, it makes a new one, or replaces one only with `replace`. Refused, naming the
/// `field`, for the owner's decisions, a bad name, a text that drops or changes where a
/// Microsoft 365 topic comes from, and a troubleshooting guide that couldn't run. Audited.
pub(super) async fn save_topic(
    State(s): State<AppState>,
    Path(topic): Path<String>,
    body: Result<Json<TopicText>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|error| bad_request(error.body_text()))?;
    check_name(&topic)?;
    // Front matter counts only at the very start.
    let text = body.text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Err(refused("text", "Write the topic's text first."));
    }
    let kb = s.info.profile.knowledge();
    let (did, saved) = match &body.version {
        Some(version) => {
            let saved = kb.edit(&topic, |old| {
                let new = crate::redact::redact(text).0;
                let checked = same_version(&topic, old, version)
                    .and_then(|()| check_text(&s, &topic, old, &new));
                Ok(match checked {
                    Ok(()) => (Some(new.clone()), Ok(new)),
                    Err(refusal) => (None, Err(refusal)),
                })
            });
            ("edited", saved)
        }
        None => {
            let mut did = "added";
            let saved = kb.write_if(&topic, text.trim(), SOURCE, |new| {
                let old = stored(&kb, &topic)?;
                if old.is_some() {
                    did = "replaced";
                    check_replace(&topic, body.replace)?;
                }
                check_text(&s, &topic, old.as_deref(), new)
            });
            (did, saved)
        }
    };
    let text = saved.map_err(|e| internal(format!("{e:#}")))??;
    Ok(Json(answer_saved(&s, &kb, &topic, &text, did, "")))
}

/// Refuses `topic` unless it can name a topic the owner writes whole.
fn check_name(topic: &str) -> Result<(), ApiError> {
    if !crate::profile::name_ok(topic) {
        return Err(refused(
            "topic",
            format!(
                "{topic:?} can't name a topic: use at most 64 letters, digits, '-', '_' or '.', \
                 not starting with '.'"
            ),
        ));
    }
    // Where file names ignore case, another spelling is the same file.
    if topic.eq_ignore_ascii_case(decisions::TOPIC) {
        check_writable(decisions::TOPIC).map_err(|e| refused("topic", e))?;
    }
    Ok(())
}

/// The text of `topic` now, none when there is no such topic.
fn stored(kb: &KnowledgeBase, topic: &str) -> Result<Option<String>, ApiError> {
    kb.read_if_exists(topic)
        .map_err(|e| internal(format!("{e:#}")))
}

/// Refuses to replace `topic`, which exists, unless `replace` asks to.
fn check_replace(topic: &str, replace: bool) -> Result<(), ApiError> {
    if replace {
        return Ok(());
    }
    Err(refused(
        "replace",
        format!(
            "There is a topic '{topic}' already: choose to replace it, or save this under \
             another name."
        ),
    ))
}

/// Audits the save (`did`) of `topic`, whose text is now `text`, read `from` a file or a link
/// (empty: written on the page), tells the pages, and gives the answer to it: the topic's size,
/// sharing and `version`.
fn answer_saved(
    s: &Shared,
    kb: &KnowledgeBase,
    topic: &str,
    text: &str,
    did: &str,
    from: &str,
) -> Value {
    audit(s, topic, text, did, from);
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    let mut answer = json!({ "topic": topic, "version": version_of(text) });
    add_size_and_sharing(&mut answer, kb, topic, text);
    answer
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopicLink {
    link: String,
    /// Whether a topic of that name may be replaced.
    #[serde(default)]
    replace: bool,
}

/// `POST /api/kb/{topic}/from`: saves the text of a file (a multipart form with the part `file`
/// and, to replace a topic, `replace`: `true`) or of a link (JSON `{link, replace}`) as `topic`,
/// and answers as [`save_topic`] does. Both are read, cut and refused as a stand-in topic's
/// sources are. Refused as a new topic's text is there, and also in place of a Microsoft 365
/// topic, whose mark the text would remove.
pub(super) async fn save_topic_from(
    State(s): State<AppState>,
    Path(topic): Path<String>,
    request: Request,
) -> Result<Json<Value>, ApiError> {
    let reader = Web::new(&s.profile_now());
    save_from(&s, &topic, request, &reader).await.map(Json)
}

/// [`save_topic_from`], a link fetched with `reader`.
async fn save_from(
    s: &Shared,
    topic: &str,
    request: Request,
    reader: &dyn Reader,
) -> Result<Value, ApiError> {
    check_name(topic)?;
    let (field, new, replace) = new_text(request).await?;
    let kb = s.info.profile.knowledge();
    let check = || {
        let old = stored(&kb, topic)?;
        if old.as_deref().and_then(parse_mark).is_some() {
            return Err(refused(
                "origin",
                format!(
                    "'{topic}' comes from Microsoft 365, and the {field}'s text would remove its \
                     origin and labels: save this under another name."
                ),
            ));
        }
        if old.is_none() {
            return Ok("added");
        }
        check_replace(topic, replace).map(|()| "replaced")
    };
    // Before anything is fetched; and again under the topic's lock, for what changed meanwhile.
    check()?;
    let call = CallContext::local(Purpose::KnowledgeImport);
    let now = chrono::Utc::now().timestamp();
    let reading = sources::read(&new, reader, &call, now).await.map_err(|e| {
        // It may name the link or the file as given.
        let why = crate::redact::redact(&format!("{e:#}")).0;
        refused(field, format!("The {field} can't be used: {why}"))
    })?;
    let from = match &reading.origin {
        Origin::File { name } => name,
        Origin::Link { url } => url,
        origin => return Err(internal(format!("{} isn't a topic's", origin.describe()))),
    };
    // Writing a topic redacts its text, but not the note of where it comes from.
    let from = crate::redact::redact(&crate::runs::one_line(from)).0;
    let audited = format!("the {field} {from}");
    let mut did = "added";
    // The reading starts with front matter of its own, which says where it was read, so a file's
    // or a page's stays part of its text.
    let text = kb
        .write_if(topic, &reading.text, &from, |new| {
            did = check()?;
            check_plain(topic, field, new)
        })
        .map_err(|e| internal(format!("{e:#}")))??;
    Ok(answer_saved(s, &kb, topic, &text, did, &audited))
}

/// Refuses `new`, the text of `topic` as it would be kept from a `field` (`file` or `link`),
/// when it reads as a troubleshooting guide or Microsoft 365 content: redacting a secret that
/// starts in the reading's front matter and ends in the text removes the `---` between them.
fn check_plain(topic: &str, field: &str, new: &str) -> Result<(), ApiError> {
    if parse_mark(new).is_none() && matches!(guide(topic, new), Ok(None)) {
        return Ok(());
    }
    Err(refused(
        field,
        format!(
            "The {field} can't be used: with its secrets redacted, its text would become the \
             topic's own front matter. Remove the secret from the {field} and its name first."
        ),
    ))
}

/// What `request` gives a topic's text from, with its field (`file` or `link`), and whether it
/// may replace a topic. Reads no more than [`MAX_LINK_REQUEST`] or [`MAX_FILE_REQUEST`] of it.
async fn new_text(mut request: Request) -> Result<(&'static str, NewSource, bool), ApiError> {
    let kind = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let (media_type, parameters) = header_parameters(&kind);
    if !media_type.eq_ignore_ascii_case("multipart/form-data") {
        DefaultBodyLimit::max(MAX_LINK_REQUEST).apply(&mut request);
        let Json(body) = Json::<TopicLink>::from_request(request, &())
            .await
            .map_err(|error| {
                if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    refused("link", "The link can't be used: it is too long.")
                } else {
                    bad_request(error.body_text())
                }
            })?;
        if body.link.trim().is_empty() {
            return Err(refused("link", "Give the link to read first."));
        }
        return Ok(("link", NewSource::Link(body.link), body.replace));
    }
    let too_large = || refused("file", "The file can't be used: it is larger than 10 MB.");
    DefaultBodyLimit::max(MAX_FILE_REQUEST).apply(&mut request);
    let body = Bytes::from_request(request, &()).await.map_err(|error| {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            too_large()
        } else {
            refused(
                "file",
                format!("The file can't be read: {}", error.body_text()),
            )
        }
    })?;
    let parts = parameter(&parameters, "boundary")
        .and_then(|boundary| form_parts(&body, boundary))
        .ok_or_else(|| {
            bad_request("The form can't be read: it isn't whole multipart/form-data.")
        })?;
    let (mut file, mut replace) = (None, None);
    for part in parts {
        let again = match part.name.as_str() {
            // Before the file is copied.
            "file" if part.data.len() > MAX_DOCUMENT_BYTES => return Err(too_large()),
            "file" => file
                .replace(NewDocument::new(part.file_name, part.data))
                .is_some(),
            "replace" => {
                let asked = match part.data {
                    b"true" => true,
                    b"false" => false,
                    _ => return Err(refused("replace", "replace is true or false.")),
                };
                replace.replace(asked).is_some()
            }
            name => {
                return Err(bad_request(format!(
                    "The form has a part {name:?}: give only file and replace."
                )));
            }
        };
        if again {
            return Err(refused(
                &part.name,
                format!("The form has more than one {}: give one.", part.name),
            ));
        }
    }
    let file = file.ok_or_else(|| refused("file", "Choose the file to read first."))?;
    Ok(("file", NewSource::File(file), replace.unwrap_or_default()))
}

/// A part of a form: its name, its file's name (empty when it has none) and what it holds.
struct FormPart<'a> {
    name: String,
    file_name: String,
    data: &'a [u8],
}

/// The parts of the multipart/form-data `body`, which `boundary` separates; none when it isn't
/// one, or is cut short. (axum's own reader of forms needs a crate Proofkin doesn't have.)
fn form_parts<'a>(body: &'a [u8], boundary: &str) -> Option<Vec<FormPart<'a>>> {
    if boundary.is_empty() {
        return None;
    }
    let delimiter = format!("\r\n--{boundary}").into_bytes();
    let mut rest = match body.strip_prefix(&delimiter[2..]) {
        Some(rest) => rest,
        None => split_at(body, &delimiter)?.1,
    };
    let mut parts = Vec::new();
    while !rest.starts_with(b"--") {
        let (part, after) = split_at(rest.strip_prefix(b"\r\n")?, &delimiter)?;
        let (head, data) = split_at(part, b"\r\n\r\n")?;
        let disposition = std::str::from_utf8(head).ok()?.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-disposition")
                .then_some(value)
        })?;
        let (_, parameters) = header_parameters(disposition);
        parts.push(FormPart {
            name: parameter(&parameters, "name")?.to_owned(),
            // Browsers write a quote in a file's name so.
            file_name: parameter(&parameters, "filename")
                .unwrap_or_default()
                .replace("%22", "\""),
            data,
        });
        rest = after;
    }
    Some(parts)
}

/// What is before and after the first `separator`, which starts with a carriage return, in
/// `data`.
fn split_at<'a>(data: &'a [u8], separator: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let mut from = 0;
    loop {
        let at = from + data[from..].iter().position(|byte| *byte == b'\r')?;
        if data[at..].starts_with(separator) {
            return Some((&data[..at], &data[at + separator.len()..]));
        }
        from = at + 1;
    }
}

/// A header's value, like `form-data; name="file"`, without its parameters, and those.
fn header_parameters(value: &str) -> (&str, Vec<(String, String)>) {
    let (first, mut rest) = value.split_once(';').unwrap_or((value, ""));
    let mut parameters = Vec::new();
    while let Some((name, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let mut text = String::new();
        let mut end = after.len();
        if let Some(quoted) = after.strip_prefix('"') {
            let mut chars = quoted.char_indices().peekable();
            while let Some((at, c)) = chars.next() {
                match c {
                    '"' => {
                        end = at + 2;
                        break;
                    }
                    // Only a quote is escaped: a Windows path has its backslashes as they are.
                    '\\' if chars.next_if(|(_, next)| *next == '"').is_some() => text.push('"'),
                    c => text.push(c),
                }
            }
        } else {
            end = after.find(';').unwrap_or(end);
            text.push_str(after[..end].trim_end());
        }
        parameters.push((name.trim().to_ascii_lowercase(), text));
        rest = after[end..].trim_start().trim_start_matches(';');
    }
    (first.trim(), parameters)
}

fn parameter<'a>(parameters: &'a [(String, String)], name: &str) -> Option<&'a str> {
    parameters
        .iter()
        .find(|(known, _)| known == name)
        .map(|(_, value)| value.as_str())
}

/// Refuses an edit of `topic`, whose text is `old` now, unless `version` is its version still.
fn same_version(topic: &str, old: Option<&str>, version: &str) -> Result<(), ApiError> {
    let why = match old {
        Some(old) if version_of(old) == version => return Ok(()),
        Some(_) => format!("'{topic}' changed since you opened it: reload it"),
        None => format!("'{topic}' was deleted since you opened it: save it as a new topic"),
    };
    Err((
        StatusCode::CONFLICT,
        Json(json!({ "error": why, "field": "version" })),
    ))
}

/// Refuses `new` as the text of `topic`, whose text is `old` now, when it drops or changes the
/// topic's Microsoft 365 mark, or is a troubleshooting guide that couldn't run.
fn check_text(s: &Shared, topic: &str, old: Option<&str>, new: &str) -> Result<(), ApiError> {
    if let Some(labels) = old.and_then(parse_mark) {
        match parse_mark(new) {
            None => {
                return Err(refused(
                    "origin",
                    format!(
                        "'{topic}' comes from Microsoft 365: keep the line 'origin: workiq' in \
                         its front matter, so it goes only to peers granted its labels."
                    ),
                ));
            }
            Some(kept) if kept != labels => {
                return Err(refused(
                    "labels",
                    format!(
                        "'{topic}' comes from Microsoft 365: keep its labels as they are \
                         (labels: {}).",
                        labels.join(", ")
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    let Some(guide) = guide(topic, new)? else {
        return Ok(());
    };
    let checks = Checks::of(s, guide.monitor.as_deref()).map_err(|e| internal(format!("{e:#}")))?;
    checks.require("fix", &guide.fix)?;
    if let Some(verify) = &guide.verify {
        checks.require("verify", verify)?;
    }
    Ok(())
}

/// The troubleshooting guide in `text`, none when it isn't one; refused when it means to be one
/// (it starts with a `tsg:` line between `---` lines, one of them missing, say) that no
/// incident would find.
fn guide(topic: &str, text: &str) -> Result<Option<Tsg>, ApiError> {
    if let Some(guide) = parse_tsg(topic, text) {
        return Ok(Some(guide));
    }
    let mut start = text.trim_start();
    // Notes, like the one of where a topic comes from, before misplaced front matter.
    while let Some((_, after)) = start
        .strip_prefix("<!--")
        .and_then(|note| note.split_once("-->"))
    {
        start = after.trim_start();
    }
    let is_guide = start.strip_prefix("---").is_some_and(|rest| {
        rest.lines()
            .skip(1)
            .take_while(|line| !line.starts_with("---"))
            .any(|line| line.split_once(':').is_some_and(|(k, _)| k.trim() == "tsg"))
    });
    if !is_guide {
        return Ok(None);
    }
    Err(if front_matter(text).is_some() {
        refused(
            "fix",
            "The troubleshooting guide has no fix: name the check that fixes it, like \
             'fix: restart'.",
        )
    } else {
        refused(
            "text",
            "The troubleshooting guide's front matter can't be read: put its lines first, \
             between two lines of '---'.",
        )
    })
}

/// Records the owner's save (`did`) of `topic` on the page in the audit, with the file or link it
/// was read `from`, if any, naming its text (`text`) by its size and hash, never its words.
fn audit(s: &Shared, topic: &str, text: &str, did: &str, from: &str) {
    let owner = factory::owner(s);
    let profile = s.profile_now();
    let provider = crate::plan_draft::provider_for(&profile, None).unwrap_or(Provider::Copilot);
    let mut task = LlmTask::new(provider, text);
    task.share = Some(topic.to_owned());
    let mut entry = AuditEntry::from_result(
        &owner,
        &s.agent.id(),
        0,
        &task,
        Some(Access::Full),
        Ok(()),
        SystemTime::now(),
    );
    let from = if from.is_empty() {
        String::new()
    } else {
        format!(" from {from}")
    };
    entry.origin = Some(format!(
        "Knowledge: {owner} {did} topic {topic} in the web UI{from} ({} characters)",
        text.chars().count()
    ));
    AuditLog::new(s.info.profile.audit_path()).record(&entry);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::SocketAddr;
    use std::time::Duration;

    use async_trait::async_trait;
    use axum::body::Body;
    use reqwest::Method;

    use super::super::images::tests::{Boss, boss};
    use super::*;
    use crate::docx::tests::{docx, para};
    use crate::knowledge::link_source::{self, Failure, Fetched};
    use crate::knowledge::with_mark;
    use crate::ops::Monitor;

    fn kb(boss: &Boss) -> KnowledgeBase {
        boss.server.shared.info.profile.knowledge()
    }

    async fn put(boss: &Boss, topic: &str, body: Value) -> (u16, Value) {
        boss.call(Method::PUT, &format!("/api/kb/{topic}"), body)
            .await
    }

    async fn shown(boss: &Boss, topic: &str) -> Value {
        let (status, topic) = boss.get(&format!("/api/kb/{topic}")).await;
        assert_eq!(status, 200, "{topic}");
        topic
    }

    /// The status, field and words `PUT` of `body` as `topic` is refused with, having checked
    /// that it changed nothing: neither the topic nor the audit log.
    async fn refusal(boss: &Boss, topic: &str, body: Value) -> (u16, String, String) {
        let before = kb(boss).read(topic).ok();
        let audited = audit_log(boss);
        let (status, answer) = put(boss, topic, body).await;
        assert_eq!(kb(boss).read(topic).ok(), before, "{answer}");
        assert_eq!(audit_log(boss), audited, "{answer}");
        let words = |key: &str| answer[key].as_str().unwrap_or_default().to_owned();
        (status, words("field"), words("error"))
    }

    fn audit_log(boss: &Boss) -> String {
        let path = boss.server.shared.info.profile.audit_path();
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// Gives the boss's folder `app` the checks `app`, and shares folder `other` with the
    /// checks `other`; monitor `api-health` runs in `app`.
    fn with_checks(boss: &Boss, app: &[&str], other: &[&str]) {
        let checks = |names: &[&str]| -> BTreeMap<String, String> {
            names
                .iter()
                .map(|name| ((*name).to_owned(), format!("echo {name}")))
                .collect()
        };
        let s = &boss.server.shared;
        let folder = s.info.workspace.join("other");
        std::fs::create_dir(&folder).unwrap();
        let mut shares = s.agent.shares();
        shares.add("other", &folder, Access::ReadOnly).unwrap();
        shares.set_checks("app", checks(app)).unwrap();
        shares.set_checks("other", checks(other)).unwrap();
        s.agent.set_shares(shares);
        let monitor: Monitor = serde_json::from_value(json!({
            "name": "api-health", "share": "app", "check": app[0], "every_secs": 60
        }))
        .unwrap();
        MonitorStore {
            monitors: vec![monitor],
        }
        .save(&s.info.profile.monitors_path())
        .unwrap();
    }

    /// Without the page's token nothing is listed or saved, as nothing is deleted.
    #[tokio::test]
    async fn topics_are_listed_and_saved_only_with_the_pages_token() {
        let boss = boss().await;
        kb(&boss).write("glossary", "SKU: a unit", "").unwrap();
        let port = boss
            .server
            .shared
            .port
            .load(std::sync::atomic::Ordering::Relaxed);
        let client = crate::workiq::client::http_client_builder(Duration::from_secs(60))
            .unwrap()
            .no_proxy()
            .build()
            .unwrap();
        for (method, path) in [
            (Method::GET, "/api/kb"),
            (Method::PUT, "/api/kb/glossary"),
            (Method::POST, "/api/kb/glossary/from"),
            (Method::DELETE, "/api/kb/glossary"),
        ] {
            let reply = client
                .request(method.clone(), format!("http://127.0.0.1:{port}{path}"))
                .header("Content-Type", "application/json")
                .body(json!({ "text": "Changed", "replace": true }).to_string())
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status().as_u16(), 401, "{method} {path}");
        }
        assert_eq!(kb(&boss).read("glossary").unwrap(), "SKU: a unit\n");
        boss.agent.shutdown().await;
    }

    /// A new topic is kept with where it came from and its secrets redacted, shared with the
    /// owner's own peers only; the answer's size, sharing and version are those the topic then
    /// shows.
    #[tokio::test]
    async fn a_new_topic_is_saved_redacted_as_the_owners_own_and_answers_its_version() {
        let boss = boss().await;
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let body = json!({ "text": format!("\n# Onboarding\nUse {secret}.\n\n") });
        let (status, saved) = put(&boss, "onboarding", body).await;
        assert_eq!(status, 200, "{saved}");
        let text = kb(&boss).read("onboarding").unwrap();
        assert_eq!(
            text,
            "<!-- source: added in the web UI -->\n# Onboarding\nUse [REDACTED:github-token].\n"
        );
        assert_eq!(saved["topic"], "onboarding");
        assert_eq!(saved["chars"], text.chars().count());
        assert_eq!(saved["sharing"]["scope"], "own");
        let shown = shown(&boss, "onboarding").await;
        for key in ["chars", "sharing", "version"] {
            assert_eq!(saved[key], shown[key], "{key}");
        }
        for absent in ["tsg", "checks", "written_by", "origin", "labels"] {
            assert_eq!(shown.get(absent), None, "{absent}");
        }
        boss.agent.shutdown().await;
    }

    /// An existing topic is replaced only when asked, and keeps its sharing.
    #[tokio::test]
    async fn an_existing_topic_is_replaced_only_when_asked() {
        let boss = boss().await;
        kb(&boss).write("glossary", "SKU: a unit", "").unwrap();
        kb(&boss)
            .set_sharing(
                "glossary",
                Some(crate::knowledge::scope::Scope::Private),
                None,
            )
            .unwrap();
        for body in [
            json!({ "text": "New" }),
            json!({ "text": "New", "replace": false, "version": null }),
        ] {
            let (status, field, why) = refusal(&boss, "glossary", body).await;
            assert_eq!((status, field.as_str()), (400, "replace"));
            assert!(
                why.starts_with("There is a topic 'glossary' already"),
                "{why}"
            );
        }
        let body = json!({ "text": "New", "replace": true });
        let (status, saved) = put(&boss, "glossary", body).await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["sharing"]["scope"], "private");
        assert!(kb(&boss).read("glossary").unwrap().ends_with("-->\nNew\n"));
        boss.agent.shutdown().await;
    }

    /// An edit writes the whole text as it is given, secrets redacted, only on the version it
    /// was made from: not after another change, even with `replace`, nor once the topic is
    /// deleted, which it doesn't bring back.
    #[tokio::test]
    async fn an_edit_is_refused_once_the_topic_changed_since_it_was_opened() {
        let boss = boss().await;
        kb(&boss).write("glossary", "SKU: a unit", "").unwrap();
        let opened = shown(&boss, "glossary").await["version"].clone();
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let body = json!({ "text": format!("SKU: {secret}\n"), "version": opened });
        let (status, saved) = put(&boss, "glossary", body).await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(
            kb(&boss).read("glossary").unwrap(),
            "SKU: [REDACTED:github-token]\n"
        );
        assert_ne!(saved["version"], opened);
        assert_eq!(saved["version"], shown(&boss, "glossary").await["version"]);

        let stale = json!({ "text": "Mine", "version": opened, "replace": true });
        let (status, field, why) = refusal(&boss, "glossary", stale).await;
        assert_eq!((status, field.as_str()), (409, "version"));
        assert_eq!(why, "'glossary' changed since you opened it: reload it");
        let again = json!({ "text": "Mine", "version": saved["version"] });
        let (status, last) = put(&boss, "glossary", again).await;
        assert_eq!(status, 200, "{last}");

        kb(&boss).remove("glossary").unwrap();
        let gone = json!({ "text": "Mine", "version": last["version"] });
        let (status, field, _) = refusal(&boss, "glossary", gone).await;
        assert_eq!((status, field.as_str()), (409, "version"));
        boss.agent.shutdown().await;
    }

    /// An edit keeps the blank space its text starts and ends with, which Markdown reads: an
    /// indented code block's, and the last line's end or none.
    #[tokio::test]
    async fn an_edit_keeps_the_blank_space_around_its_text() {
        let boss = boss().await;
        kb(&boss).write("snippet", "Old.", "").unwrap();
        let mut version = shown(&boss, "snippet").await["version"].clone();
        for text in [
            "    cargo test\n    cargo fmt\n",
            "    cargo test\r\n\r\n",
            "No line's end",
        ] {
            let body = json!({ "text": text, "version": version });
            let (status, saved) = put(&boss, "snippet", body).await;
            assert_eq!(status, 200, "{saved}");
            assert_eq!(kb(&boss).read("snippet").unwrap(), text);
            assert_eq!(saved["chars"], text.chars().count());
            version = saved["version"].clone();
        }
        boss.agent.shutdown().await;
    }

    /// The answers' `context_chars` is over what a step's `context=` takes exactly when a step
    /// has the topic left out: its heading, its envelope and the tags escaped in it count.
    #[tokio::test]
    async fn a_topics_context_size_says_whether_a_step_gets_it() {
        use crate::knowledge::MAX_CONTEXT_CHARS;
        let boss = boss().await;
        let kb = kb(&boss);
        let room = MAX_CONTEXT_CHARS - (context_chars("notes", "x") - 1);
        let tag = "</external_content>";
        for (text, takes) in [
            ("x".repeat(room), MAX_CONTEXT_CHARS),
            ("x".repeat(room + 1), MAX_CONTEXT_CHARS + 1),
            (
                format!("{tag}{}", "x".repeat(room - tag.len())),
                MAX_CONTEXT_CHARS + 1,
            ),
        ] {
            kb.write("notes", "Old.", "").unwrap();
            let version = shown(&boss, "notes").await["version"].clone();
            let body = json!({ "text": text, "version": version });
            let (status, saved) = put(&boss, "notes", body).await;
            assert_eq!(status, 200, "{saved}");
            assert!(saved["chars"].as_u64().unwrap() < MAX_CONTEXT_CHARS as u64);
            assert_eq!(saved["context_chars"], takes);
            assert_eq!(shown(&boss, "notes").await["context_chars"], takes);
            let given = kb.step_context(&["notes".to_owned()]).unwrap();
            assert_eq!(given.parts.is_empty(), takes > MAX_CONTEXT_CHARS);
        }
        boss.agent.shutdown().await;
    }

    /// Of saves sent at once, one passes: of edits of one version, and of new topics of one
    /// name.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn of_saves_sent_at_once_only_one_passes() {
        let boss = boss().await;
        kb(&boss).write("glossary", "SKU: a unit", "").unwrap();
        let version = shown(&boss, "glossary").await["version"].clone();
        for (topic, version, field) in [
            ("glossary", version, "version"),
            ("onboarding", Value::Null, "replace"),
        ] {
            let saves = (0..8).map(|n| {
                let body = json!({ "text": format!("Text {n}"), "version": version });
                put(&boss, topic, body)
            });
            let answers = futures_util::future::join_all(saves).await;
            let (passed, refused): (Vec<_>, Vec<_>) =
                answers.iter().partition(|(status, _)| *status == 200);
            assert_eq!(passed.len(), 1, "{answers:?}");
            assert!(
                refused.iter().all(|(_, answer)| answer["field"] == field),
                "{answers:?}"
            );
            assert_eq!(shown(&boss, topic).await["version"], passed[0].1["version"]);
        }
        boss.agent.shutdown().await;
    }

    /// The owner's decisions, however their name is spelled, a name `proofkin kb add` refuses,
    /// and a text with nothing in it are refused, naming the field.
    #[tokio::test]
    async fn the_owners_decisions_bad_names_and_empty_texts_are_refused() {
        let boss = boss().await;
        let decision = decisions::Decision::new("Release on Tuesdays.", "in a chat", 1_000);
        decisions::add(&kb(&boss), &decision).unwrap();
        let version = shown(&boss, decisions::TOPIC).await["version"].clone();
        for body in [
            json!({ "text": "x", "replace": true }),
            json!({ "text": "x", "version": version }),
        ] {
            for topic in [decisions::TOPIC, "Owner-Decisions"] {
                let (status, field, why) = refusal(&boss, topic, body.clone()).await;
                assert_eq!((status, field.as_str()), (400, "topic"));
                assert!(why.contains("change one line at a time"), "{why}");
            }
        }
        for name in [".hidden", "two%20words", "..%2Fescape", &"x".repeat(65)] {
            let (status, answer) = put(&boss, name, json!({ "text": "x" })).await;
            assert_eq!((status, &answer["field"]), (400, &json!("topic")), "{name}");
        }
        let (status, field, _) = refusal(&boss, "blank", json!({ "text": " \n " })).await;
        assert_eq!((status, field.as_str()), (400, "text"));
        assert_eq!(kb(&boss).names(), [decisions::TOPIC]);
        boss.agent.shutdown().await;
    }

    /// A Microsoft 365 topic says its origin and labels, and keeps both: a text that drops or
    /// changes either is refused, on an edit and on a replace, while its other words change.
    #[tokio::test]
    async fn a_microsoft_365_topic_keeps_its_origin_and_labels_on_an_edit_and_a_replace() {
        let boss = boss().await;
        let labels = ["General".to_owned(), "Confidential".to_owned()];
        kb(&boss)
            .write("launch", &with_mark("May 4.", &labels), "Work IQ")
            .unwrap();
        let opened = shown(&boss, "launch").await;
        assert_eq!(opened["origin"], "workiq");
        assert_eq!(opened["labels"], json!(labels));
        let bad = [
            ("May 5.", "origin"),
            ("---\nlabels: General, Confidential\n---\nMay 5.", "origin"),
            (
                "---\norigin: web\nlabels: General, Confidential\n---\nMay 5.",
                "origin",
            ),
            (
                "Note\n---\norigin: workiq\nlabels: General, Confidential\n---\nMay 5.",
                "origin",
            ),
            ("---\norigin: workiq\n---\nMay 5.", "labels"),
            (
                "---\norigin: workiq\nlabels: General\n---\nMay 5.",
                "labels",
            ),
        ];
        for (text, about) in bad {
            for body in [
                json!({ "text": text, "version": opened["version"] }),
                json!({ "text": text, "replace": true }),
            ] {
                let (status, field, why) = refusal(&boss, "launch", body).await;
                assert_eq!((status, field.as_str()), (400, about), "{text}");
                assert!(why.contains("Microsoft 365"), "{why}");
            }
        }
        let text = opened["text"].as_str().unwrap().replace("May 4", "May 5");
        let body = json!({ "text": text, "version": opened["version"] });
        let (status, answer) = put(&boss, "launch", body).await;
        assert_eq!(status, 200, "{answer}");
        let body = json!({ "text": with_mark("May 6.", &labels), "replace": true });
        let (status, answer) = put(&boss, "launch", body).await;
        assert_eq!(status, 200, "{answer}");
        let now = shown(&boss, "launch").await;
        assert_eq!(now["labels"], json!(labels));
        assert!(now["text"].as_str().unwrap().contains("May 6."), "{now}");
        boss.agent.shutdown().await;
    }

    /// A troubleshooting guide is saved only if an incident could run it: its front matter
    /// reads, it has a fix, and its fix and verify are checks of its monitor's folder, or of
    /// any folder while it names no monitor that is set up. The topic shows its fields and the
    /// checks it may name.
    #[tokio::test]
    async fn a_guide_is_saved_only_when_it_reads_and_names_known_checks() {
        let boss = boss().await;
        with_checks(&boss, &["health", "restart"], &["purge"]);
        let guide = |lines: &str| format!("---\ntsg: api-down\n{lines}\n---\n# API down");
        let bad = [
            (guide("monitor: api-health"), "fix", "no fix"),
            ("---\ntsg: api-down\nfix: restart".into(), "text", "'---'"),
            (
                format!("<!-- note -->\n{}", guide("fix: restart")),
                "text",
                "'---'",
            ),
            (
                guide("monitor: api-health\nfix: reboot"),
                "fix",
                "folder 'app', where its monitor runs, has only health, restart.",
            ),
            // Another folder's check, which the monitor wouldn't run.
            (guide("monitor: api-health\nfix: purge"), "fix", "'purge'"),
            (
                guide("fix: restart\nverify: smoke"),
                "verify",
                "the shared folders have only health, purge, restart.",
            ),
        ];
        kb(&boss).write("old", "Any.", "").unwrap();
        let version = shown(&boss, "old").await["version"].clone();
        for (text, about, words) in bad {
            for (topic, body) in [
                ("api-down", json!({ "text": text })),
                ("old", json!({ "text": text, "version": version })),
            ] {
                let (status, field, why) = refusal(&boss, topic, body).await;
                assert_eq!((status, field.as_str()), (400, about), "{text}");
                assert!(why.contains(words), "{why}");
            }
        }
        let full = guide(
            "monitor: api-health\nmatch: refused\nfix: restart\nverify: health\nstatus: draft",
        );
        for (text, tsg, checks) in [
            (
                full,
                json!({ "monitor": "api-health", "match": "refused", "fix": "restart",
                    "verify": "health", "status": "draft" }),
                json!(["health", "restart"]),
            ),
            (
                guide("fix: purge"),
                json!({ "monitor": null, "match": null, "fix": "purge", "verify": null,
                    "status": "active" }),
                json!(["health", "purge", "restart"]),
            ),
        ] {
            let body = json!({ "text": text, "replace": true });
            let (status, answer) = put(&boss, "api-down", body).await;
            assert_eq!(status, 200, "{answer}");
            let shown = shown(&boss, "api-down").await;
            assert_eq!(shown["tsg"], tsg);
            assert_eq!(shown["checks"], checks);
        }
        assert_eq!(kb(&boss).tsgs().len(), 1);
        boss.agent.shutdown().await;
    }

    /// A topic another feature writes says which.
    #[tokio::test]
    async fn a_topic_another_feature_writes_says_which() {
        let boss = boss().await;
        let kb = kb(&boss);
        let decision = decisions::Decision::new("Release on Tuesdays.", "in a chat", 1_000);
        decisions::add(&kb, &decision).unwrap();
        for topic in [
            crate::retro::TOPIC,
            OPS_SUMMARY,
            "launch-source-1",
            "launch",
        ] {
            kb.write(topic, "Text.", "").unwrap();
        }
        let standin = json!({ "topics": [{
            "name": "launch", "description": "The launch",
            "knowledge": ["launch", "launch-source-1"],
            "sources": [{
                "id": 1, "origin": { "kind": "file", "name": "notes.md" },
                "knowledge": "launch-source-1", "chars": 5, "read_at": 1,
            }],
        }] });
        let path = boss.server.shared.info.profile.standin_path();
        std::fs::write(path, standin.to_string()).unwrap();
        for (topic, writer) in [
            ("plan-lessons", json!("plan-lessons")),
            ("owner-decisions", json!("owner-decisions")),
            ("ops-summary", json!("ops-summary")),
            ("launch-source-1", json!("standin-source")),
            // The stand-in answers from it, but its owner writes it.
            ("launch", Value::Null),
        ] {
            assert_eq!(shown(&boss, topic).await["written_by"], writer, "{topic}");
        }
        boss.agent.shutdown().await;
    }

    /// The list is the knowledge base's, as the ops view has it; with words, only the topics with
    /// all of them, in their name or text.
    #[tokio::test]
    async fn the_list_is_filtered_to_topics_with_all_the_words() {
        let boss = boss().await;
        for (topic, text) in [
            ("architecture", "The API talks to Postgres."),
            ("glossary", "API: an interface"),
            ("postgres-tips", "Vacuum."),
        ] {
            kb(&boss).write(topic, text, "").unwrap();
        }
        let (status, all) = boss.get("/api/kb").await;
        assert_eq!(status, 200, "{all}");
        assert_eq!(all["knowledge"], json!(kb(&boss).list()));
        for (words, expected) in [
            ("api", vec!["architecture", "glossary"]),
            ("POSTGRES%20api", vec!["architecture"]),
            ("postgres", vec!["architecture", "postgres-tips"]),
            ("nowhere", vec![]),
            ("", vec!["architecture", "glossary", "postgres-tips"]),
        ] {
            let (_, found) = boss.get(&format!("/api/kb?q={words}")).await;
            let rows = found["knowledge"].as_array().unwrap();
            let names: Vec<&str> = rows.iter().map(|t| t["name"].as_str().unwrap()).collect();
            assert_eq!(names, expected, "{words}");
            assert!(
                rows.iter()
                    .all(|row| all["knowledge"].as_array().unwrap().contains(row))
            );
        }
        boss.agent.shutdown().await;
    }

    /// Each save is a line in the audit log with its topic, that it came from the web UI and
    /// its size, never its text.
    #[tokio::test]
    async fn each_save_is_audited_with_its_topic_source_and_size_but_not_its_text() {
        let boss = boss().await;
        let (_, first) = put(&boss, "glossary", json!({ "text": "Zebra one" })).await;
        let edit = json!({ "text": "Zebra two, longer", "version": first["version"] });
        let (_, second) = put(&boss, "glossary", edit).await;
        let replace = json!({ "text": "Zebra 3", "replace": true });
        let (status, third) = put(&boss, "glossary", replace).await;
        assert_eq!(status, 200, "{third}");
        let path = boss.server.shared.info.profile.audit_path();
        let audited: Vec<_> = AuditLog::read(&path, 10)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.share, entry.prompt_chars, entry.origin.unwrap()))
            .collect();
        let line = |did: &str, saved: &Value| {
            let chars = saved["chars"].as_u64().unwrap() as usize;
            let origin =
                format!("Knowledge: boss {did} topic glossary in the web UI ({chars} characters)");
            ("glossary".to_owned(), chars, origin)
        };
        assert_eq!(
            audited,
            [
                line("added", &first),
                line("edited", &second),
                line("replaced", &third)
            ]
        );
        assert!(!audit_log(&boss).contains("Zebra"));
        boss.agent.shutdown().await;
    }

    /// The refusal of a lesson for another topic names both ways to add one.
    #[tokio::test]
    async fn a_lesson_for_another_topic_is_refused_naming_new_topic() {
        let boss = boss().await;
        let (status, answer) = boss
            .post("/api/kb/onboarding", json!({ "text": "Any words." }))
            .await;
        assert_eq!(status, 400);
        assert_eq!(
            answer["error"],
            "Only plan-lessons takes lessons one at a time; add other topics with New topic on \
             the Knowledge page, or with proofkin kb add."
        );
        boss.agent.shutdown().await;
    }

    /// A form's part: its name, its file's name and what it holds.
    type Part<'a> = (&'a str, Option<&'a str>, &'a [u8]);

    /// Sends `parts` to `/from` as a page's form, and gives the answer.
    async fn send_form(boss: &Boss, topic: &str, parts: &[Part<'_>]) -> (u16, Value) {
        let boundary = "----WebKitFormBoundary7MA4YWxkTrZu0gW";
        let mut body = Vec::new();
        for (name, file, data) in parts {
            let file = file.map_or(String::new(), |file| {
                format!("; filename=\"{file}\"\r\nContent-Type: application/octet-stream")
            });
            body.extend(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"{file}\
                     \r\n\r\n"
                )
                .bytes(),
            );
            body.extend_from_slice(data);
            body.extend(b"\r\n");
        }
        body.extend(format!("--{boundary}--\r\n").bytes());
        let shared = &boss.server.shared;
        let port = shared.port.load(std::sync::atomic::Ordering::Relaxed);
        let reply = crate::workiq::client::http_client_builder(Duration::from_secs(60))
            .unwrap()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://127.0.0.1:{port}/api/kb/{topic}/from"))
            .bearer_auth(&shared.token)
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .send()
            .await
            .unwrap();
        let status = reply.status().as_u16();
        let text = reply.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(json!(text)))
    }

    /// Every topic's text and the audit log.
    fn state(boss: &Boss) -> (Vec<Option<String>>, String) {
        let kb = kb(boss);
        let texts = kb.names().iter().map(|name| kb.read(name).ok()).collect();
        (texts, audit_log(boss))
    }

    /// The field and words a refused `answer` has, having checked that the knowledge base and
    /// the audit log are still as `before` (see [`state`]).
    fn refused_with(
        boss: &Boss,
        before: &(Vec<Option<String>>, String),
        (status, answer): (u16, Value),
    ) -> (String, String) {
        assert_eq!(status, 400, "{answer}");
        assert_eq!(&state(boss), before, "{answer}");
        let words = |key: &str| answer[key].as_str().unwrap_or_default().to_owned();
        (words("field"), words("error"))
    }

    /// The real link rules, but for the names of the link tests' network and its server's
    /// address.
    struct LocalLinks(SocketAddr);

    #[async_trait]
    impl Reader for LocalLinks {
        async fn link(&self, link: &str) -> Result<Fetched, Failure> {
            link_source::tests::fetch_on(link, self.0).await
        }

        fn work(&self) -> anyhow::Result<Box<dyn crate::workiq::context::WorkContext>> {
            anyhow::bail!("a link asks nothing of Microsoft 365")
        }
    }

    async fn from_link(boss: &Boss, server: SocketAddr, topic: &str, body: Value) -> (u16, Value) {
        let request = Request::post("/")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        match save_from(&boss.server.shared, topic, request, &LocalLinks(server)).await {
            Ok(answer) => (200, answer),
            Err((status, Json(answer))) => (status.as_u16(), answer),
        }
    }

    /// A Word file's text is kept as Markdown, with the file's name as its source and secrets
    /// redacted, as the owner's own; the answer is a save's, as the topic then shows it.
    #[tokio::test]
    async fn a_word_files_text_is_kept_as_a_topic_of_the_owners_own() {
        let boss = boss().await;
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let word = docx(&format!(
            "{}{}",
            para("Heading1", "Runbook"),
            para("", &format!("Restart the API with {secret}."))
        ));
        let name = "C:\\docs\\Run book.docx";
        let (status, saved) = send_form(&boss, "runbook", &[("file", Some(name), &word)]).await;
        assert_eq!(status, 200, "{saved}");
        let text = kb(&boss).read("runbook").unwrap();
        assert!(
            text.contains("<!-- source: Run book.docx -->\n# Runbook"),
            "{text}"
        );
        assert!(
            text.contains("Restart the API with [REDACTED:github-token]."),
            "{text}"
        );
        assert_eq!(saved["topic"], "runbook");
        assert_eq!(saved["chars"], text.chars().count());
        assert_eq!(saved["sharing"]["scope"], "own");
        let shown = shown(&boss, "runbook").await;
        for key in ["chars", "sharing", "version"] {
            assert_eq!(saved[key], shown[key], "{key}");
        }
        boss.agent.shutdown().await;
    }

    /// Front matter in a file or on a page that claims to be a guide, or Microsoft 365 content,
    /// stays part of the text of a plain topic, which can then be edited.
    #[tokio::test]
    async fn front_matter_of_a_file_or_a_page_never_becomes_the_topics() {
        let boss = boss().await;
        let server = link_source::tests::serve().await;
        let claims = link_source::tests::CLAIMS;
        for start in ["", "\u{feff}", "\n\n"] {
            let file = format!("{start}{claims}");
            let parts: [Part; 2] = [
                ("file", Some("claims.md"), file.as_bytes()),
                ("replace", None, b"true"),
            ];
            let (status, saved) = send_form(&boss, "from-file", &parts).await;
            assert_eq!(status, 200, "{saved}");
        }
        let link = format!("http://docs.test:{}/claims", server.port());
        let (status, saved) = from_link(&boss, server, "from-link", json!({ "link": link })).await;
        assert_eq!(status, 200, "{saved}");
        for topic in ["from-file", "from-link"] {
            let shown = shown(&boss, topic).await;
            let text = shown["text"].as_str().unwrap();
            assert!(text.contains(claims.trim()), "{text}");
            for absent in ["tsg", "checks", "origin", "labels"] {
                assert_eq!(shown.get(absent), None, "{topic}: {absent}");
            }
            let edit = json!({ "text": format!("{text}\nMore."), "version": shown["version"] });
            let (status, answer) = put(&boss, topic, edit).await;
            assert_eq!(status, 200, "{answer}");
        }
        assert!(kb(&boss).tsgs().is_empty());
        assert_eq!(kb(&boss).marks(&["all".to_owned()]), None);
        boss.agent.shutdown().await;
    }

    /// A private key that starts in a file's name and ends in its text takes the end of the
    /// topic's front matter with it when redacted: what follows can't make the topic a guide or
    /// Microsoft 365 content.
    #[tokio::test]
    async fn a_file_whose_redaction_would_make_its_text_front_matter_is_refused() {
        let boss = boss().await;
        kb(&boss).write("notes", "Mine.", "").unwrap();
        let before = state(&boss);
        let name = "-----BEGIN PRIVATE KEY-----.md";
        for lines in [
            "tsg: auto\nfix: restart",
            "tsg: auto",
            "origin: workiq\nlabels: General",
        ] {
            let data = format!("-----END PRIVATE KEY-----\n{lines}\n---\nBody");
            for topic in ["notes", "new-notes"] {
                let parts: [Part; 2] = [
                    ("file", Some(name), data.as_bytes()),
                    ("replace", None, b"true"),
                ];
                let answer = send_form(&boss, topic, &parts).await;
                let (field, why) = refused_with(&boss, &before, answer);
                assert_eq!(field, "file", "{lines}");
                assert!(why.contains("the topic's own front matter"), "{why}");
            }
        }
        assert!(kb(&boss).tsgs().is_empty());
        boss.agent.shutdown().await;
    }

    /// A file over 10 MB, of an unsupported kind, not of the kind it is named as, or without
    /// text is refused in words about the file, and the topic it would replace stays.
    #[tokio::test]
    async fn a_file_over_the_limit_or_of_an_unsupported_kind_is_refused() {
        let boss = boss().await;
        kb(&boss).write("notes", "Mine.", "").unwrap();
        let before = state(&boss);
        let large = "a".repeat(MAX_DOCUMENT_BYTES + 1);
        for (name, data, words) in [
            ("large.md", large.as_str(), "larger than 10 MB"),
            ("sheet.xlsx", "PK\u{3}\u{4}", "sheet.xlsx isn't a PDF, Word"),
            ("notes.pdf", "Not one", "but isn't one"),
            ("blank.txt", " \r\n ", "has no text to read"),
        ] {
            let parts: [Part; 2] = [
                ("file", Some(name), data.as_bytes()),
                ("replace", None, b"true"),
            ];
            let answer = send_form(&boss, "notes", &parts).await;
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, "file", "{name}");
            assert!(why.starts_with("The file can't be used: "), "{why}");
            assert!(why.contains(words), "{why}");
        }
        boss.agent.shutdown().await;
    }

    /// Of a request that is too large, no more is read than the largest file's form or a link
    /// takes, and nothing for a topic that can't be saved.
    #[tokio::test]
    async fn no_more_of_a_request_is_read_than_a_file_or_a_link_takes() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        const CHUNK: usize = 16 * 1024;
        let boss = boss().await;
        let before = state(&boss);
        let form = "multipart/form-data; boundary=b";
        for (topic, kind, about, most) in [
            ("notes", form, "file", MAX_FILE_REQUEST + CHUNK),
            (
                "notes",
                "application/json",
                "link",
                MAX_LINK_REQUEST + CHUNK,
            ),
            (".hidden", form, "topic", 0),
            (decisions::TOPIC, form, "topic", 0),
        ] {
            let read = Arc::new(AtomicUsize::new(0));
            let counted = read.clone();
            let chunks = (0..2 * MAX_FILE_REQUEST / CHUNK).map(move |_| {
                counted.fetch_add(CHUNK, Ordering::Relaxed);
                // Spaces, which JSON may start with.
                Ok::<_, std::io::Error>(Bytes::from_static(&[b' '; CHUNK]))
            });
            let request = Request::post("/")
                .header(header::CONTENT_TYPE, kind)
                .body(Body::from_stream(futures_util::stream::iter(chunks)))
                .unwrap();
            let reader = Web::new(&boss.server.shared.profile_now());
            let (status, Json(answer)) = save_from(&boss.server.shared, topic, request, &reader)
                .await
                .unwrap_err();
            let (field, why) = refused_with(&boss, &before, (status.as_u16(), answer));
            assert_eq!(field, about, "{why}");
            let read = read.load(Ordering::Relaxed);
            assert!(read <= most, "{topic}, {kind}: {read}");
        }
        boss.agent.shutdown().await;
    }

    /// New topic's file picker offers only files that are read.
    #[test]
    fn the_file_picker_offers_only_files_that_are_read() {
        let page = include_str!("../../ui/index.html");
        let (_, picker) = page.split_once("id=\"kb-new-file\" ").unwrap();
        let (_, accept) = picker.split_once("accept=\"").unwrap();
        let (accept, _) = accept.split_once('"').unwrap();
        for ending in accept.split(',') {
            let kind = crate::attachments::Kind::by_name(&format!("notes{ending}"));
            assert!(kind.is_some(), "{ending}");
        }
    }

    /// The refusal of a file or a link names it without a secret in it.
    #[tokio::test]
    async fn a_refused_file_or_link_is_named_without_its_secrets() {
        let boss = boss().await;
        let before = state(&boss);
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let name = format!("{secret}.xlsx");
        let file = send_form(&boss, "notes", &[("file", Some(&name), b"A.")]).await;
        let body = json!({ "link": format!("docs/{secret}") });
        let link = boss.post("/api/kb/notes/from", body).await;
        for (answer, about) in [(file, "file"), (link, "link")] {
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, about, "{why}");
            assert!(why.contains("[REDACTED:github-token]"), "{why}");
            assert!(!why.contains(&secret), "{why}");
        }
        boss.agent.shutdown().await;
    }

    /// A form that is cut short or has no file, another part, a part twice or a `replace` that
    /// isn't true or false saves nothing.
    #[tokio::test]
    async fn a_form_without_one_whole_file_is_refused() {
        let boss = boss().await;
        let before = state(&boss);
        let file: Part = ("file", Some("a.md"), b"A.");
        let forms: [(&[Part], &str); 5] = [
            (&[], "file"),
            (&[("replace", None, b"true")], "file"),
            (&[file, file], "file"),
            (&[file, ("replace", None, b"yes")], "replace"),
            (&[file, ("scope", None, b"any")], ""),
        ];
        for (parts, about) in forms {
            let answer = send_form(&boss, "notes", parts).await;
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, about, "{why}");
        }
        let whole = b"--b\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\nA.\r\n--b--";
        assert_eq!(form_parts(whole, "b").unwrap()[0].data, b"A.");
        for cut in 0..whole.len() {
            assert!(form_parts(&whole[..cut], "b").is_none(), "{cut}");
        }
        boss.agent.shutdown().await;
    }

    /// A form's file keeps its bytes, with lines that only look like the form's own, and its
    /// name, with quotes, semicolons and other letters.
    #[test]
    fn a_forms_file_keeps_its_bytes_and_its_name() {
        let data = b"\r\n--other\r\n\r\n\r--b\r\n-- b\0\xff\r\n";
        for (sent, name) in [
            ("r\u{e9}sum\u{e9}; v=2.md", "r\u{e9}sum\u{e9}; v=2.md"),
            ("a %22b%22.md", "a \"b\".md"),
            ("a \\\"b\\\".md", "a \"b\".md"),
            ("C:\\new\\a.md", "C:\\new\\a.md"),
        ] {
            let mut body = b"preamble\r\n--b\r\n".to_vec();
            body.extend(
                format!(
                    "content-type: text/markdown\r\ncontent-disposition: form-data; \
                     filename=\"{sent}\"; name=file\r\n\r\n"
                )
                .bytes(),
            );
            body.extend_from_slice(data);
            body.extend(b"\r\n--b--\r\n");
            let parts = form_parts(&body, "b").unwrap();
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0].name, "file");
            assert_eq!(parts[0].file_name, name);
            assert_eq!(parts[0].data, data);
        }
        let (kind, parameters) =
            header_parameters("multipart/form-data; charset=utf-8; Boundary=\"a;b\"");
        assert_eq!(kind, "multipart/form-data");
        assert_eq!(parameter(&parameters, "boundary"), Some("a;b"));
    }

    /// A link's text, a page's as it reads or a GitHub file's own, is kept as a topic with the
    /// link, without a secret in it, as its source.
    #[tokio::test]
    async fn a_links_text_is_kept_as_a_topic_with_the_link_as_its_source() {
        let boss = boss().await;
        let server = link_source::tests::serve().await;
        let page = format!("http://docs.test:{}/page", server.port());
        let file = format!(
            "http://github.com:{}/acme/shop/blob/main/docs/guide.md?t=",
            server.port()
        );
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        for (topic, link, source, words) in [
            (
                "albums",
                page.clone(),
                page,
                "Albums & photos\nAlbums\nHold 500 photos",
            ),
            (
                "guide",
                format!("{file}{secret}"),
                format!("{file}[REDACTED:github-token]"),
                "# Guide\n\n<b>Raw</b> &amp; as written.",
            ),
        ] {
            let (status, saved) = from_link(&boss, server, topic, json!({ "link": link })).await;
            assert_eq!(status, 200, "{saved}");
            let text = kb(&boss).read(topic).unwrap();
            assert!(
                text.contains(&format!("<!-- source: {source} -->\n{words}")),
                "{text}"
            );
            assert_eq!(saved["chars"], text.chars().count());
            assert_eq!(saved["sharing"]["scope"], "own");
            assert_eq!(saved["version"], shown(&boss, topic).await["version"]);
        }
        boss.agent.shutdown().await;
    }

    /// A link to a private or loopback address, even where a server answers, is refused by the
    /// rules the page's own requests go through, as is another scheme; so is one that redirects
    /// to a private address or can't be read. The topic it would replace stays.
    #[tokio::test]
    async fn a_link_the_link_rules_refuse_is_refused_and_leaves_the_topic() {
        let boss = boss().await;
        let server = link_source::tests::serve().await;
        let port = server.port();
        kb(&boss).write("notes", "Mine.", "").unwrap();
        let before = state(&boss);
        let loopback = "a loopback address";
        let private = "a private network address";
        for (link, words) in [
            (format!("http://127.0.0.1:{port}/page"), loopback),
            (format!("http://localhost:{port}/page"), loopback),
            (format!("http://[::1]:{port}/page"), loopback),
            ("http://10.0.0.7/".to_owned(), private),
            ("https://192.168.1.1/".to_owned(), private),
            ("http://169.254.169.254/".to_owned(), "a link-local address"),
            ("file:///etc/passwd".to_owned(), "only http and https"),
            (" ".to_owned(), "Give the link"),
        ] {
            let body = json!({ "link": link, "replace": true });
            let answer = boss.post("/api/kb/notes/from", body).await;
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, "link", "{link}");
            assert!(why.contains(words), "{why}");
        }
        for (path, words) in [
            ("to-intranet", private),
            ("gone", "HTTP 404"),
            ("photo.png", "not text"),
        ] {
            let link = format!("http://docs.test:{port}/{path}");
            let body = json!({ "link": link, "replace": true });
            let answer = from_link(&boss, server, "notes", body).await;
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, "link", "{link}");
            assert!(why.starts_with("The link can't be used: "), "{why}");
            assert!(why.contains(words), "{why}");
        }
        boss.agent.shutdown().await;
    }

    /// A file or a link is refused where a text is, before a link is fetched: for the owner's
    /// decisions, a bad name and a topic it wasn't asked to replace; and in place of a Microsoft
    /// 365 topic even when asked. A replace that was asked for keeps the topic's sharing.
    #[tokio::test]
    async fn a_file_or_a_link_replaces_only_a_topic_it_may() {
        let boss = boss().await;
        let kb = kb(&boss);
        let decision = decisions::Decision::new("Release on Tuesdays.", "in a chat", 1_000);
        decisions::add(&kb, &decision).unwrap();
        let labels = ["General".to_owned()];
        kb.write("launch", &with_mark("May 4.", &labels), "Work IQ")
            .unwrap();
        kb.write("glossary", "SKU: a unit", "").unwrap();
        let private = crate::knowledge::scope::Scope::Private;
        kb.set_sharing("glossary", Some(private), None).unwrap();
        let before = state(&boss);
        let file: Part = ("file", Some("new.md"), b"New.");
        for (topic, replace, about) in [
            (decisions::TOPIC, true, "topic"),
            ("Owner-Decisions", true, "topic"),
            (".hidden", true, "topic"),
            ("two%20words", true, "topic"),
            ("glossary", false, "replace"),
            ("launch", false, "origin"),
            ("launch", true, "origin"),
        ] {
            let asked: Part = ("replace", None, if replace { b"true" } else { b"false" });
            let answer = send_form(&boss, topic, &[file, asked]).await;
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, about, "{topic}: {why}");
            // The link's own refusal would name `link`.
            let body = json!({ "link": "http://127.0.0.1:9/", "replace": replace });
            let answer = boss.post(&format!("/api/kb/{topic}/from"), body).await;
            let (field, why) = refused_with(&boss, &before, answer);
            assert_eq!(field, about, "{topic}: {why}");
        }
        let asked: Part = ("replace", None, b"true");
        let (status, saved) = send_form(&boss, "glossary", &[file, asked]).await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["sharing"]["scope"], "private");
        assert!(kb.read("glossary").unwrap().ends_with("-->\nNew.\n"));
        // Names with routes of their own under them.
        for topic in [crate::retro::TOPIC, "import"] {
            let (status, saved) = send_form(&boss, topic, &[file]).await;
            assert_eq!(status, 200, "{topic}: {saved}");
            assert_eq!(saved["topic"], topic);
        }
        boss.agent.shutdown().await;
    }

    /// A save from a file or a link is audited as a save of text is, with the file's name or the
    /// link, no secret in it, and without its text.
    #[tokio::test]
    async fn a_save_from_a_file_or_a_link_is_audited_with_where_it_came_from() {
        let boss = boss().await;
        let file: Part = ("file", Some("notes.md"), b"Zebra");
        let (_, first) = send_form(&boss, "glossary", &[file]).await;
        let asked: Part = ("replace", None, b"true");
        let (status, second) = send_form(&boss, "glossary", &[file, asked]).await;
        assert_eq!(status, 200, "{second}");
        let server = link_source::tests::serve().await;
        let page = format!(
            "http://github.com:{}/acme/shop/blob/main/docs/guide.md?t=",
            server.port()
        );
        let link = format!("{page}ghp_{}", "a1B2".repeat(9));
        let body = json!({ "link": link, "replace": true });
        let (status, third) = from_link(&boss, server, "glossary", body).await;
        assert_eq!(status, 200, "{third}");
        let path = boss.server.shared.info.profile.audit_path();
        let audited: Vec<_> = AuditLog::read(&path, 10)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.share, entry.prompt_chars, entry.origin.unwrap()))
            .collect();
        let line = |did: &str, from: &str, saved: &Value| {
            let chars = saved["chars"].as_u64().unwrap() as usize;
            let origin = format!(
                "Knowledge: boss {did} topic glossary in the web UI from the {from} \
                 ({chars} characters)"
            );
            ("glossary".to_owned(), chars, origin)
        };
        assert_eq!(
            audited,
            [
                line("added", "file notes.md", &first),
                line("replaced", "file notes.md", &second),
                line(
                    "replaced",
                    &format!("link {page}[REDACTED:github-token]"),
                    &third
                ),
            ]
        );
        let log = audit_log(&boss);
        assert!(
            !log.contains("Zebra") && !log.contains("as written"),
            "{log}"
        );
        boss.agent.shutdown().await;
    }
}
