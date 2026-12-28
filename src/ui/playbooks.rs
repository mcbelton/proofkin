use super::*;
use crate::runs::index::COARSE;

pub(super) struct SkillListing {
    pub(super) listing: Value,
    files: FileStamps,
    /// When to scan once more, though no stamp changed: a file modified this close to its stamp
    /// may be edited again and keep the same modified time and size.
    pub(super) rescan_at: Option<SystemTime>,
}

impl SkillListing {
    fn read(profile: &Profile) -> Self {
        // Stamp before reading: a concurrent edit mustn't look already covered.
        let stamped = SystemTime::now();
        let files = skill_files(profile);
        // A time further ahead isn't this clock's, so waiting for it would only repeat scans.
        let recent = files.values().flatten().any(|(modified, _)| {
            let apart = stamped
                .duration_since(*modified)
                .unwrap_or_else(|ahead| ahead.duration());
            apart < COARSE
        });
        Self {
            listing: skills_json(profile),
            files,
            rescan_at: recent.then(|| stamped + COARSE),
        }
    }

    fn stale(&self) -> bool {
        self.rescan_at.is_some_and(|at| SystemTime::now() >= at)
            || self
                .files
                .iter()
                .any(|(path, stamp)| file_stamp(path) != *stamp)
    }
}

// A touch without a change to the answer shouldn't send a tools event.
impl PartialEq for SkillListing {
    fn eq(&self, other: &Self) -> bool {
        self.listing == other.listing
    }
}

type FileStamp = Result<(SystemTime, u64), std::io::ErrorKind>;
type FileStamps = BTreeMap<PathBuf, FileStamp>;

fn file_stamp(path: &std::path::Path) -> FileStamp {
    path.metadata()
        .and_then(|meta| Ok((meta.modified()?, meta.len())))
        .map_err(|e| e.kind())
}

/// Discover paths only when building the listing. Watch the folders for new
/// entries (even when the folder doesn't exist yet) and the files for edits.
fn skill_files(profile: &Profile) -> FileStamps {
    let mut files = FileStamps::new();
    let mut record = |path: PathBuf| {
        let stamp = file_stamp(&path);
        files.insert(path, stamp);
    };
    let factory = crate::factory::FactoryStore::of(profile);
    record(profile.dir.join("plugins.json"));
    for folder in ["skills", "agents", "factory/agents"] {
        let dir = profile.dir.join(folder);
        record(dir.clone());
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if folder == "factory/agents" {
                record(path.join("state.json"));
                if let Some(release) = active_release_dir(&factory, &entry.file_name()) {
                    record_tree(release, &mut record);
                }
            } else if folder == "skills" && entry.file_type().is_ok_and(|ty| ty.is_dir()) {
                record(path.join("SKILL.md"));
                record(path);
            } else if path.extension().is_some_and(|ext| ext == "md")
                || (folder == "skills" && entry.file_name() == crate::knowledge::scope::FILE)
            {
                record(path);
            }
        }
    }

    // The plugin index can name nonstandard skill folders.
    let store = profile.plugins();
    let plugins = match store.list() {
        Ok(plugins) => plugins,
        Err(e) => {
            eprintln!("cannot check installed skill paths: {e:#}");
            return files;
        }
    };
    for plugin in plugins.into_iter().filter(|p| p.enabled) {
        let root = store.plugin_dir(&plugin.name);
        for file in plugin
            .skills
            .iter()
            .map(|s| &s.path)
            .chain(plugin.agents.iter().map(|a| &a.path))
        {
            let path = root.join(file);
            for part in path.ancestors().take_while(|p| p.starts_with(&root)) {
                files
                    .entry(part.to_owned())
                    .or_insert_with(|| file_stamp(part));
            }
        }
    }
    files
}

/// The folder of the release plans use of factory agent `name`: listing the agent verifies
/// every file in it.
fn active_release_dir(
    store: &crate::factory::FactoryStore,
    name: &std::ffi::OsStr,
) -> Option<PathBuf> {
    let name = name.to_str()?;
    let version = store.state(name).ok()??.active_version?;
    version
        .parse::<crate::factory::release::Version>()
        .is_ok()
        .then(|| store.release_dir(name, &version))
}

/// Records `dir`, even when it is missing, and everything under it. Links aren't followed: a
/// release with one doesn't verify.
fn record_tree(dir: PathBuf, record: &mut impl FnMut(PathBuf)) {
    let mut folders = vec![dir];
    while let Some(folder) = folders.pop() {
        record(folder.clone());
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|ty| ty.is_dir()) {
                folders.push(entry.path());
            } else {
                record(entry.path());
            }
        }
    }
}

pub(super) fn kept_skills(profile: Profile) -> cached::Cached<Arc<SkillListing>> {
    // File stamps and tools/factory events invalidate this listing, not its age.
    cached::Cached::new(Duration::MAX, move || {
        Arc::new(SkillListing::read(&profile))
    })
}

fn skills_json(profile: &Profile) -> Value {
    let skills = profile.skills();
    // The profile's own skills with their sharing scopes (none while those can't be read).
    let scopes = skills.scopes().ok();
    let listed: Vec<Value> = skills
        .list()
        .into_iter()
        .map(|skill| {
            let sharing = scopes
                .as_ref()
                .filter(|_| skill.source == "profile")
                .map(|scopes| crate::knowledge::scope::skill_sharing(scopes.get(&skill.name)));
            let mut entry = json!(skill);
            if let Some(sharing) = sharing {
                entry["sharing"] = json!(sharing);
            }
            entry
        })
        .collect();
    json!({ "skills": listed, "agents": skills.agents() })
}

/// A terminal edit sends no event. Join an existing refresh if it might cover
/// the edit, then recheck in case it started before the edit.
async fn current_skills(
    s: &AppState,
    query: &cached::Refresh,
) -> Result<cached::Snapshot<Arc<SkillListing>>, ApiError> {
    let until = tokio::time::Instant::now() + live::READ_WAIT;
    let mut kept = s.skills.read(query);
    while let Some(last) = &kept.value {
        let check = last.clone();
        let stale = tokio::task::spawn_blocking(move || check.stale());
        let Ok(result) = tokio::time::timeout_at(until, stale).await else {
            break;
        };
        if !result.map_err(internal)? {
            break;
        }
        let started = s.skills.refresh_if(|now| Arc::ptr_eq(now, last));
        let left = until.saturating_duration_since(tokio::time::Instant::now());
        kept = s.skills.settled_within(left).await;
        if started || kept.refreshing || tokio::time::Instant::now() >= until {
            break;
        }
    }
    Ok(kept)
}

pub(super) async fn list_skills(
    State(s): State<AppState>,
    Query(query): Query<cached::Refresh>,
) -> Result<Response, ApiError> {
    #[derive(Serialize)]
    struct Listing<'a> {
        #[serde(flatten)]
        listing: &'a Value,
        state_at_ms: Option<u128>,
        state_refreshing: bool,
    }
    let kept = current_skills(&s, &query).await?;
    Ok(Json(Listing {
        listing: &kept
            .value
            .as_deref()
            .ok_or_else(|| internal("no skills listing yet"))?
            .listing,
        state_at_ms: kept.at_ms,
        state_refreshing: kept.refreshing,
    })
    .into_response())
}

pub(super) async fn agent_def(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let agent = s.info.profile.skills().agent(&name).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    Ok(Json(json!(agent)))
}

/// A skill's text, and for one of the profile's own skills its sharing scope (see
/// [`crate::knowledge::scope`]; why not, if that can't be read). A built-in or plugin skill has
/// none: it goes with every step that names it.
pub(super) async fn skill_text(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let skills = s.info.profile.skills();
    let text = skills.text(&name).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let mut result = json!({ "name": name, "text": text });
    match skills.sharing(&name) {
        Ok(Some(sharing)) => result["sharing"] = json!(sharing),
        Ok(None) => {}
        Err(e) => result["sharing_error"] = json!(format!("{e:#}")),
    }
    Ok(Json(result))
}

pub(super) async fn list_playbooks(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let texts: HashMap<&str, &str> = crate::playbooks::templates()
        .into_iter()
        .map(|(name, _, text)| (name, text))
        .collect();
    let mut list = Vec::new();
    for (name, description) in crate::playbooks::list() {
        let vars: Vec<Value> = crate::playbooks::variables(name)
            .map_err(internal)?
            .into_iter()
            .map(|(v, d)| json!({ "name": v, "default": d }))
            .collect();
        list.push(json!({
            "name": name,
            "description": description,
            "vars": vars,
            "outline": crate::playbooks::outline(name).map_err(internal)?,
            // Its plan with {{var}} where a value goes: the page draws its graph from it.
            "text": texts.get(name).copied().unwrap_or_default(),
        }));
    }
    let path = s.info.profile.playbooks_path();
    let saved = tokio::task::spawn_blocking(move || crate::playbooks::saved(&path))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    for playbook in saved {
        let (name, text) = (&playbook.name, &playbook.text);
        let vars: Vec<Value> = crate::playbooks::variables_in(name, text)
            .into_iter()
            .map(|(v, d)| json!({ "name": v, "default": d }))
            .collect();
        // A playbook saved before a change to the plan format may no longer read: it is
        // still listed, to be replaced or removed.
        let outline = crate::playbooks::outline_of(name, text, &Default::default()).ok();
        list.push(json!({
            "name": playbook.name,
            "description": playbook.description,
            "vars": vars,
            "outline": outline,
            "text": playbook.text,
            "saved": true,
        }));
    }
    Ok(Json(json!({ "playbooks": list })))
}

#[derive(Deserialize)]
pub(super) struct SavePlaybookBody {
    name: String,
    description: String,
    text: String,
    /// Replace the playbook already saved under the name.
    #[serde(default)]
    replace: bool,
}

/// Saves a plan as one of the profile's playbooks, offered with the built-in ones; a name
/// already saved is a conflict (409) unless `replace`.
pub(super) async fn save_playbook(
    State(s): State<AppState>,
    Json(body): Json<SavePlaybookBody>,
) -> Result<Json<Value>, ApiError> {
    let path = s.info.profile.playbooks_path();
    let name = body.name.trim().to_owned();
    let playbook = crate::playbooks::Saved {
        name: name.clone(),
        description: body.description,
        // Its steps' peers by their real names (#1890).
        text: s.shown_names().real_targets(&body.text),
    };
    let replace = body.replace;
    let saving = move || crate::playbooks::save(&path, playbook, replace);
    let replaced = tokio::task::spawn_blocking(saving)
        .await
        .map_err(internal)?
        .map_err(|e| {
            let status = if e.is::<crate::playbooks::AlreadySaved>() {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(json!({ "error": format!("{e:#}") })))
        })?;
    let verb = if replaced { "Replaced" } else { "Saved" };
    s.system("info", format!("{verb} the playbook {name}"));
    Ok(Json(json!({ "name": name, "replaced": replaced })))
}

/// Removes a playbook the profile saved; built-in ones stay.
pub(super) async fn delete_playbook(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if crate::playbooks::list().iter().any(|(n, _)| *n == name) {
        let error = format!("'{name}' is a built-in playbook: it can't be removed");
        return Err(bad_request(error));
    }
    let path = s.info.profile.playbooks_path();
    let gone = name.clone();
    let removed = tokio::task::spawn_blocking(move || crate::playbooks::remove_saved(&path, &gone))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("there is no saved playbook '{name}'") })),
        ));
    }
    s.system("info", format!("Removed the playbook {name}"));
    Ok(Json(json!({ "removed": name })))
}

#[derive(Deserialize)]
pub(super) struct PlaybookBody {
    #[serde(default)]
    vars: std::collections::BTreeMap<String, String>,
}

/// Fills in a playbook. The implement-speckit playbook also saves the spec it imports
/// as knowledge; a folder with several specs lists them (`candidates`) to pick from, and a
/// document's link is read through Work IQ.
pub(super) async fn render_playbook(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<PlaybookBody>,
) -> Result<Json<Value>, ApiError> {
    let vars: std::collections::BTreeMap<String, String> = body
        .vars
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .collect();
    if !crate::playbooks::list().iter().any(|(n, _)| *n == name) {
        let path = s.info.profile.playbooks_path();
        let text = tokio::task::spawn_blocking(move || {
            let Some(saved) = crate::playbooks::find_saved(&path, &name)? else {
                anyhow::bail!("there is no playbook '{name}'");
            };
            crate::playbooks::render_text(&saved.name, &saved.text, &vars)
        })
        .await
        .map_err(internal)?
        .map_err(|e| bad_request(format!("{e:#}")))?;
        return Ok(Json(json!({ "text": text, "notes": [], "knowledge": [] })));
    }
    let kb = s.info.profile.knowledge();
    let done = if crate::playbooks::reads_document(&name, &vars) {
        render_document(&s, &vars, &kb).await
    } else {
        // An imported spec's files are read (and a project searched for one): that blocks.
        tokio::task::spawn_blocking(move || {
            let rendered = crate::playbooks::render_full(&name, &vars)?;
            let saved = rendered.save_knowledge(&kb)?;
            anyhow::Ok((rendered, saved))
        })
        .await
        .map_err(internal)?
    };
    let (rendered, saved) = done.map_err(|e| {
        let mut body = json!({ "error": format!("{e:#}") });
        if let Some(several) = e.downcast_ref::<crate::spec_import::SeveralSpecs>() {
            body["candidates"] = json!(several.0);
        }
        (StatusCode::BAD_REQUEST, Json(body))
    })?;
    if !saved.is_empty() {
        // The knowledge list is part of the ops view.
        s.send(json!({ "type": "ops" }));
    }
    Ok(Json(
        json!({ "text": rendered.text, "notes": rendered.notes, "knowledge": saved }),
    ))
}

/// The implement-speckit playbook filled in from a spec document on SharePoint or OneDrive,
/// read through Work IQ with the profile's sign-in, and its spec saved as knowledge. A link
/// that isn't one is refused before anything else.
async fn render_document(
    s: &AppState,
    vars: &std::collections::BTreeMap<String, String>,
    kb: &crate::knowledge::KnowledgeBase,
) -> anyhow::Result<(crate::playbooks::Rendered, Vec<String>)> {
    let link = vars.get("spec").map(String::as_str).unwrap_or_default();
    crate::workiq::document::share_path(link)?;
    let work: Arc<dyn crate::workiq::context::WorkContext> = match &s.work {
        Some(work) => work.clone(),
        None => Arc::new(crate::workiq::context::ClientWork::for_profile(
            &s.profile_now(),
        )?),
    };
    let rendered = crate::playbooks::render_document(vars, work.as_ref()).await?;
    let saved = rendered.save_knowledge(kb)?;
    Ok((rendered, saved))
}

#[derive(Deserialize)]
pub(super) struct ImportWorkiq {
    topic: String,
    query: String,
    /// Sources as a step's `workiq=` takes them; none: all.
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    replace: bool,
    /// Characters of result text to keep (none: the default, 16,000).
    #[serde(default)]
    max_chars: Option<usize>,
    /// Results to keep, the most relevant ones (none: all).
    #[serde(default)]
    max_results: Option<usize>,
}

/// Imports what Work IQ cites for a query as a marked topic (`kb import workiq`).
pub(super) async fn import_workiq(
    State(s): State<AppState>,
    Json(body): Json<ImportWorkiq>,
) -> Result<Json<Value>, ApiError> {
    let from = body
        .from
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty());
    let keep = crate::workiq::import::Keep {
        chars: body
            .max_chars
            .unwrap_or(crate::workiq::content::DEFAULT_CAP),
        results: body.max_results,
    };
    keep.check().map_err(|e| bad_request(format!("{e:#}")))?;
    let work: Arc<dyn crate::workiq::context::WorkContext> = match &s.work {
        Some(work) => work.clone(),
        None => Arc::new(
            crate::workiq::context::ClientWork::for_profile(&s.profile_now())
                .map_err(|e| bad_request(format!("{e:#}")))?,
        ),
    };
    let done = crate::workiq::import::import_knowledge_keeping(
        work.as_ref(),
        &s.info.profile.knowledge(),
        body.topic.trim(),
        &body.query,
        from,
        body.replace,
        keep,
    )
    .await
    .map_err(|e| bad_request(format!("{e:#}")))?;
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    let mut result = json!({
        "topic": done.topic,
        "kept": done.kept,
        "withheld": done.withheld,
        "labels": done.labels,
    });
    if let Some(note) = done.fallback_note {
        result["fallback_note"] = json!(note);
    }
    if let Some(cut) = done.cut {
        result["cut"] = json!(cut);
    }
    if done.not_asked > 0 {
        result["not_asked"] = json!(done.not_asked);
    }
    Ok(Json(result))
}

/// A knowledge base topic: its text, its size in characters, its sharing scope (see
/// [`crate::knowledge::scope`]; why not, if that can't be read) and the stand-in topics that
/// answer from it (see [`add_standin_users`]); plan-lessons also gets its lessons, and
/// owner-decisions its decisions, each with its id (see [`super::decisions`]). What an editor of
/// the topic needs comes with it too (see [`super::knowledge::add_editing`]).
pub(super) async fn kb_topic(
    State(s): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let kb = s.info.profile.knowledge();
    let text = kb.read(&topic).map_err(|e| {
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let mut result = retro::topic_json(&topic, &text);
    if topic == crate::knowledge::decisions::TOPIC {
        result["decisions"] = super::decisions::listed(&text);
    }
    super::knowledge::add_size_and_sharing(&mut result, &kb, &topic, &text);
    super::knowledge::add_editing(&mut result, &s, &topic, &text);
    add_standin_users(&mut result, &s.info.profile, &topic);
    Ok(Json(result))
}

/// Deletes the knowledge base topic `topic`, as `proofkin kb remove` does, and answers the
/// stand-in topics that answered from it (see [`add_standin_users`]). Refused for the owner's
/// decisions, which change one line at a time (see [`super::decisions`]).
pub(super) async fn delete_topic(
    State(s): State<AppState>,
    Path(topic): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let removed = s
        .info
        .profile
        .knowledge()
        .remove(&topic)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("There is no topic '{topic}' any more.") })),
        ));
    }
    // The knowledge list is part of the ops view.
    s.send(json!({ "type": "ops" }));
    let mut result = json!({ "removed": topic });
    add_standin_users(&mut result, &s.info.profile, &topic);
    Ok(Json(result))
}

/// Adds to `answer` the stand-in topics that answer from the knowledge base topic `topic`
/// (`standin`: each one's `name`, and `takes_messages`, whether it only takes messages
/// without the topic, until it is changed), or why the stand-in's settings couldn't be read
/// (`standin_error`).
fn add_standin_users(answer: &mut Value, profile: &Profile, topic: &str) {
    let kb = profile.knowledge();
    match crate::standin::StandIn::load(&profile.standin_path()) {
        Ok(standin) => {
            let users: Vec<Value> = standin
                .topics_answering_from(topic, &kb)
                .into_iter()
                .map(|(used, takes_messages)| {
                    json!({ "name": used.name, "takes_messages": takes_messages })
                })
                .collect();
            answer["standin"] = json!(users);
        }
        Err(e) => {
            answer["standin"] = json!([]);
            answer["standin_error"] = json!(format!("{e:#}"));
        }
    }
}
