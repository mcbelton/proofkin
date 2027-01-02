// The tests of a project's documents: listing and opening them, the repositories and accounts
// they are read with, and the Documents dialog and its reader.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

async fn documents_post(port: u16, token: Option<&str>, path: Option<&str>) -> Response {
    let mut body = json!({"share": "app"});
    let route = if let Some(path) = path {
        body["path"] = json!(path);
        "/api/documents/open"
    } else {
        "/api/documents"
    };
    request(
        port,
        "POST",
        route,
        &format!("127.0.0.1:{port}"),
        token,
        Some(&body.to_string()),
    )
    .await
}

#[tokio::test]
async fn documents_open_individually_up_to_two_mib_regardless_of_their_total_size() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    std::fs::create_dir(app.path().join("docs")).unwrap();
    let limit = 2 * 1024 * 1024;
    let files = [
        ("README.md", "a".repeat(limit - 1)),
        ("docs/more.md", "é".repeat(100)),
    ];
    for (path, text) in &files {
        std::fs::write(app.path().join(path), text).unwrap();
    }
    let (agent, port, token) = solo_ui(home.path()).await;
    let mut shares = ShareStore::with_data(home.path().join("data"));
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    agent.set_shares(shares);
    let listed = documents_post(port, Some(&token), None).await.json();
    assert_eq!(listed["limit_bytes"], limit);
    assert_eq!(listed["total"], 2);
    assert_eq!(listed["left_out"], json!([]));
    assert_eq!(listed["documents"].as_array().unwrap().len(), 2);
    for (i, (path, text)) in files.into_iter().enumerate() {
        assert_eq!(
            listed["documents"][i],
            json!({"path": path, "bytes": text.len(), "too_large": false})
        );
        let opened = documents_post(port, Some(&token), Some(path)).await;
        assert_eq!(opened.status, 200);
        assert_eq!(
            opened.json(),
            json!({"path": path, "bytes": text.len(), "text": text})
        );
    }
    for size in [limit, limit + 1] {
        std::fs::write(app.path().join("README.md"), vec![b'x'; size]).unwrap();
        let listed = documents_post(port, Some(&token), None).await.json();
        assert_eq!(
            listed["documents"][0],
            json!({"path": "README.md", "bytes": size, "too_large": size > limit})
        );
        let opened = documents_post(port, Some(&token), Some("README.md")).await;
        assert_eq!(opened.status, 200);
        if size == limit {
            assert_eq!(opened.json()["text"].as_str().unwrap().len(), limit);
        } else {
            assert_eq!(
                opened.json(),
                json!({"path": "README.md", "bytes": size, "too_large": true})
            );
        }
    }
    agent.shutdown().await;
}

#[tokio::test]
async fn documents_open_past_400_but_only_for_listed_paths_with_current_access() {
    let home = tempfile::tempdir().unwrap();
    let app = home.path().join("app");
    std::fs::create_dir_all(app.join("docs")).unwrap();
    std::fs::write(home.path().join("secret.md"), "outside").unwrap();
    std::fs::write(app.join("notes.md"), "not listed").unwrap();
    std::fs::write(app.join("README.md"), "first").unwrap();
    for i in 0..401 {
        std::fs::write(app.join(format!("docs/{i:03}.md")), "body").unwrap();
    }
    let oversized = 2 * 1024 * 1024 + 1;
    std::fs::write(app.join("docs/400.md"), vec![b'x'; oversized]).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(home.path().join("secret.md"), app.join("docs/000-link.md"))
        .unwrap();
    let (agent, port, token) = solo_ui(home.path()).await;
    let mut shares = ShareStore::with_data(home.path().join("data"));
    shares.add("app", &app, Access::ReadOnly).unwrap();
    agent.set_shares(shares);
    let listed = documents_post(port, Some(&token), None).await.json();
    assert_eq!(listed["total"], 402);
    assert_eq!(listed["documents"].as_array().unwrap().len(), 402);
    assert_eq!(listed["left_out"], json!([]));
    assert_eq!(listed["documents"][400]["path"], "docs/399.md");
    assert_eq!(
        listed["documents"][401],
        json!({"path": "docs/400.md", "bytes": oversized, "too_large": true})
    );
    let opened = documents_post(port, Some(&token), Some("docs/399.md")).await;
    assert_eq!(opened.json()["text"], "body");
    let large = documents_post(port, Some(&token), Some("docs/400.md")).await;
    assert_eq!(large.json(), listed["documents"][401]);
    let denied = documents_post(port, None, Some("README.md")).await;
    assert_eq!(denied.status, 401);
    for path in [
        "notes.md",
        "docs/missing.md",
        "docs/000-link.md",
        "docs/../README.md",
        "docs/../../secret.md",
        r"docs\..\..\secret.md",
        "/README.md",
        app.join("README.md").to_str().unwrap(),
    ] {
        let denied = documents_post(port, Some(&token), Some(path)).await;
        assert_eq!(denied.status, 404, "{path}: {}", denied.body);
        assert!(denied.json()["error"].is_string());
    }
    agent.set_shares(ShareStore::with_data(home.path().join("data")));
    let list = documents_post(port, Some(&token), None).await;
    let open = documents_post(port, Some(&token), Some("README.md")).await;
    assert_eq!(list.status, 400);
    assert_eq!(open.status, list.status);
    assert_eq!(open.json(), list.json());
    agent.shutdown().await;
}

/// Past 5,000 documents, the view lists the first in reading order, says how many it left out
/// and opens none of those. A run's patch stands in for generated documentation.
#[tokio::test]
async fn documents_past_the_count_limit_are_left_out_with_a_note_and_do_not_open() {
    let home = tempfile::tempdir().unwrap();
    let text = "docs @worker write them";
    let plan = proofkin::plan::Plan::parse(text).unwrap();
    let run = proofkin::runs::RunRecord::new("solo", "id", text, &plan, &Default::default(), 0);
    let runs = Profile::open_in(home.path(), "solo").unwrap().runs_dir();
    run.save(&runs).unwrap();
    let patch: String = (0..5_001)
        .map(|i| format!("docs/{i:04}.md"))
        .chain(["spec/SPEC.md".to_owned()])
        .map(|path| {
            format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n\
                 +++ b/{path}\n@@ -0,0 +1 @@\n+text\n"
            )
        })
        .collect();
    std::fs::create_dir_all(runs.join(&run.id)).unwrap();
    std::fs::write(runs.join(&run.id).join("docs.patch"), patch).unwrap();
    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let body = json!({"run": run.id, "step": "docs"});
    let listed = request(
        port,
        "POST",
        "/api/documents",
        &host,
        Some(&token),
        Some(&body.to_string()),
    )
    .await
    .json();
    let documents = listed["documents"].as_array().unwrap();
    assert_eq!(listed["total"], 5_002);
    assert_eq!(documents.len(), 5_000);
    assert_eq!(
        listed["left_out"],
        json!(["2 past the first 5,000 documents"])
    );
    assert_eq!(documents[0]["path"], "spec/SPEC.md");
    assert_eq!(documents[4_999]["path"], "docs/4998.md");
    for (path, status) in [("docs/4998.md", 200), ("docs/4999.md", 404)] {
        let body = json!({"run": run.id, "step": "docs", "path": path});
        let opened = request(
            port,
            "POST",
            "/api/documents/open",
            &host,
            Some(&token),
            Some(&body.to_string()),
        )
        .await;
        assert_eq!(opened.status, status, "{path}: {}", opened.body);
    }
    agent.shutdown().await;
}

/// The Documents view (#1040) lists a shared design package's documents, README first.
/// The sandbox and its scripts have their own content security policy. Neither the
/// list nor the sandbox page contains the documents' text.
#[tokio::test]
async fn the_documents_view_lists_a_design_packages_documents_and_serves_them_in_the_sandbox() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    proofkin::spec::init(app.path(), "Wishlist", false).unwrap();
    proofkin::design::init(app.path(), "Wishlist", false).unwrap();
    std::fs::write(
        app.path().join("README.md"),
        "# Wishlist\n\n</script><script>steal()</script><img src=x onerror=steal()>\n",
    )
    .unwrap();
    let empty = tempfile::tempdir().unwrap();
    std::fs::write(empty.path().join("notes.txt"), "not a document").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    for (name, path) in [("app", app.path()), ("empty", empty.path())] {
        shares
            .add_with(name, path, Access::ReadOnly, Default::default(), false)
            .unwrap();
    }
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let share = r#"{"share":"app"}"#;
    let anonymous = request(port, "POST", "/api/documents", &host, None, Some(share)).await;
    assert_eq!(anonymous.status, 401, "opening documents needs the token");
    let made = request(
        port,
        "POST",
        "/api/documents",
        &host,
        Some(token),
        Some(share),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let answer = made.json();
    assert_eq!(answer["source"], "shared folder app");
    let paths: Vec<&str> = answer["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths[0], "README.md", "{paths:?}");
    assert_eq!(paths[1], "spec/SPEC.md", "{paths:?}");
    for path in [
        "design/architecture.md",
        "design/workflows.md",
        "design/threat-model.md",
        "design/adr/ADR-0001-cursor-paging.md",
        "review/leadership.md",
    ] {
        assert!(paths.contains(&path), "{path} in {paths:?}");
    }
    assert!(
        !paths.iter().any(|p| p.starts_with("prototype/")),
        "{paths:?}"
    );
    // Only an authenticated open returns text.
    assert!(!made.body.contains("steal()"), "{}", made.body);
    assert!(!made.body.contains("Member"), "{}", made.body);

    let url = answer["url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("/preview/") && url.ends_with('/'), "{url}");
    let page = request(port, "GET", &url, &host, None, None).await;
    assert_eq!(page.status, 200);
    let policy = proofkin::docs::DOCS_CSP.to_ascii_lowercase();
    let policy_of = |headers: &str| {
        headers
            .lines()
            .find_map(|l| l.strip_prefix("content-security-policy: "))
            .map(|p| p.trim().to_owned())
    };
    assert_eq!(
        policy_of(&page.headers),
        Some(policy.clone()),
        "{}",
        page.headers
    );
    for directive in [
        "sandbox allow-scripts;",
        "default-src 'none'",
        "connect-src 'none'",
        "form-action 'none'",
        "frame-src 'none'",
    ] {
        assert!(page.headers.contains(directive), "{directive}");
    }
    assert!(!page.headers.contains("allow-same-origin"));
    assert!(page.headers.contains("x-content-type-options: nosniff"));
    // The index is data, and the only scripts are the reader's.
    assert!(
        page.body
            .contains(r#"<script type="application/json" id="docs-data">"#)
    );
    assert_eq!(page.body.matches("<script").count(), 4, "{}", page.body);
    for script in ["markdown.js", "mermaid.min.js", "docs-reader.js"] {
        assert!(
            page.body.contains(&format!(
                r#"<script src="/docs-sandbox/{script}" defer></script>"#
            )),
            "{script}"
        );
    }
    assert!(!page.body.contains("<script>steal()"));
    assert!(!page.body.contains("<img src=x"));
    assert!(!page.body.contains("steal()") && !page.body.contains("M[Member]:::actor"));
    assert!(page.body.contains("design/architecture.md"));
    let opened = documents_post(port, Some(token), Some("README.md")).await;
    assert!(
        opened.json()["text"]
            .as_str()
            .unwrap()
            .contains("<script>steal()")
    );

    for (file, kind) in [
        ("docs-reader.js", "text/javascript"),
        ("markdown.js", "text/javascript"),
        ("mermaid.min.js", "text/javascript"),
        ("docs-reader.css", "text/css"),
    ] {
        let served = request(
            port,
            "GET",
            &format!("/docs-sandbox/{file}"),
            &host,
            None,
            None,
        )
        .await;
        assert_eq!(served.status, 200, "{file}");
        assert_eq!(policy_of(&served.headers), Some(policy.clone()), "{file}");
        assert!(
            served.headers.contains(&format!("content-type: {kind}")),
            "{file}"
        );
    }
    let reader = request(
        port,
        "GET",
        "/docs-sandbox/docs-reader.js",
        &host,
        None,
        None,
    )
    .await;
    assert!(reader.body.contains(r#"securityLevel: "strict""#));
    for file in ["app.js", "..%2Fapp.js", "index.html"] {
        let other = request(
            port,
            "GET",
            &format!("/docs-sandbox/{file}"),
            &host,
            None,
            None,
        )
        .await;
        assert_eq!(other.status, 404, "{file}");
    }

    // The page shows the sandbox in a frame that is sandboxed as well.
    let index = request(port, "GET", "/", &host, None, None).await.body;
    let start = index.find(r#"<iframe id="docs-frame""#).expect("the frame");
    let frame = &index[start..start + index[start..].find('>').unwrap()];
    assert!(frame.contains(r#"sandbox="allow-scripts""#), "{frame}");
    assert!(frame.contains(r#"referrerpolicy="no-referrer""#), "{frame}");
    assert!(!frame.contains("allow-same-origin"), "{frame}");

    // What it can't show, it says.
    for (body, error) in [
        (r#"{"share":"empty"}"#, proofkin::docs::NONE_HERE.to_owned()),
        (
            r#"{"share":"nope"}"#,
            "this agent shares no folder 'nope'".to_owned(),
        ),
        (r#"{"run":"nope"}"#, "there is no run nope".to_owned()),
        (r#"{"run":"../data"}"#, "invalid run".to_owned()),
        (
            r#"{"project":"nope"}"#,
            "there is no project nope: create it with proofkin project create or in Settings"
                .to_owned(),
        ),
        (
            "{}",
            "give a run, a shared folder, a linked repository with a branch or pull request, \
             or a project"
                .to_owned(),
        ),
    ] {
        let refused = request(
            port,
            "POST",
            "/api/documents",
            &host,
            Some(token),
            Some(body),
        )
        .await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert_eq!(refused.json()["error"], error, "{body}");
    }
    let unlinked = request(
        port,
        "POST",
        "/api/documents",
        &host,
        Some(token),
        Some(r#"{"repo":"nope","pull":12}"#),
    )
    .await;
    assert!(unlinked.status >= 400, "{}", unlinked.body);
    agent.shutdown().await;
}

/// What tests/fixtures/issue_hosts_gh.cjs serves the tests of documents on two hosts: each
/// repository's documents by branch, and each host's accounts with their tokens. Every token of
/// a host opens each of its repositories, so the tests check which one each was asked with.
fn documents_hosts() -> Value {
    json!({
        "github.com": {
            "accounts": { "alice": "gh-token" },
            "repos": {
                "acme/web": { "docs": { "HEAD": { "README.md": "# Web" } } },
                "acme/app": { "docs": { "HEAD": { "README.md": "# Public app" } } },
            },
        },
        "corp.ghe.com": {
            "accounts": { "alice_app": "app-token", "alice_tools": "tools-token" },
            "repos": {
                "acme/app": { "docs": {
                    "HEAD": { "README.md": "# App by default" },
                    "release": { "README.md": "# App", "docs/guide/start.md": "# Start" },
                } },
                "acme/tools": { "docs": { "HEAD": { "design/architecture.md": "# Tools" } } },
                "acme/locked": { "docs": { "HEAD": { "README.md": "# Locked" } } },
            },
        },
    })
}

/// The web UI of a profile signed in to github.com as alice, with accounts of corp.ghe.com
/// connected to acme/app and acme/tools there, and a fake gh of both hosts.
struct DocumentsOnHosts {
    home: std::path::PathBuf,
    profile: Profile,
    agent: Agent,
    port: u16,
    token: String,
}

impl DocumentsOnHosts {
    /// None in the test itself, once it passed in a process of its own: the page asks the gh of
    /// `PROOFKIN_GH`, which other tests' pages share.
    async fn start(test: &str) -> Option<Self> {
        const HOME: &str = "PROOFKIN_TEST_DOCUMENTS_HOME";
        let Some(home) = std::env::var_os(HOME) else {
            let home = tempfile::tempdir().unwrap();
            let gh = Self::gh(home.path());
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(HOME, home.path())
                .env("PROOFKIN_GH", gh)
                .env("PROOFKIN_TEST_GH_LOCKS", home.path().join("gh-locks"))
                .output()
                .unwrap();
            let [out, err] = [output.stdout, output.stderr]
                .map(|text| String::from_utf8_lossy(&text).into_owned());
            assert!(output.status.success(), "{err}{out}");
            assert!(out.contains("1 passed"), "{test} didn't run: {out}");
            return None;
        };
        let home = std::path::PathBuf::from(home);
        let mut profile = Profile::open_in(&home, "solo").unwrap();
        profile.config.github = Some(proofkin::profile::GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let accounts = json!({ "accounts": [
            { "host": "corp.ghe.com", "slug": "acme/app",
              "account": { "kind": "gh-auth", "user": "alice_app" } },
            { "host": "corp.ghe.com", "slug": "acme/tools",
              "account": { "kind": "gh-auth", "user": "alice_tools" } },
        ] });
        let path = proofkin::repo_account::RepoAccounts::path(&profile.dir);
        std::fs::write(path, accounts.to_string()).unwrap();
        let (agent, port, token) = solo_ui(&home).await;
        Some(Self {
            home,
            profile,
            agent,
            port,
            token,
        })
    }

    /// A program in `home` that runs the fake gh, with [`documents_hosts`] and its log there.
    fn gh(home: &std::path::Path) -> std::path::PathBuf {
        std::fs::write(home.join("hosts.json"), documents_hosts().to_string()).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = root.join("tests/fixtures/issue_hosts_gh.cjs");
        let (script, log) = (script.display(), home.join("gh.log"));
        let log = log.display();
        if cfg!(windows) {
            let launcher = home.join("gh.cmd");
            std::fs::write(&launcher, format!("@node \"{script}\" \"{log}\" %*\r\n")).unwrap();
            return launcher;
        }
        let launcher = home.join("gh");
        let body = format!("#!/bin/sh\nexec node \"{script}\" \"{log}\" \"$@\"\n");
        std::fs::write(&launcher, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        launcher
    }

    async fn save_project(&self, name: &str, repos: &[&str]) {
        let project = json!({ "name": name, "repos": repos });
        let saved = self.call("POST", "/api/projects", project).await;
        assert_eq!(saved.status, 200, "{}", saved.body);
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> Response {
        call_ui(self.port, Some(&self.token), method, path, body).await
    }

    /// The documents of `source`, and their paths in order.
    async fn list(&self, source: Value) -> (Value, Vec<String>) {
        let listed = self.call("POST", "/api/documents", source).await;
        assert_eq!(listed.status, 200, "{}", listed.body);
        let listed = listed.json();
        let mut paths: Vec<String> = listed["documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["path"].as_str().unwrap().to_owned())
            .collect();
        paths.sort();
        (listed, paths)
    }

    /// The text of document `path` of the listing `listed` of `source`.
    async fn open(&self, source: &Value, listed: &Value, path: &str) -> Value {
        let mut body = source.clone();
        body["path"] = json!(path);
        body["revisions"] = listed["revisions"].clone();
        body["folders"] = listed["folders"].clone();
        let opened = self.call("POST", "/api/documents/open", body).await;
        assert_eq!(opened.status, 200, "{path}: {}", opened.body);
        opened.json()["text"].clone()
    }

    /// Each repository the hosts were asked about, once, with the token it was asked with.
    fn asked(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.home.join("gh.log")).unwrap_or_default();
        let asked: std::collections::BTreeSet<String> = log
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|call| !call["repo"].is_null())
            .map(|call| {
                let [host, repo, token] =
                    ["host", "repo", "token"].map(|field| call[field].as_str().unwrap_or("none"));
                format!("{host}/{repo} with {token}")
            })
            .collect();
        asked.into_iter().collect()
    }

    /// What the page's project list says of the documents of project `name`: null when at least
    /// one repository can be read.
    async fn problem(&self, name: &str) -> Value {
        let state = self.call("GET", "/api/state", Value::Null).await;
        assert_eq!(state.status, 200, "{}", state.body);
        documents_problem_of(&state.json(), name)
    }
}

/// The `documents_problem` of project `name` in a page's `state`, null when it is left out.
fn documents_problem_of(state: &Value, name: &str) -> Value {
    let projects = state["projects"].as_array().unwrap();
    let project = projects.iter().find(|project| project["name"] == name);
    let project = project.unwrap_or_else(|| panic!("no project {name}"));
    let problem = project.get("documents_problem");
    assert!(problem.is_none_or(Value::is_string), "{project}");
    problem.cloned().unwrap_or_default()
}

/// A project's documents are read on each repository's own host (#4576), each there with the
/// account connected to it, at the branch its own clone tracks (not that of the same owner/repo
/// linked on another host), and shown under `owner/repo/`. No host gets another's token.
#[tokio::test]
async fn a_projects_documents_are_read_on_each_repositorys_host_with_its_own_account() {
    use proofkin::github::{Repo, RepoStore};
    let test = "a_projects_documents_are_read_on_each_repositorys_host_with_its_own_account";
    let Some(page) = DocumentsOnHosts::start(test).await else {
        return;
    };
    let clone = |name: &str, host: &str, branch: &str| Repo {
        name: name.into(),
        slug: "acme/app".into(),
        host: host.into(),
        path: page.home.join(name),
        branch: branch.into(),
    };
    RepoStore {
        repos: vec![
            clone("public", "github.com", "trunk"),
            clone("corp", "corp.ghe.com", "release"),
        ],
    }
    .save(&page.profile.repos_path())
    .unwrap();
    let repos = [
        "corp.ghe.com/acme/app",
        "corp.ghe.com/acme/tools",
        "acme/web",
    ];
    page.save_project("shop", &repos).await;
    let shop = json!({ "project": "shop" });
    let (listed, paths) = page.list(shop.clone()).await;
    assert_eq!(
        paths,
        [
            "acme/app/README.md",
            "acme/app/docs/guide/start.md",
            "acme/tools/design/architecture.md",
            "acme/web/README.md",
        ]
    );
    assert_eq!(
        listed["source"],
        "project shop: corp.ghe.com/acme/app at release, corp.ghe.com/acme/tools at HEAD, \
         acme/web at HEAD"
    );
    let revisions: Vec<&String> = listed["revisions"].as_object().unwrap().keys().collect();
    assert_eq!(
        revisions,
        [
            "corp.ghe.com/acme/app",
            "corp.ghe.com/acme/tools",
            "github.com/acme/web"
        ]
    );
    for (path, text) in [
        ("acme/app/README.md", "# App"),
        ("acme/tools/design/architecture.md", "# Tools"),
        ("acme/web/README.md", "# Web"),
    ] {
        assert_eq!(page.open(&shop, &listed, path).await, text, "{path}");
    }

    // The linked repository's own documents are read there too.
    let corp = json!({ "repo": "corp" });
    let (listed, paths) = page.list(corp.clone()).await;
    assert_eq!(paths, ["README.md", "docs/guide/start.md"]);
    assert_eq!(listed["source"], "corp.ghe.com/acme/app at release");
    assert_eq!(page.open(&corp, &listed, "README.md").await, "# App");
    assert_eq!(
        page.asked(),
        [
            "corp.ghe.com/acme/app with app-token",
            "corp.ghe.com/acme/tools with tools-token",
            "github.com/acme/web with gh-token",
        ]
    );
    page.agent.shutdown().await;
}

/// The same owner/repo on two hosts in one project (#4576): each host's documents are listed,
/// and each opens its own, also once the profile's host or the project's repositories changed.
#[tokio::test]
async fn a_projects_documents_of_one_name_on_two_hosts_never_mix() {
    let test = "a_projects_documents_of_one_name_on_two_hosts_never_mix";
    let Some(page) = DocumentsOnHosts::start(test).await else {
        return;
    };
    page.save_project("both", &["github.com/acme/app", "corp.ghe.com/acme/app"])
        .await;
    let both = json!({ "project": "both" });
    let (listed, paths) = page.list(both.clone()).await;
    let [public, corp] = ["acme/app/README.md", "acme/app@corp.ghe.com/README.md"];
    assert_eq!(paths, [public, corp]);
    assert_eq!(page.open(&both, &listed, public).await, "# Public app");
    assert_eq!(page.open(&both, &listed, corp).await, "# App by default");

    // Listed now, the folders would be the other way round.
    let accounts = json!({ "accounts": [
        { "host": "corp.ghe.com", "slug": "acme/app",
          "account": { "kind": "gh-auth", "user": "alice_app" } },
        { "host": "github.com", "slug": "acme/app",
          "account": { "kind": "gh-auth", "user": "alice" } },
    ] });
    let path = proofkin::repo_account::RepoAccounts::path(&page.profile.dir);
    std::fs::write(path, accounts.to_string()).unwrap();
    let mut profile = page.profile.clone();
    profile.config.github = Some(proofkin::profile::GithubAuth::Gh {
        user: "alice_app".into(),
        host: "corp.ghe.com".into(),
    });
    profile.save().unwrap();
    let (_, paths) = page.list(both.clone()).await;
    assert_eq!(paths, [public, "acme/app@github.com/README.md"]);
    assert_eq!(page.open(&both, &listed, public).await, "# Public app");
    assert_eq!(page.open(&both, &listed, corp).await, "# App by default");

    page.save_project("both", &["corp.ghe.com/acme/app"]).await;
    let (_, paths) = page.list(both.clone()).await;
    assert_eq!(paths, [public]);
    assert_eq!(page.open(&both, &listed, corp).await, "# App by default");
    let mut body = json!({ "project": "both", "path": public, "revisions": listed["revisions"] });
    let refused = page.call("POST", "/api/documents/open", body.clone()).await;
    assert_eq!(refused.status, 400, "without folders: {}", refused.body);
    body["folders"] = listed["folders"].clone();
    let refused = page.call("POST", "/api/documents/open", body).await;
    assert_eq!(refused.status, 404, "{}", refused.body);
    page.agent.shutdown().await;
}

/// A repository on another host with no account connected (#4576) is named with the reason and
/// asked for nowhere, while the others' documents show. A project none of whose repositories can
/// be read says every reason in the page's project list, until an account is connected to one.
#[tokio::test]
async fn a_project_says_which_repositorys_documents_have_no_account_and_shows_the_others() {
    let test = "a_project_says_which_repositorys_documents_have_no_account_and_shows_the_others";
    let Some(page) = DocumentsOnHosts::start(test).await else {
        return;
    };
    let unread = |slug: &str| {
        format!(
            "corp.ghe.com/{slug}: no account is connected to it on corp.ghe.com: connect one in \
             Settings › GitHub and the tracker"
        )
    };
    page.save_project("some", &["corp.ghe.com/acme/locked", "acme/web"])
        .await;
    let (listed, paths) = page.list(json!({ "project": "some" })).await;
    assert_eq!(paths, ["acme/web/README.md"]);
    assert_eq!(
        listed["source"],
        format!(
            "project some: acme/web at HEAD (not read: {})",
            unread("acme/locked")
        )
    );
    assert_eq!(page.asked(), ["github.com/acme/web with gh-token"]);

    let none = ["corp.ghe.com/acme/locked", "corp.ghe.com/acme/closed"];
    page.save_project("none", &none).await;
    let reasons = format!("{}; {}", unread("acme/locked"), unread("acme/closed"));
    let body = json!({ "project": "none" });
    let refused = page.call("POST", "/api/documents", body).await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert_eq!(refused.json()["error"], reasons);
    assert_eq!(page.problem("none").await, reasons);
    assert_eq!(page.problem("some").await, Value::Null);
    assert_eq!(page.asked(), ["github.com/acme/web with gh-token"]);

    // Open pages hear that it can be read once an account is connected.
    let mut events = ui_events(page.port, "/api/events", &page.token).await;
    let account = json!({
        "url": "https://corp.ghe.com/acme/locked",
        "account": { "kind": "gh-auth", "user": "alice_app" },
    });
    let path = "/api/repo-connect/account";
    let connected = page.call("POST", path, account).await;
    assert_eq!(connected.status, 200, "{}", connected.body);
    tokio::time::timeout(wait(), async {
        loop {
            let line = events.next_line().await.unwrap().expect("stream closed");
            let Some(data) = line.strip_prefix("data: ") else {
                continue;
            };
            let event: Value = serde_json::from_str(data).unwrap();
            if event["type"] == "peers" && documents_problem_of(&event, "none").is_null() {
                return;
            }
        }
    })
    .await
    .expect("the project list without the problem");
    page.agent.shutdown().await;
}

/// Each Mermaid block of a document becomes a diagram (title, a description and its source
/// for screen readers, Open large, Copy SVG and Copy Mermaid source), and a block that
/// doesn't parse shows its error and its source; Mermaid runs with securityLevel strict.
/// Script in a document or a diagram can't reach the page or the network: markup stays
/// text, links become text, the diagram's SVG loses scripts, handlers, frames and links
/// out, and the reader's code has no request, message or other window to use. The cases
/// (tests/docs_reader.test.cjs) run in node with a stub renderer, on the fake page.
#[test]
fn the_documents_reader_draws_mermaid_blocks_and_keeps_their_script_in_the_sandbox() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_reader.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A model's review of the documents (#1041): POST /api/documents answers whether the
/// folder has review/ai-review.md and its findings (id, severity, the document and section,
/// the suggestion, whether the product should change, the line the improve-docs playbook
/// names it by, and the checks of its document), as text; the sandbox gets them as data,
/// beside the documents. A folder without a review has no findings.
#[tokio::test]
async fn the_documents_view_answers_the_reviews_findings_with_their_documents() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    proofkin::spec::init(app.path(), "Wishlist", false).unwrap();
    proofkin::design::init(app.path(), "Wishlist", false).unwrap();
    let plain = tempfile::tempdir().unwrap();
    std::fs::write(plain.path().join("README.md"), "# Notes\n").unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    for (name, path) in [("app", app.path()), ("plain", plain.path())] {
        shares
            .add_with(name, path, Access::ReadOnly, Default::default(), false)
            .unwrap();
    }
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");
    let open = |body: &'static str| {
        let host = host.clone();
        async move {
            request(
                port,
                "POST",
                "/api/documents",
                &host,
                Some(token),
                Some(body),
            )
            .await
        }
    };

    let made = open(r#"{"share":"app"}"#).await;
    assert_eq!(made.status, 200, "{}", made.body);
    let answer = made.json();
    assert_eq!(answer["review"], true);
    assert!(
        answer["documents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["path"] == "review/ai-review.md")
    );
    let findings = answer["findings"].as_array().unwrap();
    let summary: Vec<(&str, &str, &str)> = findings
        .iter()
        .map(|f| {
            (
                f["id"].as_str().unwrap(),
                f["severity"].as_str().unwrap(),
                f["document"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("F1", "inconsistent", "design/architecture.md"),
            ("F2", "unclear", "design/workflows.md"),
            ("F3", "missing", "spec/SPEC.md"),
        ]
    );
    let f1 = &findings[0];
    assert_eq!(f1["place"], "Components");
    assert_eq!(f1["product"], false);
    assert_eq!(f1["checks"], serde_json::json!(["design:arch"]));
    assert!(!f1["suggestion"].as_str().unwrap().is_empty());
    assert!(
        f1["named"]
            .as_str()
            .unwrap()
            .starts_with("F1 (inconsistent, design/architecture.md › Components): "),
        "{}",
        f1["named"]
    );
    assert_eq!(findings[2]["product"], true);
    assert_eq!(findings[2]["checks"], serde_json::json!(["spec:spec"]));

    // In the sandbox they are data beside the documents, never markup.
    let url = answer["url"].as_str().unwrap().to_owned();
    let page = request(port, "GET", &url, &host, None, None).await;
    assert_eq!(page.status, 200);
    let data_start = page
        .body
        .find(r#"<script type="application/json" id="docs-data">"#)
        .unwrap();
    let data = &page.body[data_start..];
    let data = &data[data.find('>').unwrap() + 1..data.find("</script>").unwrap()];
    let data: serde_json::Value = serde_json::from_str(data).unwrap();
    assert_eq!(data["review"], "review/ai-review.md");
    assert_eq!(data["findings"].as_array().unwrap().len(), 3);
    assert_eq!(data["findings"][0]["id"], "F1");

    // A folder without a review: nothing to pick.
    let plain = open(r#"{"share":"plain"}"#).await;
    assert_eq!(plain.status, 200, "{}", plain.body);
    assert_eq!(plain.json()["review"], false);
    assert_eq!(plain.json()["findings"], serde_json::json!([]));
    agent.shutdown().await;
}

/// A review that is listed but can't be read doesn't take the other documents with it: the
/// listing says why its findings are missing.
#[tokio::test]
async fn documents_stay_listed_when_the_review_cannot_be_read() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    std::fs::create_dir(app.path().join("review")).unwrap();
    std::fs::write(app.path().join("README.md"), "# App").unwrap();
    let review = app.path().join("review/ai-review.md");
    std::fs::write(&review, "# Review").unwrap();
    let (agent, port, token) = solo_ui(home.path()).await;
    let mut shares = ShareStore::with_data(home.path().join("data"));
    shares.add("app", app.path(), Access::ReadOnly).unwrap();
    agent.set_shares(shares);
    let readable = documents_post(port, Some(&token), None).await.json();
    assert_eq!(readable["findings_error"], json!(null));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&review, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    #[cfg(windows)]
    let _locked = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&review)
            .unwrap()
    };
    let listed = documents_post(port, Some(&token), None).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let listed = listed.json();
    assert_eq!(listed["documents"], readable["documents"]);
    assert_eq!(listed["review"], true);
    assert_eq!(listed["findings"], json!([]));
    assert!(
        !listed["findings_error"].as_str().unwrap().is_empty(),
        "{listed}"
    );
    let opened = documents_post(port, Some(&token), Some("README.md")).await;
    assert_eq!(opened.json()["text"], "# App");
    agent.shutdown().await;
}

/// The review's findings show beside their documents in the sandboxed reader (how many in
/// the tree, each with its severity, where it is, its suggestion and a way to its section;
/// on the review itself all of them, each opening its document), and the page lists them to
/// pick: Improve with none picked says so and opens nothing; the picked ones fill in the
/// improve-docs playbook (in plan mode, named one by one, with the checks of their
/// documents and the folder they came from); Review with a model fills in review-docs with
/// the documents chosen. The cases (tests/docs_findings.test.cjs) run in node on the fake
/// page with app.js's own playbook fill step.
#[test]
fn the_review_findings_show_beside_their_documents_and_the_picked_ones_fill_in_improve() {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_findings.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Runs one section of the Documents form's cases (tests/docs_form.test.cjs, #1403) in node.
fn run_docs_form_case(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_form.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Documents form's one action is Show documents (no Cancel; the dialog's Close closes
/// it), and when the dialog opens again it fills in the kind of documents shown last and the
/// repository and branch (or pull request) last read, while that repository is linked; a
/// failed request isn't remembered, and opening on a given repository shows its own branch.
#[test]
fn the_documents_form_has_one_action_and_fills_in_the_last_repository_and_branch() {
    run_docs_form_case("page");
}

/// The Documents form's row aligns at the top with each hint under its field, its inputs and
/// its button have one height, and at 1024, 1440 and 1920 px wide each row's labels fit on
/// one line, so its inputs and its button start at one height.
#[test]
fn the_documents_forms_labels_inputs_and_button_line_up() {
    run_docs_form_case("stylesheet");
}

/// Runs one section of the Documents reader layout's cases (tests/docs_layout.test.cjs, #1403)
/// in node.
fn run_docs_layout_case(section: &str) {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_layout.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The Documents dialog's Full screen is a toggle (aria-pressed) in its head that makes the
/// dialog take the window, kept in the browser, and Escape still closes it. Review with a model
/// is a side panel beside the reader, in the row under the form with nothing under it; its
/// heading collapses it to a rail and back (aria-expanded), kept in the browser, and its
/// Review with a model… starts the review-docs playbook with the documents chosen.
#[test]
fn the_documents_dialog_goes_full_screen_and_reviews_with_a_model_beside_the_reader() {
    run_docs_layout_case("page");
}

/// The Documents reader fills the dialog (full screen, the window): the row of the reader and
/// its side panel takes the dialog's height under the form, and at 1024, 1440 and 1920 px wide,
/// with the panel open or collapsed and full screen or not, the reader is wide enough that its
/// documents list stays beside the document.
#[test]
fn the_documents_reader_fills_the_dialog_with_its_list_beside_it() {
    run_docs_layout_case("stylesheet");
}

/// Runs one section of the Documents reader loading's cases (tests/docs_loading.test.cjs,
/// #1403) in node.
fn run_docs_loading_case(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_loading.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// Show documents puts a progress state (role status) in the reader's place at once, before
/// the agent answers; the sandboxed frame loads under it, out of sight, and shows in its place
/// with the focus once it has loaded. A failure puts back the documents shown with the server's
/// error, and an answer that comes after the dialog closed is dropped.
#[test]
fn the_documents_reader_shows_its_progress_at_once_until_the_documents_have_loaded() {
    run_docs_loading_case("page");
}

/// The sandboxed reader draws the first document at once and its diagrams only after the page
/// has loaded and the browser has had a turn; each other document is drawn when it is opened
/// from the list, and searching doesn't draw them.
#[test]
fn the_documents_reader_draws_the_first_document_first_and_the_others_when_opened() {
    run_docs_loading_case("reader");
}

/// Runs one section of the Documents reader Markdown's cases (tests/docs_markdown.test.cjs,
/// #1403) in node.
fn run_docs_markdown_case(section: &str) {
    let cases =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/docs_markdown.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .arg(section)
        .output()
        .expect("node must be installed to run the Documents view's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// A link inside bold or italic Markdown is a link: the README's bold "New here?" line shows
/// its link to the get-started guide as a link in the reader, not as raw Markdown, while a
/// link to a path elsewhere in the page stays text.
#[test]
fn a_link_inside_bold_markdown_shows_as_a_link() {
    run_docs_markdown_case("bold");
}

/// An autolink (<https://…>) is a link to its address, shown without its brackets, in the
/// page and in the reader; other brackets stay text.
#[test]
fn an_autolink_shows_as_its_address_without_brackets() {
    run_docs_markdown_case("autolink");
}

/// The README's provider table keeps its first column's words whole ("Provider", not
/// "Provi"): the reader's table cells don't break inside a word, at a hyphen or a slash either
/// ("Tenant-wide" stays whole), and a table wider than the page scrolls in its own box, which
/// takes the focus.
#[test]
fn the_documents_reader_sizes_table_columns_to_their_words_and_scrolls_wide_tables() {
    run_docs_markdown_case("table");
}

/// A relative link between documents opens the other one in the reader, drawn then, at the
/// heading its GitHub anchor names; a link within a document goes to its heading without
/// drawing it again, and a link to a file that isn't one of the documents shows its address.
#[test]
fn a_relative_link_opens_the_other_document_in_the_reader_at_its_heading() {
    run_docs_markdown_case("links");
}

/// A diagram's description, which only a screen reader hears, is positioned: the reader's
/// document pane holds it, so one far down a long document doesn't stretch the reader's page
/// into blank space (#3694).
#[test]
fn the_documents_reader_holds_a_diagrams_description_in_the_pane_that_scrolls() {
    run_docs_markdown_case("diagram");
}

#[tokio::test]
async fn ui_previews_prototypes_and_review_packs_in_a_sandbox_by_capability() {
    let home = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    proofkin::spec::init(app.path(), "Wishlist", false).unwrap();
    let mut shares = ShareStore::with_data(home.path().join("data"));
    shares
        .add_with(
            "app",
            app.path(),
            Access::ReadOnly,
            Default::default(),
            false,
        )
        .unwrap();
    let mut browser = proofkin::mcp::McpServer::local("npx", vec!["@playwright/mcp".into()]);
    browser
        .env
        .insert("API_TOKEN".into(), "mcp-secret-6620".into());
    shares.add_mcp("app", "browser", browser).unwrap();
    let mut config = AgentConfig::new("solo", SecretKey::generate());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config.shares = shares;
    let (agent, events) = Agent::bind(config).await.unwrap();
    let info = UiInfo {
        profile: Profile::open_in(home.path(), "solo").unwrap(),
        network: Network::Local,
        serving: true,
        access: Access::ReadOnly,
        workspace: home.path().to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers: None,
    };
    let server = ui::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let rest = server.url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, token) = rest.split_once("/#t=").unwrap();
    let port: u16 = port.parse().unwrap();
    let host = format!("127.0.0.1:{port}");

    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    // The owner's UI lists the folder's MCP servers, never their secret values.
    assert_eq!(state["me"]["shares"][1]["mcp"][0]["name"], "browser");
    assert!(!state.to_string().contains("mcp-secret-6620"));
    let marked: Vec<(String, Value)> = state["me"]["shares"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap().to_owned(), s["preview"].clone()))
        .collect();
    assert_eq!(
        marked,
        [
            ("data".to_owned(), Value::Null),
            ("app".to_owned(), Value::from("prototype"))
        ],
        "folders holding a prototype are marked for preview"
    );

    let share = r#"{"share":"app"}"#;
    let anonymous = request(port, "POST", "/api/previews", &host, None, Some(share)).await;
    assert_eq!(anonymous.status, 401, "creating a preview needs the token");
    let missing = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(r#"{"share":"nope"}"#),
    )
    .await;
    assert_eq!(missing.status, 400);
    let made = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(share),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let url = made.json()["url"].as_str().unwrap().to_owned();
    let cap = url
        .trim_start_matches("/preview/")
        .trim_end_matches('/')
        .to_owned();
    assert_eq!(cap.len(), 32);

    // The capability is the authorization; the content runs sandboxed, offline.
    let page = request(port, "GET", &url, &host, None, None).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains("data-story=\"US-1\""));
    for header in [
        "content-security-policy: sandbox allow-scripts",
        "connect-src 'none'",
        "form-action 'none'",
        "x-content-type-options: nosniff",
        "content-type: text/html",
    ] {
        assert!(
            page.headers.contains(header),
            "{header} in {}",
            page.headers
        );
    }
    assert!(!page.headers.contains("allow-same-origin"));
    let bare = request(port, "GET", &format!("/preview/{cap}"), &host, None, None).await;
    assert_eq!(bare.status, 308);
    assert!(bare.headers.contains(&format!("location: /preview/{cap}/")));
    let foreign = request(port, "GET", &url, "evil.example:80", None, None).await;
    assert_eq!(foreign.status, 403, "the Host check covers previews");
    let other = request(
        port,
        "GET",
        &format!("/preview/{}/", "0".repeat(32)),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(other.status, 404);
    let escape = request(
        port,
        "GET",
        &format!("{url}..%2F..%2Fspec%2FSPEC.md"),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(escape.status, 404, "only prototype files are served");

    // With a design package, the folder previews as a review pack: decks as slide
    // shows, design documents as pages, the prototype, all in the same sandbox.
    proofkin::design::init(app.path(), "Wishlist", false).unwrap();
    let made = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(share),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let pack = made.json()["url"].as_str().unwrap().to_owned();
    let index = request(port, "GET", &pack, &host, None, None).await;
    for link in [
        "href=\"prototype/index.html\"",
        "href=\"review/leadership.html\">Leadership review (deck)",
        "href=\"design/threat-model.html\"",
        "href=\"design/adr/ADR-0001-cursor-paging.html\"",
    ] {
        assert!(index.body.contains(link), "{link} in {}", index.body);
    }
    let deck = request(
        port,
        "GET",
        &format!("{pack}review/leadership.html"),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(deck.status, 200);
    assert!(
        deck.headers
            .contains("content-security-policy: sandbox allow-scripts")
    );
    assert_eq!(deck.body.matches("<section class=\"slide").count(), 6);
    let state = request(port, "GET", "/api/state", &host, Some(token), None)
        .await
        .json();
    assert_eq!(state["me"]["shares"][1]["preview"], "review pack");

    // An approval that comes with a prototype can be previewed before answering.
    let files = [(
        "prototype/index.html".to_owned(),
        "<h1>Proto</h1>".to_owned(),
    )]
    .into();
    let asker = agent.clone();
    let waiting = tokio::spawn(async move {
        asker
            .request_approval_with(None, "Plan step product-ok", "Accept the prototype", files)
            .await
    });
    let approval = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(approval["preview"], "prototype");
    let body = format!(r#"{{"approval":{}}}"#, approval["id"]);
    let made = request(
        port,
        "POST",
        "/api/previews",
        &host,
        Some(token),
        Some(&body),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let page = request(
        port,
        "GET",
        made.json()["url"].as_str().unwrap(),
        &host,
        None,
        None,
    )
    .await;
    assert_eq!(page.body, "<h1>Proto</h1>");
    // This request can only be approved or rejected; asking for changes is refused.
    let answer = |id: &Value, body: &'static str| {
        let (host, token, path) = (
            host.clone(),
            token.to_owned(),
            format!("/api/approvals/{id}"),
        );
        async move { request(port, "POST", &path, &host, Some(&token), Some(body)).await }
    };
    let refused = answer(
        &approval["id"],
        r#"{"approved":false,"changes":true,"note":"Bigger"}"#,
    )
    .await;
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("can only be approved or rejected"));
    assert_eq!(
        answer(&approval["id"], r#"{"approved":true}"#).await.status,
        200
    );
    assert!(waiting.await.unwrap().unwrap().ok);

    // One that offers it: asking for changes needs a note, and is signed as not approved.
    let asker = agent.clone();
    let waiting = tokio::spawn(async move {
        let ask = proofkin::agent::ApprovalAsk {
            title: "Plan step ok".into(),
            text: "Ship it?".into(),
            changes: true,
            ..Default::default()
        };
        let id = asker.new_task_id();
        asker.request_approval_as(None, id, &ask).await
    });
    let approval = tokio::time::timeout(wait(), async {
        loop {
            let state = request(port, "GET", "/api/state", &host, Some(token), None)
                .await
                .json();
            if let Some(a) = state["approvals"].as_array().and_then(|a| a.first()) {
                return a.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(approval["changes"], true);
    let bare = answer(&approval["id"], r#"{"approved":false,"changes":true}"#).await;
    assert_eq!(bare.status, 400);
    assert!(bare.body.contains("say what to change"), "{}", bare.body);
    let asked = answer(
        &approval["id"],
        r#"{"approved":false,"changes":true,"note":"Make it bigger"}"#,
    )
    .await;
    assert_eq!(asked.status, 200, "{}", asked.body);
    let answered = waiting.await.unwrap().unwrap();
    assert!(!answered.ok && answered.verified);
    assert!(
        answered.output.ends_with(" Make it bigger")
            && answered.output.starts_with(proofkin::agent::CHANGES_ASKED),
        "{}",
        answered.output
    );
    agent.shutdown().await;
}
