// The tests of how the page is served: its files and their versions, compression and ETags, and
// the release's bundle of its scripts.
// `tests/ui.rs` includes this file, so it has that file's imports and its tests are
// `ui::<test>`.

#[tokio::test]
async fn the_page_and_its_assets_match_the_agents_version() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let session = new_ui_session(port, &link).await;
    let state = request(port, "GET", "/api/state", &host, Some(&session), None).await;
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(state.status, 200);
    assert_eq!(state.json()["me"]["version"], version);

    let page = request(port, "GET", "/", &host, None, None).await;
    assert_eq!(page.status, 200);
    assert!(page.headers.contains("cache-control: no-cache"));
    let meta = format!(r#"<meta name="proofkin-version" content="{version}">"#);
    assert!(page.body.contains(&meta));
    assert!(page.body.contains(r#"id="update-banner" hidden>"#));
    assert!(page.body.contains(r#"id="update-message" role="status">"#));
    assert!(
        page.body
            .contains(r#"id="update-reload" data-icon="refresh">Reload</button>"#)
    );
    let app = format!("/app.js?v={version}");
    let script_tag = format!(r#"<script src="{app}" defer>"#);
    assert!(page.body.contains(&script_tag));
    let script = request(port, "GET", &app, &host, None, None).await;
    assert_eq!(script.status, 200);
    assert!(
        script
            .headers
            .contains("cache-control: public, max-age=31536000, immutable")
    );
    assert!(script.body.contains("function checkUiUpdate("));
    agent.shutdown().await;
}

/// `GET path` with `Accept-Encoding: accept`: the response's lowercased head and its raw
/// body, which may be compressed.
async fn get_encoded(
    port: u16,
    path: &str,
    token: Option<&str>,
    accept: &str,
) -> (String, Vec<u8>) {
    let (head, body) = get_with(port, path, token, &[("Accept-Encoding", accept)]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{path}: {head}");
    (head.to_ascii_lowercase(), body)
}

/// #3183: a built-in script asked for with this release's version comes compressed, in at most
/// 30% of its size, and is kept for good (`immutable`); asked for without the version or with
/// another one, it is revalidated (`no-cache`), never kept as immutable.
#[tokio::test]
async fn a_versioned_script_is_compressed_and_immutable_and_any_other_version_is_revalidated() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let app = format!("/app.js?v={}", env!("CARGO_PKG_VERSION"));

    let (_, plain) = get_encoded(port, &app, None, "identity").await;
    let (head, packed) = get_encoded(port, &app, None, "br, gzip").await;
    assert!(head.contains("content-encoding: br"), "{head}");
    assert!(
        head.contains("cache-control: public, max-age=31536000, immutable"),
        "{head}"
    );
    assert!(!head.contains("no-store"), "{head}");
    assert!(
        packed.len() * 10 <= plain.len() * 3,
        "{} of {} bytes",
        packed.len(),
        plain.len()
    );

    for path in ["/app.js", "/app.js?v=0.0.1", "/app.css?x=1"] {
        let (head, _) = get_encoded(port, path, None, "br, gzip").await;
        assert!(head.contains("cache-control: no-cache"), "{path}: {head}");
        assert!(!head.contains("immutable"), "{path}: {head}");
    }
    agent.shutdown().await;
}

/// #3183: the page is revalidated on every visit (`no-cache`) by its weak `ETag`, the same in
/// every encoding: asked with it in `If-None-Match`, it answers `304` without a body. It asks
/// for every script and style by this release's version, each kept as immutable, so a new
/// release's page, which a visit always revalidates, loads that release's scripts.
#[tokio::test]
async fn the_page_revalidates_by_its_etag_and_asks_for_this_releases_scripts() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, _) = solo_ui(home.path()).await;
    let version = env!("CARGO_PKG_VERSION");

    let (head, body) = get_with(port, "/", None, &[("Accept-Encoding", "identity")]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("cache-control: no-cache"), "{head}");
    assert!(!lower.contains("no-store"), "{head}");
    let etag = etag_in(&head);
    assert!(etag.starts_with("W/\""), "{etag}");

    let page = String::from_utf8(body).unwrap();
    let loads =
        regex::Regex::new(r#"<(?:script src|link rel="stylesheet" href)="([^"]+)""#).unwrap();
    let urls: Vec<&str> = loads
        .captures_iter(&page)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    assert!(urls.len() > 40, "{urls:?}");
    for url in urls {
        assert!(url.ends_with(&format!("?v={version}")), "{url}");
        let (head, _) = get_encoded(port, url, None, "br, gzip").await;
        assert!(head.contains("immutable"), "{url}: {head}");
    }

    let (head, _) = get_with(port, "/", None, &[("Accept-Encoding", "br, gzip")]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(
        head.to_ascii_lowercase().contains("content-encoding: br"),
        "{head}"
    );
    assert_eq!(etag_in(&head), etag);

    let (head, body) = get_with(
        port,
        "/",
        None,
        &[("Accept-Encoding", "br, gzip"), ("If-None-Match", &etag)],
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 304 "), "{head}");
    assert!(body.is_empty(), "{} bytes", body.len());
    assert_eq!(etag_in(&head), etag);
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("vary: accept-encoding"), "{head}");
    assert!(lower.contains("cache-control: no-cache"), "{head}");
    agent.shutdown().await;
}

/// #3183: an API list (`GET /api/runs`) comes compressed with a weak `ETag` of its uncompressed
/// body, the same when sent as it is. The same request with that tag in `If-None-Match`, alone,
/// strong, in a list or as `*`, gets `304` with no body and the same `ETag` and `Vary`; with
/// another tag, the list again.
#[tokio::test]
async fn an_api_list_is_compressed_with_an_etag_and_a_matching_if_none_match_gets_304() {
    use std::io::Read;

    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "solo").unwrap();
    for i in 0..10u64 {
        let text = format!("a @x Fix login {i}");
        let plan = proofkin::plan::Plan::parse(&text).unwrap();
        let mut run = proofkin::runs::RunRecord::new(
            "solo",
            "id",
            &text,
            &plan,
            &Default::default(),
            1_700_000_000 + i,
        );
        run.id = format!("run-{i:02}");
        run.save(&profile.runs_dir()).unwrap();
    }
    let (agent, port, token) = solo_ui(home.path()).await;
    let token = Some(token.as_str());

    let (head, packed) =
        get_with(port, "/api/runs", token, &[("Accept-Encoding", "br, gzip")]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("content-type: application/json"), "{head}");
    assert!(lower.contains("content-encoding: br"), "{head}");
    assert!(lower.contains("vary: accept-encoding"), "{head}");
    let etag = etag_in(&head);
    assert!(etag.starts_with("W/\""), "{etag}");
    let mut unpacked = Vec::new();
    brotli::Decompressor::new(&packed[..], 4096)
        .read_to_end(&mut unpacked)
        .unwrap();
    let list: Value = serde_json::from_slice(&unpacked).unwrap();
    assert_eq!(list["runs"].as_array().unwrap().len(), 10, "{list}");

    let (head, plain) =
        get_with(port, "/api/runs", token, &[("Accept-Encoding", "identity")]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(
        !head.to_ascii_lowercase().contains("content-encoding"),
        "{head}"
    );
    assert_eq!(etag_in(&head), etag);
    assert_eq!(plain, unpacked);

    let strong = etag.trim_start_matches("W/").to_owned();
    for tags in [
        etag.clone(),
        strong,
        format!("\"other\", {etag}"),
        "*".to_owned(),
    ] {
        let (head, body) = get_with(
            port,
            "/api/runs",
            token,
            &[("Accept-Encoding", "br, gzip"), ("If-None-Match", &tags)],
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 304 "), "{tags}: {head}");
        assert!(body.is_empty(), "{tags}: {} bytes", body.len());
        assert_eq!(etag_in(&head), etag, "{tags}");
        let lower = head.to_ascii_lowercase();
        assert!(lower.contains("vary: accept-encoding"), "{tags}: {head}");
        assert!(!lower.contains("content-encoding"), "{tags}: {head}");
    }

    let (head, body) = get_with(
        port,
        "/api/runs",
        token,
        &[
            ("Accept-Encoding", "identity"),
            ("If-None-Match", "W/\"other\""),
        ],
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(body, unpacked);
    agent.shutdown().await;
}

/// #3183: the A2A agent card, compressed like any JSON, carries the weak `ETag` of its
/// uncompressed body, the same in every encoding, never a strong one; asked with it, it gets
/// `304` with that tag and `Vary: Accept-Encoding`.
#[tokio::test]
async fn the_agent_card_is_compressed_with_a_weak_etag_and_its_304_varies_by_encoding() {
    let home = tempfile::tempdir().unwrap();
    let (agent, port, token) = solo_ui(home.path()).await;
    let host = format!("127.0.0.1:{port}");
    let on = request(port, "POST", "/api/connect", &host, Some(&token), None).await;
    assert_eq!(on.status, 200, "{}", on.body);
    let card = "/.well-known/agent-card.json";

    let (head, _) = get_with(port, card, None, &[("Accept-Encoding", "br, gzip")]).await;
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains("content-encoding: br"), "{head}");
    assert!(
        lower.contains("cache-control: private, max-age=300"),
        "{head}"
    );
    let etag = etag_in(&head);
    assert!(etag.starts_with("W/\""), "{etag}");
    let (head, _) = get_with(port, card, None, &[("Accept-Encoding", "identity")]).await;
    assert!(
        !head.to_ascii_lowercase().contains("content-encoding"),
        "{head}"
    );
    assert_eq!(etag_in(&head), etag);

    let (head, body) = get_with(
        port,
        card,
        None,
        &[("Accept-Encoding", "gzip"), ("If-None-Match", &etag)],
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 304 "), "{head}");
    assert!(body.is_empty(), "{} bytes", body.len());
    assert_eq!(etag_in(&head), etag);
    assert!(
        head.to_ascii_lowercase().contains("vary: accept-encoding"),
        "{head}"
    );
    agent.shutdown().await;
}

/// #3183: the page's script, asked for with `Accept-Encoding: br, gzip`, comes as brotli in at
/// most 30% of its size and unpacks to the same script; gzip alone gets gzip; and an API's
/// JSON is compressed when the request accepts it and sent as it is when not.
#[tokio::test]
async fn the_web_uis_scripts_and_api_json_are_compressed_when_the_browser_accepts_it() {
    use std::io::Read;

    let home = tempfile::tempdir().unwrap();
    let (agent, port, link) = solo_ui(home.path()).await;
    let session = new_ui_session(port, &link).await;
    let app = format!("/app.js?v={}", env!("CARGO_PKG_VERSION"));

    let (head, plain) = get_encoded(port, &app, None, "identity").await;
    assert!(!head.contains("content-encoding"), "{head}");
    assert!(head.contains("vary: accept-encoding"), "{head}");
    assert!(plain.len() > 100_000, "{} bytes", plain.len());

    let (head, packed) = get_encoded(port, &app, None, "br, gzip").await;
    assert!(head.contains("content-encoding: br"), "{head}");
    assert!(head.contains("vary: accept-encoding"), "{head}");
    assert!(
        packed.len() * 10 <= plain.len() * 3,
        "{} of {} bytes",
        packed.len(),
        plain.len()
    );
    let mut unpacked = Vec::new();
    brotli::Decompressor::new(&packed[..], 4096)
        .read_to_end(&mut unpacked)
        .unwrap();
    assert_eq!(unpacked, plain);
    // Kept from the first request: the same bytes again.
    let (_, again) = get_encoded(port, &app, None, "gzip, deflate, br").await;
    assert_eq!(again, packed);

    let (head, gzipped) = get_encoded(port, &app, None, "gzip").await;
    assert!(head.contains("content-encoding: gzip"), "{head}");
    let mut unpacked = Vec::new();
    flate2::read::GzDecoder::new(&gzipped[..])
        .read_to_end(&mut unpacked)
        .unwrap();
    assert_eq!(unpacked, plain);

    let (head, plain) = get_encoded(port, "/api/state", Some(&session), "identity").await;
    assert!(!head.contains("content-encoding"), "{head}");
    assert!(head.contains("content-type: application/json"), "{head}");
    assert!(
        plain.len() >= ui::MIN_COMPRESS_BYTES,
        "{} bytes",
        plain.len()
    );
    let state: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(state["me"]["version"], env!("CARGO_PKG_VERSION"));

    let (head, packed) = get_encoded(port, "/api/state", Some(&session), "gzip").await;
    assert!(head.contains("content-encoding: gzip"), "{head}");
    assert!(head.contains("vary: accept-encoding"), "{head}");
    let mut unpacked = Vec::new();
    flate2::read::GzDecoder::new(&packed[..])
        .read_to_end(&mut unpacked)
        .unwrap();
    let packed_state: Value = serde_json::from_slice(&unpacked).unwrap();
    assert_eq!(packed_state["me"]["version"], env!("CARGO_PKG_VERSION"));
    agent.shutdown().await;
}

/// A release build's bundle holds the page's scripts in order, groups only scripts that run
/// alike, and maps every line back to its file (tests/bundle_ui.test.cjs).
#[test]
fn the_release_bundle_keeps_the_pages_scripts_in_order_and_maps_them_back() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bundle_ui.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the web UI bundle's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}

/// The worker's e2e check (#5195) picks a change's browser specs, sets up only what is missing
/// and tells a failure of the machine from one of the specs (tests/e2e_changed.test.cjs, with
/// stand-ins for npm, Cargo and Playwright).
#[test]
fn the_e2e_check_runs_a_changes_browser_specs_and_sets_up_only_what_is_missing() {
    let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/e2e_changed.test.cjs");
    let out = std::process::Command::new("node")
        .arg(&cases)
        .output()
        .expect("node must be installed to run the e2e check's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
}

/// The node UI tests load ui/app.js through one loader (tests/app-loader.cjs, #1293): a section
/// of the page runs with the helpers it calls from elsewhere in app.js, which no test names, and
/// a fake a test defines after the loader replaces the page's own function.
#[test]
fn a_sliced_app_js_function_calls_helpers_from_outside_its_slice() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("node")
        .arg(root.join("tests").join("app-loader.test.cjs"))
        .output()
        .expect("node must be installed to run the app.js loader's tests");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert!(out.status.success(), "{stdout}{stderr}");
    assert!(stdout.starts_with("ok: "), "{stdout}");
}
