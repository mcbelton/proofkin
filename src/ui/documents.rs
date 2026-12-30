use super::*;
use crate::docs::At;
use crate::github::{Repo, RepoStore};
use crate::project::Project;
use crate::repo_account::{Cli, RepoHost, RepoRef};
use crate::tracker::{GhApi, TrackerAccount};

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
    /// The listing's `folders`: a project's documents keep the paths they were listed under.
    #[serde(default)]
    folders: Folders,
}

/// The folder each repository (`host/owner/repo`) of a project's listing has its documents under.
type Folders = std::collections::BTreeMap<String, String>;

pub(super) async fn open_document(
    State(s): State<AppState>,
    Json(body): Json<OpenDocumentBody>,
) -> Result<Json<Value>, ApiError> {
    let pinned = body.revisions.as_ref().map(|r| (r, &body.folders));
    documents(&s, body.source, Some(&body.path), pinned).await
}

pub(super) async fn open_documents(
    State(s): State<AppState>,
    Json(body): Json<DocumentsBody>,
) -> Result<Json<Value>, ApiError> {
    documents(&s, body, None, None).await
}

/// A repository whose documents can be read: where it is, and the account it is read with.
struct Readable {
    repo: RepoRef,
    /// `owner/repo` on the profile's host, else `host/owner/repo`.
    name: String,
    account: TrackerAccount,
}

impl Readable {
    /// `slug` on `host`, with the account its issues are reached with there, or why it can't be
    /// read. Only a repository on `own`, the profile's host, is read with the profile's account.
    /// Asks no host.
    fn new(
        profile: &Profile,
        own: &str,
        name: String,
        host: &str,
        slug: &str,
    ) -> Result<Self, String> {
        let repo = RepoRef {
            host: host.to_ascii_lowercase(),
            slug: slug.to_owned(),
        };
        if repo.host_kind() == RepoHost::AzureRepos {
            return Err(format!(
                "{name}: it is on Azure Repos, and documents are read only from GitHub"
            ));
        }
        let host = &repo.host;
        let why = match tracker::account_on(profile, host, slug) {
            Ok(Some(account)) => {
                return Ok(Self {
                    repo,
                    name,
                    account,
                });
            }
            Ok(None) if host.eq_ignore_ascii_case(own) => match profile.github() {
                Err(e) => format!("{e:#}"),
                Ok(_) => format!("no account is connected to it on {host}"),
            },
            Ok(None) => format!(
                "no account is connected to it on {host}: connect one in Settings › GitHub and \
                 the tracker"
            ),
            Err(e) => format!("{e:#}"),
        };
        Err(format!("{name}: {why}"))
    }

    /// `repo`, one of `project`'s repositories, on the host it names. One named without a host
    /// is on the profile's, `own`, unless it is known to be only on another; `linked` are the
    /// profile's linked repositories.
    fn of_project(
        profile: &Profile,
        own: &str,
        project: &Project,
        repo: &str,
        linked: &[Repo],
        peers: &[PeerInfo],
    ) -> Result<Self, String> {
        let (slug, named) = crate::project::slug_and_hosts(repo, &[]);
        if let [host] = &named[..] {
            let name = match RepoHost::of_host(host) {
                RepoHost::AzureRepos => repo.to_owned(),
                RepoHost::Github => tracker::repo_on(own, host, &slug),
            };
            return Self::new(profile, own, name, host, &slug);
        }
        let hosts = tracker::first_hosts(profile, &slug, peers, &[]);
        let ours = hosts.iter().any(|host| host.eq_ignore_ascii_case(own))
            || clone_of(linked, own, &slug).is_some();
        let host = match &hosts[..] {
            _ if ours => own,
            [] => own,
            [host] => host,
            several => return Err(format!("{repo}: {}", project.asks_host(&slug, several))),
        };
        let name = tracker::repo_on(own, host, &slug);
        Self::new(profile, own, name, host, &slug)
    }
}

/// The linked repository `slug` on `host`.
fn clone_of<'a>(linked: &'a [Repo], host: &str, slug: &str) -> Option<&'a Repo> {
    linked
        .iter()
        .find(|r| r.host.eq_ignore_ascii_case(host) && r.slug.eq_ignore_ascii_case(slug))
}

/// Why none of `project`'s repositories' documents can be read, a reason for each; none when one
/// can. Worked out from the links and accounts the profile keeps: it asks no host.
pub(super) fn documents_problem(
    profile: &Profile,
    project: &Project,
    peers: &[PeerInfo],
) -> Option<String> {
    let own = tracker::own_host(profile);
    let linked = RepoStore::load(&profile.repos_path()).unwrap_or_default();
    let mut reasons = Vec::new();
    for repo in &project.repos {
        match Readable::of_project(profile, &own, project, repo, &linked.repos, peers) {
            Ok(_) => return None,
            Err(why) => reasons.push(why),
        }
    }
    (!reasons.is_empty()).then(|| reasons.join("; "))
}

/// GitHub's API for each repository, with the profile's token read once.
struct Apis<'a> {
    profile: &'a Profile,
    own: Option<Result<Arc<GhApi>, String>>,
}

impl<'a> Apis<'a> {
    fn new(profile: &'a Profile) -> Self {
        Self { profile, own: None }
    }

    async fn of(&mut self, readable: &Readable) -> Result<Arc<GhApi>, String> {
        let shown = |e: anyhow::Error| format!("{e:#}");
        match &readable.account {
            TrackerAccount::Kept(_) => {
                tracker::issues_api(self.profile, &readable.repo, &Cli::gh())
                    .await
                    .map(Arc::new)
                    .map_err(shown)
            }
            TrackerAccount::Profile => {
                let profile = self.profile;
                self.own
                    .get_or_insert_with(|| {
                        let creds = profile.github().map_err(shown)?;
                        Ok(Arc::new(GhApi::new(creds)))
                    })
                    .clone()
            }
        }
    }
}

/// A repository of a project to read: with what, at what, and the folder its documents are under.
struct Source {
    readable: Readable,
    api: Arc<GhApi>,
    at: At,
    folder: String,
}

/// Rebuild the same authorized index for both routes. A requested path selects an
/// entry in that index; it is never used to build a filesystem path or a GitHub ref.
/// `pinned` has the commits and folders of the listing the path is from: they only choose the
/// revision, and in a project the folder, of repositories whose access is checked again here.
async fn documents(
    s: &Shared,
    body: DocumentsBody,
    open: Option<&str>,
    pinned: Option<(&crate::docs::Revisions, &Folders)>,
) -> Result<Json<Value>, ApiError> {
    const LIST_AGAIN: &str = "the listed repositories changed: show the documents again";
    let (pinned, listed_folders) = pinned.unzip();
    let mut revisions = crate::docs::Revisions::new();
    let mut folders = Folders::new();
    let patches;
    let api;
    let mut sources: Vec<Result<Source, String>> = Vec::new();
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
        let profile = s.info.profile.reload().map_err(internal)?;
        let repo = RepoStore::load(&profile.repos_path())
            .map_err(internal)?
            .get(name)
            .map_err(|e| bad_request(format!("{e:#}")))?
            .clone();
        let own = tracker::own_host(&profile);
        let shown = tracker::repo_on(&own, &repo.host, &repo.slug);
        let readable =
            Readable::new(&profile, &own, shown, &repo.host, &repo.slug).map_err(bad_request)?;
        let branch = body
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        let at = match (body.pull, branch) {
            (Some(number), _) => At::Pull(number),
            (None, Some(branch)) => At::Branch(branch.to_owned()),
            (None, None) => At::Branch(repo.branch.clone()),
        };
        let key = readable.repo.to_string();
        let at = at
            .pinned(&key, pinned)
            .ok_or_else(|| bad_request(LIST_AGAIN))?;
        api = Apis::new(&profile)
            .of(&readable)
            .await
            .map_err(bad_request)?;
        let mut walk = crate::docs::Walk::default();
        let (docs, label, commit) = crate::docs::from_github(&*api, &repo.slug, &at, &mut walk)
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
        revisions.extend(commit.map(|commit| (key, commit)));
        left_out.extend(walk.left_out(&readable.name));
        let label = label.replacen(&repo.slug, &readable.name, 1);
        (docs, readable.name, label)
    } else if let Some(name) = &body.project {
        let profile = s.info.profile.reload().map_err(internal)?;
        let project = crate::project::ProjectStore::load(&profile.projects_path())
            .map_err(internal)?
            .find(name)
            .map_err(bad_request)?
            .clone();
        let linked = RepoStore::load(&profile.repos_path())
            .map_err(internal)?
            .repos;
        let own = tracker::own_host(&profile);
        let peers = s.agent.peers();
        let slugs: Vec<String> = project
            .repos
            .iter()
            .map(|repo| crate::project::slug_and_hosts(repo, &[]).0)
            .collect();
        let mut apis = Apis::new(&profile);
        for repo in &project.repos {
            let found = Readable::of_project(&profile, &own, &project, repo, &linked, &peers);
            let readable = match found {
                Ok(readable) => readable,
                Err(why) => {
                    sources.push(Err(why));
                    continue;
                }
            };
            let RepoRef { host, slug } = &readable.repo;
            let branch = clone_of(&linked, host, slug).map_or("HEAD", |r| r.branch.as_str());
            let at = At::Branch(branch.to_owned());
            let key = readable.repo.to_string();
            let Some(at) = at.pinned(&key, pinned) else {
                continue;
            };
            let folder = if let Some(listed) = listed_folders {
                // Worked out again, it could be the one another repository was listed under.
                let Some(folder) = listed.get(&key) else {
                    continue;
                };
                folder.clone()
            } else {
                // The reader takes a path's first two parts as its repository.
                let same = slugs.iter().filter(|s| s.eq_ignore_ascii_case(slug));
                match same.count() > 1 && !host.eq_ignore_ascii_case(&own) {
                    true => format!("{slug}@{host}"),
                    false => slug.clone(),
                }
            };
            sources.push(match apis.of(&readable).await {
                Ok(api) => Ok(Source {
                    readable,
                    api,
                    at,
                    folder,
                }),
                Err(e) => Err(format!("{}: {e}", readable.name)),
            });
        }
        let (mut repos, mut labels, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        for source in &sources {
            let source = match source {
                Ok(source) => source,
                Err(why) => {
                    unread.push(why.clone());
                    continue;
                }
            };
            let (slug, shown) = (&source.readable.repo.slug, &source.readable.name);
            let mut walk = crate::docs::Walk::default();
            match crate::docs::from_github(&*source.api, slug, &source.at, &mut walk).await {
                Ok((docs, label, commit)) => {
                    left_out.extend(walk.left_out(shown));
                    let key = source.readable.repo.to_string();
                    folders.insert(key.clone(), source.folder.clone());
                    revisions.extend(commit.map(|commit| (key, commit)));
                    repos.push((source.folder.clone(), docs));
                    labels.push(label.replacen(slug, shown, 1));
                }
                Err(e) => unread.push(format!("{shown}: {e:#}")),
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
    answer["folders"] = json!(folders);
    Ok(Json(answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::GithubAuth;
    use crate::repo_account::{Connected, RepoAccount, RepoAccounts};

    const NOT_CONNECTED: &str = "corp.ghe.com/acme/app: no account is connected to it on \
        corp.ghe.com: connect one in Settings › GitHub and the tracker";

    /// Profile boss in `dir`, signed in to github.com unless `signed_out`, with an account
    /// connected to each of `repos` (host, owner/repo).
    fn boss(dir: &std::path::Path, signed_out: bool, repos: &[(&str, &str)]) -> Profile {
        let mut profile = Profile::open_in(dir, "boss").unwrap();
        profile.config.github = (!signed_out).then(|| GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let accounts = repos
            .iter()
            .map(|(host, slug)| Connected {
                repo: RepoRef {
                    host: (*host).into(),
                    slug: (*slug).into(),
                },
                account: RepoAccount::GhAuth {
                    user: "alice_corp".into(),
                },
            })
            .collect();
        let accounts = serde_json::to_vec(&RepoAccounts { accounts }).unwrap();
        std::fs::write(RepoAccounts::path(&profile.dir), accounts).unwrap();
        profile
    }

    fn project(repos: &[&str]) -> Project {
        let repos: Vec<String> = repos.iter().map(|repo| (*repo).to_owned()).collect();
        Project::new("shop", &repos, &[], None).unwrap()
    }

    /// Where `repo`'s documents are read, and whether that is with the profile's account.
    fn placed(profile: &Profile, repo: &str, linked: &[Repo]) -> Result<(String, bool), String> {
        let own = tracker::own_host(profile);
        Readable::of_project(profile, &own, &project(&[repo]), repo, linked, &[])
            .map(|r| (r.repo.to_string(), r.account == TrackerAccount::Profile))
    }

    #[test]
    fn a_projects_repository_is_read_on_its_own_host_never_with_the_profiles_account_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let connected = [
            ("corp.ghe.com", "acme/tools"),
            ("corp.ghe.com", "acme/many"),
            ("octo.ghe.com", "acme/many"),
        ];
        let profile = boss(dir.path(), false, &connected);
        let on = |repo: &str, profiles: bool| Ok((repo.to_owned(), profiles));
        let at = |repo: &str| placed(&profile, repo, &[]);
        assert_eq!(at("acme/web"), on("github.com/acme/web", true));
        assert_eq!(at("github.com/acme/web"), on("github.com/acme/web", true));
        let tools = on("corp.ghe.com/acme/tools", false);
        assert_eq!(at("corp.ghe.com/acme/tools"), tools);
        assert_eq!(at("acme/tools"), tools, "known only there");
        assert_eq!(at("corp.ghe.com/acme/app"), Err(NOT_CONNECTED.into()));
        let azure = "https://dev.azure.com/acme/Shop/_git/api";
        let other = "it is on Azure Repos, and documents are read only from GitHub";
        assert_eq!(at(azure), Err(format!("{azure}: {other}")));
        let asked = at("acme/many").unwrap_err();
        assert!(
            asked.contains("acme/many is on corp.ghe.com and octo.ghe.com: name the host"),
            "{asked}"
        );
        let clone = Repo {
            name: "many".into(),
            slug: "acme/many".into(),
            host: "github.com".into(),
            path: dir.path().join("many"),
            branch: "main".into(),
        };
        let ours = placed(&profile, "acme/many", &[clone]);
        assert_eq!(ours, on("github.com/acme/many", true), "as linked here");
    }

    #[test]
    fn a_projects_documents_problem_gives_every_reason_unless_one_repository_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let profile = boss(dir.path(), true, &[("corp.ghe.com", "acme/tools")]);
        let problem = |repos: &[&str]| documents_problem(&profile, &project(repos), &[]);
        let signed_out = format!("acme/web: {:#}", profile.github().unwrap_err());
        assert_eq!(
            problem(&["corp.ghe.com/acme/app", "acme/web"]),
            Some(format!("{NOT_CONNECTED}; {signed_out}"))
        );
        assert_eq!(problem(&["acme/web", "corp.ghe.com/acme/tools"]), None);
    }
}
