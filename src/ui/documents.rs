use super::*;

pub(super) fn is_capability(cap: &str) -> bool {
    cap.len() == 32 && cap.bytes().all(|b| b.is_ascii_hexdigit())
}

fn no_preview() -> Response {
    (
        StatusCode::NOT_FOUND,
        "There is no such preview (previews expire after 2 hours).",
    )
        .into_response()
}

pub(super) async fn preview_root(Path(cap): Path<String>) -> Response {
    if !is_capability(&cap) {
        return no_preview();
    }
    axum::response::Redirect::permanent(&format!("/preview/{cap}/")).into_response()
}

pub(super) async fn preview_index(State(s): State<AppState>, Path(cap): Path<String>) -> Response {
    serve_preview(&s, &cap, "")
}

pub(super) async fn preview_file(
    State(s): State<AppState>,
    Path((cap, path)): Path<(String, String)>,
) -> Response {
    serve_preview(&s, &cap, &path)
}

/// A prototype file, in a CSP sandbox: an opaque origin without network access, so
/// it can't reach this UI's API or token.
fn serve_preview(s: &Shared, cap: &str, path: &str) -> Response {
    match s.previews.serve(cap, path) {
        Some((kind, body, csp)) => (
            [
                (header::CONTENT_TYPE, kind),
                (header::CACHE_CONTROL, "no-store"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_SECURITY_POLICY, csp),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            body,
        )
            .into_response(),
        None => no_preview(),
    }
}

#[derive(Deserialize)]
pub(super) struct PreviewBody {
    /// A folder this agent shares: its prototype, decks and design documents now.
    share: Option<String>,
    /// A saved run and step: what the step's patch created.
    run: Option<String>,
    step: Option<String>,
    /// An open approval request that came with something to preview.
    approval: Option<u64>,
}

/// Opens a sandboxed preview of a UX prototype or a review pack; returns its
/// capability URL.
pub(super) async fn create_preview(
    State(s): State<AppState>,
    Json(body): Json<PreviewBody>,
) -> Result<Json<Value>, ApiError> {
    let files = if let Some(id) = body.approval {
        s.agent
            .approval_preview(id)
            .ok_or_else(|| bad_request("that approval request has nothing to preview"))?
    } else if let (Some(run), Some(step)) = (&body.run, &body.step) {
        validate_name(run)
            .and(validate_name(step))
            .map_err(|_| bad_request("invalid run or step"))?;
        let path = s
            .info
            .profile
            .runs_dir()
            .join(run)
            .join(format!("{step}.patch"));
        let patch = std::fs::read_to_string(path)
            .map_err(|_| bad_request(format!("run {run} has no patch for step {step}")))?;
        crate::preview::site(&crate::preview::sources_from_patch(&patch))
    } else if let Some(name) = &body.share {
        let path = s
            .agent
            .shares()
            .get(name)
            .map(|share| share.path.clone())
            .ok_or_else(|| bad_request(format!("this agent shares no folder '{name}'")))?;
        tokio::task::spawn_blocking(move || {
            crate::preview::site(&crate::preview::sources_from_dir(&path))
        })
        .await
        .map_err(internal)?
    } else {
        return Err(bad_request("give a share, a run and step, or an approval"));
    };
    let cap = s.previews.add(files).ok_or_else(|| {
        bad_request(
            "there is nothing to preview (no prototype/index.html, review/ decks or design/ documents)",
        )
    })?;
    Ok(Json(json!({ "url": format!("/preview/{cap}/") })))
}

/// A file of the documents sandbox (the reader, its styles, the Markdown renderer and the
/// vendored Mermaid), served under the sandbox's policy (see [`crate::docs`]).
pub(super) async fn docs_sandbox_file(Path(file): Path<String>) -> Response {
    let (kind, body) = match file.as_str() {
        "docs-reader.js" => ("text/javascript; charset=utf-8", DOCS_READER_JS),
        "docs-reader.css" => ("text/css; charset=utf-8", DOCS_READER_CSS),
        "markdown.js" => ("text/javascript; charset=utf-8", MARKDOWN_JS),
        "mermaid.min.js" => ("text/javascript; charset=utf-8", MERMAID_JS),
        _ => return (StatusCode::NOT_FOUND, "There is no such file.").into_response(),
    };
    let mut res = (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, crate::docs::DOCS_CSP),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response();
    res.extensions_mut().insert(super::compress::BuiltIn(body));
    res
}

#[derive(Deserialize)]
pub(super) struct DocumentsBody {
    /// A saved run: the documents its steps' patches created (one step's with `step`).
    run: Option<String>,
    step: Option<String>,
    /// A folder this agent shares: its documents now.
    share: Option<String>,
    /// A linked repository (its folder name), at `branch` (default: the one it tracks) or
    /// at pull request `pull`'s head.
    repo: Option<String>,
    branch: Option<String>,
    pull: Option<u64>,
    /// A project (#1158): the documents of each of its repositories, at the branch its clone
    /// tracks when it is linked, else at its default branch.
    project: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct OpenDocumentBody {
    #[serde(flatten)]
    source: DocumentsBody,
    path: String,
    /// The listing's `revisions`: its GitHub documents are read at those commits.
    revisions: Option<crate::docs::Revisions>,
}

pub(super) async fn open_document(
    State(s): State<AppState>,
    Json(body): Json<OpenDocumentBody>,
) -> Result<Json<Value>, ApiError> {
    documents(&s, body.source, Some(&body.path), body.revisions.as_ref()).await
}

pub(super) async fn open_documents(
    State(s): State<AppState>,
    Json(body): Json<DocumentsBody>,
) -> Result<Json<Value>, ApiError> {
    documents(&s, body, None, None).await
}

/// Rebuild the same authorized index for both routes. A requested path selects an
/// entry in that index; it is never used to build a filesystem path or a GitHub ref.
/// `pinned` has the commits of the listing the path is from: they only choose the revision
/// of repositories whose access is checked again here.
async fn documents(
    s: &Shared,
    body: DocumentsBody,
    open: Option<&str>,
    pinned: Option<&crate::docs::Revisions>,
) -> Result<Json<Value>, ApiError> {
    const LIST_AGAIN: &str = "the listed repositories changed: show the documents again";
    let mut revisions = crate::docs::Revisions::new();
    let patches;
    let api;
    let mut left_out = Vec::new();
    let (docs, title, source) = if let Some(run) = &body.run {
        validate_name(run).map_err(|_| bad_request("invalid run"))?;
        if let Some(step) = &body.step {
            validate_name(step).map_err(|_| bad_request("invalid step"))?;
        }
        let dir = s.info.profile.runs_dir();
        let record = RunRecord::load(&dir, run)
            .map_err(|_| bad_request(format!("there is no run {run}")))?;
        let steps: Vec<String> = match &body.step {
            Some(step) => vec![step.clone()],
            None => record.steps.iter().map(|st| st.step.id.clone()).collect(),
        };
        patches = steps
            .iter()
            .filter_map(|step| {
                std::fs::read_to_string(dir.join(run).join(format!("{step}.patch"))).ok()
            })
            .collect::<Vec<_>>();
        let source = match &body.step {
            Some(step) => format!("run {run}, step {step}"),
            None => format!("run {run}"),
        };
        let title = Some(record.title()).filter(|t| !t.is_empty());
        (
            crate::docs::from_patches(patches.iter().map(String::as_str)),
            title.unwrap_or_else(|| format!("Run {run}")),
            source,
        )
    } else if let Some(name) = &body.share {
        let path = s
            .agent
            .shares()
            .get(name)
            .map(|share| share.path.clone())
            .ok_or_else(|| bad_request(format!("this agent shares no folder '{name}'")))?;
        let (docs, walk) = tokio::task::spawn_blocking(move || {
            let mut walk = crate::docs::Walk::default();
            crate::docs::from_dir(&path, &mut walk).map(|docs| (docs, walk))
        })
        .await
        .map_err(internal)?
        .map_err(internal)?;
        let source = format!("shared folder {name}");
        left_out.extend(walk.left_out(&source));
        (docs, name.clone(), source)
    } else if let Some(name) = &body.repo {
        let (repo, creds) = linked(s, name)?;
        let branch = body
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        let at = match (body.pull, branch) {
            (Some(number), _) => crate::docs::At::Pull(number),
            (None, Some(branch)) => crate::docs::At::Branch(branch.to_owned()),
            (None, None) => crate::docs::At::Branch(repo.branch.clone()),
        };
        let at = at
            .pinned(&repo.slug, pinned)
            .ok_or_else(|| bad_request(LIST_AGAIN))?;
        api = crate::tracker::GhApi::new(creds);
        let mut walk = crate::docs::Walk::default();
        let (docs, label, commit) = crate::docs::from_github(&api, &repo.slug, &at, &mut walk)
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
        revisions.extend(commit.map(|commit| (repo.slug.clone(), commit)));
        left_out.extend(walk.left_out(&repo.slug));
        (docs, repo.slug.clone(), label)
    } else if let Some(name) = &body.project {
        let profile = s.info.profile.reload().map_err(internal)?;
        let project = crate::project::ProjectStore::load(&profile.projects_path())
            .map_err(internal)?
            .find(name)
            .map_err(bad_request)?
            .clone();
        let linked = crate::github::RepoStore::load(&profile.repos_path()).map_err(internal)?;
        let creds = profile
            .github()
            .map_err(|e| bad_request(format!("{e:#}")))?;
        let host = creds.host.clone();
        api = crate::tracker::GhApi::new(creds);
        let (mut repos, mut labels, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for repo in &project.repos {
            let slug = &match crate::project::slug_on(repo, &host) {
                Ok(slug) => slug,
                Err(e) => {
                    unread.push(format!("{repo}: {e:#}"));
                    continue;
                }
            };
            let branch = linked
                .repos
                .iter()
                .find(|r| r.slug.eq_ignore_ascii_case(slug))
                .map_or("HEAD", |r| r.branch.as_str());
            let at = crate::docs::At::Branch(branch.to_owned());
            let Some(at) = at.pinned(slug, pinned) else {
                continue;
            };
            let mut walk = crate::docs::Walk::default();
            match crate::docs::from_github(&api, slug, &at, &mut walk).await {
                Ok((docs, label, commit)) => {
                    left_out.extend(walk.left_out(slug));
                    revisions.extend(commit.map(|commit| (slug.clone(), commit)));
                    repos.push((slug.clone(), docs));
                    labels.push(label);
                }
                Err(e) => unread.push(format!("{slug}: {e:#}")),
            }
        }
        if repos.is_empty() {
            if unread.is_empty() && pinned.is_some() {
                return Err(bad_request(LIST_AGAIN));
            }
            return Err(bad_request(unread.join("; ")));
        }
        let mut source = format!("project {name}: {}", labels.join(", "));
        if !unread.is_empty() {
            source += &format!(" (not read: {})", unread.join("; "));
        }
        (crate::docs::combine(repos), name.clone(), source)
    } else {
        return Err(bad_request(
            "give a run, a shared folder, a linked repository with a branch or pull request, \
             or a project",
        ));
    };
    let total = docs.len();
    let (docs, more) = crate::docs::keep_first(docs, crate::docs::MAX_DOCS);
    if more > 0 {
        let [more, most] = [more, crate::docs::MAX_DOCS].map(|n| crate::llm::thousands(n as u64));
        left_out.insert(0, format!("{more} past the first {most} documents"));
    }
    if let Some(path) = open {
        let Some(doc) = docs.get(path) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "that document is not listed" })),
            ));
        };
        let bytes = doc.bytes;
        if doc.too_large() {
            return Ok(Json(
                json!({ "path": path, "bytes": bytes, "too_large": true }),
            ));
        }
        let text = doc
            .text()
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
        return Ok(Json(json!({ "path": path, "bytes": bytes, "text": text })));
    }
    if docs.is_empty() {
        let mut none = crate::docs::NONE_HERE.to_owned();
        if !left_out.is_empty() {
            none += &format!("; not read: {}", left_out.join("; "));
        }
        return Err(bad_request(none));
    }
    // Only the review is needed for the findings the owner can pick from (#1041).
    let review = docs.get(crate::docs_review::REVIEW);
    let has_review = review.is_some();
    let mut findings = Vec::new();
    let mut findings_error = None;
    if let Some(doc) = review
        && !doc.too_large()
    {
        match doc.text().await {
            Ok(text) => {
                findings = crate::docs_review::parse(&text)
                    .findings
                    .iter()
                    .map(crate::docs_review::Finding::json)
                    .collect();
            }
            Err(e) => findings_error = Some(format!("{e:#}")),
        }
    }
    let documents: Vec<_> = crate::docs::ordered(docs)
        .into_iter()
        .map(
            |(path, doc)| json!({ "path": path, "bytes": doc.bytes, "too_large": doc.too_large() }),
        )
        .collect();
    let mut answer = json!({
        "title": title,
        "source": source,
        "documents": documents,
        "total": total,
        "limit_bytes": crate::docs::MAX_BYTES,
        "left_out": left_out,
        "review": crate::docs_review::REVIEW,
        "findings": findings,
        "findings_error": findings_error,
    });
    let site = crate::docs::site(&title, &answer);
    let cap = s
        .previews
        .add_with_policy(site, crate::docs::DOCS_CSP)
        .ok_or_else(|| internal("the documents' page is missing"))?;
    answer["url"] = json!(format!("/preview/{cap}/"));
    answer["review"] = json!(has_review);
    answer["revisions"] = json!(revisions);
    Ok(Json(answer))
}
