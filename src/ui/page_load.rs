//! #3183's targets, measured on the web UI as this build serves it: what a first visit and a
//! repeat visit send for the page and every static file it loads, and API JSON compressed. A
//! build without the release bundle (PROOFKIN_UI_BUNDLE, docs/develop.md) serves the page's
//! source files; one with it serves the bundle, and its first load must fit the target.
//! `cargo test --locked --lib ui::page_load -- --nocapture` prints what each file sends.

use std::io::Read;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{MIN_COMPRESS_BYTES, UiInfo, UiServer, bundle};
use crate::agent::{Agent, AgentConfig, Network};
use crate::runs::index::COARSE;

/// The most the release page's static files may send on a first load (#3183), as
/// scripts/bundle-ui.mjs checks the bundle a release embeds.
const FIRST_LOAD_TARGET: usize = 1_000_000;
/// What #3183 measured a first load's static files at: 52 files, 3.6 MB, sent as they are.
const MEASURED_BEFORE: usize = 3_600_000;
/// A browser's `Accept-Encoding`.
const BROWSER: (&str, &str) = ("Accept-Encoding", "br, gzip");
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// A reply as it came over the connection.
struct Reply {
    status: u16,
    /// Its status line and headers, as sent.
    head: String,
    /// Its body as sent, compressed or not.
    body: Vec<u8>,
    /// Every byte of it, head and body.
    sent: usize,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    /// The body unpacked by its `Content-Encoding`.
    fn plain(&self) -> Vec<u8> {
        let mut plain = Vec::new();
        match self.header("content-encoding") {
            None => plain.extend_from_slice(&self.body),
            Some("br") => {
                brotli::Decompressor::new(&self.body[..], 4096)
                    .read_to_end(&mut plain)
                    .unwrap();
            }
            Some("gzip") => {
                flate2::read::GzDecoder::new(&self.body[..])
                    .read_to_end(&mut plain)
                    .unwrap();
            }
            Some(other) => panic!("an unknown coding, {other}: {}", self.head),
        }
        plain
    }
}

/// `GET path` on 127.0.0.1:`port` with `headers`, read to its end.
async fn get(port: u16, path: &str, headers: &[(&str, &str)]) -> Reply {
    let mut request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request += &format!("{name}: {value}\r\n");
    }
    request += "\r\n";
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a whole reply");
    let head = String::from_utf8(raw[..end].to_vec()).unwrap();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("a status line: {head}"));
    let reply = Reply {
        status,
        body: raw[end + 4..].to_vec(),
        sent: raw.len(),
        head,
    };
    assert!(
        reply.header("transfer-encoding").is_none(),
        "{}",
        reply.head
    );
    reply
}

/// The web UI of a new profile in `root`: its agent, its server and the server's port.
async fn served(root: &std::path::Path) -> (Agent, UiServer, u16) {
    serve(root, false).await
}

async fn serve(root: &std::path::Path, workers: bool) -> (Agent, UiServer, u16) {
    let profile = crate::profile::Profile::open_in(root, "owner").unwrap();
    let mut config = AgentConfig::new("owner", profile.identity().unwrap());
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    let (agent, events) = Agent::bind(config).await.unwrap();
    let workers = workers.then(|| {
        crate::workers::Supervisor::new(
            profile.clone(),
            agent.clone(),
            crate::workers::Launch {
                exe: root.join("unused"),
                network: Network::Local,
                ip: None,
                bridge: None,
            },
        )
    });
    let info = UiInfo {
        profile,
        network: Network::Local,
        serving: false,
        access: crate::llm::Access::Full,
        workspace: root.to_path_buf(),
        providers: Vec::new(),
        accounts: Vec::new(),
        workers,
    };
    let server = super::start(
        agent.clone(),
        events,
        info,
        None,
        "127.0.0.1:0".parse().unwrap(),
    )
    .await
    .unwrap();
    let port = server.shared.port.load(Ordering::Relaxed);
    (agent, server, port)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn state_and_workers_answer_while_the_peer_list_is_locked_then_show_the_changes() {
    use std::time::Duration;

    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = serve(root.path(), true).await;
    let s = &server.shared;
    let bearer = format!("Bearer {}", s.token);
    let headers = [("Authorization", bearer.as_str())];
    let read = async |path: &str| {
        let reply = get(port, path, &headers).await;
        assert_eq!(reply.status, 200, "{}", reply.head);
        serde_json::from_slice::<Value>(&reply.body).unwrap()
    };
    let first = read("/api/state").await;
    assert_eq!(read("/api/workers").await["folders"], json!([]));
    let (locked, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let peer = agent.clone();
    let slow = tokio::task::spawn_blocking(move || {
        peer.with_peers_locked(|| {
            locked.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(15));
        });
    });
    ready.await.unwrap();
    s.info
        .profile
        .update_shares(|shares| {
            shares.add("app", root.path(), crate::llm::Access::ReadOnly)?;
            Ok(())
        })
        .unwrap();
    s.add_task(&super::tests::task(7, "running", None));
    s.send(json!({ "type": "workers" }));
    let (state, workers) = tokio::join!(read("/api/state"), read("/api/workers"));
    assert_eq!(state["state_refreshing"], true);
    assert_eq!(workers["state_refreshing"], true);
    // A second event after the refresh started must not get lost.
    s.add_task(&super::tests::task(8, "running", None));
    release
        .send(())
        .expect("both reads finished before the peer");
    slow.await.unwrap();
    assert_eq!(state["tasks"], first["tasks"]);
    assert_eq!(workers["folders"], json!([]));
    // Don't poll the endpoints: the events alone must have started the refreshes.
    let wait = Duration::from_secs(15);
    s.page_state.settled_within(wait).await;
    s.workers.settled_within(wait).await;
    let delta = read(&format!("/api/state?since={}", first["version"])).await;
    assert_eq!(delta["full"], false);
    assert_eq!(delta["added"][0]["id"], 7);
    assert_eq!(delta["added"][1]["id"], 8);
    assert!(delta["seq"].as_u64() > first["seq"].as_u64());
    assert_eq!(read("/api/workers").await["folders"][0]["name"], "app");
    agent.shutdown().await;
}

/// A folder shared from a terminal sends no event: an ordinary read answers from the last
/// list, and the New worker dialog's (`?accounts=true`) waits for the current one.
#[tokio::test]
async fn the_new_worker_dialog_reads_folders_changed_in_a_terminal() {
    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = served(root.path()).await;
    let bearer = format!("Bearer {}", server.shared.token);
    let read = async |path: &str| {
        let reply = get(port, path, &[("Authorization", &bearer)]).await;
        assert_eq!(reply.status, 200, "{}", reply.head);
        serde_json::from_slice::<Value>(&reply.body).unwrap()
    };
    server
        .shared
        .info
        .profile
        .update_shares(|shares| {
            shares.add("app", root.path(), crate::llm::Access::ReadOnly)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(read("/api/workers").await["folders"], json!([]));
    let dialog = read("/api/workers?accounts=true").await;
    assert_eq!(dialog["folders"][0]["name"], "app");
    agent.shutdown().await;
}

/// Sets when the file or folder at `path` was last modified.
fn set_modified(path: &std::path::Path, at: std::time::SystemTime) {
    let mut options = std::fs::File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    #[cfg(not(windows))]
    options.read(true);
    options.open(path).unwrap().set_modified(at).unwrap();
}

#[tokio::test]
async fn page_reads_scan_skills_once_per_file_or_folder_change() {
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = served(root.path()).await;
    let s = &server.shared;
    let bearer = format!("Bearer {}", s.token);
    let read = async |path: &str, reload: bool| {
        let mut headers = vec![("Authorization", bearer.as_str())];
        if reload {
            headers.push(("Cache-Control", "no-cache"));
        }
        let reply = get(port, path, &headers).await;
        assert_eq!(reply.status, 200, "{}", reply.head);
        serde_json::from_slice::<Value>(&reply.body).unwrap()
    };
    let check = async |scans| {
        let answer = read("/api/skills", false).await;
        assert_eq!(answer["state_refreshing"], false);
        assert_eq!(s.skills.refresh_count(), scans);
        assert_eq!(read("/api/skills", true).await, answer);
        assert_eq!(s.skills.refresh_count(), scans);
        answer
    };
    // Times long past, for folders too: a recent one causes one more scan later (COARSE).
    let touch = |path: &std::path::Path, seconds| {
        set_modified(path, UNIX_EPOCH + Duration::from_secs(seconds));
    };
    let warm = s.skills.refresh_count();
    for _ in 0..5 {
        // Space the loads beyond the ordinary five-second snapshot lifetime.
        s.skills.age_by(Duration::from_secs(10));
        check(warm).await;
    }
    let skills = s.info.profile.skills();
    skills.add("style", "Use tabs.").unwrap();
    let file = skills.dir().join("style.md");
    touch(&file, 1_700_000_000);
    touch(skills.dir(), 1_700_000_000);
    check(warm + 1).await;
    touch(&file, 1_700_000_010);
    let (one, two) = tokio::join!(check(warm + 2), check(warm + 2));
    assert_eq!(one, two);
    fs::write(&file, "---\ndescription: Use spaces\n---\nUse spaces.").unwrap();
    // A different size still gives away an edit within one filesystem clock tick.
    touch(&file, 1_700_000_010);
    let edited = check(warm + 3).await;
    assert!(
        edited["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|skill| skill["name"] == "style" && skill["description"] == "Use spaces")
    );

    let folder = skills.dir().join("nested");
    fs::create_dir(&folder).unwrap();
    let nested = folder.join("SKILL.md");
    fs::write(&nested, "Nested skill").unwrap();
    touch(&nested, 1_700_000_030);
    touch(&folder, 1_700_000_030);
    touch(skills.dir(), 1_700_000_030);
    check(warm + 4).await;
    touch(&nested, 1_700_000_040);
    check(warm + 5).await;
    fs::remove_file(&nested).unwrap();
    fs::remove_dir(&folder).unwrap();
    touch(skills.dir(), 1_700_000_050);
    check(warm + 6).await;

    read("/api/skills?refresh=1", false).await;
    s.skills.settled_within(Duration::from_secs(10)).await;
    check(warm + 7).await;
    agent.shutdown().await;
}

/// Within one tick of a coarse filesystem clock, an edit that keeps the file's size leaves its
/// stamp as it was: one more scan, once the tick is over, shows it.
#[tokio::test]
async fn a_same_size_edit_within_one_clock_tick_shows_after_the_margin() {
    use std::time::{Duration, SystemTime};

    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = served(root.path()).await;
    let s = &server.shared;
    let bearer = format!("Bearer {}", s.token);
    let style = async || {
        let reply = get(port, "/api/skills", &[("Authorization", &bearer)]).await;
        assert_eq!(reply.status, 200, "{}", reply.head);
        let answer: Value = serde_json::from_slice(&reply.body).unwrap();
        let skills = answer["skills"].as_array().unwrap();
        let skill = skills.iter().find(|skill| skill["name"] == "style");
        skill.expect("the skill is listed")["description"].clone()
    };
    let rescan_at = || s.skills.peek().value.unwrap().rescan_at;
    let skills = s.info.profile.skills();
    let file = skills.dir().join("style.md");
    let text = |uses: &str| format!("---\ndescription: {uses}\n---\nIndent.");
    skills.add("style", &text("Tabs one")).unwrap();
    // Again if this worker took longer than the margin to read what it just wrote.
    let modified = loop {
        set_modified(&file, SystemTime::now());
        let modified = file.metadata().unwrap().modified().unwrap();
        assert_eq!(style().await, "Tabs one");
        if rescan_at().is_some() {
            break modified;
        }
    };
    std::fs::write(&file, text("Tabs two")).unwrap();
    set_modified(&file, modified);
    tokio::time::sleep(COARSE + Duration::from_millis(100)).await;
    let scans = s.skills.refresh_count();
    assert_eq!(style().await, "Tabs two");
    assert_eq!(rescan_at(), None, "the new stamps are settled");
    assert_eq!(style().await, "Tabs two");
    assert_eq!(s.skills.refresh_count(), scans + 1);
    agent.shutdown().await;
}

/// A factory agent is listed only while its active release verifies, so a change to any of the
/// release's files shows on the next read, without an event.
#[tokio::test]
async fn changing_an_active_releases_files_updates_the_listed_agents() {
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = served(root.path()).await;
    let s = &server.shared;
    let bearer = format!("Bearer {}", s.token);
    let listed = async || {
        let reply = get(port, "/api/skills", &[("Authorization", &bearer)]).await;
        assert_eq!(reply.status, 200, "{}", reply.head);
        let answer: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(answer["state_refreshing"], false);
        answer["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "fin-analyst")
    };
    let store = crate::factory::FactoryStore::of(&s.info.profile);
    let factory = crate::factory::release::tests::Fixture::in_store(store.clone());
    // Nothing in it needs a sign-off, so it is released at once.
    let plain = |v: &mut Value| {
        v["approvers"] = json!([]);
        v["capabilities"]["mcp"] = json!([]);
        v["model"]["needs_mcp"] = json!(false);
    };
    let passed = factory.evaluated(plain, false);
    factory.release(&passed.id, None).unwrap();
    assert!(listed().await);
    // The release's files are new: the read after the margin scans them once more.
    tokio::time::sleep(COARSE + std::time::Duration::from_millis(100)).await;
    assert!(listed().await);
    let scans = s.skills.refresh_count();
    assert!(listed().await);
    assert_eq!(s.skills.refresh_count(), scans, "nothing changed");

    let release = store.release_dir("fin-analyst", "1.0.0");
    for file in ["files/agent.md", "release.json"] {
        let path = release.join(file);
        let before = fs::read(&path).unwrap();
        fs::write(&path, [&before[..], b"changed"].concat()).unwrap();
        assert!(!listed().await, "{file} was edited");
        fs::write(&path, &before).unwrap();
        assert!(listed().await, "{file} was put back");
        fs::remove_file(&path).unwrap();
        assert!(!listed().await, "{file} was deleted");
        fs::write(&path, &before).unwrap();
        assert!(listed().await, "{file} was restored");
    }
    let extra = release.join("files/extra.md");
    fs::write(&extra, "more").unwrap();
    assert!(!listed().await, "a file was added");
    fs::remove_file(&extra).unwrap();
    assert!(listed().await);
    agent.shutdown().await;
}

#[tokio::test]
async fn tools_and_factory_events_refresh_skills_before_the_next_read() {
    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = served(root.path()).await;
    let s = &server.shared;
    let bearer = format!("Bearer {}", s.token);
    let read = async || {
        let reply = get(port, "/api/skills", &[("Authorization", &bearer)]).await;
        assert_eq!(reply.status, 200, "{}", reply.head);
        serde_json::from_slice::<Value>(&reply.body).unwrap()
    };
    let first = read().await;
    assert!(first["agents"].is_array());
    assert!(!first["skills"].as_array().unwrap().is_empty());
    s.info
        .profile
        .skills()
        .add("new-skill", "New skill")
        .unwrap();
    assert_eq!(
        s.skills.peek().value.unwrap().listing["skills"],
        first["skills"]
    );
    s.send(json!({ "type": "tools" }));
    s.skills
        .settled_within(std::time::Duration::from_secs(10))
        .await;
    let next = s.skills.peek().value.unwrap();
    let skill = next.listing["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == "new-skill")
        .expect("the tools event refreshed the skills");
    assert_eq!(skill["sharing"]["scope"], "any");
    s.info
        .profile
        .skills()
        .add_agent("helper", "Help with the build")
        .unwrap();
    s.send(json!({ "type": "factory", "agent": "helper" }));
    s.skills
        .settled_within(std::time::Duration::from_secs(10))
        .await;
    assert_eq!(
        s.skills.peek().value.unwrap().listing["agents"][0]["name"],
        "helper"
    );
    agent.shutdown().await;
}

/// The static files `page` loads from this server, as its tags ask for them: each script's
/// and stylesheet's address. Source maps, which only the browser's tools fetch, aren't.
fn loaded_files(page: &str) -> Vec<&str> {
    page.split('<')
        .filter_map(|tag| {
            let tag = &tag[..tag.find('>')?];
            let attr = if tag.starts_with("script ") {
                " src=\""
            } else if tag.starts_with("link ") && tag.contains(" rel=\"stylesheet\"") {
                " href=\""
            } else {
                return None;
            };
            let url = &tag[tag.find(attr)? + attr.len()..];
            Some(&url[..url.find('"')?])
        })
        .filter(|url| url.starts_with('/') && !url.starts_with("//"))
        .filter(|url| {
            !url.split(['?', '#'])
                .next()
                .is_some_and(|p| p.ends_with(".map"))
        })
        .collect()
}

/// #3183's first load: asked with `Accept-Encoding: br, gzip`, the page and every static file
/// it loads come compressed (any file at least [`MIN_COMPRESS_BYTES`] as brotli), in at most
/// 30% of their size, and the test reports the bytes each sends. A build that embeds the
/// release bundle sends at most 1 MB of static files.
#[tokio::test]
async fn a_first_visit_gets_the_page_and_its_static_files_compressed() {
    let root = tempfile::tempdir().unwrap();
    let (agent, _server, port) = served(root.path()).await;

    let page = get(port, "/", &[BROWSER]).await;
    assert_eq!(page.status, 200, "{}", page.head);
    let text = String::from_utf8(page.plain()).unwrap();
    let files = loaded_files(&text);
    let least = if bundle::EMBEDDED.is_some() { 2 } else { 40 };
    assert!(files.len() >= least, "{files:?}");

    // Each file: its address, its size, and the bytes it sent as its body and in all.
    let mut rows = vec![("/", text.len(), page.body.len(), page.sent)];
    for &url in &files {
        let reply = get(port, url, &[BROWSER]).await;
        assert_eq!(reply.status, 200, "{url}: {}", reply.head);
        let size = reply.plain().len();
        if size >= MIN_COMPRESS_BYTES {
            assert_eq!(
                reply.header("content-encoding"),
                Some("br"),
                "{url}: {}",
                reply.head
            );
        }
        rows.push((url, size, reply.body.len(), reply.sent));
    }

    let size: usize = rows.iter().map(|r| r.1).sum();
    let body: usize = rows.iter().map(|r| r.2).sum();
    let sent: usize = rows.iter().map(|r| r.3).sum();
    let static_size: usize = rows[1..].iter().map(|r| r.1).sum();
    let static_body: usize = rows[1..].iter().map(|r| r.2).sum();
    let what = if bundle::EMBEDDED.is_some() {
        "the release bundle"
    } else {
        "the source files"
    };
    println!("First load with {what}, Accept-Encoding: br, gzip:");
    for (url, size, body, sent) in &rows {
        println!("  {url}: {size} bytes, sent as {body} ({sent} with its headers)");
    }
    println!(
        "  The page and {} static files: {size} bytes, sent as {body} ({sent} with headers).",
        files.len()
    );
    println!(
        "  Static files alone: {static_size} bytes, sent as {static_body}, against the \
         {MEASURED_BEFORE} #3183 measured and its {FIRST_LOAD_TARGET} target."
    );

    assert!(
        body * 10 <= size * 3,
        "{body} of {size} bytes sent: more than 30%"
    );
    if bundle::EMBEDDED.is_some() {
        assert!(
            static_body <= FIRST_LOAD_TARGET,
            "{static_body} bytes of static files sent: over {FIRST_LOAD_TARGET}"
        );
    }
    agent.shutdown().await;
}

/// #3183's repeat visit: every static file the page loads says `immutable`, so a browser keeps
/// it and doesn't ask for it again, and the page asked with its `ETag` in `If-None-Match` gets
/// `304` with no body. The visit sends about 0 static bytes: none in bodies, only the 304's
/// head.
#[tokio::test]
async fn a_repeat_visit_sends_no_static_bytes() {
    let root = tempfile::tempdir().unwrap();
    let (agent, _server, port) = served(root.path()).await;

    let page = get(port, "/", &[BROWSER]).await;
    assert_eq!(page.status, 200, "{}", page.head);
    assert_eq!(
        page.header("cache-control"),
        Some("no-cache"),
        "{}",
        page.head
    );
    let etag = page.header("etag").expect("the page's ETag").to_owned();
    let text = String::from_utf8(page.plain()).unwrap();
    let files = loaded_files(&text);
    assert!(!files.is_empty(), "{text}");

    // What a browser would ask for again, and the bytes it would get: every file not kept.
    let mut asked_again = Vec::new();
    for &url in &files {
        let reply = get(port, url, &[BROWSER]).await;
        assert_eq!(reply.status, 200, "{url}: {}", reply.head);
        if reply.header("cache-control") != Some(IMMUTABLE) {
            asked_again.push((url, reply.body.len()));
        }
    }

    let again = get(port, "/", &[BROWSER, ("If-None-Match", etag.as_str())]).await;
    assert_eq!(again.status, 304, "{}", again.head);
    assert_eq!(again.header("etag"), Some(etag.as_str()));
    let resent: usize = again.body.len() + asked_again.iter().map(|(_, n)| n).sum::<usize>();
    println!(
        "Repeat visit: {} static files kept, {resent} static bytes sent; the page's 304 is a \
         {}-byte head.",
        files.len() - asked_again.len(),
        again.sent
    );
    assert_eq!(resent, 0, "asked for again: {asked_again:?}");
    agent.shutdown().await;
}

/// #3183: API JSON comes compressed when the browser accepts it: `GET /api/state` as brotli for
/// `br, gzip` and as gzip for gzip alone, smaller than sent as it is, and the same JSON.
/// #3505: even the uncompressed snapshot has only task summaries, revalidated as one
/// state across encodings. A changed summary comes back alone in a delta.
#[tokio::test]
async fn api_json_is_compressed() {
    let root = tempfile::tempdir().unwrap();
    let (agent, server, port) = served(root.path()).await;
    let bearer = format!("Bearer {}", server.shared.token);
    let auth = ("Authorization", bearer.as_str());
    let mut task = super::tests::task(1, "done", Some(7));
    task.target = "worker:app".into();
    task.started_ms = 100;
    task.finished_ms = Some(200);
    task.prompt = format!("Check the links\n{}", "private instructions ".repeat(500));
    task.output = Some("full result ".repeat(500));
    task.usage = Some(crate::llm::Usage {
        output_tokens: Some(42),
        ..Default::default()
    });
    server
        .shared
        .tasks
        .lock()
        .unwrap()
        .extend((1..=500).map(|id| {
            let mut row = task.clone();
            row.id = id;
            row
        }));
    server.shared.page_state.refreshed().await;

    let plain = get(port, "/api/state", &[auth, ("Accept-Encoding", "identity")]).await;
    assert_eq!(plain.status, 200, "{}", plain.head);
    assert!(
        plain
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("application/json")),
        "{}",
        plain.head
    );
    assert_eq!(plain.header("content-encoding"), None, "{}", plain.head);
    assert!(
        plain.body.len() >= MIN_COMPRESS_BYTES,
        "{}",
        plain.body.len()
    );
    assert!(plain.body.len() < 300_000, "{} bytes", plain.body.len());
    let whole: Value = serde_json::from_slice(&plain.body).unwrap();
    assert_eq!(whole["tasks"].as_array().unwrap().len(), 500);
    assert!(whole.get("items").is_none());
    let row = &whole["tasks"][0];
    assert_eq!(row["title"], "Check the links");
    assert_eq!(row["peer"], "worker");
    assert_eq!(row["folder"], "app");
    assert_eq!(row["state"], "done");
    assert_eq!(row["started_ms"], 100);
    assert_eq!(row["finished_ms"], 200);
    assert_eq!(row["usage"]["output_tokens"], 42);
    assert!(row.get("prompt").is_none() && row.get("output").is_none());
    // The first peers event can advance the watermark during the first read.
    // Revalidate the new version in that case, never accept 200 for unchanged state.
    let mut version = whole["version"].clone();
    let mut seq = whole["seq"].clone();
    let mut etag = plain.header("etag").unwrap().to_owned();
    for attempt in 1..=5 {
        let reply = get(
            port,
            "/api/state",
            &[auth, BROWSER, ("If-None-Match", &etag)],
        )
        .await;
        if reply.status == 304 {
            assert!(reply.body.is_empty());
            assert_eq!(reply.header("etag"), Some(etag.as_str()));
            break;
        }
        let newer: Value = serde_json::from_slice(&reply.plain()).unwrap();
        assert_ne!(newer["seq"], seq, "unchanged state must answer 304");
        assert!(attempt < 5, "state never settled for revalidation");
        seq = newer["seq"].clone();
        version = newer["version"].clone();
        etag = reply.header("etag").unwrap().to_owned();
    }

    server.shared.tasks.lock().unwrap()[49].target = "other:app".into();
    server.shared.page_state.refreshed().await;
    let path = format!("/api/state?since={version}");
    let changed = get(port, &path, &[auth, ("If-None-Match", &etag)]).await;
    assert_eq!(changed.status, 200, "{}", changed.head);
    assert_ne!(changed.header("etag"), Some(etag.as_str()));
    let delta: Value = serde_json::from_slice(&changed.body).unwrap();
    assert_eq!(delta["full"], false);
    assert_eq!(delta["since"], version);
    assert!(delta.get("tasks").is_none() && delta.get("items").is_none());
    assert_eq!(delta["changed"].as_array().unwrap().len(), 1);
    let row = &delta["changed"][0];
    assert_eq!(row["id"], 50);
    assert_eq!(row["peer"], "other");
    assert!(row.get("prompt").is_none() && row.get("output").is_none());

    {
        let mut tasks = server.shared.tasks.lock().unwrap();
        tasks.remove(49);
        task.id = 501;
        tasks.push(task);
    }
    server.shared.page_state.refreshed().await;
    let path = format!("/api/state?since={}", delta["version"]);
    let changed = get(port, &path, &[auth]).await;
    let delta: Value = serde_json::from_slice(&changed.body).unwrap();
    assert_eq!(delta["removed"], json!([50]));
    assert_eq!(delta["added"][0]["id"], 501);
    assert!(delta["added"][0].get("output").is_none());
    assert!(delta["added"][0].get("prompt").is_none());

    for (accept, coding) in [("br, gzip", "br"), ("gzip", "gzip")] {
        let reply = get(port, "/api/state", &[auth, ("Accept-Encoding", accept)]).await;
        assert_eq!(reply.status, 200, "{accept}: {}", reply.head);
        assert_eq!(
            reply.header("content-encoding"),
            Some(coding),
            "{}",
            reply.head
        );
        assert!(
            reply.body.len() < plain.body.len(),
            "{accept}: {} of {} bytes",
            reply.body.len(),
            plain.body.len()
        );
        let state: Value = serde_json::from_slice(&reply.plain()).unwrap();
        assert_eq!(state["me"]["version"], env!("CARGO_PKG_VERSION"), "{state}");
        println!(
            "GET /api/state, {accept}: {} bytes sent as {} in {coding}",
            plain.body.len(),
            reply.body.len()
        );
    }
    agent.shutdown().await;
}
