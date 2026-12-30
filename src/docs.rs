//! The Documents view (#1040): a folder's Markdown documents (`spec/`, `design/`,
//! `review/`, `docs/` and `README.md`) with their Mermaid diagrams. They come from a run's
//! result (the files its steps' patches created), a folder this agent shares (read now,
//! read-only), or a linked repository at a branch or a pull request's head (read on its own
//! GitHub host with the account it has there). The web UI serves them as a preview
//! ([`crate::preview::Previews`]) under [`DOCS_CSP`]: an opaque origin with no network,
//! where `ui/docs-reader.js` draws them with `ui/markdown.js` and the vendored Mermaid
//! (`vendor/mermaid`). The list and the preview carry metadata and review findings only;
//! the authenticated open route reads one listed document at a time.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::preview::{Files, PatchFile, clean};
use crate::tracker::{Api, GhApi};

/// The response headers of the documents sandbox: an opaque origin (no
/// `allow-same-origin`), scripts only from this server's `/docs-sandbox/` files (no inline
/// script, so nothing in a document or a diagram can run), styles inline too (Mermaid's
/// SVG has its own), no network, no forms, no frames.
pub const DOCS_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'none'; form-action 'none'; frame-src 'none'; frame-ancestors 'self'; base-uri 'none'";

/// Most bytes the reader opens in one document.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Most documents the view lists, far more than people write by hand.
pub const MAX_DOCS: usize = 5_000;
/// Most files and folders read in one folder or repository to find them.
pub const MAX_ENTRIES: usize = 50_000;
/// The folders whose Markdown documents the view shows, besides `README.md`.
pub const FOLDERS: [&str; 4] = ["spec", "design", "review", "docs"];
pub const README: &str = "README.md";
/// What the view says when a source has none.
pub const NONE_HERE: &str =
    "there are no documents here (Markdown in spec/, design/, review/, docs/ or README.md)";

/// All documents by their exact path, without loading their contents.
pub(crate) type Documents<'a> = BTreeMap<String, Document<'a>>;

pub(crate) struct Document<'a> {
    pub bytes: u64,
    origin: Origin<'a>,
}

/// How many more files and folders a source's walk may read, and whether it met more.
pub(crate) struct Walk {
    left: usize,
    cut: bool,
}

impl Default for Walk {
    fn default() -> Self {
        Self {
            left: MAX_ENTRIES,
            cut: false,
        }
    }
}

impl Walk {
    /// Whether the walk may read the entry it has just met.
    fn enter(&mut self) -> bool {
        self.cut |= self.left == 0;
        self.left = self.left.saturating_sub(1);
        !self.cut
    }

    /// What the view says it left out of `source`, when the walk stopped early.
    pub fn left_out(&self, source: &str) -> Option<String> {
        self.cut.then(|| {
            format!(
                "anything past the first {} files and folders of {source}",
                crate::llm::thousands(MAX_ENTRIES as u64)
            )
        })
    }
}

enum Origin<'a> {
    File(PathBuf),
    Patch(PatchFile<'a>),
    Blob {
        api: &'a dyn BlobApi,
        slug: String,
        oid: String,
    },
}

impl Document<'_> {
    pub fn too_large(&self) -> bool {
        self.bytes > MAX_BYTES as u64
    }

    pub async fn text(&self) -> Result<String> {
        if self.too_large() {
            bail!("the document is larger than {MAX_BYTES} bytes");
        }
        let bytes = self.bytes;
        let content = match &self.origin {
            Origin::File(path) => {
                let path = path.clone();
                tokio::task::spawn_blocking(move || read_file(&path, bytes)).await??
            }
            Origin::Patch(file) => return Ok(file.text()),
            Origin::Blob { api, slug, oid } => api.blob(slug, oid).await?,
        };
        if content.len() as u64 != bytes {
            bail!("the document changed size while opening it; list the documents again");
        }
        Ok(String::from_utf8_lossy(&content).into_owned())
    }
}

fn read_file(path: &Path, bytes: u64) -> Result<Vec<u8>> {
    // The index stores paths below a canonical root. Refuse a link substituted since
    // the walk, including one in a parent directory, and bound the read even on growth.
    if path.canonicalize()? != path {
        bail!("the document path changed while opening it");
    }
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != bytes || path.canonicalize()? != path {
        bail!("the document changed while opening it");
    }
    let mut content = Vec::new();
    file.take(bytes).read_to_end(&mut content)?;
    Ok(content)
}

/// Whether `path` (in the project) is a document the view shows.
pub fn documentable(path: &str) -> bool {
    clean(path).is_some()
        && (path == README
            || (path.to_ascii_lowercase().ends_with(".md")
                && FOLDERS.iter().any(|f| {
                    path.strip_prefix(f)
                        .is_some_and(|rest| rest.starts_with('/'))
                })))
}

/// The repository (`owner/repo`) `path` is in when it is a project's document (see
/// [`combine`]), and its path there; "" and `path` itself otherwise.
fn in_repo(path: &str) -> (&str, &str) {
    let mut parts = path.splitn(3, '/');
    if let (Some(owner), Some(repo), Some(rest)) = (parts.next(), parts.next(), parts.next())
        && !documentable(path)
        && documentable(rest)
    {
        return (&path[..owner.len() + 1 + repo.len()], rest);
    }
    ("", path)
}

/// Where `path` comes in reading order: the README, the spec, the design (in the review
/// pack's order), the reviews, then the rest of `docs/`; a project's repositories one after
/// the other, each in that order.
fn order_key(path: &str) -> (&str, usize, usize, &str) {
    let (repo, path) = in_repo(path);
    let (top, within) = if path == README {
        (0, 0)
    } else if path.starts_with("spec/") {
        (1, usize::from(path != "spec/SPEC.md"))
    } else if path.starts_with("design/") {
        (2, crate::preview::design_rank(path))
    } else if path.starts_with("review/") {
        let rank = crate::preview::REVIEWS.iter().position(|(p, _)| *p == path);
        (3, rank.unwrap_or(crate::preview::REVIEWS.len()))
    } else {
        (4, 0)
    };
    (repo, top, within, path)
}

/// `docs` in reading order.
pub(crate) fn ordered(docs: Documents<'_>) -> Vec<(String, Document<'_>)> {
    let mut list: Vec<_> = docs.into_iter().collect();
    list.sort_by(|a, b| order_key(&a.0).cmp(&order_key(&b.0)));
    list
}

/// The first `most` of `docs` in reading order, and how many others there are.
pub(crate) fn keep_first(docs: Documents<'_>, most: usize) -> (Documents<'_>, usize) {
    let more = docs.len().saturating_sub(most);
    if more == 0 {
        return (docs, 0);
    }
    (ordered(docs).into_iter().take(most).collect(), more)
}

/// A project's documents (#1158): those of each of its repositories, given as the folder
/// `owner/repo` with theirs, under `owner/repo/`.
pub(crate) fn combine(repos: Vec<(String, Documents<'_>)>) -> Documents<'_> {
    let mut docs = Documents::new();
    for (folder, theirs) in repos {
        for (path, doc) in theirs {
            docs.insert(format!("{folder}/{path}"), doc);
        }
    }
    docs
}

/// The documents a run's patches create, in step order (a later step's version wins).
pub(crate) fn from_patches<'a>(patches: impl IntoIterator<Item = &'a str>) -> Documents<'a> {
    let mut docs = Documents::new();
    for patch in patches {
        for (path, file) in crate::preview::patch_files(patch, documentable) {
            docs.insert(
                path,
                Document {
                    bytes: file.bytes() as u64,
                    origin: Origin::Patch(file),
                },
            );
        }
    }
    docs
}

/// The documents in `dir`, as far as `walk` goes, without following links or reading file
/// contents.
pub(crate) fn from_dir(dir: &Path, walk: &mut Walk) -> Result<Documents<'static>> {
    let mut docs = Documents::new();
    if !dir.symlink_metadata()?.is_dir() {
        return Ok(docs);
    }
    let dir = dir.canonicalize()?;
    let readme = dir.join(README);
    if let Ok(meta) = std::fs::symlink_metadata(&readme)
        && meta.is_file()
    {
        docs.insert(
            README.to_owned(),
            Document {
                bytes: meta.len(),
                origin: Origin::File(readme),
            },
        );
    }
    'walk: for top in FOLDERS {
        let root = dir.join(top);
        if std::fs::symlink_metadata(&root).map_or(true, |m| !m.is_dir()) {
            continue;
        }
        let mut stack = vec![(root, format!("{top}/"))];
        while let Some((folder, prefix)) = stack.pop() {
            if folder.canonicalize()? != folder {
                continue;
            }
            for entry in std::fs::read_dir(&folder)? {
                let entry = entry?;
                if !walk.enter() {
                    break 'walk;
                }
                let kind = entry.file_type()?;
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let Some(rel) = clean(&format!("{prefix}{name}")) else {
                    continue;
                };
                if kind.is_dir() {
                    stack.push((entry.path(), format!("{rel}/")));
                } else if kind.is_file() && documentable(&rel) {
                    docs.insert(
                        rel,
                        Document {
                            bytes: entry.metadata()?.len(),
                            origin: Origin::File(entry.path()),
                        },
                    );
                }
            }
        }
    }
    Ok(docs)
}

/// `value` as JSON that is inert inside a `<script type="application/json">` element: no
/// `<`, `>` or `&`, so no text in it can end the element or start markup.
pub fn script_json(value: &Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// The sandbox's page: the list and findings as inert JSON data, never markup.
pub(crate) fn site(title: &str, data: &Value) -> Files {
    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n<title>{}</title>\n\
         <link rel=\"stylesheet\" href=\"/docs-sandbox/docs-reader.css\">\n\
         <script type=\"application/json\" id=\"docs-data\">{}</script>\n\
         <script src=\"/docs-sandbox/markdown.js\" defer></script>\n\
         <script src=\"/docs-sandbox/mermaid.min.js\" defer></script>\n\
         <script src=\"/docs-sandbox/docs-reader.js\" defer></script>\n</head>\n<body>\n\
         <div id=\"docs-root\"><p>Loading the documents…</p></div>\n</body>\n</html>\n",
        crate::spec::escape_html(title),
        script_json(data),
    );
    Files::from([("index.html".to_owned(), html.into_bytes())])
}

/// Where in a linked repository to read the documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum At {
    Branch(String),
    /// A pull request, read at its head commit.
    Pull(u64),
    /// The commit an earlier listing was read at (see [`At::pinned`]).
    Commit(String),
}

/// The commit each GitHub repository (`host/owner/repo`) of a listing was read at.
pub(crate) type Revisions = BTreeMap<String, String>;

impl At {
    /// Where to open a listed document of `repo` (`host/owner/repo`): at the commit in
    /// `revisions`, so that new commits don't mix with the list, or `self` without any. None
    /// when the listing didn't read `repo`.
    pub(crate) fn pinned(self, repo: &str, revisions: Option<&Revisions>) -> Option<At> {
        match revisions {
            Some(revisions) => revisions.get(repo).cloned().map(At::Commit),
            None => Some(self),
        }
    }
}

fn is_commit(oid: &str) -> bool {
    (7..=64).contains(&oid.len()) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `name` is a branch name the view reads (letters, digits, `.`, `_`, `/`, `-`).
pub fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && !name.contains("//")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
}

const PULL_QUERY: &str = "query Pull($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { headRefOid headRefName } } }";

/// GraphQL's Blob.text can be truncated even below our limit. Fetch the complete
/// blob by the ID from the authorized tree, not a path or a moving branch name.
#[async_trait]
pub(crate) trait BlobApi: Api {
    async fn blob(&self, slug: &str, oid: &str) -> Result<Vec<u8>>;
}

#[async_trait]
impl BlobApi for GhApi {
    async fn blob(&self, slug: &str, oid: &str) -> Result<Vec<u8>> {
        let answer = self
            .rest("GET", &format!("repos/{slug}/git/blobs/{oid}"), None)
            .await?;
        let encoded = answer["content"]
            .as_str()
            .filter(|_| answer["encoding"] == "base64")
            .ok_or_else(|| anyhow!("GitHub did not return the document's contents"))?;
        Ok(data_encoding::BASE64.decode(encoded.replace(['\r', '\n'], "").as_bytes())?)
    }
}

/// The query for a revision's documents: metadata only, five levels at a time.
fn tree(depth: usize) -> String {
    let deeper = if depth > 1 {
        format!(" ... on Tree {{ {} }}", tree(depth - 1))
    } else {
        String::new()
    };
    format!("entries {{ name type mode object {{ ...B{deeper} }} }}")
}

const BLOB: &str = "fragment B on Blob { oid isBinary byteSize }";

fn docs_query() -> String {
    let folders: String = FOLDERS
        .iter()
        .map(|f| {
            format!(
                " {f}: object(expression: ${f}) {{ ... on Tree {{ {} }} }}",
                tree(5)
            )
        })
        .collect();
    let vars: String = FOLDERS.iter().map(|f| format!(", ${f}: String!")).collect();
    format!(
        "query Docs($owner: String!, $name: String!, $rev: String!, $readme: String!{vars}) \
         {{ repository(owner: $owner, name: $name) {{ commit: object(expression: $rev) \
         {{ oid }} readme: object(expression: $readme) \
         {{ ...B }}{folders} }} }} {BLOB}"
    )
}

fn blob<'a>(api: &'a dyn BlobApi, slug: &str, object: &Value) -> Option<Document<'a>> {
    if object["isBinary"] == true {
        return None;
    }
    let oid = object["oid"]
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Some(Document {
        bytes: object["byteSize"].as_u64()?,
        origin: Origin::Blob {
            api,
            slug: slug.to_owned(),
            oid: oid.to_owned(),
        },
    })
}

fn collect<'a>(
    api: &'a dyn BlobApi,
    slug: &str,
    folder: &str,
    entries: &Value,
    docs: &mut Documents<'a>,
    more: &mut Vec<String>,
    walk: &mut Walk,
) {
    for entry in entries.as_array().into_iter().flatten() {
        if !walk.enter() {
            return;
        }
        let Some(name) = entry["name"].as_str().filter(|n| !n.contains('/')) else {
            continue;
        };
        let Some(path) = clean(&format!("{folder}/{name}")) else {
            continue;
        };
        match entry["type"].as_str() {
            Some("blob") if documentable(&path) && entry["mode"] != 0o120000 => {
                if let Some(doc) = blob(api, slug, &entry["object"]) {
                    docs.insert(path, doc);
                }
            }
            Some("tree") => match entry["object"].get("entries") {
                Some(children) => collect(api, slug, &path, children, docs, more, walk),
                None => more.push(path),
            },
            _ => {}
        }
    }
}

/// The documents of GitHub repository `slug` (owner/repo) at `at`, read with `api` as far as
/// `walk` goes (GraphQL's trees have no `truncated` flag of their own), what they are
/// ("acme/app at main", "acme/app pull request #12 (feature, 1a2b3c4)"), and the commit they
/// were read at (None, without documents, when `at` doesn't exist).
pub(crate) async fn from_github<'a>(
    api: &'a dyn BlobApi,
    slug: &str,
    at: &At,
    walk: &mut Walk,
) -> Result<(Documents<'a>, String, Option<String>)> {
    let (owner, name) = slug
        .split_once('/')
        .filter(|_| crate::github::valid_repo_slug(slug))
        .ok_or_else(|| anyhow!("{slug} isn't owner/repo"))?;
    let (rev, label) = match at {
        At::Branch(branch) => {
            if !valid_branch(branch) {
                bail!("'{branch}' isn't a branch name");
            }
            (branch.clone(), format!("{slug} at {branch}"))
        }
        At::Pull(number) => {
            let reply = api
                .graphql(
                    PULL_QUERY,
                    json!({ "owner": owner, "name": name, "number": number }),
                )
                .await?;
            let pull = &reply.data["repository"]["pullRequest"];
            let Some(oid) = pull["headRefOid"].as_str().filter(|o| is_commit(o)) else {
                let why = reply.errors.first().map(|e| e.message.clone());
                bail!(
                    "{}",
                    why.unwrap_or_else(|| format!("{slug} has no pull request #{number}"))
                );
            };
            let head = pull["headRefName"].as_str().unwrap_or("its branch");
            (
                oid.to_owned(),
                format!("{slug} pull request #{number} ({head}, {})", &oid[..7]),
            )
        }
        At::Commit(oid) => {
            if !is_commit(oid) {
                bail!("'{oid}' isn't a commit");
            }
            (oid.clone(), format!("{slug} at {}", &oid[..7]))
        }
    };
    let mut vars = json!({
        "owner": owner, "name": name, "rev": rev, "readme": format!("{rev}:{README}")
    });
    for f in FOLDERS {
        vars[f] = json!(format!("{rev}:{f}"));
    }
    let reply = api.graphql(&docs_query(), vars).await?;
    let repo = &reply.data["repository"];
    if repo.is_null() || !reply.errors.is_empty() {
        let why = reply.errors.first().map(|e| e.message.clone());
        bail!(
            "{}",
            why.unwrap_or_else(|| format!("GitHub has no repository {slug} this account can read"))
        );
    }
    let mut docs = Documents::new();
    let Some(commit) = repo["commit"]["oid"].as_str().filter(|o| is_commit(o)) else {
        return Ok((docs, label, None));
    };
    if let Some(doc) = blob(api, slug, &repo["readme"]) {
        docs.insert(README.to_owned(), doc);
    }
    let mut more = Vec::new();
    for f in FOLDERS {
        let entries = &repo[f]["entries"];
        collect(api, slug, f, entries, &mut docs, &mut more, walk);
    }
    while !walk.cut
        && let Some(folder) = more.pop()
    {
        let query = format!(
            "query Docs($owner: String!, $name: String!, $folder: String!) \
             {{ repository(owner: $owner, name: $name) {{ folder: object(expression: $folder) \
             {{ ... on Tree {{ {} }} }} }} }} {BLOB}",
            tree(5)
        );
        let vars = json!({"owner": owner, "name": name, "folder": format!("{commit}:{folder}")});
        let reply = api.graphql(&query, vars).await?;
        let entries = &reply.data["repository"]["folder"]["entries"];
        if let Some(error) = reply.errors.first() {
            bail!("{}", error.message);
        }
        if !entries.is_array() {
            bail!("GitHub could not list {slug}/{folder}");
        }
        collect(api, slug, &folder, entries, &mut docs, &mut more, walk);
    }
    Ok((docs, label, Some(commit.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Reply;
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[tokio::test]
    async fn a_folders_documents_are_its_markdown_in_the_documented_folders_without_links() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for folder in [
            "spec",
            "design/adr",
            "review",
            "docs/guide",
            "src",
            "prototype",
        ] {
            std::fs::create_dir_all(d.join(folder)).unwrap();
        }
        for (path, text) in [
            ("README.md", "# App"),
            ("notes.md", "# Not a document"),
            ("spec/SPEC.md", "# Spec"),
            ("spec/openapi.json", "{}"),
            ("design/workflows.md", "# Workflows"),
            ("design/architecture.md", "# Architecture"),
            ("design/adr/0001-store.md", "# ADR 1"),
            ("design/diagram.png", "png"),
            ("review/technical.md", "# Technical"),
            ("docs/guide/start.md", "# Start"),
            ("src/lib.md", "# Code"),
            ("prototype/index.md", "# Prototype"),
        ] {
            std::fs::write(d.join(path), text).unwrap();
        }
        #[cfg(unix)]
        let outside = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            std::fs::write(outside.path().join("secret.md"), "secret").unwrap();
            std::os::unix::fs::symlink(outside.path().join("secret.md"), d.join("docs/link.md"))
                .unwrap();
            std::os::unix::fs::symlink(outside.path(), d.join("design/linked")).unwrap();
        }
        let docs = ordered(from_dir(d, &mut Walk::default()).unwrap());
        let paths: Vec<_> = docs.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "README.md",
                "spec/SPEC.md",
                "design/architecture.md",
                "design/workflows.md",
                "design/adr/0001-store.md",
                "review/technical.md",
                "docs/guide/start.md",
            ],
            "reading order; other folders, other files and links are left out"
        );
        std::fs::write(d.join(paths[4]), "# ADR 2").unwrap();
        assert_eq!(docs[4].1.text().await.unwrap(), "# ADR 2", "read on open");
        assert!(!documentable("design/../secret.md") && !documentable("docs"));
        assert!(!documentable("readme.md/x.md") && documentable("docs/a/B.MD"));
    }

    #[tokio::test]
    async fn a_runs_documents_are_the_markdown_its_patches_create() {
        let first = "diff --git a/design/architecture.md b/design/architecture.md\n\
            new file mode 100644\n--- /dev/null\n+++ b/design/architecture.md\n@@ -0,0 +1 @@\n+# Old\n\
            diff --git a/src/main.rs b/src/main.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/main.rs\n@@ -0,0 +1 @@\n+fn main() {}\n";
        let second = "diff --git a/design/architecture.md b/design/architecture.md\n\
            new file mode 100644\n--- /dev/null\n+++ b/design/architecture.md\n@@ -0,0 +1 @@\n+# New\n\
            diff --git a/README.md b/README.md\nindex 1..2 100644\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-a\n+b\n\
            diff --git a/docs/use.md b/docs/use.md\nnew file mode 100644\n--- /dev/null\n+++ b/docs/use.md\n@@ -0,0 +1 @@\n+Use it\n\\ No newline at end of file\n";
        let docs = from_patches([first, second]);
        assert_eq!(
            docs.keys().collect::<Vec<_>>(),
            ["design/architecture.md", "docs/use.md"],
            "only new Markdown files in the documented folders"
        );
        assert_eq!(
            docs["design/architecture.md"].text().await.unwrap(),
            "# New\n",
            "a later step wins"
        );
        assert_eq!(docs["docs/use.md"].bytes, 6);
        assert_eq!(docs["docs/use.md"].text().await.unwrap(), "Use it");
    }

    #[tokio::test]
    async fn a_projects_documents_keep_each_repositorys_reading_order_under_its_name() {
        let web = tempfile::tempdir().unwrap();
        let api = tempfile::tempdir().unwrap();
        for (dir, paths) in [
            (
                web.path(),
                &["docs/use.md", "README.md", "spec/SPEC.md"][..],
            ),
            (api.path(), &["design/architecture.md", "README.md"][..]),
        ] {
            for path in paths {
                let file = dir.join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, format!("# {path}")).unwrap();
            }
        }
        let read = |dir: &Path| from_dir(dir, &mut Walk::default()).unwrap();
        let docs = ordered(combine(vec![
            ("acme/web".to_owned(), read(web.path())),
            ("acme/api".to_owned(), read(api.path())),
        ]));
        let paths: Vec<_> = docs.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "acme/api/README.md",
                "acme/api/design/architecture.md",
                "acme/web/README.md",
                "acme/web/spec/SPEC.md",
                "acme/web/docs/use.md",
            ],
            "each repository's documents in reading order, under its owner/repo/"
        );
        assert_eq!(docs[3].1.text().await.unwrap(), "# spec/SPEC.md");
    }

    #[test]
    fn a_folders_walk_stops_at_its_limit_and_says_so_only_when_there_is_more() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "README.md",
            "spec/SPEC.md",
            "docs/a/one.md",
            "docs/a/two.md",
        ] {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "text").unwrap();
        }
        let read = |left| {
            let mut walk = Walk { left, cut: false };
            let docs = from_dir(dir.path(), &mut walk).unwrap();
            (docs.len(), walk.left_out("shared folder app"))
        };
        // The walk meets SPEC.md, the folder a, then its two documents.
        assert_eq!(read(4), (4, None));
        let more = "anything past the first 50,000 files and folders of shared folder app";
        assert_eq!(read(3), (3, Some(more.to_owned())));
        assert_eq!(read(1), (2, Some(more.to_owned())));
    }

    #[test]
    fn past_the_count_limit_the_first_documents_in_reading_order_are_kept() {
        let docs = || {
            ["docs/a.md", "design/workflows.md", "README.md", "spec/z.md"]
                .map(|path| {
                    let origin = Origin::File(PathBuf::new());
                    (path.to_owned(), Document { bytes: 1, origin })
                })
                .into_iter()
                .collect::<Documents>()
        };
        let (kept, more) = keep_first(docs(), 2);
        assert_eq!(kept.keys().collect::<Vec<_>>(), ["README.md", "spec/z.md"]);
        assert_eq!(more, 2);
        let (kept, more) = keep_first(docs(), 4);
        assert_eq!((kept.len(), more), (4, 0));
    }

    #[tokio::test]
    async fn a_repositorys_walk_stops_at_its_limit_without_asking_for_deeper_folders() {
        let api = Fake::default();
        // design/ has five entries with adr/0001.md, and docs/ has five nested folders. The
        // last one's entries need a query of their own.
        let mut walk = Walk {
            left: 9,
            cut: false,
        };
        let (docs, _, _) = from_github(&api, "acme/app", &At::Pull(12), &mut walk)
            .await
            .unwrap();
        assert_eq!(docs.len(), 3);
        assert!(walk.left_out("acme/app").is_some());
        assert_eq!(
            api.calls.lock().unwrap().len(),
            2,
            "the pull request and its tree only"
        );
    }

    #[test]
    fn the_sandbox_page_holds_the_documents_as_inert_data_under_a_strict_policy() {
        let hostile =
            "# Hi\n</script><script>alert(1)</script>\n<img src=x onerror=alert(2)> & more";
        let list = json!({
            "source": "shared folder app",
            "documents": [{"path": "docs/a.md", "bytes": 15, "too_large": false}],
            "findings": [{"suggestion": hostile}],
        });
        let files = site("App <b>", &list);
        assert_eq!(files.keys().collect::<Vec<_>>(), ["index.html"]);
        let html = String::from_utf8(files["index.html"].clone()).unwrap();
        assert!(
            !html.contains("<script>alert") && !html.contains("<img") && !html.contains("<b>"),
            "{html}"
        );
        assert!(html.contains("<title>App &lt;b&gt;</title>"));
        let start = html.find("id=\"docs-data\">").unwrap() + "id=\"docs-data\">".len();
        let end = start + html[start..].find("</script>").unwrap();
        let data: Value = serde_json::from_str(&html[start..end]).unwrap();
        assert_eq!(data, list, "the metadata and findings round-trip");
        assert_eq!(
            html.matches("<script").count(),
            4,
            "the data, markdown.js, mermaid.min.js and docs-reader.js only"
        );

        let directives: Vec<&str> = DOCS_CSP.split("; ").collect();
        assert_eq!(directives[0], "sandbox allow-scripts", "an opaque origin");
        for wanted in [
            "default-src 'none'",
            "script-src 'self'",
            "connect-src 'none'",
            "form-action 'none'",
            "frame-src 'none'",
            "base-uri 'none'",
        ] {
            assert!(directives.contains(&wanted), "{wanted}");
        }
        assert!(!DOCS_CSP.contains("allow-same-origin") && !DOCS_CSP.contains("allow-popups"));
    }

    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<(String, Value)>>,
        opened: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl BlobApi for Fake {
        async fn blob(&self, slug: &str, oid: &str) -> Result<Vec<u8>> {
            self.opened.lock().unwrap().push(format!("{slug}/{oid}"));
            Ok(b"# ADR".to_vec())
        }
    }

    #[async_trait]
    impl Api for Fake {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            let name = query.split_whitespace().nth(1).unwrap_or_default();
            let name = name.split('(').next().unwrap().to_owned();
            self.calls
                .lock()
                .unwrap()
                .push((name.clone(), variables.clone()));
            assert!(!query.contains("text"), "no document text in the listing");
            let blob =
                |oid: &str, size: usize| json!({ "oid": oid, "isBinary": false, "byteSize": size });
            let mut data = match name.as_str() {
                "Pull" if variables["number"] == 12 => json!({ "repository": { "pullRequest": {
                    "headRefOid": "1a2b3c4d5e6f", "headRefName": "feature" } } }),
                "Pull" => json!({ "repository": { "pullRequest": null } }),
                "Docs" if variables["folder"] == "1a2b3c4d5e6f:docs/a/b/c/d/e" => json!({
                    "repository": {"folder": {"entries": [
                        {"name": "deep.md", "type": "blob", "object": blob("abcd", 17)}
                    ]}}
                }),
                "Docs" => json!({ "repository": {
                    "readme": blob("aaaa", MAX_BYTES + 1),
                    "spec": null,
                    "design": { "entries": [
                        { "name": "architecture.md", "type": "blob", "object": blob("bbbb", MAX_BYTES) },
                        { "name": "logo.md", "type": "blob", "object": { "oid": "abcd", "isBinary": true, "byteSize": 10 } },
                        { "name": "notes.txt", "type": "blob", "object": blob("cccc", 1) },
                        { "name": "adr", "type": "tree", "object": { "entries": [
                            { "name": "0001.md", "type": "blob", "object": blob("dddd", 5) },
                        ] } },
                    ] },
                    "review": null,
                    "docs": { "entries": [
                        { "name": "../escape.md", "type": "blob", "object": blob("eeee", 2) },
                        { "name": "link.md", "mode": 40960, "type": "blob", "object": blob("ffff", 4) },
                    ] },
                } }),
                _ => Value::Null,
            };
            if let Some(rev) = variables["rev"].as_str() {
                let branch = matches!(rev, "main" | "feature");
                let oid = if branch { "1a2b3c4d5e6f" } else { rev };
                data["repository"]["commit"] = json!({ "oid": oid });
            }
            if variables["docs"] == "1a2b3c4d5e6f:docs" || variables["docs"] == "feature:docs" {
                let mut subtree = json!({});
                for name in ["e", "d", "c", "b", "a"] {
                    subtree =
                        json!({"entries": [{"name": name, "type": "tree", "object": subtree}]});
                }
                data["repository"]["docs"] = subtree;
            }
            Ok(Reply {
                data,
                errors: vec![],
                retry_after: None,
            })
        }
    }

    #[tokio::test]
    async fn a_linked_repositorys_documents_are_read_at_a_branch_or_a_pull_requests_head() {
        let api = Fake::default();
        let mut walk = Walk::default();
        let (docs, label, _) = from_github(&api, "acme/app", &At::Branch("main".into()), &mut walk)
            .await
            .unwrap();
        assert_eq!(label, "acme/app at main");
        assert_eq!(
            docs.keys().collect::<Vec<_>>(),
            ["README.md", "design/adr/0001.md", "design/architecture.md"],
            "nested folders are read; binary files, other files and unsafe paths are not"
        );
        {
            let calls = api.calls.lock().unwrap();
            assert_eq!(calls[0].1["readme"], "main:README.md");
            assert_eq!(calls[0].1["design"], "main:design");
        }

        assert!(docs[README].too_large());
        assert!(docs[README].text().await.is_err());
        assert!(!docs["design/architecture.md"].too_large());
        assert!(api.opened.lock().unwrap().is_empty());
        let (docs, label, _) = from_github(&api, "acme/app", &At::Pull(12), &mut walk)
            .await
            .unwrap();
        assert_eq!(walk.left_out("acme/app"), None);
        assert_eq!(docs["docs/a/b/c/d/e/deep.md"].bytes, 17);
        assert_eq!(docs["design/adr/0001.md"].text().await.unwrap(), "# ADR");
        assert_eq!(*api.opened.lock().unwrap(), ["acme/app/dddd"]);
        assert_eq!(label, "acme/app pull request #12 (feature, 1a2b3c4)");
        let calls = api.calls.lock().unwrap().clone();
        assert_eq!(calls[1].0, "Pull");
        assert_eq!(
            calls[2].1["docs"], "1a2b3c4d5e6f:docs",
            "read at the head commit"
        );

        let err = from_github(&api, "acme/app", &At::Pull(13), &mut walk)
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "acme/app has no pull request #13");
        let secret = At::Branch("main:secret".into());
        let err = from_github(&api, "acme/app", &secret, &mut walk)
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("isn't a branch name"));
        assert_eq!(
            api.calls.lock().unwrap().len(),
            5,
            "a bad branch asks nothing"
        );
        assert!(!valid_branch("a..b") && !valid_branch("-x") && valid_branch("feat/x-1.2"));
    }

    #[tokio::test]
    async fn a_listed_document_opens_at_the_commit_it_was_listed_at_after_new_commits() {
        let api = Fake::default();
        for at in [At::Branch("feature".into()), At::Pull(12)] {
            let (docs, _, commit) = from_github(&api, "acme/app", &at, &mut Walk::default())
                .await
                .unwrap();
            assert_eq!(commit.as_deref(), Some("1a2b3c4d5e6f"));
            assert!(
                docs.contains_key("docs/a/b/c/d/e/deep.md"),
                "deeper folders are read at the listing's commit, not the moving {at:?}"
            );
            api.calls.lock().unwrap().clear();
            let listed = Revisions::from([("acme/app".to_owned(), commit.unwrap())]);
            let pinned = at.clone().pinned("acme/app", Some(&listed)).unwrap();
            from_github(&api, "acme/app", &pinned, &mut Walk::default())
                .await
                .unwrap();
            let calls = std::mem::take(&mut *api.calls.lock().unwrap());
            assert_eq!(calls[0].0, "Docs", "the current head isn't asked for");
            assert_eq!(calls[0].1["readme"], "1a2b3c4d5e6f:README.md");
            assert_eq!(calls[0].1["docs"], "1a2b3c4d5e6f:docs");
            assert_eq!(at.clone().pinned("acme/new", Some(&listed)), None);
            assert_eq!(at.clone().pinned("acme/app", None), Some(at));
        }
        let bad = At::Commit("main:secret".into());
        let read = from_github(&api, "acme/app", &bad, &mut Walk::default()).await;
        assert!(read.is_err() && api.calls.lock().unwrap().is_empty());
    }
}
