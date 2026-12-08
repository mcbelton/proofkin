//! The Documents view (#1040): a folder's Markdown documents (`spec/`, `design/`,
//! `review/`, `docs/` and `README.md`) with their Mermaid diagrams. They come from a run's
//! result (the files its steps' patches created), a folder this agent shares (read now,
//! read-only), or a linked repository at a branch or a pull request's head (read through
//! GitHub with the profile's account). The web UI serves them as a preview
//! ([`crate::preview::Previews`]) under [`DOCS_CSP`]: an opaque origin with no network,
//! where `ui/docs-reader.js` draws them with `ui/markdown.js` and the vendored Mermaid
//! (`vendor/mermaid`). The page that opens the view gets the preview's address and the
//! documents' paths, never their text; only the findings of a model's review
//! (`review/ai-review.md`, see [`crate::docs_review`]) reach it, as text to pick from.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use crate::preview::{Files, clean};
use crate::tracker::Api;

/// The response headers of the documents sandbox: an opaque origin (no
/// `allow-same-origin`), scripts only from this server's `/docs-sandbox/` files (no inline
/// script, so nothing in a document or a diagram can run), styles inline too (Mermaid's
/// SVG has its own), no network, no forms, no frames.
pub const DOCS_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'none'; form-action 'none'; frame-src 'none'; frame-ancestors 'self'; base-uri 'none'";

/// Most bytes and documents one view holds.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_DOCS: usize = 400;
/// The folders whose Markdown documents the view shows, besides `README.md`.
pub const FOLDERS: [&str; 4] = ["spec", "design", "review", "docs"];
pub const README: &str = "README.md";
/// What the view says when a source has none.
pub const NONE_HERE: &str =
    "there are no documents here (Markdown in spec/, design/, review/, docs/ or README.md)";

/// Documents by path (in the project) to their text.
pub type Documents = BTreeMap<String, String>;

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

fn keep(docs: &mut Documents, total: &mut usize, path: String, text: String) -> bool {
    let before = docs.get(&path).map(String::len);
    let after = *total - before.unwrap_or(0) + text.len();
    if (before.is_none() && docs.len() >= MAX_DOCS) || after > MAX_BYTES {
        return false;
    }
    *total = after;
    docs.insert(path, text);
    true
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
pub fn ordered(docs: &Documents) -> Vec<(&str, &str)> {
    let mut list: Vec<(&str, &str)> = docs.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    list.sort_by(|a, b| order_key(a.0).cmp(&order_key(b.0)));
    list
}

/// A project's documents (#1158): those of each of its repositories, given as `owner/repo`
/// with theirs, under `owner/repo/`; within the view's limits, the repositories given first
/// and the documents early in reading order come first.
pub fn combine(repos: &[(String, Documents)]) -> Documents {
    let (mut docs, mut total) = (Documents::new(), 0);
    for (slug, theirs) in repos {
        for (path, text) in ordered(theirs) {
            keep(
                &mut docs,
                &mut total,
                format!("{slug}/{path}"),
                text.to_owned(),
            );
        }
    }
    docs
}

/// The documents a run's patches create, in step order (a later step's version wins).
pub fn from_patches<'a>(patches: impl IntoIterator<Item = &'a str>) -> Documents {
    let (mut docs, mut total) = (Documents::new(), 0);
    for patch in patches {
        for (path, content) in crate::preview::new_files_in_patch(patch, documentable) {
            let text = String::from_utf8_lossy(&content).into_owned();
            keep(&mut docs, &mut total, path, text);
        }
    }
    docs
}

/// The documents in `dir`, read now; symbolic links are not followed. Within the limits,
/// documents early in reading order come first.
pub fn from_dir(dir: &Path) -> Documents {
    let mut candidates = Vec::new();
    let readme = dir.join(README);
    if let Ok(meta) = std::fs::symlink_metadata(&readme)
        && meta.is_file()
    {
        candidates.push((README.to_owned(), meta.len(), readme));
    }
    for top in FOLDERS {
        let root = dir.join(top);
        if std::fs::symlink_metadata(&root).map_or(true, |m| !m.is_dir()) {
            continue;
        }
        let mut stack = vec![(root, format!("{top}/"))];
        while let Some((folder, prefix)) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten().take(MAX_DOCS * 10) {
                let (Ok(kind), Some(name)) = (
                    entry.file_type(),
                    entry.file_name().to_str().map(str::to_owned),
                ) else {
                    continue;
                };
                let Some(rel) = clean(&format!("{prefix}{name}")) else {
                    continue;
                };
                if kind.is_dir() && stack.len() < MAX_DOCS {
                    stack.push((entry.path(), format!("{rel}/")));
                } else if kind.is_file()
                    && documentable(&rel)
                    && let Ok(meta) = entry.metadata()
                {
                    candidates.push((rel, meta.len(), entry.path()));
                }
            }
        }
    }
    candidates.sort_by(|a, b| order_key(&a.0).cmp(&order_key(&b.0)));
    let (mut docs, mut total) = (Documents::new(), 0);
    for (rel, size, path) in candidates {
        if size as usize > MAX_BYTES {
            continue;
        }
        if let Ok(content) = std::fs::read(path) {
            keep(
                &mut docs,
                &mut total,
                rel,
                String::from_utf8_lossy(&content).into_owned(),
            );
        }
    }
    docs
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

/// The sandbox's page for `docs`: the documents as JSON data (never markup), with the
/// findings of a model's review among them ([`crate::docs_review`]) to show beside their
/// documents, read by `ui/docs-reader.js`, which this server serves under `/docs-sandbox/`.
pub fn site(title: &str, source: &str, docs: &Documents) -> Files {
    let documents: Vec<Value> = ordered(docs)
        .into_iter()
        .map(|(path, text)| json!({ "path": path, "text": text }))
        .collect();
    let findings: Vec<Value> = crate::docs_review::findings_in(docs)
        .iter()
        .map(crate::docs_review::Finding::json)
        .collect();
    let data = json!({
        "title": title,
        "source": source,
        "documents": documents,
        "review": crate::docs_review::REVIEW,
        "findings": findings,
    });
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
        script_json(&data),
    );
    Files::from([("index.html".to_owned(), html.into_bytes())])
}

/// Where in a linked repository to read the documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum At {
    Branch(String),
    /// A pull request, read at its head commit.
    Pull(u64),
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

/// The query for a revision's documents: README.md and each folder's tree, five levels
/// deep, with the text of each file.
fn docs_query() -> String {
    fn tree(depth: usize) -> String {
        let deeper = if depth > 1 {
            format!(" ... on Tree {{ {} }}", tree(depth - 1))
        } else {
            String::new()
        };
        format!("entries {{ path type object {{ ...B{deeper} }} }}")
    }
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
        "query Docs($owner: String!, $name: String!, $readme: String!{vars}) \
         {{ repository(owner: $owner, name: $name) {{ readme: object(expression: $readme) \
         {{ ...B }}{folders} }} }} fragment B on Blob {{ text isBinary byteSize }}"
    )
}

fn blob_text(object: &Value) -> Option<String> {
    object["text"]
        .as_str()
        .filter(|_| object["isBinary"].as_bool() == Some(false))
        .map(str::to_owned)
}

fn collect(entries: &Value, docs: &mut Documents, total: &mut usize) {
    for entry in entries.as_array().into_iter().flatten() {
        let Some(path) = entry["path"].as_str() else {
            continue;
        };
        match entry["type"].as_str() {
            Some("blob") if documentable(path) => {
                if let Some(text) = blob_text(&entry["object"]) {
                    keep(docs, total, path.to_owned(), text);
                }
            }
            Some("tree") => collect(&entry["object"]["entries"], docs, total),
            _ => {}
        }
    }
}

/// The documents of GitHub repository `slug` (owner/repo) at `at`, read with `api`, and
/// what they are ("acme/app at main", "acme/app pull request #12 (feature, 1a2b3c4)").
pub async fn from_github(api: &dyn Api, slug: &str, at: &At) -> Result<(Documents, String)> {
    let (owner, name) = slug
        .split_once('/')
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
            let Some(oid) = pull["headRefOid"]
                .as_str()
                .filter(|o| o.len() >= 7 && o.bytes().all(|b| b.is_ascii_hexdigit()))
            else {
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
    };
    let mut vars = json!({ "owner": owner, "name": name, "readme": format!("{rev}:{README}") });
    for f in FOLDERS {
        vars[f] = json!(format!("{rev}:{f}"));
    }
    let reply = api.graphql(&docs_query(), vars).await?;
    let repo = &reply.data["repository"];
    if repo.is_null() {
        let why = reply.errors.first().map(|e| e.message.clone());
        bail!(
            "{}",
            why.unwrap_or_else(|| format!("GitHub has no repository {slug} this account can read"))
        );
    }
    let (mut docs, mut total) = (Documents::new(), 0);
    if let Some(text) = blob_text(&repo["readme"]) {
        keep(&mut docs, &mut total, README.to_owned(), text);
    }
    for f in FOLDERS {
        collect(&repo[f]["entries"], &mut docs, &mut total);
    }
    Ok((docs, label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Reply;
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[test]
    fn a_folders_documents_are_its_markdown_in_the_documented_folders_without_links() {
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
        let docs = from_dir(d);
        let paths: Vec<&str> = ordered(&docs).into_iter().map(|(p, _)| p).collect();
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
        assert_eq!(docs["design/adr/0001-store.md"], "# ADR 1");
        assert!(!documentable("design/../secret.md") && !documentable("docs"));
        assert!(!documentable("readme.md/x.md") && documentable("docs/a/B.MD"));
    }

    #[test]
    fn a_runs_documents_are_the_markdown_its_patches_create() {
        let first = "diff --git a/design/architecture.md b/design/architecture.md\n\
            new file mode 100644\n--- /dev/null\n+++ b/design/architecture.md\n@@ -0,0 +1 @@\n+# Old\n\
            diff --git a/src/main.rs b/src/main.rs\nnew file mode 100644\n--- /dev/null\n+++ b/src/main.rs\n@@ -0,0 +1 @@\n+fn main() {}\n";
        let second = "diff --git a/design/architecture.md b/design/architecture.md\n\
            new file mode 100644\n--- /dev/null\n+++ b/design/architecture.md\n@@ -0,0 +1 @@\n+# New\n\
            diff --git a/README.md b/README.md\nindex 1..2 100644\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-a\n+b\n\
            diff --git a/docs/use.md b/docs/use.md\nnew file mode 100644\n--- /dev/null\n+++ b/docs/use.md\n@@ -0,0 +1 @@\n+Use it\n";
        let docs = from_patches([first, second]);
        assert_eq!(
            docs.keys().collect::<Vec<_>>(),
            ["design/architecture.md", "docs/use.md"],
            "only new Markdown files in the documented folders"
        );
        assert_eq!(
            docs["design/architecture.md"], "# New\n",
            "a later step wins"
        );
    }

    #[test]
    fn a_projects_documents_keep_each_repositorys_reading_order_under_its_name() {
        let repo = |paths: &[&str]| -> Documents {
            paths
                .iter()
                .map(|p| ((*p).to_owned(), format!("# {p}")))
                .collect()
        };
        let web = repo(&["docs/use.md", "README.md", "spec/SPEC.md"]);
        let api = repo(&["design/architecture.md", "README.md"]);
        let repos = [("acme/web".to_owned(), web), ("acme/api".to_owned(), api)];
        let docs = combine(&repos);
        let paths: Vec<&str> = ordered(&docs).into_iter().map(|(p, _)| p).collect();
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
        assert_eq!(docs["acme/web/spec/SPEC.md"], "# spec/SPEC.md");
    }

    #[test]
    fn the_sandbox_page_holds_the_documents_as_inert_data_under_a_strict_policy() {
        let hostile =
            "# Hi\n</script><script>alert(1)</script>\n<img src=x onerror=alert(2)> & more";
        let docs = Documents::from([("docs/a.md".to_owned(), hostile.to_owned())]);
        let files = site("App <b>", "shared folder app", &docs);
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
        assert_eq!(
            data["documents"][0]["text"], hostile,
            "the text round-trips"
        );
        assert_eq!(data["source"], "shared folder app");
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
            let blob =
                |text: &str| json!({ "text": text, "isBinary": false, "byteSize": text.len() });
            let data = match name.as_str() {
                "Pull" if variables["number"] == 12 => json!({ "repository": { "pullRequest": {
                    "headRefOid": "1a2b3c4d5e6f", "headRefName": "feature" } } }),
                "Pull" => json!({ "repository": { "pullRequest": null } }),
                "Docs" => json!({ "repository": {
                    "readme": blob("# App"),
                    "spec": null,
                    "design": { "entries": [
                        { "path": "design/architecture.md", "type": "blob", "object": blob("# Architecture") },
                        { "path": "design/logo.png", "type": "blob", "object": { "text": null, "isBinary": true } },
                        { "path": "design/notes.txt", "type": "blob", "object": blob("x") },
                        { "path": "design/adr", "type": "tree", "object": { "entries": [
                            { "path": "design/adr/0001.md", "type": "blob", "object": blob("# ADR") },
                        ] } },
                    ] },
                    "review": null,
                    "docs": { "entries": [
                        { "path": "docs/../escape.md", "type": "blob", "object": blob("no") },
                    ] },
                } }),
                _ => Value::Null,
            };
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
        let (docs, label) = from_github(&api, "acme/app", &At::Branch("main".into()))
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

        let (_, label) = from_github(&api, "acme/app", &At::Pull(12)).await.unwrap();
        assert_eq!(label, "acme/app pull request #12 (feature, 1a2b3c4)");
        let calls = api.calls.lock().unwrap().clone();
        assert_eq!(calls[1].0, "Pull");
        assert_eq!(
            calls[2].1["docs"], "1a2b3c4d5e6f:docs",
            "read at the head commit"
        );

        let err = from_github(&api, "acme/app", &At::Pull(13))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "acme/app has no pull request #13");
        let err = from_github(&api, "acme/app", &At::Branch("main:secret".into()))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("isn't a branch name"));
        assert_eq!(
            api.calls.lock().unwrap().len(),
            4,
            "a bad branch asks nothing"
        );
        assert!(!valid_branch("a..b") && !valid_branch("-x") && valid_branch("feat/x-1.2"));
    }
}
